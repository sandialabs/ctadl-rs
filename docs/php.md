# PHP

The PHP front end (`frontends/ctadl-php`) reads PHP source with tree-sitter and lowers the syntax
tree to CTADL IR. Its conventions are listed in the crate docs. This page says why it reads source
rather than PHP's own bytecode, and how its tests check it against PHP itself.

## Why source, not bytecode

A front end for an interpreted language can read the interpreter's bytecode instead of its
source; for Python, the standard `dis` module makes CPython bytecode easy to get. So should PHP's
front end lower Zend opcodes, which PHP compiles every script to before running it? The opcodes have
real advantages:

- They are a register machine (`CV0($x)` for a named variable, `T13` for a temporary), so no
  operand stack has to be simulated.
- Calls (`INIT_FCALL`, `SEND_VAR`, `DO_FCALL`), method calls, closures (`BIND_LEXICAL`), superglobal
  reads (`FETCH_R (global) "_GET"`) and `include` are all explicit.
- Every construct a syntax-tree lowering has to desugar arrives already desugared: `switch` and
  `match` are compare-and-jump chains, `for` and `do` are jumps, string interpolation is `ROPE_*`,
  `?:` and `??` are `JMP_SET` and `COALESCE`, and `try`/`catch` has an exception table.

### The bad news

We dumped the opcodes for every regression case under PHP 8.3, 8.4 and 8.5. Getting them, and
building on them, costs more than it gives:

1. **There is no API for opcodes.** Python has `dis`, a documented module in the language. PHP
   keeps opcodes only in memory; Reflection does not expose them. The ways out are debug output
   (`phpdbg -p`, opcache's `opt_debug_level`, the `vld` extension) or opcache's binary file cache,
   whose layout depends on the PHP version, build and architecture.
2. **The debug output changes between versions.** String escaping changed in 8.2, 8.3 and 8.4.
   Closure names and some calls (`FRAMELESS_ICALL`) changed in 8.4. Every 8.x release added
   opcodes. `phpdbg -p` uses its current format only from 8.1.
3. **The opcodes depend on the PHP install.** The same `mysqli_query($db, $q)` compiles to
   different opcodes depending on whether the mysqli extension is loaded, and declaration order
   changes them too.
4. **Class metadata is missing.** The dump has no interfaces, traits, properties or parameter
   types, and a parent class appears only when a class is declared at run time. Method dispatch
   needs the class hierarchy, so the source would have to be parsed anyway.
5. **One syntax error loses the whole file.** PHP's compiler stops at the first error. Code
   written for PHP 7 (`$s{0}`) fails under PHP 8 and loses every flow in the file. Tree-sitter
   recovers around errors, so a source front end can keep the rest of the file (this one still
   skips such a file; see the crate docs).
6. **Lines, no columns.** Opcodes carry a line number; `docs/frontends.md` asks for byte ranges.
7. **PHP at analysis time.** Users would need PHP 8.1 or later with phpdbg (often a separate
   distribution package), against "avoid external dependencies" in `docs/frontends.md`.

PHP applications also ship as source, so there is no `.pyc`-like artifact that only bytecode
could read. The constructs bytecode would desugar for us cost a few hundred lines in the
syntax-tree lowering.

So the front end parses source with tree-sitter-php, a Rust crate with its grammar compiled in.
Nothing but `ctadl` runs at analysis time.

## The dynamic oracle

PHP itself is still the best judge of what a PHP program does, so the tests use it, but only at
test time. `cargo xtask regression` runs each case in `nightly/tests/php` twice: through ctadl,
and for real under PHP with an oracle loaded (`xtask/php-oracle/prepend.php`,
`xtask/src/oracle/php.rs`):

- **Sources.** Every superglobal element a case names with a literal key (`$_GET['id']`) holds a
  marker string, `§T:_GET.id§`. String operations carry it along.
- **Sinks.** The command-running functions are disabled with `disable_functions` and redefined
  by the oracle as stubs, so a case never runs a command. A stub records a flow when one of its
  arguments contains a marker. `echo` and `print` are seen through an output buffer whose handler
  reads the writing line off the stack.
- **Coverage.** With Xdebug loaded, its code coverage records the lines the case executed.

The report gives a status, the flows into the sinks the cases' models name, and the executed
lines, in the shape the Python oracle writes too (`xtask/src/oracle/mod.rs`). A superglobal has
no line of its own, so a flow's source line is null, and flows are compared by sink line and
argument. ctadl declares a superglobal with no location either, so a flow it reports from one
has no source line, and is kept and compared on its sink line and argument too
(`xtask/src/oracle/mod.rs:196-223`).

A case passes only if:

1. its `expected_lines` are exactly the sink lines the oracle saw tainted data reach, so the case
   is neither stale nor incomplete for the path that ran;
2. the flows ctadl reports match the run's, by the comparator the Python cases use
   (`xtask/src/oracle/mod.rs`): every flow the run shows is reported, and every reported flow is
   one the run shows, or is listed under `over` in the case's optional `<stem>.oracle.json5`
   with the reason;
3. ctadl reports a flow at every `expected_lines` entry and none at its `unexpected_lines`;
4. when it expects a flow, some code flow has a `source` and a `sink` step
   (`xtask/src/regression.rs:1713-1720`);
5. some code-flow step says each message of its optional `expected_steps`, as
   [nightly/README.md](../nightly/README.md#asserting-a-steps-message) describes.

Cases that fail today for a construct the front end does not model are quarantined as XFAIL in
`PHP_KNOWN_FAILURES`, each with its reason.

The flake's test environment provides PHP with Xdebug. Without a `php` on `PATH` (or in
`CTADL_PHP`), the oracle is skipped and only steps 3 to 5 run.

### Why a dynamic oracle, and what Xdebug adds

A static oracle built on `phpdbg -p` dumps would compare the IR's data flow with the opcodes'.
It would catch a desugaring mistake but share every blind spot of static analysis, and it would
need the version-specific dump parsing above. Running the program checks the end-to-end answer
instead, and needs no knowledge of opcodes: the Zend VM executes them and the oracle watches the
sinks.

Xdebug adds two things the plain prepend file cannot see. Its code coverage gives the lines executed,
which tells a flow ctadl over-reports from one whose sink never ran. Its trace mode, with
`collect_assignments`, gives every assignment with its line and value, which would give each flow
its intermediate lines. The checks do not use it yet.
