# Bundle superclass fixture

`basebundle.dex` is assembled from `Main.smali`, for
`test_android_bundle_superclass_calls_are_modelled` in `tests/integration/cli.rs`. After changing
`Main.smali`, regenerate it with smali (in the nightly test environment):

```sh
smali a -o basebundle.dex Main.smali
```
