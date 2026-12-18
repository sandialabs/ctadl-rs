# HybridSet's unsafe code under Miri: the prebuilt sysroots, the run script
# (`nix run .#hybrid-set-miri`), the PR check and the dev shell's settings.
#
# Everything runs offline. Miri interprets std as well as the crate, so it needs
# a std built for it (a "sysroot"); `cargo miri setup` builds one from the
# toolchain's rust-src, which ships std's own dependencies vendored, so it
# builds in the sandbox once and every run reuses it through `MIRI_SYSROOT`.
# The crates.io dependencies are vendored from Cargo.lock.
{
  pkgs,
  # The pinned nightly with the `miri` component; see flake.nix.
  miriToolchain,
  # The source tree to run; the flake passes its own root.
  src,
}:
let
  inherit (pkgs) lib;

  hostTarget = pkgs.stdenv.hostPlatform.rust.rustcTarget;

  # A big-endian target, for the byte-order-dependent group scans.
  bigEndianTarget = "s390x-unknown-linux-gnu";

  # The seed the PR check runs with, and the run script's default.
  fixedSeed = "1";

  # One Miri sysroot per target, each in `$out/<target>`.
  sysroot =
    pkgs.runCommandCC "miri-sysroot"
      {
        nativeBuildInputs = [ miriToolchain ];
      }
      ''
        export HOME="$TMPDIR" CARGO_HOME="$TMPDIR/cargo-home" CARGO_NET_OFFLINE=true
        # rust-src's own source replacement is in library/.cargo, which cargo
        # does not read from the directory `cargo miri setup` builds in.
        mkdir -p "$CARGO_HOME"
        cat > "$CARGO_HOME/config.toml" <<EOF
        [source.crates-io]
        replace-with = "vendored-sources"

        [source.vendored-sources]
        directory = "$(rustc --print sysroot)/lib/rustlib/src/rust/library/vendor"
        EOF
        for target in ${hostTarget} ${bigEndianTarget}; do
          MIRI_SYSROOT="$out/$target" cargo miri setup --target "$target"
        done
      '';

  # Every crate Cargo.lock names: cargo resolves the whole workspace even for
  # `-p hybrid-set`, though it compiles only that package's dependencies.
  vendor = pkgs.rustPlatform.importCargoLock { lockFile = src + "/Cargo.lock"; };

  cargoConfig = pkgs.writeText "hybrid-set-miri-cargo-config.toml" ''
    [source.crates-io]
    replace-with = "vendored-sources"

    [source.vendored-sources]
    directory = "${vendor}"

    [net]
    offline = true
  '';

  # The flags every run passes to Miri, before the seed. Miri hides the
  # environment from the program unless a variable is forwarded.
  miriFlags = lib.concatStringsSep " " [
    "-Zmiri-strict-provenance"
    "-Zmiri-symbolic-alignment-check"
    "-Zmiri-env-forward=CTADL_PBT_SCALE"
    "-Zmiri-env-forward=PROPTEST_CASES"
    "-Zmiri-env-forward=PROPTEST_RNG_SEED"
  ];

  run = pkgs.writeShellApplication {
    name = "hybrid-set-miri";
    runtimeInputs = [
      miriToolchain
      pkgs.cargo-nextest
      # Build scripts are compiled natively and need a linker.
      pkgs.stdenv.cc
      pkgs.coreutils
    ];
    text = ''
      usage() {
        cat <<'EOF'
      Usage: hybrid-set-miri [--seed S] [--scale N] [--tree-borrows] [--target T]
                             [--filter E] [--source DIR]

      Runs hybrid-set's tests under Miri (`cargo miri nextest run -p hybrid-set`),
      offline, in a writable copy of DIR under $TMPDIR, never in a checkout or its
      target dir.

        --seed S        the seed for proptest and for Miri (default ${fixedSeed})
        --scale N       CTADL_PBT_SCALE, the factor on each property's case count (default 1)
        --tree-borrows  check Tree Borrows instead of Stacked Borrows
        --target T      interpret for target T: ${hostTarget} (default) or ${bigEndianTarget}
        --filter E      a nextest filterset (default: ${defaultFilter})
        --source DIR    the tree to run (default: the flake's source)
      EOF
      }

      seed=${fixedSeed}
      scale=1
      tree_borrows=
      target=${hostTarget}
      filter=${lib.escapeShellArg defaultFilter}
      source=${src}
      while (($#)); do
        case "$1" in
          --seed) seed=$2; shift 2 ;;
          --scale) scale=$2; shift 2 ;;
          --tree-borrows) tree_borrows=1; shift ;;
          --target) target=$2; shift 2 ;;
          --filter) filter=$2; shift 2 ;;
          --source) source=$2; shift 2 ;;
          -h | --help) usage; exit 0 ;;
          *) echo "hybrid-set-miri: unknown argument: $1" >&2; usage >&2; exit 2 ;;
        esac
      done
      [[ $seed =~ ^[0-9]+$ ]] || { echo "hybrid-set-miri: --seed must be a number: $seed" >&2; exit 2; }
      [[ $scale =~ ^[0-9]+$ ]] || { echo "hybrid-set-miri: --scale must be a number: $scale" >&2; exit 2; }
      sysroot=${sysroot}/$target
      [[ -d $sysroot ]] || { echo "hybrid-set-miri: no Miri sysroot for $target" >&2; exit 2; }

      echo "seed $seed"

      work=$(mktemp -d "''${TMPDIR:-/tmp}/hybrid-set-miri.XXXXXX")
      trap 'rm -rf "$work"' EXIT
      cp -R "$source/." "$work/src"
      chmod -R u+w "$work/src"
      mkdir "$work/cargo-home"
      cp ${cargoConfig} "$work/cargo-home/config.toml"
      cd "$work/src"

      # Build here, with this toolchain alone: no caller's target dir, wrapper
      # (sccache cannot wrap Miri) or flags.
      unset CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR RUSTC_WRAPPER CARGO_BUILD_RUSTC_WRAPPER \
        RUSTC RUSTFLAGS CARGO_ENCODED_RUSTFLAGS RUSTDOCFLAGS
      export CARGO_HOME="$work/cargo-home" CARGO_NET_OFFLINE=true
      export MIRI_SYSROOT="$sysroot"
      export PROPTEST_RNG_SEED="$seed" CTADL_PBT_SCALE="$scale"
      MIRIFLAGS="${miriFlags} -Zmiri-seed=$seed"
      if [[ -n $tree_borrows ]]; then
        MIRIFLAGS+=" -Zmiri-tree-borrows"
      fi
      export MIRIFLAGS

      cargo miri nextest run -p hybrid-set --target "$target" -E "$filter"
    '';
  };

  # Every test but the properties, which run under Miri once they have Miri
  # case counts.
  defaultFilter = "not test(/props::/)";

  # The PR run: the fixed seed at scale 1.
  check =
    pkgs.runCommandCC "hybrid-set-miri-check"
      {
        nativeBuildInputs = [ run ];
      }
      ''
        # The build log is a terminal on some builders; a progress bar there
        # buries the results.
        export NEXTEST_TEST_THREADS="$NIX_BUILD_CORES" NEXTEST_SHOW_PROGRESS=none CARGO_TERM_COLOR=never NO_COLOR=1
        hybrid-set-miri --seed ${fixedSeed} --scale 1
        mkdir -p "$out"
      '';
in
{
  inherit sysroot run check;

  # For `devShells.miri`: the host sysroot and the flags at the fixed seed.
  shellEnv = {
    MIRI_SYSROOT = "${sysroot}/${hostTarget}";
    MIRIFLAGS = "${miriFlags} -Zmiri-seed=${fixedSeed}";
  };
}
