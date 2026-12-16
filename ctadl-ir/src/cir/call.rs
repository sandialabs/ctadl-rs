use std::borrow::Cow;
use std::ops::Deref;
use std::{fmt, fmt::Display};

use hashbrown::hash_map::HashMap;
use hashbrown::hash_set::HashSet;
use internment::ArcIntern;
use smallvec::{SmallVec, smallvec};
use thin_vec::ThinVec;

use super::{Locals, Symbol, Variable, VariableRef};

/// Whether `cls.name` invokes a method handle: `MethodHandle.invoke` or `invokeExact`, with
/// `cls` in descriptor form (`Ljava/lang/invoke/MethodHandle;`). `invokeWithArguments` takes
/// its arguments in an array and is not one; nor are `VarHandle`'s signature-polymorphic
/// methods, which reach no method.
pub fn is_method_handle_invoke(cls: &str, name: &str) -> bool {
    cls == "Ljava/lang/invoke/MethodHandle;" && matches!(name, "invoke" | "invokeExact")
}

/// Which Java dispatch instruction a [`CallStyle::JavaCall`] came from.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum JavaDispatch {
    /// Dex `invoke-virtual`, JVM `invokevirtual`: dispatch down a class hierarchy.
    Virtual,
    /// Dex `invoke-interface`, JVM `invokeinterface`: dispatch through an interface, which
    /// admits every unrelated class that implements it.
    Interface,
    /// Dex `invoke-super`, JVM `invokespecial` with a receiver: the target is fixed at the
    /// named class rather than found from the receiver.
    ///
    /// The two frontends do not draw this line in the same place, and a cross-frontend
    /// comparison has to know it. On dex, `invoke-direct` -- constructors and private methods
    /// -- lowers to a [`CallStyle::DirectCall`] and never reaches here, so `Super` is
    /// `invoke-super` alone. On the JVM the same three cases are one `invokespecial`, and the
    /// frontend lowers all of them to a `JavaCall`, so `Super` there also covers constructors
    /// and private calls. Both are true to what the instruction means; they count different
    /// instructions.
    Super,
    /// The frontend had no dispatch instruction to read: a JVM `invokedynamic` with a
    /// receiver, or a call built by hand (a test, a model). Not a fourth kind of dispatch --
    /// a gap in what was recorded, and reported as one rather than folded into `Virtual`.
    #[default]
    Unknown,
}

impl JavaDispatch {
    /// `"virtual"`, `"interface"`, `"super"`, `"unknown"`. The JSON spelling too.
    pub fn as_str(self) -> &'static str {
        match self {
            JavaDispatch::Virtual => "virtual",
            JavaDispatch::Interface => "interface",
            JavaDispatch::Super => "super",
            JavaDispatch::Unknown => "unknown",
        }
    }

    /// Every kind, in report order. The array rather than a derive, so a new variant has to
    /// be added here on purpose and every consumer iterating kinds picks it up at once.
    pub const ALL: [JavaDispatch; 4] = [
        JavaDispatch::Virtual,
        JavaDispatch::Interface,
        JavaDispatch::Super,
        JavaDispatch::Unknown,
    ];

    /// Dense index into a per-kind array, matching [`Self::ALL`].
    pub fn index(self) -> usize {
        match self {
            JavaDispatch::Virtual => 0,
            JavaDispatch::Interface => 1,
            JavaDispatch::Super => 2,
            JavaDispatch::Unknown => 3,
        }
    }
}

impl Display for JavaDispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CallStyle {
    Unknown,
    DirectCall {
        call_edges: CallEdges,
    },
    /// An indirect call through `callee`, resolved by the function references it holds (S11): a
    /// C function pointer, a CIL delegate, a Java method handle.
    FuncPtrCall {
        callee: super::AccessPath,
        signature: Option<Symbol>,
    },
    /// Java virtual call. At analysis time, this consults metadata in the
    /// [`Dispatch::Java`] enum.
    JavaCall {
        receiver: VariableRef,
        /// The method the instruction names; see [`JavaMethodRef`].
        method: ArcIntern<JavaMethodRef>,
    },
    /// Lua `recv:m(...)` (or `recv.m(recv, ...)`); resolved via the metatable
    /// (`__index`) chain. Unlike [`CallStyle::JavaCall`] there is **no static
    /// `cls`** on the call: a Lua receiver has no declared type, so its class(es)
    /// come from allocation-site object facts on `receiver` at analysis time (see
    /// [`Dispatch::Lua`]). Codegen emits by method *name* and lets the
    /// object facts + CHA supply the class.
    LuaCall {
        receiver: VariableRef,
        method: Symbol,
    },
    /// .NET `callvirt`, resolved through [`Dispatch::Cil`]. Shaped like
    /// [`CallStyle::JavaCall`]: `cls` is the erased declaring type the instruction names (or the
    /// `constrained.` type), and `simple_name` + `descriptor` are the key CHA joins on. The
    /// receiver is not in the call's `args`. There is no dispatch kind: `callvirt` names an
    /// interface method and a class method alike, and the table says which `cls` is.
    CilCall {
        receiver: VariableRef,
        /// The method the instruction names; see [`CilMethodRef`].
        method: ArcIntern<CilMethodRef>,
    },
}

/// The method a [`CallStyle::JavaCall`] names.
///
/// A call holds it interned rather than inline: it is most of a call's size (see the size bound
/// on [`Statement`](super::Statement)), and many call sites name the same method. It serializes
/// as its fields, so an encoded call is the same as if they were the call's own.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct JavaMethodRef {
    pub cls: Symbol,
    pub simple_name: Symbol,
    pub descriptor: Symbol,
    /// Which of `invoke-virtual` / `-interface` / `-super` this was; see [`JavaDispatch`].
    pub dispatch: JavaDispatch,
    /// For `dispatch: Super`, the class the runtime begins method lookup at. `None` for
    /// every other dispatch kind and for a `Super` site whose frontend could not
    /// determine it.
    ///
    /// Kept beside `cls` rather than overwriting it: `cls` is what a model matches and
    /// what `ctadl report` counts. The two differ because the instruction names the class
    /// of the *method reference*, which for a Dalvik `invoke-super` may be the current
    /// class rather than the superclass the runtime starts at.
    pub super_start: Option<Symbol>,
}

/// The method a [`CallStyle::CilCall`] names, held interned as [`JavaMethodRef`] is.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CilMethodRef {
    pub cls: Symbol,
    pub simple_name: Symbol,
    pub descriptor: Symbol,
}

impl JavaMethodRef {
    /// The name of the function this method is, as the Dex and JVM front ends name it and a
    /// model matches it: `cls->simple_name descriptor`, as in `Ljava/lang/System;->exit(I)V`.
    pub fn function_name(&self) -> String {
        format!("{}->{}{}", self.cls, self.simple_name, self.descriptor)
    }
}

impl CilMethodRef {
    /// The name of the function this method is, as the CIL front end names it and a model
    /// matches it: `cls::simple_name descriptor`.
    pub fn function_name(&self) -> String {
        format!("{}::{}{}", self.cls, self.simple_name, self.descriptor)
    }
}

impl CallStyle {
    /// The names a call gives its callee, one per call edge, which a model's
    /// `callsite(F, S, callee_string = G)` joins on. A direct call names each function CHA
    /// found; a Java or CIL call, the [`function_name`](JavaMethodRef::function_name) of the
    /// method it names; a Lua call, the method name; a call through a function pointer, the
    /// variable it calls through, by its source name from `locals`. An unknown call names none.
    ///
    /// Only a direct call's or a Java or CIL call's names are functions: the others are names
    /// the program text uses, which no function need have.
    pub fn callee_names<'a>(&'a self, locals: &'a Locals) -> SmallVec<[Cow<'a, str>; 1]> {
        match self {
            CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(edges),
            } => edges.iter().map(|e| Cow::Borrowed(e.as_str())).collect(),
            CallStyle::JavaCall { method, .. } => smallvec![Cow::Owned(method.function_name())],
            CallStyle::CilCall { method, .. } => smallvec![Cow::Owned(method.function_name())],
            CallStyle::LuaCall { method, .. } => smallvec![Cow::Borrowed(method.as_ref())],
            CallStyle::FuncPtrCall { callee, .. } => smallvec![match &callee.base.variable {
                Variable::Local(idx) => match locals.get(*idx) {
                    Some(d) => Cow::Borrowed(d.name.as_str()),
                    None => Cow::Owned(callee.base.to_string()),
                },
                other => Cow::Owned(other.to_string()),
            }],
            CallStyle::Unknown => SmallVec::new(),
        }
    }

    pub fn receiver(&self) -> Option<&VariableRef> {
        match self {
            CallStyle::JavaCall { receiver, .. } => Some(receiver),
            CallStyle::LuaCall { receiver, .. } => Some(receiver),
            CallStyle::CilCall { receiver, .. } => Some(receiver),
            CallStyle::FuncPtrCall { callee, .. } => Some(&callee.base),
            _ => None,
        }
    }

    pub fn receiver_mut(&mut self) -> Option<&mut VariableRef> {
        match self {
            CallStyle::JavaCall { receiver, .. } => Some(receiver),
            CallStyle::LuaCall { receiver, .. } => Some(receiver),
            CallStyle::CilCall { receiver, .. } => Some(receiver),
            CallStyle::FuncPtrCall { callee, .. } => Some(&mut callee.base),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CallEdges {
    /// List of call edges for this call. Can be empty.
    Explicit(ThinVec<String>),
}

impl CallEdges {
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            CallEdges::Explicit(e) => e.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Display for CallStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use CallStyle::*;
        match self {
            Unknown => write!(f, "<unknown-call>"),
            DirectCall { call_edges } => {
                write!(f, "direct-call {call_edges}")
            }
            JavaCall { receiver, method } => {
                let JavaMethodRef {
                    cls,
                    simple_name,
                    descriptor,
                    dispatch,
                    super_start,
                } = &**method;
                write!(
                    f,
                    "java-call {dispatch} {receiver}.<{cls}.{simple_name}{descriptor}>"
                )?;
                match super_start {
                    Some(start) => write!(f, " from {start}"),
                    None => Ok(()),
                }
            }
            LuaCall { receiver, method } => write!(f, "lua-call {receiver}:{method}"),
            CilCall { receiver, method } => {
                let CilMethodRef {
                    cls,
                    simple_name,
                    descriptor,
                } = &**method;
                write!(f, "cil-call {receiver}.<{cls}::{simple_name}{descriptor}>")
            }
            FuncPtrCall { callee, signature } => match signature {
                Some(signature) => write!(f, "funcptr-call {callee} <{signature}>"),
                None => write!(f, "funcptr-call {callee}"),
            },
        }
    }
}

impl Display for CallEdges {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let CallEdges::Explicit(edges) = self;
        if edges.len() > 1 {
            write!(f, "{} and {} others", edges[0], edges.len() - 1)
        } else if edges.len() == 1 {
            write!(f, "{}", edges[0])
        } else {
            write!(f, "{} edges", edges.len())
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CallObject {
    FunctionPtr(super::Symbol),
    JavaObject(JavaClass),
    /// A Lua table tagged with the class table it was given a metatable from
    /// (`setmetatable({}, Account)` ⟹ `lua$class$Account`). Resolved against
    /// [`Dispatch::Lua`] at a [`CallStyle::LuaCall`] site.
    LuaClass(super::Symbol),
    /// A .NET object of the named class (`[Asm]Ns.Type`, the open generic definition), from
    /// `newobj`, `newarr` or `box`. Resolved against [`Dispatch::Cil`] at a
    /// [`CallStyle::CilCall`] site.
    CilObject(CilClass),
}

impl Display for CallObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallObject::FunctionPtr(name) => write!(f, "ptr<{name}>"),
            CallObject::JavaObject(cls) => write!(f, "java<{cls}>"),
            CallObject::LuaClass(cls) => write!(f, "lua<{cls}>"),
            CallObject::CilObject(cls) => write!(f, "cil<{cls}>"),
        }
    }
}

/// What an import says about its functions beyond their IR: the names each is known by, and
/// what call resolution needs.
///
/// The IR namespace is the only identity: every function has one fully-qualified IR name.
/// [`Self::names`] says, per IR name, what other names and facts apply to it, and every
/// frontend decides each function's simple name. Nothing here creates an identity.
#[derive(Clone, Debug, Eq, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct VirtualMethodTable {
    /// One entry per IR function name a definition or call site uses, and at most one per name.
    pub names: Vec<FunctionNames>,
    pub dispatch: Dispatch,
}

/// What the table says about one IR function name.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FunctionNames {
    /// The IR name: the key, and the only identity.
    pub fq: Symbol,
    /// The name the source gives the function, without its class, module or namespace.
    pub simple: Symbol,
    /// Other names the function is known by, none of them `fq` or `simple`.
    pub other: SmallVec<[Symbol; 1]>,
    /// The class declaring it, where the language has classes.
    pub parent: Option<Symbol>,
    /// Its type signature, where the frontend has one.
    pub signature: Option<Symbol>,
}

impl FunctionNames {
    /// `fq`, known by `simple` and nothing else.
    pub fn new(fq: impl Into<Symbol>, simple: impl Into<Symbol>) -> Self {
        FunctionNames {
            fq: fq.into(),
            simple: simple.into(),
            other: SmallVec::new(),
            parent: None,
            signature: None,
        }
    }

    pub fn with_parent(mut self, parent: impl Into<Symbol>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    pub fn with_signature(mut self, signature: impl Into<Symbol>) -> Self {
        self.signature = Some(signature.into());
        self
    }

    /// Adds `name` to [`Self::other`], unless it is `fq`, `simple` or there already.
    pub fn with_other(mut self, name: impl Into<Symbol>) -> Self {
        let name = name.into();
        if name != self.fq && name != self.simple && !self.other.contains(&name) {
            self.other.push(name);
        }
        self
    }
}

impl Display for FunctionNames {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is named {}", self.fq, self.simple)?;
        for name in &self.other {
            write!(f, ", {name}")?;
        }
        if let Some(parent) = &self.parent {
            write!(f, " in {parent}")?;
        }
        if let Some(signature) = &self.signature {
            write!(f, " with signature {signature}")?;
        }
        Ok(())
    }
}

/// What call resolution needs, split out by language style.
#[derive(Clone, Debug, Eq, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Dispatch {
    #[default]
    Unknown,
    Java {
        /// The columns are as follows:
        /// - Fully qualified class name defining the method
        /// - Simple name of the method, e.g., getString
        /// - Signature of the method, e.g., (IILcom/example/Foo;)V
        /// - Fully qualified method name
        ///
        /// Every declared method has a row, abstract and native ones included.
        methods: Vec<(JavaClass, JavaSimpleName, JavaSignature, JavaMethod)>,
        #[cfg_attr(feature = "serde", serde(serialize_with = "serialize_sorted_map"))]
        hierarchy: HashMap<JavaClass, SmallVec<[JavaClass; 2]>>,
        /// The interfaces *this import declares*.
        ///
        /// `hierarchy` above merges a class's superclass with its super-interfaces into one
        /// parent list, which is what CHA wants -- both are subtype edges -- but it means the
        /// table alone cannot say which parents are interfaces. This column is that record.
        interfaces: Vec<JavaClass>,
        /// Method declarations carrying `abstract`, including every method of an interface
        /// that is not `default` or `static`.
        ///
        /// Each one also has its row in `methods`; this column is what tells the abstract ones
        /// apart. Recording them is what makes a single-abstract-method interface
        /// recognisable -- a functional interface is one interface with one row here -- which
        /// is otherwise underivable, since the CHA resolvent map keyed on an interface holds
        /// every method of every implementer rather than the interface's own.
        ///
        /// There is no fourth column: the method's `methods` row names its function.
        abstract_methods: Vec<(JavaClass, JavaSimpleName, JavaSignature)>,
        /// Methods declared `native`. They also appear in `methods` above, so
        /// that CHA resolves a virtual call to one; this column is what the JNI
        /// bridge joins against, and it is the only one carrying the staticness
        /// the bridge's port map needs. A consumer walking both columns must
        /// therefore expect to see a native method twice.
        ///
        /// The columns are as follows:
        /// - Fully qualified class name declaring the method
        /// - Simple name of the method, e.g., nativeStash
        /// - Signature of the method, e.g., (Ljava/lang/String;)V
        /// - Fully qualified method name
        /// - Whether the method is `static` (it has no `this` parameter)
        natives: Vec<(JavaClass, JavaSimpleName, JavaSignature, JavaMethod, bool)>,
        /// The instance fields each class declares, whether or not any code loads or stores
        /// them: a field only native code uses has no other record. Each is the field segment
        /// an access of it has, `<Lcls;->name:type>`.
        instance_fields: Vec<(JavaClass, Symbol)>,
    },
    /// Table for native / binary frontends (pcode today, clang later). There is no class
    /// hierarchy, so nothing to resolve; the functions' names are in
    /// [`VirtualMethodTable::names`].
    Native,
    /// Table for the Lua frontend. Structurally mirrors [`Dispatch::Java`]
    /// but has no descriptors/overloading: a Lua method is uniquely named within its
    /// class table, and the `__index` chain plays the role of `direct_superclass`.
    Lua {
        /// The columns are as follows:
        /// - Class table symbol defining the method (e.g. `lua$class$Account`)
        /// - Simple method name (e.g. `deposit`)
        /// - Fully-qualified function id the method lowers to (the IR function name)
        methods: Vec<(Symbol, Symbol, Symbol)>,
        /// Subclass -> its `__index` parents (usually one). Mirrors Java `hierarchy`.
        #[cfg_attr(feature = "serde", serde(serialize_with = "serialize_sorted_map"))]
        hierarchy: HashMap<Symbol, SmallVec<[Symbol; 2]>>,
    },
    /// Table for the .NET (CIL) frontend. The first four columns mirror
    /// [`Dispatch::Java`], with .NET spellings: a class is `[Asm]Ns.Outer/Inner`, a
    /// descriptor `(P1,P2)->Ret`, a method id `{cls}::{simple}{descriptor}`.
    Cil {
        /// The columns are as follows:
        /// - Class whose table holds the row
        /// - Simple name, e.g. `Parse`, `.ctor`, `Select``2`
        /// - Descriptor, e.g. `(System.String)->System.Int32`
        /// - Method id the row resolves to
        ///
        /// Besides each class's own methods, this holds the *override bridges* the frontend
        /// synthesizes (see `ctadl-cil`'s `hierarchy.rs`).
        methods: Vec<(CilClass, CilSimpleName, CilSignature, CilMethod)>,
        /// Class -> its base type and the interfaces it implements, erased to open definitions.
        #[cfg_attr(feature = "serde", serde(serialize_with = "serialize_sorted_map"))]
        hierarchy: HashMap<CilClass, SmallVec<[CilClass; 2]>>,
        /// The interfaces this import declares. See the column of the same name on
        /// [`Dispatch::Java`].
        interfaces: Vec<CilClass>,
        /// Methods declared `abstract`, including interface methods without a default body.
        abstract_methods: Vec<(CilClass, CilSimpleName, CilSignature)>,
        /// Methods implemented by P/Invoke (`[DllImport]`). They also appear in `methods`.
        ///
        /// The columns are as follows:
        /// - Class, simple name, descriptor and method id, as in `methods`
        /// - The native module (`ModuleRef` name), e.g. `libc`
        /// - The entry point, e.g. `getenv`
        pinvokes: Vec<(
            CilClass,
            CilSimpleName,
            CilSignature,
            CilMethod,
            Symbol,
            Symbol,
        )>,
    },
}

/// The columns the class-based tables share, read with each language's newtypes erased.
/// Empty for a table without classes.
impl Dispatch {
    /// The `methods` rows as `(class, simple name, descriptor, method id)`. A Lua row has an
    /// empty descriptor, since Lua has no overloading.
    pub fn implemented(&self) -> Box<dyn Iterator<Item = (Symbol, Symbol, Symbol, Symbol)> + '_> {
        match self {
            Dispatch::Java { methods, .. } => Box::new(
                methods
                    .iter()
                    .map(|(c, n, d, m)| (c.0.clone(), n.0.clone(), d.0.clone(), m.0.clone())),
            ),
            Dispatch::Cil { methods, .. } => Box::new(
                methods
                    .iter()
                    .map(|(c, n, d, m)| (c.0.clone(), n.0.clone(), d.0.clone(), m.0.clone())),
            ),
            Dispatch::Lua { methods, .. } => {
                let empty = Symbol::from("");
                Box::new(
                    methods
                        .iter()
                        .map(move |(c, n, m)| (c.clone(), n.clone(), empty.clone(), m.clone())),
                )
            }
            Dispatch::Unknown | Dispatch::Native => Box::new(std::iter::empty()),
        }
    }

    /// The `hierarchy` as `(subclass, direct parent)` edges, a class's parents in table order.
    pub fn hierarchy_edges(&self) -> Box<dyn Iterator<Item = (&Symbol, &Symbol)> + '_> {
        match self {
            Dispatch::Java { hierarchy, .. } => Box::new(
                hierarchy
                    .iter()
                    .flat_map(|(sub, sups)| sups.iter().map(move |sup| (&sub.0, &sup.0))),
            ),
            Dispatch::Cil { hierarchy, .. } => Box::new(
                hierarchy
                    .iter()
                    .flat_map(|(sub, sups)| sups.iter().map(move |sup| (&sub.0, &sup.0))),
            ),
            Dispatch::Lua { hierarchy, .. } => Box::new(
                hierarchy
                    .iter()
                    .flat_map(|(sub, sups)| sups.iter().map(move |sup| (sub, sup))),
            ),
            Dispatch::Unknown | Dispatch::Native => Box::new(std::iter::empty()),
        }
    }

    /// The `interfaces` column. Lua has none.
    pub fn interface_types(&self) -> Box<dyn Iterator<Item = &Symbol> + '_> {
        match self {
            Dispatch::Java { interfaces, .. } => Box::new(interfaces.iter().map(|c| &c.0)),
            Dispatch::Cil { interfaces, .. } => Box::new(interfaces.iter().map(|c| &c.0)),
            Dispatch::Lua { .. } | Dispatch::Unknown | Dispatch::Native => {
                Box::new(std::iter::empty())
            }
        }
    }
}

/// The methods every class inherits from `java.lang.Object`, which an interface may redeclare
/// for documentation. Java's own functional-interface rule excludes them, so the
/// single-abstract-method test does too.
const OBJECT_METHODS: [(&str, &str); 3] = [
    ("toString", "()Ljava/lang/String;"),
    ("equals", "(Ljava/lang/Object;)Z"),
    ("hashCode", "()I"),
];

/// The classes a Java program defines and the methods each declares, for finding the class that
/// declares a method a call names (JVMS 5.4.3.3). A call names a method by the class it was
/// compiled against, which may only inherit it: `new Sub().m()` names `Sub.m` though `Base`
/// declares `m`.
#[derive(Debug, Default)]
pub struct JavaMethodResolution {
    classes: HashMap<String, ResolutionClass>,
}

#[derive(Debug, Default)]
struct ResolutionClass {
    superclass: Option<String>,
    interfaces: Vec<String>,
    /// Each declared method's simple name followed by its descriptor, abstract ones included.
    methods: HashSet<String>,
}

impl JavaMethodResolution {
    /// Records that the program defines `class`, with its direct superclass and
    /// super-interfaces.
    pub fn add_class<'a>(
        &mut self,
        class: &str,
        superclass: Option<&str>,
        interfaces: impl IntoIterator<Item = &'a str>,
    ) {
        let entry = self.classes.entry(class.to_owned()).or_default();
        entry.superclass = superclass.map(str::to_owned);
        entry.interfaces = interfaces.into_iter().map(str::to_owned).collect();
    }

    /// Records that `class` declares the method `name` with `descriptor`.
    pub fn add_method(&mut self, class: &str, name: &str, descriptor: &str) {
        self.classes
            .entry(class.to_owned())
            .or_default()
            .methods
            .insert(format!("{name}{descriptor}"));
    }

    /// The class declaring the method a call naming `class.name` with `descriptor` resolves to,
    /// searched as JVMS 5.4.3.3 does: `class`, then its superclasses, then the super-interfaces
    /// of all of those, nearest first. Only classes the program defines are searched, so the
    /// superclass walk stops at the first class it does not define.
    ///
    /// `None` when no class searched declares it, and for a constructor or class initializer,
    /// which no class inherits.
    pub fn declaring_class(&self, class: &str, name: &str, descriptor: &str) -> Option<&str> {
        if matches!(name, "<init>" | "<clinit>") {
            return None;
        }
        let member = format!("{name}{descriptor}");
        if let Some((cls, entry)) = self.classes.get_key_value(class)
            && entry.methods.contains(&member)
        {
            return Some(cls);
        }
        let mut seen: HashSet<&str> = HashSet::new();
        let mut chain = Vec::new();
        let mut next = Some(class);
        while let Some(cls) = next {
            let Some((cls, entry)) = self.classes.get_key_value(cls) else {
                break;
            };
            if !seen.insert(cls) {
                break;
            }
            if entry.methods.contains(&member) {
                return Some(cls);
            }
            chain.push(entry);
            next = entry.superclass.as_deref();
        }
        let mut queue: std::collections::VecDeque<&str> = chain
            .iter()
            .flat_map(|entry| entry.interfaces.iter().map(String::as_str))
            .collect();
        while let Some(iface) = queue.pop_front() {
            let Some((iface, entry)) = self.classes.get_key_value(iface) else {
                continue;
            };
            if !seen.insert(iface) {
                continue;
            }
            if entry.methods.contains(&member) {
                return Some(iface);
            }
            queue.extend(entry.interfaces.iter().map(String::as_str));
        }
        None
    }
}

/// What a [`VirtualMethodTable`] says about types, as opposed to what a call site says about
/// dispatch. A call records the instruction it came from, whatever its receiver's type turns
/// out to be; this records what the import declares a type to be.
///
/// Only the types this import declares appear here. An interface from code that was not
/// imported is simply absent, so a lookup that fails means "not declared an interface here",
/// never "known not to be one".
#[derive(Debug, Default, Clone)]
pub struct TypeFacts {
    pub interfaces: HashSet<Symbol>,
    /// Interfaces with exactly one abstract method over their whole super-interface closure:
    /// the functional ones. See [`VirtualMethodTable::type_facts`].
    pub single_abstract_method: HashSet<Symbol>,
}

impl TypeFacts {
    /// Whether the import declares any interfaces at all.
    pub fn is_empty(&self) -> bool {
        self.interfaces.is_empty()
    }

    /// `None` when the import declares no interfaces at all. That prevents reading "this
    /// receiver is not an interface" off a program that had no way to say otherwise.
    pub fn receiver_is_interface(&self, cls: &Symbol) -> Option<bool> {
        (!self.is_empty()).then(|| self.interfaces.contains(cls))
    }
}

impl VirtualMethodTable {
    /// Which types this table declares to be interfaces, and which of those are
    /// single-abstract-method (functional) interfaces. Empty for a non-Java table.
    ///
    /// The test closes over a type's **transitive super-interfaces** rather than looking only
    /// at what the interface itself declares. `dagger.internal.Provider` declares no method of
    /// its own -- its one method is `get`, declared on the `javax.inject.Provider` it extends --
    /// and a declared-methods-only test misses it and every interface shaped like it.
    ///
    /// Two subtractions make the count mean what it says. Implementations declared anywhere in
    /// the closure are removed, because `methods` holds interface *default* methods, which are
    /// not abstract; without this a one-abstract-one-default interface reads as two. And
    /// `toString`, `equals` and `hashCode` are removed, matching Java's own rule for a
    /// functional interface.
    pub fn type_facts(&self) -> TypeFacts {
        let Dispatch::Java {
            methods,
            hierarchy,
            interfaces,
            abstract_methods,
            ..
        } = &self.dispatch
        else {
            return TypeFacts::default();
        };
        let interfaces: HashSet<Symbol> = interfaces.iter().map(|c| c.0.clone()).collect();
        // Distinct (name, descriptor) pairs per declaring type, rather than a running count.
        // One class can be declared in two dex files of the same app, and a method listed
        // twice is still one method.
        let mut declared: HashMap<Symbol, HashSet<(Symbol, Symbol)>> = HashMap::new();
        for (cls, name, desc) in abstract_methods {
            declared
                .entry(cls.0.clone())
                .or_default()
                .insert((name.0.clone(), desc.0.clone()));
        }
        // `methods` lists the abstract declarations too; only the rest implement anything.
        let mut implemented: HashMap<Symbol, HashSet<(Symbol, Symbol)>> = HashMap::new();
        for (cls, name, desc, _id) in methods {
            let key = (name.0.clone(), desc.0.clone());
            if declared.get(&cls.0).is_some_and(|ms| ms.contains(&key)) {
                continue;
            }
            implemented
                .entry(cls.0.clone())
                .or_default()
                .insert((name.0.clone(), desc.0.clone()));
        }
        let object_methods: HashSet<(Symbol, Symbol)> = OBJECT_METHODS
            .iter()
            .map(|(n, d)| (Symbol::from(*n), Symbol::from(*d)))
            .collect();

        let mut single_abstract_method = HashSet::new();
        let mut closure: Vec<Symbol> = Vec::new();
        let mut seen: HashSet<Symbol> = HashSet::new();
        for iface in &interfaces {
            closure.clear();
            seen.clear();
            closure.push(iface.clone());
            seen.insert(iface.clone());
            let mut next = 0;
            while next < closure.len() {
                let cls = closure[next].clone();
                next += 1;
                let Some(parents) = hierarchy.get(&JavaClass(cls)) else {
                    continue;
                };
                for parent in parents {
                    if interfaces.contains(&parent.0) && seen.insert(parent.0.clone()) {
                        closure.push(parent.0.clone());
                    }
                }
            }
            let mut abstracts: HashSet<(Symbol, Symbol)> = HashSet::new();
            for cls in &closure {
                if let Some(ms) = declared.get(cls) {
                    abstracts.extend(ms.iter().cloned());
                }
            }
            for cls in &closure {
                if let Some(ms) = implemented.get(cls) {
                    for m in ms {
                        abstracts.remove(m);
                    }
                }
            }
            for m in &object_methods {
                abstracts.remove(m);
            }
            if abstracts.len() == 1 {
                single_abstract_method.insert(iface.clone());
            }
        }
        TypeFacts {
            interfaces,
            single_abstract_method,
        }
    }

    /// A table with no names over `dispatch`.
    pub fn new(dispatch: Dispatch) -> Self {
        VirtualMethodTable {
            names: Vec::new(),
            dispatch,
        }
    }

    /// A table with no dispatch that names each function of `program` by its IR name, for a
    /// frontend whose IR names are the source's own (C, flowy).
    pub fn named_by_ir(program: &super::Program) -> Self {
        let mut vmt = VirtualMethodTable {
            names: program
                .functions
                .functions
                .iter()
                .map(|f| FunctionNames::new(f.name.as_str(), f.name.as_str()))
                .collect(),
            dispatch: Dispatch::Unknown,
        };
        vmt.finish_names();
        vmt
    }

    pub fn new_java() -> Self {
        Self::new(Dispatch::Java {
            methods: Vec::new(),
            hierarchy: HashMap::new(),
            interfaces: Vec::new(),
            abstract_methods: Vec::new(),
            natives: Vec::new(),
            instance_fields: Vec::new(),
        })
    }

    pub fn new_native() -> Self {
        Self::new(Dispatch::Native)
    }

    pub fn new_cil() -> Self {
        Self::new(Dispatch::Cil {
            methods: Vec::new(),
            hierarchy: HashMap::new(),
            interfaces: Vec::new(),
            abstract_methods: Vec::new(),
            pinvokes: Vec::new(),
        })
    }

    pub fn new_lua() -> Self {
        Self::new(Dispatch::Lua {
            methods: Vec::new(),
            hierarchy: HashMap::new(),
        })
    }

    /// Sorts `names` by IR name and keeps the first entry of each, for a frontend that meets a
    /// function twice (a callee, then its definition) or in no fixed order.
    pub fn finish_names(&mut self) {
        self.names.sort_by(|a, b| a.fq.cmp(&b.fq));
        self.names.dedup_by(|a, b| a.fq == b.fq);
    }

    /// Checks that `names` has at most one entry per IR name, and one for every name in
    /// `functions`. A frontend that leaves a function out, or describes one twice, has not
    /// decided its names.
    pub fn check_names<'a>(
        &self,
        functions: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), String> {
        let mut seen: HashSet<&str> = HashSet::with_capacity(self.names.len());
        for n in &self.names {
            if !seen.insert(n.fq.as_ref()) {
                return Err(format!("function {} has two name table entries", n.fq));
            }
        }
        let missing: Vec<&str> = functions
            .into_iter()
            .filter(|f| !seen.contains(f))
            .collect();
        match missing.as_slice() {
            [] => Ok(()),
            [first, ..] => Err(format!(
                "{} function(s) have no name table entry, the first {first}",
                missing.len()
            )),
        }
    }
}

impl Display for VirtualMethodTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.dispatch)?;
        if !self.names.is_empty() {
            if self.dispatch == Dispatch::Unknown {
                writeln!(f)?;
            }
            writeln!(f, "function names")?;
            for n in &self.names {
                writeln!(f, "{n}")?;
            }
            writeln!(f, "end function names")?;
        }
        Ok(())
    }
}

impl Display for Dispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Dispatch::Java {
                methods,
                hierarchy,
                interfaces,
                abstract_methods,
                natives,
                instance_fields,
            } => {
                writeln!(f, "java virtual method table")?;
                for (cls, name, sig, method) in methods {
                    writeln!(f, "{cls}.{name} has signature {sig}: {method}")?;
                }
                for cls in interfaces {
                    writeln!(f, "{cls} is an interface")?;
                }
                for (cls, name, sig) in abstract_methods {
                    writeln!(f, "{cls}.{name} has signature {sig}: abstract")?;
                }
                for (cls, name, sig, method, is_static) in natives {
                    let kind = if *is_static {
                        "static native"
                    } else {
                        "native"
                    };
                    writeln!(f, "{cls}.{name} has signature {sig}: {method} ({kind})")?;
                }
                for (cls, field) in instance_fields {
                    writeln!(f, "{cls} declares field {field}")?;
                }
                for (subclass, superclasses) in hierarchy {
                    for superclass in superclasses {
                        writeln!(f, "{subclass} extends {superclass}")?;
                    }
                }
                writeln!(f, "end java virtual method table")?;
                Ok(())
            }
            Dispatch::Native => writeln!(f, "native virtual method table"),
            Dispatch::Lua { methods, hierarchy } => {
                writeln!(f, "lua virtual method table")?;
                for (cls, name, func) in methods {
                    writeln!(f, "{cls}.{name}: {func}")?;
                }
                for (subclass, superclasses) in hierarchy {
                    for superclass in superclasses {
                        writeln!(f, "{subclass} extends {superclass}")?;
                    }
                }
                writeln!(f, "end lua virtual method table")?;
                Ok(())
            }
            Dispatch::Cil {
                methods,
                hierarchy,
                interfaces,
                abstract_methods,
                pinvokes,
            } => {
                writeln!(f, "cil virtual method table")?;
                for (cls, name, sig, method) in methods {
                    writeln!(f, "{cls}::{name} has signature {sig}: {method}")?;
                }
                for cls in interfaces {
                    writeln!(f, "{cls} is an interface")?;
                }
                for (cls, name, sig) in abstract_methods {
                    writeln!(f, "{cls}::{name} has signature {sig}: abstract")?;
                }
                for (cls, name, sig, method, module, entry) in pinvokes {
                    writeln!(
                        f,
                        "{cls}::{name} has signature {sig}: {method} (pinvoke {module}!{entry})"
                    )?;
                }
                let mut edges: Vec<_> = hierarchy.iter().collect();
                edges.sort_by(|a, b| a.0.0.cmp(&b.0.0));
                for (subclass, superclasses) in edges {
                    for superclass in superclasses {
                        writeln!(f, "{subclass} extends {superclass}")?;
                    }
                }
                writeln!(f, "end cil virtual method table")?;
                Ok(())
            }
            Dispatch::Unknown => write!(f, "unknown virtual method table"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(transparent)]
pub struct JavaClass(pub Symbol);

/// Serializes a map keyed by class in the order of the class names, rather than in the hash
/// map's iteration order, which is seeded per process, so the same import encodes to the same
/// bytes every time. It is still an ordinary map on the wire, so reading it back is unchanged.
#[cfg(feature = "serde")]
fn serialize_sorted_map<K, V, S>(map: &HashMap<K, V>, serializer: S) -> Result<S::Ok, S::Error>
where
    K: serde::Serialize + ClassName,
    V: serde::Serialize,
    S: serde::Serializer,
{
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_unstable_by(|(a, _), (b, _)| a.class_name().cmp(b.class_name()));
    serializer.collect_map(entries)
}

/// A class key, for [`serialize_sorted_map`] to order by.
#[cfg(feature = "serde")]
trait ClassName {
    fn class_name(&self) -> &str;
}

#[cfg(feature = "serde")]
impl ClassName for JavaClass {
    fn class_name(&self) -> &str {
        self.0.as_ref()
    }
}

#[cfg(feature = "serde")]
impl ClassName for CilClass {
    fn class_name(&self) -> &str {
        self.0.as_ref()
    }
}

#[cfg(feature = "serde")]
impl ClassName for Symbol {
    fn class_name(&self) -> &str {
        self.as_ref()
    }
}

impl Deref for JavaClass {
    type Target = Symbol;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<JavaClass> for Symbol {
    fn from(c: JavaClass) -> Self {
        c.0.clone()
    }
}

impl Display for JavaClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct JavaSimpleName(pub Symbol);

impl Deref for JavaSimpleName {
    type Target = Symbol;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<JavaSimpleName> for Symbol {
    fn from(c: JavaSimpleName) -> Self {
        c.0.clone()
    }
}

impl Display for JavaSimpleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct JavaSignature(pub Symbol);

impl Deref for JavaSignature {
    type Target = Symbol;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<JavaSignature> for Symbol {
    fn from(c: JavaSignature) -> Self {
        c.0.clone()
    }
}

impl Display for JavaSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct JavaMethod(pub Symbol);

impl Deref for JavaMethod {
    type Target = Symbol;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<JavaMethod> for Symbol {
    fn from(c: JavaMethod) -> Self {
        c.0.clone()
    }
}

impl Display for JavaMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A newtype over [`Symbol`] with the derives and conversions every VMT column type has.
macro_rules! symbol_newtype {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[repr(transparent)]
        pub struct $name(pub Symbol);

        impl Deref for $name {
            type Target = Symbol;
            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }

        impl From<$name> for Symbol {
            fn from(c: $name) -> Self {
                c.0
            }
        }

        impl Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

symbol_newtype!(
    /// A .NET class: `[Asm]Ns.Outer/Inner`, generic arity kept, open definition.
    CilClass
);
symbol_newtype!(
    /// A .NET method's simple name: `Parse`, `.ctor`, `Select``2`.
    CilSimpleName
);
symbol_newtype!(
    /// A .NET method descriptor: `(System.String,!!0&)->System.Boolean`.
    CilSignature
);
symbol_newtype!(
    /// A .NET method id: `{cls}::{simple}{descriptor}`.
    CilMethod
);

#[cfg(test)]
mod type_facts_tests {
    use super::*;

    fn java(
        interfaces: &[&str],
        hierarchy: &[(&str, &[&str])],
        abstract_methods: &[(&str, &str, &str)],
        methods: &[(&str, &str, &str)],
    ) -> VirtualMethodTable {
        VirtualMethodTable::new(Dispatch::Java {
            // Each abstract declaration has a `methods` row too, as the frontends write it.
            methods: methods
                .iter()
                .chain(abstract_methods)
                .map(|(c, n, d)| {
                    (
                        JavaClass((*c).into()),
                        JavaSimpleName((*n).into()),
                        JavaSignature((*d).into()),
                        JavaMethod(format!("{c}->{n}{d}").into()),
                    )
                })
                .collect(),
            hierarchy: hierarchy
                .iter()
                .map(|(sub, sups)| {
                    (
                        JavaClass((*sub).into()),
                        sups.iter().map(|s| JavaClass((*s).into())).collect(),
                    )
                })
                .collect(),
            interfaces: interfaces.iter().map(|c| JavaClass((*c).into())).collect(),
            abstract_methods: abstract_methods
                .iter()
                .map(|(c, n, d)| {
                    (
                        JavaClass((*c).into()),
                        JavaSimpleName((*n).into()),
                        JavaSignature((*d).into()),
                    )
                })
                .collect(),
            natives: Vec::new(),
            instance_fields: Vec::new(),
        })
    }

    fn is_sam(vmt: &VirtualMethodTable, cls: &str) -> bool {
        vmt.type_facts()
            .single_abstract_method
            .contains(&Symbol::from(cls))
    }

    /// `dagger.internal.Provider` declares nothing of its own: its one method comes from the
    /// `javax.inject.Provider` it extends. A declared-methods-only test misses both.
    #[test]
    fn inherited_abstract_method_counts() {
        let vmt = java(
            &["Ljavax/inject/Provider;", "Ldagger/internal/Provider;"],
            &[(
                "Ldagger/internal/Provider;",
                &["Ljavax/inject/Provider;"][..],
            )],
            &[("Ljavax/inject/Provider;", "get", "()Ljava/lang/Object;")],
            &[],
        );
        assert!(is_sam(&vmt, "Ldagger/internal/Provider;"));
        assert!(is_sam(&vmt, "Ljavax/inject/Provider;"));
    }

    /// A default method has a body, so it is in `methods` but not `abstract_methods`. One
    /// that implements a super-interface's abstract method must be subtracted, or `LI;`
    /// reads as having two.
    #[test]
    fn default_method_is_not_abstract() {
        let vmt = java(
            &["LBase;", "LI;"],
            &[("LI;", &["LBase;"][..])],
            &[("LBase;", "run", "()V"), ("LBase;", "helper", "()V")],
            &[("LI;", "helper", "()V")],
        );
        assert!(is_sam(&vmt, "LI;"));
        assert!(!is_sam(&vmt, "LBase;"));
    }

    /// Interfaces redeclare `equals` for documentation. Java's functional-interface rule
    /// ignores it, so this one is still single-abstract-method.
    #[test]
    fn redeclared_object_method_is_ignored() {
        let vmt = java(
            &["LI;"],
            &[],
            &[
                ("LI;", "run", "()V"),
                ("LI;", "equals", "(Ljava/lang/Object;)Z"),
            ],
            &[],
        );
        assert!(is_sam(&vmt, "LI;"));
    }

    /// Two genuinely abstract methods in the closure is not a functional interface.
    #[test]
    fn two_abstract_methods_is_not_functional() {
        let vmt = java(
            &["LBase;", "LI;"],
            &[("LI;", &["LBase;"][..])],
            &[("LBase;", "a", "()V"), ("LI;", "b", "()V")],
            &[],
        );
        assert!(!is_sam(&vmt, "LI;"));
        assert!(is_sam(&vmt, "LBase;"));
    }

    /// A class extending a functional interface is not itself one: only interfaces are.
    #[test]
    fn only_interfaces_qualify() {
        let vmt = java(
            &["LI;"],
            &[("LC;", &["LI;"][..])],
            &[("LI;", "run", "()V")],
            &[("LC;", "run", "()V")],
        );
        assert!(!is_sam(&vmt, "LC;"));
    }
}

#[cfg(test)]
mod java_method_resolution_tests {
    use super::JavaMethodResolution;

    /// `LSub;` extends `LBase;`, which extends `LTop;` and implements `LI;`. `LI;` extends `LJ;`.
    /// `LOut;` is not the program's. Each class declares the methods listed beside it.
    fn program() -> JavaMethodResolution {
        let mut r = JavaMethodResolution::default();
        for (class, sup, ifaces, methods) in [
            ("LSub;", Some("LBase;"), &[][..], &["own()V"][..]),
            ("LBase;", Some("LTop;"), &["LI;"], &["m()V", "<init>()V"]),
            ("LTop;", Some("LOut;"), &[], &["top()V", "m()V"]),
            ("LI;", Some("Ljava/lang/Object;"), &["LJ;"], &["dflt()V"]),
            (
                "LJ;",
                Some("Ljava/lang/Object;"),
                &[],
                &["deep()V", "top()V"],
            ),
        ] {
            r.add_class(class, sup, ifaces.iter().copied());
            for m in methods {
                let (name, descr) = m.split_at(m.find('(').unwrap());
                r.add_method(class, name, descr);
            }
        }
        r
    }

    #[test]
    fn finds_the_nearest_declaring_class_then_interfaces() {
        let r = program();
        let found = |cls: &str, name: &str| r.declaring_class(cls, name, "()V");
        assert_eq!(found("LSub;", "own"), Some("LSub;"));
        assert_eq!(
            found("LSub;", "m"),
            Some("LBase;"),
            "the nearest superclass wins"
        );
        assert_eq!(
            found("LSub;", "top"),
            Some("LTop;"),
            "superclasses before interfaces"
        );
        assert_eq!(found("LSub;", "dflt"), Some("LI;"));
        assert_eq!(
            found("LSub;", "deep"),
            Some("LJ;"),
            "super-interfaces of interfaces"
        );
        assert_eq!(found("LSub;", "absent"), None);
        assert_eq!(
            found("LOut;", "m"),
            None,
            "a class the program does not define"
        );
        assert_eq!(
            found("LSub;", "<init>"),
            None,
            "constructors are not inherited"
        );
    }
}
