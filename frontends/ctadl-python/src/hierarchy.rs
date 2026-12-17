//! The program's classes, their bases and their methods, recovered while lowering and emitted
//! as a [`Dispatch::Lua`] table.
//!
//! A class is the body function `__build_class__` is called with, keyed by that function's IR
//! name. Its methods are the functions nested in its body, which works on every version (before
//! 3.11 a code object has no qualname to read the class off). Its bases are the values the
//! `__build_class__` call is given, each recorded as an [`Origin`]: where the value came from,
//! as the bytecode says. A module may name a class of a module not yet lowered, so an origin is
//! resolved only once every module is, by [`Hierarchy::dispatch`]. A base resolves to a program
//! class, a library class (named by the dotted path it was imported by) or a builtin
//! (`builtins.object`).
//!
//! The same origins say where a method call goes ([`Hierarchy::dispatcher`]): its receiver
//! resolves to a program module, a program class or an instance of one, a library value, or
//! nothing known.
//!
//! Not sound by design: a name a module binds to different values is unresolved, and so is a
//! base computed by anything but an import, an attribute read or a call.

use std::collections::{BTreeMap, BTreeSet};

use ctadl_ir::Symbol;
use ctadl_ir::cir::call::Dispatch;
use smallvec::SmallVec;

use crate::InternalModules;

/// Where a value came from, as the bytecode says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Origin {
    #[default]
    Unknown,
    /// A name read in `module`. In a class body (`class` its key) the body's own bindings come
    /// first, as `LOAD_NAME` reads them.
    Name {
        module: String,
        class: Option<String>,
        name: String,
    },
    Attr(Box<Origin>, String),
    /// What calling a value of this origin returns.
    Call(Box<Origin>),
    /// The module an `IMPORT_NAME` loads, by absolute dotted name.
    Module(String),
    /// `from module import name`.
    FromImport(String, String),
    /// The class `__build_class__` made, by key.
    Class(String),
    /// A method's `self`: an instance of this class (by key) or of a subclass.
    SelfOf(String),
    /// A literal: a constant, a tuple, list, set or dict display, or a joined string.
    Literal,
}

impl Origin {
    pub(crate) fn attr(&self, name: &str) -> Origin {
        match self {
            Origin::Unknown => Origin::Unknown,
            other => Origin::Attr(Box::new(other.clone()), name.to_string()),
        }
    }

    pub(crate) fn call(&self) -> Origin {
        match self {
            Origin::Unknown => Origin::Unknown,
            other => Origin::Call(Box::new(other.clone())),
        }
    }
}

/// What an [`Origin`] resolves to once every module is known.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    ProgramModule(String),
    Class(String),
    /// An instance of a program class. `exact` when a constructor call made it, so no
    /// subclass can be its class; a method's `self` is not exact.
    Instance {
        class: String,
        exact: bool,
    },
    /// A program function, by name, or each def of a name a module defines more than once
    /// (as in `if`/`else`).
    Functions(Vec<String>),
    /// A library or builtin value, by the dotted path it was reached by
    /// (`flask_caching.Cache`, `flask_sqlalchemy.SQLAlchemy().Model`, `builtins.object`).
    External(String),
    Unknown,
}

/// A class's base, resolved.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Base {
    Program(String),
    /// A library or builtin class, by its dotted path.
    External(String),
}

impl Base {
    fn name(&self) -> &str {
        match self {
            Base::Program(c) | Base::External(c) => c,
        }
    }
}

/// Bases are resolved through this many origins at most, which also stops a cycle.
const MAX_DEPTH: usize = 16;

/// The program-wide tables, filled while lowering.
#[derive(Default)]
pub(crate) struct Hierarchy {
    /// Modules that run `from m import *`, whose unbound names may come from it.
    star_modules: BTreeSet<String>,
    /// `(module, name)` -> what module scope binds the name to, joined over its stores.
    globals: BTreeMap<(String, String), Origin>,
    /// `(class key, name)` -> what the class body binds the name to, joined over its stores.
    class_attrs: BTreeMap<(String, String), Origin>,
    /// Class key -> its module and its bases, in order.
    classes: BTreeMap<String, (String, Vec<Origin>)>,
    /// Function -> the functions its body defines: simple name and function name.
    nested: BTreeMap<String, Vec<(String, String)>>,
    /// Function -> the function whose body defines it.
    parent: BTreeMap<String, String>,
    /// Module -> the function of its body.
    module_code: BTreeMap<String, String>,
}

/// The same name bound to two different values is unresolved.
fn join(old: Option<&Origin>, new: Origin) -> Origin {
    match old {
        Some(old) if *old != new => Origin::Unknown,
        _ => new,
    }
}

impl Hierarchy {
    pub(crate) fn star_import(&mut self, module: &str) {
        self.star_modules.insert(module.to_string());
    }

    /// Record a store of `name` in module scope, or in the body of the class `class`.
    pub(crate) fn bind(&mut self, module: &str, class: Option<&str>, name: &str, origin: Origin) {
        // `import a.b` binds `a`, the top package, to what IMPORT_NAME loaded.
        let origin = match origin {
            Origin::Module(m) if m.starts_with(&format!("{name}.")) => {
                Origin::Module(name.to_string())
            }
            origin => origin,
        };
        let (map, key) = match class {
            Some(class) => (&mut self.class_attrs, (class.to_string(), name.to_string())),
            None => (&mut self.globals, (module.to_string(), name.to_string())),
        };
        let joined = join(map.get(&key), origin);
        map.insert(key, joined);
    }

    pub(crate) fn define_class(&mut self, key: &str, module: &str, bases: Vec<Origin>) {
        self.classes
            .insert(key.to_string(), (module.to_string(), bases));
    }

    pub(crate) fn is_class(&self, key: &str) -> bool {
        self.classes.contains_key(key)
    }

    pub(crate) fn nest(&mut self, parent: &str, simple: &str, func: &str) {
        self.nested
            .entry(parent.to_string())
            .or_default()
            .push((simple.to_string(), func.to_string()));
        self.parent.insert(func.to_string(), parent.to_string());
    }

    /// The class whose body defines `func`, once the enclosing scope has made that class.
    pub(crate) fn method_class(&self, func: &str) -> Option<&str> {
        self.parent
            .get(func)
            .map(String::as_str)
            .filter(|class| self.is_class(class))
    }

    /// Record `func` as the code object of `module`'s body.
    pub(crate) fn module_code(&mut self, module: &str, func: &str) {
        self.module_code
            .insert(module.to_string(), func.to_string());
    }

    /// The functions `module` defines at module scope under `name`, other than class bodies.
    /// Their function names need not be `module.name`: before 3.11 a method is named without
    /// its class, so it may take that name first.
    fn module_functions(&self, module: &str, name: &str) -> Option<Vec<String>> {
        let code = self.module_code.get(module)?;
        let defs: Vec<String> = self
            .nested
            .get(code)?
            .iter()
            .filter(|(simple, func)| simple == name && !self.is_class(func))
            .map(|(_, func)| func.clone())
            .collect();
        (!defs.is_empty()).then_some(defs)
    }

    fn resolve(&self, modules: &InternalModules, origin: &Origin, depth: usize) -> Value {
        if depth > MAX_DEPTH {
            return Value::Unknown;
        }
        match origin {
            Origin::Unknown => Value::Unknown,
            Origin::Name {
                module,
                class,
                name,
            } => {
                if let Some(class) = class
                    && let Some(o) = self.class_attrs.get(&(class.clone(), name.clone()))
                {
                    return self.resolve(modules, o, depth + 1);
                }
                if let Some(funcs) = self.module_functions(module, name) {
                    return Value::Functions(funcs);
                }
                match self.globals.get(&(module.clone(), name.clone())) {
                    Some(o) => self.resolve(modules, o, depth + 1),
                    // A name its module never binds is a builtin, unless a `*` import
                    // may have bound it.
                    None if !self.star_modules.contains(module) => {
                        Value::External(format!("builtins.{name}"))
                    }
                    None => Value::Unknown,
                }
            }
            Origin::Attr(base, name) => match self.resolve(modules, base, depth + 1) {
                Value::ProgramModule(pm) => {
                    let sub = if pm.is_empty() {
                        name.clone()
                    } else {
                        format!("{pm}.{name}")
                    };
                    if modules.contains(&sub) {
                        return Value::ProgramModule(sub);
                    }
                    if let Some(funcs) = self.module_functions(&pm, name) {
                        return Value::Functions(funcs);
                    }
                    match self.globals.get(&(pm, name.clone())) {
                        Some(o) => self.resolve(modules, o, depth + 1),
                        None => Value::Unknown,
                    }
                }
                // A nested class, `Outer.Inner`.
                Value::Class(c) => match self.class_attrs.get(&(c, name.clone())) {
                    Some(o) => self.resolve(modules, o, depth + 1),
                    None => Value::Unknown,
                },
                Value::External(path) => Value::External(format!("{path}.{name}")),
                Value::Instance { .. } | Value::Functions(_) | Value::Unknown => Value::Unknown,
            },
            Origin::Call(callee) => match self.resolve(modules, callee, depth + 1) {
                Value::External(path) => Value::External(format!("{path}()")),
                Value::Class(class) => Value::Instance { class, exact: true },
                _ => Value::Unknown,
            },
            Origin::Module(m) => match modules.get(m) {
                Some(pm) => Value::ProgramModule(pm.to_string()),
                None => Value::External(m.clone()),
            },
            Origin::FromImport(m, x) => {
                if let Some(pm) = modules.get(&format!("{m}.{x}")) {
                    return Value::ProgramModule(pm.to_string());
                }
                match modules.get(m) {
                    Some(pm) => match self.module_functions(pm, x) {
                        Some(funcs) => Value::Functions(funcs),
                        None => match self.globals.get(&(pm.to_string(), x.clone())) {
                            Some(o) => self.resolve(modules, o, depth + 1),
                            None => Value::Unknown,
                        },
                    },
                    None => Value::External(format!("{m}.{x}")),
                }
            }
            Origin::Class(c) => Value::Class(c.clone()),
            Origin::SelfOf(c) => Value::Instance {
                class: c.clone(),
                exact: false,
            },
            Origin::Literal => Value::External("builtins.literal".to_string()),
        }
    }

    /// Each class's bases that resolve, in order; a base that resolves to its own class is
    /// dropped.
    fn bases(&self, modules: &InternalModules) -> BTreeMap<&str, Vec<Base>> {
        self.classes
            .iter()
            .map(|(class, (_, bases))| {
                let resolved = bases
                    .iter()
                    .filter_map(|b| match self.resolve(modules, b, 0) {
                        Value::Class(c) if c == *class => None,
                        Value::Class(c) => Some(Base::Program(c)),
                        Value::External(path) => Some(Base::External(path)),
                        Value::ProgramModule(_)
                        | Value::Instance { .. }
                        | Value::Functions(_)
                        | Value::Unknown => None,
                    })
                    .collect();
                (class.as_str(), resolved)
            })
            .collect()
    }

    /// Each class's methods: the functions nested in its body, other than classes, lambdas
    /// and comprehensions. Simple name -> functions, as a property's getter and setter share
    /// one.
    fn methods(&self) -> BTreeMap<&str, BTreeMap<&str, Vec<&str>>> {
        self.classes
            .keys()
            .map(|class| {
                let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                for (simple, func) in self.nested.get(class).into_iter().flatten() {
                    if !simple.starts_with('<') && !self.classes.contains_key(func) {
                        by_name.entry(simple).or_default().push(func);
                    }
                }
                (class.as_str(), by_name)
            })
            .collect()
    }

    /// The class table: each class's own methods and its bases, left to right. A class with
    /// more than one base also gets a row for each method it inherits from a program class,
    /// the one its MRO finds first, since a lookup by the hierarchy alone would find every
    /// base's.
    pub(crate) fn dispatch(&self, modules: &InternalModules) -> Dispatch {
        let bases = self.bases(modules);
        let methods = self.methods();
        let mut mros = BTreeMap::new();
        let mut rows: Vec<(Symbol, Symbol, Symbol)> = Vec::new();
        for (class, own) in &methods {
            for (simple, funcs) in own {
                for func in funcs {
                    rows.push(((*class).into(), (*simple).into(), (*func).into()));
                }
            }
            if bases.get(class).is_none_or(|b| b.len() < 2) {
                continue;
            }
            let mro = mro(
                &Base::Program(class.to_string()),
                &bases,
                &mut mros,
                &mut Vec::new(),
            );
            let mut found: BTreeSet<&str> = own.keys().copied().collect();
            for ancestor in &mro[1..] {
                let Base::Program(ancestor) = ancestor else {
                    continue;
                };
                for (simple, funcs) in methods.get(ancestor.as_str()).into_iter().flatten() {
                    if found.insert(simple) {
                        for func in funcs {
                            rows.push(((*class).into(), (*simple).into(), (*func).into()));
                        }
                    }
                }
            }
        }
        let hierarchy = bases
            .iter()
            .filter(|(_, b)| !b.is_empty())
            .map(|(class, b)| {
                let parents: SmallVec<[Symbol; 2]> = b.iter().map(|b| b.name().into()).collect();
                ((*class).into(), parents)
            })
            .collect();
        self.census(&bases);
        Dispatch::Lua {
            methods: rows,
            hierarchy,
        }
    }

    fn census(&self, bases: &BTreeMap<&str, Vec<Base>>) {
        let (mut program, mut library, mut builtin) = (0, 0, 0);
        for b in bases.values().flatten() {
            match b {
                Base::Program(_) => program += 1,
                Base::External(path) if path.starts_with("builtins.") => builtin += 1,
                Base::External(_) => library += 1,
            }
        }
        let written: usize = self.classes.values().map(|(_, b)| b.len()).sum();
        log::debug!(
            "python: {} classes; bases: {program} program, {library} library, {builtin} builtin, {} unresolved",
            self.classes.len(),
            written - program - library - builtin,
        );
    }
}

/// Where a method call goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Targets {
    /// These program functions.
    Functions(Vec<String>),
    /// A program module's functions, which bind no self even when the call passes one (a
    /// method call on a module a local or an attribute holds).
    ModuleFunction(Vec<String>),
    /// Only the library stub the method's name alone names.
    Stub,
    /// Every program function of the method's name, for a receiver nothing is known of.
    ByName,
}

/// Picks a method call's targets from its receiver's origin, once every module is lowered.
pub(crate) struct Dispatcher<'a> {
    hierarchy: &'a Hierarchy,
    modules: &'a InternalModules,
    methods: BTreeMap<&'a str, BTreeMap<&'a str, Vec<&'a str>>>,
    /// Each class's method resolution order, itself first.
    mros: BTreeMap<&'a str, Vec<Base>>,
    /// Each class's proper subclasses.
    subclasses: BTreeMap<&'a str, Vec<&'a str>>,
}

impl Hierarchy {
    pub(crate) fn dispatcher<'a>(&'a self, modules: &'a InternalModules) -> Dispatcher<'a> {
        let bases = self.bases(modules);
        let mut memo = BTreeMap::new();
        let mros: BTreeMap<&str, Vec<Base>> = self
            .classes
            .keys()
            .map(|class| {
                let order = mro(
                    &Base::Program(class.clone()),
                    &bases,
                    &mut memo,
                    &mut Vec::new(),
                );
                (class.as_str(), order)
            })
            .collect();
        let mut subclasses: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (class, order) in &mros {
            for ancestor in &order[1..] {
                if let Base::Program(a) = ancestor
                    && let Some((a, _)) = self.classes.get_key_value(a)
                {
                    subclasses.entry(a.as_str()).or_default().push(class);
                }
            }
        }
        Dispatcher {
            hierarchy: self,
            modules,
            methods: self.methods(),
            mros,
            subclasses,
        }
    }
}

impl Dispatcher<'_> {
    /// The targets of `receiver.method(...)`. A method a program class finds along its MRO is
    /// called directly, and on a `self` so is every subclass's override. A library value, or a
    /// program class or instance that misses the method, calls the library stub. A program
    /// module calls its own function.
    pub(crate) fn targets(&self, receiver: &Origin, method: &str) -> Targets {
        match self.resolve(receiver) {
            Value::ProgramModule(_) => match self.resolve(&receiver.attr(method)) {
                Value::Functions(funcs) => Targets::ModuleFunction(funcs),
                Value::External(_) => Targets::Stub,
                _ => Targets::ByName,
            },
            Value::Class(class) => match self.lookup(&class, method) {
                Some(funcs) => Targets::Functions(funcs),
                None => Targets::Stub,
            },
            Value::Instance { class, exact } => {
                let mut funcs = self.lookup(&class, method).unwrap_or_default();
                if !exact {
                    let subclasses = self.subclasses.get(class.as_str()).into_iter().flatten();
                    for sub in subclasses {
                        let own = self.methods.get(sub).and_then(|m| m.get(method));
                        for func in own.into_iter().flatten() {
                            if !funcs.iter().any(|f| f == func) {
                                funcs.push(func.to_string());
                            }
                        }
                    }
                }
                if funcs.is_empty() {
                    Targets::Stub
                } else {
                    Targets::Functions(funcs)
                }
            }
            Value::External(_) => Targets::Stub,
            Value::Functions(_) | Value::Unknown => Targets::ByName,
        }
    }

    /// The targets of a plain call `f(...)`, by what `f`'s origin resolves to: the program
    /// functions it names, or the library stub of a builtin or a library import. A class, an
    /// instance or a name bound to different values keeps the by-name resolution.
    pub(crate) fn binding(&self, callee: &Origin) -> Targets {
        match self.resolve(callee) {
            Value::Functions(funcs) => Targets::Functions(funcs),
            Value::External(_) => Targets::Stub,
            _ => Targets::ByName,
        }
    }

    /// What `origin` resolves to. An attribute of a program class that no class in its MRO
    /// binds, such as `User.query` on a subclass of `db.Model`, comes from a library base, if
    /// it has one.
    fn resolve(&self, origin: &Origin) -> Value {
        let value = self.hierarchy.resolve(self.modules, origin, 0);
        if value == Value::Unknown
            && let Origin::Attr(base, name) = origin
            && let Value::Class(class) = self.hierarchy.resolve(self.modules, base, 0)
            && self.leaves_program(&class)
            && !self.binds(&class, name)
        {
            return Value::External(format!("{class}.{name}"));
        }
        value
    }

    /// The functions defining `method` in the first class of `class`'s MRO that defines it.
    fn lookup(&self, class: &str, method: &str) -> Option<Vec<String>> {
        self.mros
            .get(class)?
            .iter()
            .find_map(|ancestor| match ancestor {
                Base::Program(a) => self
                    .methods
                    .get(a.as_str())?
                    .get(method)
                    .map(|funcs| funcs.iter().map(|f| f.to_string()).collect()),
                Base::External(_) => None,
            })
    }

    /// Whether some class of `class`'s MRO binds `name` in its body.
    fn binds(&self, class: &str, name: &str) -> bool {
        self.mros.get(class).into_iter().flatten().any(|a| {
            matches!(a, Base::Program(a)
                if self.hierarchy.class_attrs.contains_key(&(a.clone(), name.to_string())))
        })
    }

    /// Whether `class`'s MRO has a library or builtin class other than `object`.
    fn leaves_program(&self, class: &str) -> bool {
        self.mros
            .get(class)
            .into_iter()
            .flatten()
            .any(|a| matches!(a, Base::External(path) if path != "builtins.object"))
    }
}

/// `class`'s method resolution order: C3 linearization, as Python computes it, over the
/// program classes and the library classes they name (a library class's own bases are
/// unknown). Where C3 fails (Python would refuse the class) or the bases are cyclic, the
/// order is depth-first, left to right.
fn mro(
    class: &Base,
    bases: &BTreeMap<&str, Vec<Base>>,
    memo: &mut BTreeMap<Base, Vec<Base>>,
    visiting: &mut Vec<Base>,
) -> Vec<Base> {
    if let Some(done) = memo.get(class) {
        return done.clone();
    }
    let parents = match class {
        Base::Program(c) => bases.get(c.as_str()).cloned().unwrap_or_default(),
        Base::External(_) => Vec::new(),
    };
    if parents.is_empty() || visiting.contains(class) {
        return vec![class.clone()];
    }
    visiting.push(class.clone());
    let mut seqs: Vec<Vec<Base>> = parents
        .iter()
        .map(|p| mro(p, bases, memo, visiting))
        .collect();
    visiting.pop();
    let dfs: Vec<Base> = seqs.iter().flatten().cloned().collect();
    seqs.push(parents);
    let order = match c3_merge(seqs) {
        Some(rest) => rest,
        None => {
            let mut seen = BTreeSet::new();
            dfs.into_iter().filter(|b| seen.insert(b.clone())).collect()
        }
    };
    let out: Vec<Base> = std::iter::once(class.clone())
        .chain(order.into_iter().filter(|b| b != class))
        .collect();
    memo.insert(class.clone(), out.clone());
    out
}

/// C3's merge: repeatedly take the first head that is in no other sequence's tail.
fn c3_merge(mut seqs: Vec<Vec<Base>>) -> Option<Vec<Base>> {
    let mut out = Vec::new();
    loop {
        seqs.retain(|s| !s.is_empty());
        if seqs.is_empty() {
            return Some(out);
        }
        let head = seqs
            .iter()
            .map(|s| &s[0])
            .find(|h| !seqs.iter().any(|s| s[1..].contains(h)))?
            .clone();
        for s in &mut seqs {
            if s[0] == head {
                s.remove(0);
            }
        }
        out.push(head);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(c: &str) -> Base {
        Base::Program(c.to_string())
    }

    #[test]
    fn mro_is_c3_and_falls_back_to_depth_first() {
        // The diamond: D(B, C), B(A), C(A). Depth-first would put A before C.
        let bases: BTreeMap<&str, Vec<Base>> = [
            ("D", vec![p("B"), p("C")]),
            ("B", vec![p("A")]),
            ("C", vec![p("A")]),
        ]
        .into_iter()
        .collect();
        let got = mro(&p("D"), &bases, &mut BTreeMap::new(), &mut Vec::new());
        assert_eq!(got, vec![p("D"), p("B"), p("C"), p("A")]);

        // X(A, B), Y(B, A), Z(X, Y) has no C3 order; a cycle has none either.
        let bases: BTreeMap<&str, Vec<Base>> = [
            ("X", vec![p("A"), p("B")]),
            ("Y", vec![p("B"), p("A")]),
            ("Z", vec![p("X"), p("Y")]),
            ("P", vec![p("Q")]),
            ("Q", vec![p("P")]),
        ]
        .into_iter()
        .collect();
        let got = mro(&p("Z"), &bases, &mut BTreeMap::new(), &mut Vec::new());
        assert_eq!(got, vec![p("Z"), p("X"), p("A"), p("B"), p("Y")]);
        let got = mro(&p("P"), &bases, &mut BTreeMap::new(), &mut Vec::new());
        assert_eq!(got, vec![p("P"), p("Q")]);
    }
}
