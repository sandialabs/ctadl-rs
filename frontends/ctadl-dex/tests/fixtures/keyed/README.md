# Keyed lookup fixture

`keyed.dex` is assembled from the `.smali` files here, for the tests of
`frontends/ctadl-dex/src/keyed.rs`. After changing a `.smali` file, regenerate it with smali
(in the nightly test environment):

```sh
smali a -o keyed.dex *.smali
```
