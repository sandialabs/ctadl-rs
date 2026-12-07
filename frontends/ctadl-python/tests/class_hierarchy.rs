//! A directory import recovers its classes, their bases and their methods, and emits them as a
//! `Dispatch::Lua` table, the same on Python 3.10 and 3.12. Before 3.11 a code object has no
//! qualname, so a method is found as a function nested in the class body, and its function is
//! named by the module and its simple name alone.
//!
//! Each version's interpreter is picked by `PYTHON`, which only a child process can set: the
//! test runs this binary again per version, and a version whose interpreter is not on `PATH`
//! is skipped.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use ctadl_ir::cir::call::Dispatch;

/// Set in a child: the version under test.
const VERSION_ENV: &str = "CTADL_TEST_CLASS_HIERARCHY_VERSION";

const BASE: &str = "\
import collections

class Base(object):
    def get(self):
        return 1
    def put(self, x):
        return x

class Mixin:
    def get(self):
        return 2

class Store(collections.OrderedDict):
    pass

class Error(Exception):
    pass
";

const MODELS: &str = "\
import abc
from . import base
from .base import Base, Mixin

class Child(Base):
    def put(self, x):
        return x
    class Meta(base.Base, metaclass=abc.ABCMeta):
        def inner(self):
            return 3

class Both(Mixin, Child):
    pass

def keep(cls):
    return cls

@keep
class Kept(Base):
    pass

class FromKept(Kept):
    pass

def factory():
    class Local(Child):
        def run(self):
            return [x for x in range(3)]
    return Local
";

/// The table's rows as text, sorted: `C extends P` and `C.m: f`.
fn rows(dispatch: &Dispatch) -> BTreeSet<String> {
    let Dispatch::Lua { methods, hierarchy } = dispatch else {
        panic!("expected a Lua-style table, got {dispatch:?}");
    };
    let mut out = BTreeSet::new();
    for (class, name, func) in methods {
        out.insert(format!("{class}.{name}: {func}"));
    }
    for (class, parents) in hierarchy {
        for parent in parents {
            out.insert(format!("{class} extends {parent}"));
        }
    }
    out
}

fn check(version: &str) {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("pkg");
    std::fs::create_dir(&pkg).unwrap();
    std::fs::write(pkg.join("__init__.py"), "").unwrap();
    std::fs::write(pkg.join("base.py"), BASE).unwrap();
    std::fs::write(pkg.join("models.py"), MODELS).unwrap();
    let info = ctadl_python::import_python(&pkg).unwrap().program_info;
    let got = rows(&info.vmt.dispatch);

    let common = [
        "base.Base extends builtins.object",
        "base.Store extends collections.OrderedDict",
        "base.Error extends builtins.Exception",
        "models.Child extends base.Base",
        "models.Both extends base.Mixin",
        "models.Both extends models.Child",
        "models.Kept extends base.Base",
        "models.FromKept extends models.Kept",
    ];
    // Before 3.11 a nested class or a method is named by its simple name alone, and a second
    // `get` in one module is `get#1`. Both's MRO is Both, Mixin, Child, Base: its `get` is
    // Mixin's and its `put` Child's.
    let named = if version == "310" {
        [
            "models.Meta extends base.Base",
            "models.Local extends models.Child",
            "base.Base.get: base.get",
            "base.Base.put: base.put",
            "base.Mixin.get: base.get#1",
            "models.Child.put: models.put",
            "models.Meta.inner: models.inner",
            "models.Local.run: models.run",
            "models.Both.get: base.get#1",
            "models.Both.put: models.put",
        ]
    } else {
        [
            "models.Child.Meta extends base.Base",
            "models.factory.<locals>.Local extends models.Child",
            "base.Base.get: base.Base.get",
            "base.Base.put: base.Base.put",
            "base.Mixin.get: base.Mixin.get",
            "models.Child.put: models.Child.put",
            "models.Child.Meta.inner: models.Child.Meta.inner",
            "models.factory.<locals>.Local.run: models.factory.<locals>.Local.run",
            "models.Both.get: base.Mixin.get",
            "models.Both.put: models.Child.put",
        ]
    };
    let want: BTreeSet<String> = common.iter().chain(&named).map(|s| s.to_string()).collect();
    assert_eq!(got, want, "Python {version}");
}

#[test]
fn classes_bases_and_methods_on_3_10_and_3_12() {
    if let Ok(version) = std::env::var(VERSION_ENV) {
        check(&version);
        return;
    }
    for version in ["310", "312"] {
        let python = format!("python{version}");
        let Ok(path) = which(&python) else {
            eprintln!("skipping Python {version}: no {python} on PATH");
            continue;
        };
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "classes_bases_and_methods_on_3_10_and_3_12"])
            .env(VERSION_ENV, version)
            .env("PYTHON", &path)
            .status()
            .unwrap();
        assert!(status.success(), "Python {version} failed");
    }
}

fn which(name: &str) -> Result<std::path::PathBuf, ()> {
    let path = std::env::var_os("PATH").ok_or(())?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| Path::new(p).is_file())
        .ok_or(())
}
