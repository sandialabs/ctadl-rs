{
  inputs = {
    naersk.url = "github:nix-community/naersk/master";
    nixpkgs.url = "github:NixOS/nixpkgs";
    utils.url = "github:numtide/flake-utils";
    ctadl-souffle.url = "github:sandialabs/ctadl";
    # python3.9 and 3.10 have been dropped from recent nixpkgs, so pin an
    # older release just for those two legacy interpreters.
    nixpkgs-pythons.url = "github:NixOS/nixpkgs/nixos-24.11";
    # Upstream Rust releases, any version; nixpkgs has only its own rustc.
    fenix = {
      url = "github:nix-community/fenix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Mono.Cecil, for testing cil-reader.
    cecil = {
      url = "github:jbevain/cecil/882ca5eedda1e62eb41bd5869aeb15d8f1538e51";
      flake = false;
    };
    # dnlib, for the tools that write cil-reader's Ptr-table and gap fixtures
    # (dnlibTool in ./nix/cil.nix).
    dnlib = {
      url = "github:0xd4d/dnlib/9ab9b58ab31b99b3f6cdef36efec613fc11ddbe2";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      nixpkgs-pythons,
      utils,
      naersk,
      ctadl-souffle,
      fenix,
      cecil,
      dnlib,
    }:
    utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          # The regression check and the dev shell pull in unfree components
          # (the Android SDKs and ghidra-bin), and the Android SDKs need their
          # license accepted non-interactively.
          config = {
            allowUnfree = true;
            android_sdk.accept_license = true;
          };
        };
        # The Rust toolchain rust-toolchain.toml names, the one the `test` workflow
        # runs. Everything here builds and checks with it, so a feature newer
        # than the pinned release fails locally the same way it fails in CI.
        # `sha256` is the hash of that release's manifest; update it with the
        # channel.
        rustToolchainFile = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain;
        rustRelease = {
          inherit (rustToolchainFile) channel;
          sha256 = "sha256-zC8E38iDVJ1oPIzCqTk/Ujo9+9kx9dXq7wAwPMpkpg0=";
        };
        rustDist = fenix.packages.${system}.toolchainOf rustRelease;
        rustToolchain = fenix.packages.${system}.combine (
          map (c: rustDist.${c}) (
            [
              "rustc"
              "cargo"
              "rust-std"
            ]
            ++ rustToolchainFile.components
          )
        );
        # The nightly that runs hybrid-set under Miri (./nix/miri.nix). Pinned
        # here, apart from rust-toolchain.toml and from `nix flake update`; to
        # bump it, change `date` and `sha256` (the hash of that nightly's
        # manifest) together, to a date whose manifest has `miri` for every
        # system CI and developers use.
        miriRelease = {
          channel = "nightly";
          date = "2026-12-17";
          sha256 = "sha256-iYq3yUUA1KLhhav1IiE+kxxbum8asjgQNxhn6tzS7n8=";
        };
        miriDist = fenix.packages.${system}.toolchainOf miriRelease;
        miriToolchain = fenix.packages.${system}.combine (
          map (c: miriDist.${c}) [
            "rustc"
            "cargo"
            "rust-std"
            "rust-src"
            "miri"
          ]
        );
        naersk-lib = pkgs.callPackage naersk {
          cargo = rustToolchain;
          rustc = rustToolchain;
        };
        # --- Versioned python interpreters for the regression suite --------
        # 3.9/3.10 come from an older pin (they were dropped from recent
        # nixpkgs); 3.11 .. 3.14 from the current nixpkgs.
        oldPythonPkgs = nixpkgs-pythons.legacyPackages.${system};
        pythonSources = {
          "9" = oldPythonPkgs;
          "10" = oldPythonPkgs;
          "11" = pkgs;
          "12" = pkgs;
          "13" = pkgs;
          "14" = pkgs;
        };
        # For each version, expose a `python3<suffix>` command (e.g. python39,
        # python314) that points at that version's python3.<suffix> interpreter.
        mkPythonAlias =
          suffix: src:
          let
            pkg = src."python3${suffix}";
          in
          pkgs.runCommand "python3${suffix}-alias" { } ''
            mkdir -p $out/bin
            ln -s ${pkg}/bin/python3.${suffix} $out/bin/python3${suffix}
          '';
        pythons = nixpkgs.lib.mapAttrsToList mkPythonAlias pythonSources;

        ctadl-souffle-wrapper = pkgs.writeShellScriptBin "ctadl-souffle" ''
          exec ${ctadl-souffle.packages.${system}.ctadlPackages.ctadl-full}/bin/ctadl "$@"
        '';
        checksarif = pkgs.callPackage ./nix/sarif-multitool/checksarif.nix { };

        # The one version this tree has. Read rather than repeated so these
        # derivations stay named after it; see the root Cargo.toml.
        workspaceVersion = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;

        android = import ./nix/android-jvm.nix { inherit pkgs naersk-lib workspaceVersion; };

        cil = import ./nix/cil.nix { inherit pkgs cecil dnlib; };

        verus = import ./nix/verus.nix { inherit pkgs fenix; };

        miri = import ./nix/miri.nix {
          inherit pkgs miriToolchain;
          src = ./.;
        };

        # The external toolchain `xtask regression` expects on PATH.
        # Deliberately excludes this repo's own package so that the
        # dev shell can be used to run parts of the suite against a locally
        # built ctadl/xtask; the `regression` check adds the Nix-built package
        # on top.
        testEnv = pkgs.buildEnv {
          name = "ctadl-nightly-test-env";
          # The cc-wrapper and binutils-wrapper both ship a few overlapping
          # binutils shims (e.g. `strings`); either copy is fine.
          ignoreCollisions = true;
          paths = [
            pkgs.bash
            pkgs.coreutils
            rustToolchain
            pkgs.jq
            pkgs.python3
            # `xtask regression` validates the SARIF each taint case emits by
            # running this; without it on PATH the checks self-skip.
            checksarif
            # `xtask regression` checks `ctadl diff-index`'s counts against SQL
            # run by this; without it on PATH the check self-skips.
            pkgs.duckdb
            # The C compiler `pick_toolchain` prefers. A native `pkgs.gcc` here
            # would also claim `cc`, and on Darwin that is fatal: rustc links
            # through `cc`, and gcc passes -no_compact_unwind, so the binary
            # ends up with no __unwind_info -- which the arm64 unwinder needs to
            # find a handler. Every panic then aborts instead of unwinding.
            # Every binary this ships is `x86_64-unknown-linux-gnu-` prefixed,
            # so it never claims `cc` and the stdenv's clang stays the linker.
            # Where it is not cross (x86_64 Linux) it collapses to the native
            # gcc, which is the right linker there anyway.
            pkgs.pkgsCross.gnu64.stdenv.cc
            # The 32-bit x86 toolchain (`i686-unknown-linux-gnu-` prefixed, so it
            # claims no `cc` either), for the JNI cases that need a 32-bit
            # library: the ABI on which a `long` arrives split in two.
            pkgs.pkgsCross.gnu32.stdenv.cc
            pkgs.binutils
            android.dex-reader
            android.jvm-reader
            android.androidSdk.androidsdk
            android.jdk
            android.baksmali
            android.smali
            android.asmClasspath
            pkgs.ghidra-bin
            # The source cases need the SDK, and CIL imports discover framework
            # metadata through dotnet on PATH (the wrapped runners alone do not).
            pkgs.dotnet-sdk_8
            cil.cecilDump
            cil.flowRun
            cil.modelRun
            # The PHP dynamic oracle (`xtask/src/oracle/php.rs`) runs each PHP case under this
            # PHP; Xdebug gives it the lines each case executed. Without it the oracle self-skips.
            (pkgs.php.withExtensions ({ enabled, all }: enabled ++ [ all.xdebug ]))
          ] ++ pythons;
        };

        release = import ./nix/release.nix {
          inherit
            pkgs
            naersk
            fenix
            rustRelease
            ;
          src = ./.;
          version = workspaceVersion;
        };
      in
      {
        packages.default = naersk-lib.buildPackage {
          src = ./.;
          version = workspaceVersion;
          # `default-members` leaves out `xtask`, which the `regression` check
          # runs from this package.
          cargoBuildOptions = x: x ++ [ "--workspace" ];
        };
        # Exposed so `nix build .#cecil-dump` can warm the cache on its own.
        packages.cecil-dump = cil.cecilDump;
        packages.cil-fixtures = cil.cilFixtures;
        packages.flow-run = cil.flowRun;
        packages.model-run = cil.modelRun;
        packages.ptr-gen = cil.ptrGen;
        packages.gap-gen = cil.gapGen;
        # Legacy ctadl: nix run .#ctadl-souffle
        packages.ctadl-souffle = ctadl-souffle.packages.${system}.ctadl-full;
        packages.checksarif = checksarif;
        packages.verus = verus;
        packages.miri-sysroot = miri.sysroot;
        packages.hybrid-set-miri = miri.run;
        # Example target binaries live under `legacyPackages` rather than
        # `packages` on purpose: `nix flake check` requires every
        # `packages.<system>.<name>` to be a flat derivation, but this is a
        # nested set (`examples.nginx`). `legacyPackages` is the standard home
        # for nested/non-conforming trees and is skipped by flake check, which
        # also keeps the slow cross-compile out of the check. Build it with
        #   nix build .#legacyPackages.<system>.examples.nginx
        legacyPackages.examples.nginx = pkgs.pkgsCross.gnu64.enableDebugging (
          pkgs.pkgsCross.gnu64.nginx.override {
            withDebug = true;
            withPerl = false;
            perl = null;
          }
        );

        # The distributable binaries, under `legacyPackages` for the same reason as
        # the example above; what each is and which builder produces it are in
        # ./nix/release.nix. Build one with
        #   nix build .#legacyPackages.<system>.release.<target>
        legacyPackages.release = release;

        # CI/test logic lives under `checks` so the nightly GitHub workflow can
        # `nix build .#checks.<system>.<name>` instead of duplicating the test
        # harness in YAML. This does not rely on
        # `nix flake check`; the check is an ordinary buildable derivation. The
        # cheap per-PR checks (fmt/clippy/unit tests) are intentionally NOT here:
        # they run as a plain cargo job in the `test` workflow. Nix is reserved
        # for the expensive regression suite, whose toolchain (ctadl + ghidra +
        # the Android SDK) is what makes a reproducible Nix environment worthwhile.
        # One exception runs per PR: `hybrid-set-miri`, from the `miri` workflow,
        # because its toolchain is a pinned nightly only this flake provides. The
        # nightly workflow's Miri runs are `apps.hybrid-set-miri`, not a check,
        # because each needs a fresh seed.
        checks =
          let
            # The expensive regression suite: every frontend's source-sink taint
            # cases plus the checks that are not taint cases (nightly/README.md
            # lists them). The orchestration lives in
            # the `xtask` crate (`cargo xtask regression`); here we just run the
            # prebuilt `xtask` binary that ships in packages.default. This is a
            # full (non-local) derivation because it runs ctadl + ghidra + the
            # Android toolchain. The Nix sandbox has no network, so every tool
            # comes from testEnv.
            regression =
              pkgs.runCommand "ctadl-checks-regression"
                {
                  nativeBuildInputs = [
                    testEnv
                    self.packages.${system}.default
                  ];
                  GHIDRA_HOME = "${pkgs.ghidra-bin}/lib/ghidra";
                  src = ./nightly;
                }
                ''
                  cp -R "$src" ./nightly
                  chmod -R u+w ./nightly
                  # Keep the known exceptions beside the goldens where xtask's
                  # resolver expects them. These files are outside ./nightly.
                  mkdir xtask
                  ln -s ${./xtask/cil-goldens} xtask/cil-goldens
                  ln -s ${./xtask/cil-taint-known.json5} xtask/cil-taint-known.json5
                  ln -s ${./xtask/cil-models-known.json5} xtask/cil-models-known.json5
                  cd ./nightly

                  export PATH="${android.androidSdkBuildTools}:$PATH"
                  export ANDROID_SDK_ROOT="${android.androidSdk.androidsdk}/libexec/android-sdk"
                  # ghidra/javac want a writable HOME; the sandbox HOME is not.
                  export HOME="$TMPDIR"

                  # The jvm-reader checks compile the sample .java sources (which
                  # live in the crate, outside ./nightly) and exercise jvm-reader
                  # on the resulting .class/.jar. The dex-reader checks compile
                  # the same samples down to .dex (via `dx`) and also parse a
                  # real-world APK owned by xtask. javac/javap/jar/dx come from
                  # the JDK and Android SDK in testEnv / PATH.
                  # `--dex-apk` feeds a second family too: the `apk:*` checks,
                  # which drive ctadl itself over that same app -- import it,
                  # read the store back, model-check it unindexed. They need no
                  # toolchain, only the CTADL_BIN below.
                  # xtask normally rebuilds ctadl from source to guard against a
                  # stale binary, but the Nix sandbox has no source tree or cargo.
                  # Point it at the ctadl that ships in packages.default instead.
                  export CTADL_BIN="${self.packages.${system}.default}/bin/ctadl"
                  export CTADL_ANDROID_ICC_APKS="${android.droidbenchIccApks}"
                  # The `cil:*` checks read Cecil's test corpus (the pinned
                  # input), the Cecil goldens and the built fixtures, and diff
                  # against the `cecil-dump` that testEnv puts on PATH.
                  ${self.packages.${system}.default}/bin/xtask regression \
                    --frontend dex,jvm,pcode,lua,php,jni,c,android-icc,cil \
                    --jvm-samples ${./readers/jvm-reader/tests/sample} \
                    --dex-apk ${./xtask/tests/dex/com.noto_54.apk} \
                    --cil-goldens ${./xtask/cil-goldens} \
                    --cecil-src ${cecil} \
                    --cil-fixtures ${cil.cilFixtures}

                  mkdir -p "$out"
                '';

            # The LSM property tests at many more cases than the 32 each PR runs.
            lsm-property-tests = naersk-lib.buildPackage {
              src = ./.;
              version = workspaceVersion;
              name = "lsm-property-tests";
              mode = "test";
              # A separate dependency build would get `--test mmap_props`
              # too, and its stub sources have no such target.
              singleStep = true;
              cargoBuildOptions =
                x:
                x
                ++ [
                  "--package"
                  "lsm"
                ];
              cargoTestOptions =
                x:
                x
                ++ [
                  "--package"
                  "lsm"
                  "--test"
                  "mmap_props"
                ];
              PROPTEST_CASES = "4096";
            };

            # The Verus proofs, as ./scripts/verus.sh runs them. Only the four crates' sources
            # are copied in, so an edit elsewhere in the tree does not rerun the proofs.
            verusCheck =
              pkgs.runCommand "ctadl-checks-verus"
                {
                  nativeBuildInputs = [ verus ];
                }
                ''
                  export HOME="$TMPDIR"
                  for crate in order-laws:${./order-laws/src} multiset-diff:${./multiset-diff/src} index-canon:${./index-canon/src} sarif-canon:${./sarif-canon/src}; do
                    mkdir -p "''${crate%%:*}"
                    cp -r "''${crate#*:}" "''${crate%%:*}/src"
                  done
                  bash ${./scripts/verus.sh} . verus-out
                  mkdir -p "$out"
                '';

          in
          {
            inherit regression lsm-property-tests;
            verus = verusCheck;
            inherit (android) dex-reader-tests jvm-reader-tests;
            hybrid-set-miri = miri.check;
          };

        # `nix run .#check-all` runs ./scripts/check-all.sh -- the `test` workflow's checks and
        # the nightly suite -- against the working tree, outside the sandbox, with the
        # regression toolchain and the dev shell's settings for it.
        apps.check-all = {
          type = "app";
          program = "${
            pkgs.writeShellApplication {
              name = "check-all";
              runtimeInputs = [
                testEnv
                verus
                pkgs.git
              ];
              text = ''
                export PATH="${android.androidSdkBuildTools}:$PATH"
                export ANDROID_SDK_ROOT="${android.androidSdk.androidsdk}/libexec/android-sdk"
                export GHIDRA_HOME="${pkgs.ghidra-bin}/lib/ghidra"
                export CECIL_SRC="${cecil}"
                export CIL_READER_FIXTURES="${cil.cilFixtures}"
                export CTADL_ANDROID_ICC_APKS="${android.droidbenchIccApks}"
                export DOTNET_NOLOGO=1 DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1
                exec bash "$(git rev-parse --show-toplevel)/scripts/check-all.sh" "$@"
              '';
            }
          }/bin/check-all";
        };

        # `nix run .#hybrid-set-miri -- --help`: hybrid-set's tests under Miri, offline,
        # in a copy of the tree; the nightly workflow runs it with a dated seed.
        apps.hybrid-set-miri = {
          type = "app";
          program = "${miri.run}/bin/hybrid-set-miri";
        };

        formatter = pkgs.nixfmt;
        # One shell for everything: the day-to-day Rust/Nix tooling plus testEnv,
        # so `cargo xtask regression` runs straight from here.
        devShells.default =
          with pkgs;
          mkShell {
            buildInputs = [
              pre-commit
              rustToolchain
              cargo-typify
              rust-analyzer
              cargo-expand
              sarif-tools
              cargo-flamegraph
              (python3.withPackages (ps: [
                ps.pyarrow
                # The frida Python API, for scripting hooks with structured results.
                ps.frida-python
              ]))
              ctadl-souffle-wrapper
              parquet-tools
              graphviz
              checksarif
              nil
              nixd
              pkg-config
              bzip2
              ghidra-bin
              # Android app debugging; see androidDebugSdk in ./nix/android-jvm.nix. jdb comes
              # with the JDK in testEnv.
              frida-tools
              apktool
              jadx
              scrcpy
              android.androidLldb
              # `verus`, to run the proofs `checks.verus` runs.
              verus
            ];
            packages = [ testEnv ];

            RUST_SRC_PATH = "${rustDist.rust-src}/lib/rustlib/src/rust/library";
            # The pinned Mono.Cecil checkout: cil-reader's tests, the `cil:*`
            # checks and `cargo xtask cil` read it.
            CECIL_SRC = "${cecil}";
            # cil-reader's compiled fixtures, for the same consumers.
            CIL_READER_FIXTURES = "${cil.cilFixtures}";
            GHIDRA_HOME = "${pkgs.ghidra-bin}/lib/ghidra";
            # The debugging SDK, so the emulator finds its system image through
            # this.
            ANDROID_SDK_ROOT = "${android.androidDebugSdk.androidsdk}/libexec/android-sdk";
            ANDROID_HOME = "${android.androidDebugSdk.androidsdk}/libexec/android-sdk";
            ANDROID_NDK_ROOT = "${android.androidDebugSdk.androidsdk}/libexec/android-sdk/ndk-bundle";
            ANDROID_DEBUG_SYSTEM_IMAGE = android.androidDebugSystemImage;
            FRIDA_SERVER = "${android.fridaServer}";
            CTADL_ANDROID_ICC_APKS = "${android.droidbenchIccApks}";
            DOTNET_NOLOGO = "1";
            DOTNET_CLI_TELEMETRY_OPTOUT = "1";
            DOTNET_SKIP_FIRST_TIME_EXPERIENCE = "1";

            # The debugging SDK's bin/ (adb, emulator, avdmanager, ...) goes
            # ahead of testEnv's, which carries the regression SDK's adb too.
            # The NDK's toolchain stays off PATH, where its clang would shadow
            # the stdenv's; ANDROID_LLDB_SERVER names the binary to push for
            # `android-lldb`, and simpleperf is under $ANDROID_NDK_ROOT/simpleperf.
            shellHook = ''
              export PATH="${android.androidDebugSdk.androidsdk}/bin:${android.androidDebugSdkBuildTools}:$PATH"
              ANDROID_LLDB_SERVER=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/lib/clang/*/lib/linux/${android.androidLldbArch}/lldb-server)
              export ANDROID_LLDB_SERVER
            '';
          };

        # `nix develop .#miri -c cargo miri nextest run -p hybrid-set`: Miri in this
        # checkout, under its target dir, with the PR run's flags and seed.
        devShells.miri = pkgs.mkShell {
          packages = [
            miriToolchain
            pkgs.cargo-nextest
          ];
          inherit (miri.shellEnv) MIRI_SYSROOT MIRIFLAGS;
          # sccache cannot wrap Miri.
          shellHook = ''
            unset RUSTC_WRAPPER CARGO_BUILD_RUSTC_WRAPPER
          '';
        };
      }
    );
}
