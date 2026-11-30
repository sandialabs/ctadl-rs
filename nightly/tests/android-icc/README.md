# Android ICC External Benchmarks

This directory holds the expanded DroidBench ICC / ICC-Bench-style validation.

Cases are discovered by `cargo xtask regression --frontend android-icc` from `*.json5` specs in
this directory. The APKs are not committed: the flake fetches them by hash (`droidbenchIccApks` in
`nix/android-jvm.nix`) and points `CTADL_ANDROID_ICC_APKS` at the result, in both the dev shell and
the regression check.
Outside the dev shell the variable is unset and every case reports `SKIP`.

Spec format:

```json5
{
  apk: "SomeCase.apk",
  model: "models/some-case.ctadl",
  expect_flow: true,
  expected_intent_pairs: 1,
  status: "pass",
}
```

- `apk` is a file name inside `$CTADL_ANDROID_ICC_APKS`; add new APKs to `droidbenchIccApks`.
- `model` is a Portcullis model file (`.ctadl`, see `docs/portcullis.md`) passed to
  `ctadl query -m`, relative to the spec file. It states the case's query,
  `query(each source -> each sink);`.
- `expect_flow: true` requires a SARIF code flow connecting a source to a sink.
- `expect_flow: false` is a negative case.
- `expected_intent_pairs` is optional and checks persisted `intent_pair.parquet` rows.
- `status` is `pass`, `xfail`, `unsupported`, or `phase6-plus`; non-`pass` cases must fail until the
  implementation catches up, then the runner asks you to update the status.

Keep the regular regression slice small. Put expanded external-suite growth here and run it from the
nightly check path.

The initial pinned DroidBench fixtures come from `secure-software-engineering/DroidBench` commit
`a57fa6f42f278591695672f1aa8b37c275139370`.
