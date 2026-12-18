//! The names the analyzer and the model DSL share: interned strings ([`Str`]), taint labels
//! ([`Label`]), globals ([`GlobalId`]) and port tags ([`FormalIndexTypeTag`]).
//!
//! They live below both so that a crate holding the DSL's syntax alone (`portcullis-syntax`)
//! does not build the analyzer to name them. `ctadl-index` re-exports the first three at
//! `facts`, and `ctadl-ascent` the last at `models`; each is defined here once, so there is one
//! interner.

use std::fmt::{self, Debug, Display};
use std::ops::Deref;

use internment::ArcIntern;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

immortal::id_handle! {
    /// An interned string: a 4-byte handle into a process-wide interner that never frees.
    /// Ordered by id, so sort with `content_cmp` wherever the order is printed. Serde writes the
    /// string and interns it on reading.
    pub struct Str(str);
}

impl Default for Str {
    fn default() -> Self {
        *EMPTY_STR
    }
}

impl Display for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl From<&str> for Str {
    fn from(s: &str) -> Self {
        Str::intern(s)
    }
}

impl From<String> for Str {
    fn from(s: String) -> Self {
        Str::intern(&s)
    }
}

impl From<ArcIntern<str>> for Str {
    fn from(s: ArcIntern<str>) -> Self {
        Str::intern(&s)
    }
}

impl Str {
    pub fn as_str(&self) -> &'static str {
        self.get()
    }

    /// Orders by the string, not by id, so a sort that feeds output is reproducible.
    pub fn content_cmp(&self, other: &Self) -> std::cmp::Ordering {
        if self == other {
            return std::cmp::Ordering::Equal;
        }
        self.as_str().cmp(other.as_str())
    }
}

impl Serialize for Str {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Str {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrVisitor;
        impl serde::de::Visitor<'_> for StrVisitor {
            type Value = Str;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Str, E> {
                Ok(Str::intern(s))
            }
        }
        deserializer.deserialize_str(StrVisitor)
    }
}

impl Deref for Str {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Str {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

lazy_static::lazy_static! {
    pub static ref EMPTY_STR: Str = Str::from("");
}

/// A global variable of the project (G1 of `docs/ir.md`). A global *is* its name (G3): two
/// programs that declare `g` declare one variable, so the id is the interned name and two
/// imports' declarations meet at one id without a table. Serde writes the name.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct GlobalId(pub Str);

impl GlobalId {
    pub fn new(name: impl Into<Str>) -> Self {
        GlobalId(name.into())
    }

    pub fn name(&self) -> Str {
        self.0
    }

    /// Orders by name, not by id.
    pub fn content_cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.content_cmp(&other.0)
    }
}

impl Debug for GlobalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Global({})", self.0)
    }
}

/// `$name`, the textual form of a global (G1).
impl Display for GlobalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${}", self.0)
    }
}

/// Taint label
#[derive(Clone, Eq, PartialOrd, Ord, PartialEq, Hash, Debug, Default, Serialize, Deserialize)]
pub struct Label(pub Str);

impl From<Str> for Label {
    #[inline]
    fn from(s: Str) -> Self {
        Label(s)
    }
}

impl From<ArcIntern<str>> for Label {
    #[inline]
    fn from(s: ArcIntern<str>) -> Self {
        Label(Str::from(s))
    }
}

impl Label {
    /// Orders by name, not by the name's id.
    pub fn content_cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.content_cmp(&other.0)
    }
}

impl Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Label(name) = self;
        write!(f, "{name}")
    }
}

/// What a port is rooted at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormalIndexTypeTag {
    /// Index of a formal for the builder
    Index,
    /// Return value
    Return,
    /// A global, by its name (`G::self`): a port that is a path rooted at the global, anchored at
    /// no function (G7).
    Global(GlobalId),
    /// Any parameter (excluding return and global)
    AnyArgument,
    /// A named local variable, selected by source name (`Variable(name)`). The resolved base
    /// `LocalIdx` is carried out-of-band in the endpoint's `local_index` column, not in `index`.
    Local,
}
