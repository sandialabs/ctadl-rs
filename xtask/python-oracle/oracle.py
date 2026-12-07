"""The Python dynamic oracle: runs one regression case and records which source()
results reach which sink() arguments.

  CTADL_ORACLE_OUT=report.json python3.N -I oracle.py CASE.py [DRIVER...]

It writes the report `xtask/src/oracle/mod.rs` describes and reads.

`source()` returns a fresh Taint whose text form is a marker (§T<n>§) that
survives f-strings, formatting, concatenation and case changes. `sink(*args)`
searches each argument for a Taint or its marker text, through containers,
exception args and groups, and instance attributes. Only value-preserving flows
show: a computation that drops the marker (len, hash, int()) is invisible, so
the oracle under-approximates.

The module body runs first, then each DRIVER (a Python expression evaluated in
the module's namespace, awaited if it returns a coroutine), or `main()` when no
driver is given and the module defines one. A driver that calls `sys.exit` has
finished, not failed. A CASE in a package (a directory with `__init__.py`) runs
as `<package>.<module>`, so its relative imports resolve to its sibling files.
Imports that resolve nowhere get an empty module. The lines of the case that ran
are recorded with sys.settrace, so a static flow whose sink never ran can be told
from one the run did not show.
"""

import asyncio
import builtins
import importlib.abc
import importlib.machinery
import inspect
import json
import os
import sys
import types

CASE = None  # absolute path of the case file, to keep only its frames


class Taint:
    """A source() result. Its text form carries a marker that survives str ops."""

    def __init__(self, label):
        self.label = label
        self.marker = f"§T{label}§"

    def __str__(self):
        return self.marker

    __repr__ = __str__

    def __format__(self, spec):
        return format(self.marker, spec)

    # So `with source() as x` binds the marker itself, as the common
    # `__enter__` returns the manager.
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


source_lines = []  # by label
flows = []
executed = set()


def caller_line():
    return sys._getframe(2).f_lineno


def source(*_args, **_kw):
    t = Taint(len(source_lines))
    source_lines.append(caller_line())
    return t


def find_markers(value, path, out, seen, depth=0):
    if depth > 8 or id(value) in seen:
        return
    if isinstance(value, Taint):
        out.append((value.label, path))
        return
    if isinstance(value, (str, bytes)):
        text = value if isinstance(value, str) else value.decode("utf-8", "replace")
        for label in range(len(source_lines)):
            if f"§T{label}§" in text:
                out.append((label, path + "<str>"))
        return
    if isinstance(value, (int, float, complex, bool, type(None), type)):
        return
    seen = seen | {id(value)}
    if isinstance(value, dict):
        for k, v in value.items():
            find_markers(k, f"{path}<key>", out, seen, depth + 1)
            find_markers(v, f"{path}[{k!r}]", out, seen, depth + 1)
        return
    if isinstance(value, (list, tuple)):
        for i, v in enumerate(value):
            find_markers(v, f"{path}[{i}]", out, seen, depth + 1)
        return
    if isinstance(value, (set, frozenset)):
        for v in value:
            find_markers(v, f"{path}{{}}", out, seen, depth + 1)
        return
    if isinstance(value, BaseException):
        find_markers(value.args, f"{path}.args", out, seen, depth + 1)
        for attr in ("exceptions", "__cause__", "__context__"):
            sub = getattr(value, attr, None)
            if sub is not None:
                find_markers(sub, f"{path}.{attr}", out, seen, depth + 1)
    attrs = getattr(value, "__dict__", None)
    if isinstance(attrs, dict):
        for k, v in attrs.items():
            find_markers(v, f"{path}.{k}", out, seen, depth + 1)


def sink(*args, **_kw):
    line = caller_line()
    for i, a in enumerate(args):
        found = []
        find_markers(a, "", found, frozenset())
        for label, path in found:
            flows.append({
                "source": "source",
                "source_line": source_lines[label],
                "sink": "sink",
                "sink_line": line,
                "arg": i,
                "path": path,
            })


class StubFinder(importlib.abc.MetaPathFinder, importlib.abc.Loader):
    """Imports that resolve nowhere get an empty module, as the front end stubs them."""

    def find_spec(self, name, path, target=None):
        return importlib.machinery.ModuleSpec(name, self)

    def create_module(self, spec):
        return types.ModuleType(spec.name)

    def exec_module(self, module):
        pass


def tracer(frame, event, arg):
    if frame.f_code.co_filename != CASE:
        return None
    if event == "line":
        executed.add(frame.f_lineno)
    return tracer


def run(code, drivers):
    name = os.path.splitext(os.path.basename(CASE))[0]
    package_dir = os.path.dirname(CASE)
    if os.path.isfile(os.path.join(package_dir, "__init__.py")):
        package = os.path.basename(package_dir)
        sys.path.insert(0, os.path.dirname(package_dir))
        name = f"{package}.{name}"
    else:
        package = None
    module = types.ModuleType(name)
    module.__file__ = CASE
    module.__package__ = package
    exec(code, module.__dict__)
    if not drivers and "main" in module.__dict__:
        drivers = ["main()"]
    errors = []
    for driver in drivers:
        try:
            result = eval(compile(driver, "<driver>", "eval"), module.__dict__)
            if inspect.iscoroutine(result):
                asyncio.run(result)
        except SystemExit:  # the program stopped, as `sys.exit` asks
            pass
        except Exception as e:  # the other drivers still run
            errors.append(f"{driver}: {type(e).__name__}: {e}")
    return errors


def main():
    global CASE
    CASE = os.path.abspath(sys.argv[1])
    drivers = sys.argv[2:]
    with open(CASE) as f:
        text = f.read()
    report = {"status": "ok", "flows": [], "executed": []}
    try:
        code = compile(text, CASE, "exec")
    except SyntaxError as e:
        report["status"] = f"syntax-error: {e}"
    else:
        builtins.source = source
        builtins.sink = sink
        sys.meta_path.append(StubFinder())
        sys.settrace(tracer)
        try:
            errors = run(code, drivers)
        except BaseException as e:  # the module body raised
            errors = [f"{type(e).__name__}: {e}"]
        finally:
            sys.settrace(None)
        if errors:
            report["status"] = "error: " + "; ".join(errors)
        report["flows"] = flows
        report["executed"] = sorted(executed)
    with open(os.environ["CTADL_ORACLE_OUT"], "w") as f:
        json.dump(report, f)


if __name__ == "__main__":
    main()
