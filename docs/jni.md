# The JNI bridge

A Java `native` method has no body, and nothing names the function implementing it. Whenever a
Java or Dex artifact is indexed alongside native code, CTADL joins the two and maps the arguments
across the JNI ABI, so taint flows both ways. It runs automatically; there is nothing to write.
Both bindings are covered: the `Java_…` symbol convention, and the `JNINativeMethod[]` tables a
`RegisterNatives` call reads, which CTADL recovers from the library's data sections at import time
— for most real Android apps, that is where the majority of the links come from.

An APK contains both halves, so importing one imports both. Its libraries are recorded as
sub-imports, and naming the APK in `ctadl index` co-indexes them:

```bash
ctadl import app.apk
ctadl index  app app       # <- the bridge fires here
```

Only one ABI is imported per APK (`--native-abi` to choose), and an `.xapk` app bundle imports
directly, splits and all. Disassembly needs Ghidra; without it CTADL warns and imports the Dex half
anyway, leaving the native methods unlinked. When the halves are separate files, import each and
name both:

```bash
ctadl import app.dex            --name app_dex
ctadl import -l pcode libapp.so --name app_native
ctadl index  app app_dex app_native
```

`index` reports what it linked at `info` level. Read those lines: a method that fails to link
produces no flow *and no error*, so the analysis just comes out quieter than it should.

```
jni registry: 3 table(s), 28 entr(ies) in app__arm64-v8a__libcrypto: 28 attributed to 3 class(es), 0 unattributed
jni bridge: 14 native method(s): 12 linked (9 registered, 0 from summary, 1 prototype mismatch), 1 unresolved, 1 ambiguous; 12 native entry point(s) given the JNIEnv models
```

`registered`, `from summary` and `prototype mismatch` each count a subset of `linked`: the links
that came from a `RegisterNatives` table, the ones whose implementation came from a `--summary`
project (below), and the ones whose native prototype, as the disassembler recovered it, does not
fit the Java descriptor. Each mismatch gets its own warning; the usual fix is to build the library
with `-g` and re-import. A function a `RegisterNatives` table binds does not need it: the import
gives Ghidra the prototype its descriptor implies before Ghidra decompiles, so only a `Java_…`
export can mismatch, unless the library was imported by an older ctadl (`ctadl import --force`
redoes it). On a 32-bit ABI (`armeabi-v7a`, `x86`) a `long` or `double` argument
recovered as two parameters is not a mismatch: the bridge maps it to both. For the per-method
pairings, run with `RUST_LOG=warn,ctadl_ascent::languages::jni=debug`.

Native code reaches its Java arguments through the `JNIEnv` function table,
`(*env)->GetStringUTFChars(env, s, NULL)`, which the JVM fills in and the library does not. CTADL
fills it in too: every native entry point, a function with a `Java_…` symbol or one a
`RegisterNatives` table names, gets the table on its `env` parameter, with models of the string,
array, field and reference accessors. The last count on the `jni bridge` line is how many entry
points got it. The `Call<T>Method` family and the static field accessors are not modelled, and a
field accessor does not know which field it reads; [`jnienv.rs`](../ctadl-ascent/src/languages/jni/jnienv.rs)
lists what each model approximates.

Two flags switch it off, for an A/B of what it contributes: `--no-jni-registry` links by symbol
name alone, and `--no-jni-bridge` disables the pass entirely (and implies the first). Use
`--no-jni-bridge` also when joining a pair by hand with a
[`bridge` model](portcullis.md#bridges), so the pair is not bridged twice. Note that the
`RegisterNatives` tables are recovered at *import* time, so a library imported before this feature
existed has none, and a re-import reuses the unchanged library without creating one — re-import
with `ctadl import --force`.

## Linking against a library indexed on its own

A large app's Java half and each of its libraries can be indexed separately. Index the library
into a project of its own, then index the app without its libraries and pass that project as a
`--summary`:

```bash
ctadl import app.apk                          # app, app__arm64-v8a__libX, app__arm64-v8a__libY
ctadl index  xproj app__arm64-v8a__libX       # the library, on its own
ctadl index  appproj app --no-native-libs --summary xproj
ctadl query  appproj -m models.ctadl          # Java -> libX -> Java flows are found
```

`index --no-native-libs` drops the native libraries naming an APK or XAPK would otherwise pull in
(an `.xapk`'s split APKs stay), so `libY` is never loaded. An import named on the command line is
always kept. `query`, `report` and `inspect` read the project's saved import list, so they see the
same filtered set with no flag of their own.

`--summary P` maps `P`'s saved function summaries into the project, keeping those for functions
the project has. For the JNI bridge it also reads each of `P`'s libraries' symbol table and
`RegisterNatives` tables (never their code), so a Java `native` implemented there is linked, and
the summaries of the function it links to come in with it. The `jni bridge` line counts these
links as `from summary`, and a warning names any linked function `P` has no summaries for. Another
warning says when `P` may not describe this app: a library that is not one of this app's
sub-imports (another ABI, app or version), or one that changed since `P` was indexed.

The native half of such a flow is carried by the summaries alone, so its SARIF locates the Java
steps only; co-index the library to see where the taint goes inside it. Only context-free summaries
cross this way, so a flow in the library that depends on resolving an indirect call is lost. The
library's flows between its globals cross too: a global is one variable for the whole project, so
a value one library function stores in a global is there for another to read, with no call between
them.
