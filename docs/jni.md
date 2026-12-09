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

## Summarizing a library by hand

Experimental. Instead of disassembling a library, its `native` methods can be given bodies
written in [Flowy](flowy.md), one short function per method that says only what flows between
the Java arguments and the return value. No Ghidra runs, and the index costs what the Java half
alone costs. The summaries are whatever their author wrote: nothing checks them against the
library.

```bash
ctadl import app.apk --no-native-libs
ctadl stub-natives app -o natives.tnt       # one empty def per native method
ctadl check natives.tnt                     # while filling in the bodies
ctadl import natives.tnt -n natives
ctadl index proj app natives --no-native-libs --models natives.bridge.ctadl
```

`ctadl stub-natives IMPORT -o FILE.tnt` reads the `native` methods of a Java import and of every
Java import under it (the split APKs of an `.xapk`), and writes two files. It refuses to
overwrite either without `--force`.

- `FILE.tnt` has one `def` per method, named by the method's JNI symbol (the long name when the
  class overloads it). Its parameters are the Java arguments in the slots the import's front end
  uses: `this` first for an instance method, then `a0`, `a1`, ..., and under Dex a `long` or
  `double` as two, `aN` and `aN_hi`. A comment above it gives the Java signature and each
  parameter's type. The `def`s and their parameters are not to be renamed: the bridge file
  joins on them. An object or array parameter is declared `shared`, so a write to its value
  (`aN.#value`) reaches the caller; a primitive, a `long` handle included, is the callee's own
  copy, and only a field below it does (`ctadl check` warns with `unshared-write`).

  When the import has native libraries under it, or `--lib LIB` names one imported on its own
  (`ctadl import -l pcode libfoo.so`, repeatable), the comment also has a `native:` line naming
  the library function that implements the method, found as the index's JNI bridge finds it
  (a recovered `RegisterNatives` table, else a `Java_...` symbol), or saying none was found.
  Only the libraries' symbol and `RegisterNatives` tables are read, which takes about a second;
  `ctadl inspect LIB --dump-ir --function NAME` prints the function's code.
- `FILE.bridge.ctadl` holds a [`bridge`](portcullis.md#bridges) rule per method, joining it to
  its `def` slot for slot. It is passed to `ctadl index --models` and never edited. The built-in
  pass does not link a Flowy import, and reports these methods as unresolved.

By default every `native` method is stubbed. `--absorbed FILE.sarif` (repeatable) stubs only
those whose argument the taint of some sources reaches and stops at: the callees of the
`C0007.absorbing-function` results of a [`query(source -> each absorbing)`](query.md#absorbing-queries)
run on the Java import indexed alone. A file whose runs record no absorbing query is refused.
The file then holds a part of the methods, so check it with `ctadl check --against IMPORT
--partial`. A method that only hands data back, such as one with no parameter that returns what
another stored, is reached by no taint and is left out with the rest.

```bash
ctadl index p app --no-native-libs
ctadl query p -m sources-absorbing.ctadl -o reached.sarif   # the sources, and query(source -> each absorbing);
ctadl stub-natives app -o natives.tnt --absorbed reached.sarif
```

A body writes only what a caller can see. The header of the generated file repeats these:

| to say | write |
| --- | --- |
| the result is computed from an argument | `r = value(a0); return r;` |
| read an array or a string | both `value(a1)` and `value(a1."[]")` |
| write an output array | `a2.#value = value(a1), value(a1."[]");`, never `a2 = ...` |
| keep data in native state behind a handle | `a0.st = value(a1);`, read back as `value(a0.st)` |
| state behind a handle the method returns | `r.st = value(a0); return r;` |
| a Java field of an object argument | `a0."<Lpkg/Cls;->field:J>"`, as the import spells it |

[`ctadl check`](flowy.md#checking-a-file) prints the summaries each `def` ended up with and warns
about a body that gives none, so a mistake shows as it is written. The `def`s can be split across
files, say one per library for separate authors, each imported on its own and all indexed
together with the one bridge file; `ctadl check *.tnt --against app` then checks the set. Now and then, run
`ctadl check natives.tnt --against app`: it also warns about a Java field name the app never
uses, and about a `def` that no longer matches its `native` method.

What this does not do:

- A flow kept in native state shows in the methods' own summaries, but not in the summaries of
  the Java methods that call them, such as a digest's `update` and `digest`.
- Native code calling back into Java (a callback object, a stream) cannot be written.
- A step inside a summarized method is located in the `.tnt` file, not in the library.
- A Java field named on the wrong class is a field nothing else reads; `--against` warns only
  about a name the app uses nowhere.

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
