# What makes a good frontend

A frontend translates a real language into CTADL IR ([ir.md](ir.md)). We refer to the input as the source language; the target language is CTADL IR.

A typical frontend has to make the following design decisions:

- How to parse the language.
- How to represent the space of functions or methods.
- How to generate IR functions from the constructs in the source language.
- How to name variables and translate individual instructions into data flow IR instructions.

This document covers principles for writing good frontends that any new frontends should follow, and that existing frontends ought to follow. It doesn't cover the constraints of the IR or how to use it; look at [ir.md](ir.md) and the code for that.

## Avoid external dependencies

Language frontends should avoid introducing non-Rust dependencies where possible. Two frontends are exceptions. Pcode depends, at runtime, on Ghidra. Python depends, at runtime, on CPython: it compiles a `.py` file, or reads a `.pyc` file, with the interpreter's own `compile` and `dis`, so a `.pyc` needs the CPython version that wrote it. It finds the interpreter in `$PYTHON`, else `python3` on `PATH`.

## Name every function uniquely

All functions exist in a global namespace. A frontend should implement a naming scheme such that distinct procedures are named uniquely and translated to distinct functions. For instance, in a hypothetical frontend for Python source files, a reasonable choice is a unique name composed of the concatenation, separated by `:`, of:

- the relative path of the python module;
- the class in which a definition occurs (with nesting, if it's nested);
- the line at which the definition occurs;
- the column at which the definition occurs;
- the name of the function, then a slash, then its arity.

The Python frontend uses a shorter scheme; see below.

When the input defines one name twice, such as a class in two jar entries or a `static` helper in two C files, decide deliberately whether the definitions are the same function or different ones. Never let them silently merge into one.

## Declare every function a program calls

Programs are open: they call library and platform code the input doesn't define. A frontend should declare a body-less function for each such callee, with the right parameters and return arity, so the call still resolves.

## Translate deterministically

The same input should produce the same IR, regardless of thread count or hash order. A frontend that translates in parallel should number functions, globals and source locations in program order, and sort whatever it collects in a hash table before numbering it. Otherwise indexes and diffs of the same input aren't comparable.

## Trace every statement to its source

Every statement and global should carry its location in the input, as a byte range in the file it came from. This is the express purpose of the `source-info` crate; *all* frontends must use it. Inside an archive, the location names the entry, such as a dex file in an APK. A finding is useful only if it can be traced back to the code. The exception is a global the input never declares: PHP's superglobals, such as `$_GET` and `$GLOBALS`, carry no location rather than their first use, so a source or sink on one has only a logical location.

## Emit simple IR and keep language analysis in its own passes

Translate each construct into the obvious statements, keeping every copy and temporary. The shared pipeline in `ctadl index` does SSA and copy cleanup for every frontend, so a frontend shouldn't redo that general cleanup.

Some languages need analysis the shared pipeline can't do, because it needs knowledge of the language: which callbacks a framework invokes, what a closure captures, or what a runtime does on a program's behalf. That analysis belongs in the frontend. Keep it in its own passes, separate from the plain translation, so each can be read and checked on its own. The same goes for precision tricks: keep them out of the conventions.

## Make each convention once, and write it down

Every choice the IR doesn't force, such as how fields, globals or exceptions are spelled, is a convention. Make each one in one place in the code, and list it in the crate docs, as S19 of [ir.md](ir.md) requires.

## Translate what you can, and leave out what's costly

A translation needn't be complete or exact: the analysis is already unsound, and real programs are messy. A frontend should translate what it reasonably can, and leave out what would cost far more to model than it's worth.

## Record what you leave out

Leaving something out is fine; leaving it out silently is not. Report each kind of gap once, coarsely, in ctadl's notifications log (`notifications.sarif`; see `ctadl-import/src/notifications.rs`): one notification with a count, not one per site, and never the same one twice. A file with many parse errors gets one warning, not a ton. Per-site detail belongs in the debug log.

## Recover where it's safe, and stop where it would mean guessing

A frontend should not abort the whole input on bad input. When one part is damaged, it should record the problem (see above) and keep going with the parts the damage doesn't affect: an error in one function must not cost the results from independent functions. Within the damaged part, keep what was translated before the error when that translation is trustworthy, such as a function whose earlier statements were parsed cleanly.

Recovery is safe only when the frontend still knows what the input means. When it doesn't, stop translating that part rather than guess. For instance, in damaged bytecode the instruction boundaries may be uncertain; decoding from a guessed offset can produce instructions that aren't there, and the IR would then have data flow that doesn't exist. A false flow is worse than a missing one, so drop the affected part and report the coverage as incomplete.

A frontend may offer a debug switch, such as an environment variable, that turns these warnings into errors for hunting frontend gaps; it must be off by default.

# The principles in practice

Dex is the most mature frontend, so it is the example wherever it meets a principle.

- **Avoid external dependencies.** Dex, JVM and CIL read their formats with our own `dex-reader`, `jvm-reader` and `cil-reader` crates; C and Lua parse with tree-sitter's Rust bindings. Pcode (Ghidra) and Python (CPython) are the exceptions.
- **Name every function uniquely.** Dex names each method by its full signature, `Lcls;->name(desc)`. When a jar defines a class twice, JVM keeps the copy every runtime loads and warns about the rest; C lowers definitions with identical text once and renames the others after their file (`g$util.c`). Python names a function `module.qualname` (`pkg.views.C.get`), and a second definition of the same name in a module, such as a property setter or a second lambda, `#1`, `#2`, ... in definition order; each stays its own function.
- **Declare every function a program calls.** Dex records each method a body calls and gives each one no class defines a body-less function, with parameters from its descriptor and the two-value return.
- **Translate deterministically.** Dex lowers method bodies in parallel, then interns their spans and globals in program order, and sorts its callees before giving them functions.
- **Trace every statement to its source.** Dex tags each statement with its instruction's offset in the dex file, names the dex file inside the APK, and places each class's global at its class definition.
- **Emit simple IR, and keep language analysis in its own passes.** Dex lowers each instruction to the statements its data flow implies, and keeps the splitting of R8-merged classes, a precision trick, in its own module.
- **Make each convention once, and write it down.** Dex's crate docs list its conventions for fields, globals, arrays, method handles and exceptions, and each field spelling is made by one function.
- **Translate what you can, and leave out what's costly.** Dex calls an `invoke-custom` site with an unknown target instead of modeling bootstrap methods.
- **Record what you leave out.** Dex reports its splitting of R8-merged classes as one notification, with the counts as properties.
- **Recover where it's safe, and stop where it would mean guessing.** C keeps lowering past a construct tree-sitter can't parse, and `CTADL_ERROR_ON_AST` turns those reports into errors. JVM imports a method `jvm-reader` cannot decode without a body, rather than guess at its instructions, and keeps the rest of the class.

# A directory in several languages

`ctadl import <dir>` imports a directory in every language it holds: C (`.c`, `.h`), Lua
(`.lua`), PHP (`.php`) and Python (`.py`, `.pyc`) anywhere in its tree, and .NET when the
directory itself holds an assembly. A directory holding one of them imports as that language, under
the directory's name, as it always has. A directory holding several imports as a container of
language `mixed`, under the directory's name, that holds no code itself and records one sub-import
per language, named `<name>__<language>` (`src__c`, `src__lua`). Each sub-import is the whole
directory, read by its own frontend, which reads only its own files; this is why a frontend that
takes a directory must skip files that are not in its language rather than fail on them. Naming the
container in `ctadl index` indexes every language together. `--language` imports the directory in
that one language only.

The languages are indexed together but not joined. They share globals by name, as any imports in
one project do, but a call from one language into another, such as Lua calling a C function it
binds, is not connected: there is no bridge like JNI's ([jni.md](jni.md)).

A frontend that reads source files from a directory joins this by adding its extensions to
`SOURCE_EXTENSIONS` in `ctadl-frontends/src/mixed.rs`.
