//! Canonical text dumps of a program's EDB and of every relation of an
//! analysis, in the simple design's format, and the reader of its EDB.
//!
//! [`Program::write_edb`] writes the input relations of a [`Program`], and
//! [`Program::read_edb`] reads them back. [`write_relation`] writes any
//! relation whose columns are [`Column`]s, so an analysis writes every relation
//! of its `ascent!` program with it, and [`write_edb_relations!`] writes the
//! EDB relations it holds. [`write_path_set`] and [`read_path_set`] do the
//! same for a path set. The point is that another implementation of the same
//! rules can read the EDB, run, write its relations in the same notation, and
//! compare files byte for byte.
//!
//! The format is the simple design's (its `src/dump.rs`), summarized here.
//!
//! # Files
//!
//! A dump is a directory with one file per relation, named
//! `<relation>.tsv`, where `<relation>` is the relation's name in the
//! `ascent!` program (`in_proc`, `pub_edge`, ...). Every relation gets a file,
//! even an empty one, so a missing file is an error and not an empty
//! relation. The EDB has the 24 relations of [`crate::ir::edb`]. A reader of
//! the EDB ignores files it does not know, so the path set may sit beside it.
//!
//! A file is UTF-8. Each row is one line, ended by a single `\n` (LF), the
//! last row too, and every line is a row: there is no header, no comment,
//! and no skipping of blank lines. An empty file is an empty relation. A
//! line can be empty only where its one column is an empty `Path` (the
//! empty suffix in the path set); an empty name is written `\e`.
//!
//! Within a line, columns are separated by a single TAB (`\t`, U+0009), in
//! the relation's declared column order. A lattice relation's last column is
//! its lattice value. No notation below emits a TAB, LF or CR except through
//! the escapes, so splitting a line on TAB always yields exactly the
//! relation's arity.
//!
//! Rows are sorted by the bytes of their line (plain lexicographic order of
//! the UTF-8 text), not by any type's order, so an implementation with other
//! types sorts the same way. Duplicate rows are kept.
//!
//! # Escapes
//!
//! Every name (a procedure, statement, variable, field, constant,
//! allocation, type or signature) is written through one escape scheme:
//!
//! | text | means |
//! |------|-------|
//! | `\\` | `\` |
//! | `\t` | TAB |
//! | `\n` | LF |
//! | `\r` | CR |
//! | `\e` | nothing: the whole name is the empty string |
//! | `\` + any other character `c` | `c` itself |
//!
//! A writer escapes `\`, TAB, LF and CR always, writes an empty name as `\e`,
//! and escapes a character that would otherwise end the name or be read as
//! notation (the *specials* below) by putting a `\` before it. Every other
//! character, including non-ASCII ones, is written as it is. A reader
//! decodes the table above; a `\` at the very end of a name is an error.
//!
//! # Column notation
//!
//! Each column is written in the simple design's `Display` notation, as
//! [`Show`] prints it with [`crate::names`], with the escapes above and with
//! every set inside a value sorted by its written text.
//!
//! **Names.** A whole column of a procedure, statement, variable, field,
//! constant, allocation, type or signature is the escaped name, with no
//! specials: `FacadeImpl.foo`, `poly(Obj)`, `"cur"`, `\e` for the empty string.
//! The function-pointer signature is `$fnptr`.
//!
//! **Numbers.** A line, an argument or result slot and a count are unsigned
//! decimal (`0`, `12`); an offset is signed decimal (`-8`). No `+` and no
//! leading zeros. The special slots are numbered as the simple design numbers
//! them ([`crate::ir::Slot`]): `CALLEE_SLOT` is `18446744073709551615` and
//! `INTENT_SLOT` is `18446744073709551614`.
//!
//! **Enums.** `IntentKind` is one of `Activity`, `Receiver`,
//! `StartedService`, `BoundService`; `FormalType` one of `Copied`, `Shared`,
//! `SharedFields`.
//!
//! **`Root`** (an `assign` side's root).
//! - A local `v` is the escaped `v`, with a leading `$` escaped (`\$r1`), so
//!   a local never starts with an unescaped `$`.
//! - The static field `$C.f` is `$`, the escaped type `C`, `.`, and the
//!   escaped field `f` with `.` as a special: `$com.example.A.count`. A reader
//!   takes the last unescaped `.` as the separator, so a type may hold dots
//!   and a field never holds an unescaped one.
//!
//! **Accessors**, as one accessor of a path or as a whole accessor column:
//! - A field `f` is `.` and the escaped `f`, with `.` and `[` as specials, and
//!   with the first character escaped when `f` starts with `#` or is exactly
//!   `deref`: `.f`, `.<intent>`, `.\deref`, `.\#value`, `.a\.b`.
//! - An index `[c]` is `[`, the escaped `c` with `]` as a special, and `]`,
//!   with the first character escaped when `c` is exactly `π`: `[0]`,
//!   `["cur"]`, `[a\]b]`, `[\π]`, `[\e]`.
//! - `[π]` is `[π]` (unescaped `π`, U+03C0).
//! - An offset `.[k]` is `.[k]`, `k` in signed decimal: `.[8]`, `.[-4]`.
//! - `.deref` and `.#value` are written as they are (unescaped).
//!
//! **`Path`** (an EDB path column, and one line of the path set) is its
//! accessors written one after the other with nothing between them; the
//! empty path is the empty string. `.f.g`, `[0].[8].deref`, `.#value`. A
//! reader splits it left to right: `[` starts an index running to the next
//! unescaped `]`; `.[` starts an offset running to the next `]`; any other
//! `.` starts a field running to the next unescaped `.` or `[`, or the end,
//! and that field is `.deref` or `.#value` exactly when its raw text is
//! `deref` or `#value` with nothing escaped. A path is read into ctadl's
//! normal form. ctadl has no empty field, so a path with `.\e` is an error.
//!
//! The notations above are the EDB's, and [`Program::read_edb`] parses them;
//! every EDB value has exactly one spelling. The ones below occur only in a
//! relation dump. They are written to be compared, not parsed, and the
//! notation is not injective on them, so two different values can share a
//! spelling. Names inside these values are escaped with no specials except as
//! stated.
//!
//! **Roots of access paths.**
//! - A local: as a `Root`'s local, the escaped name with a leading `$` escaped.
//! - `par_<i>@<p>`, e.g. `par_1@FacadeImpl.foo`, where `p` is the row's holder.
//! - `ret@<p>` for slot 0; `ret<i>@<p>` for `i > 0`.
//! - A call's argument: `⟨<s>⟩:arg<i>` (U+27E8, U+27E9), e.g. `⟨L25⟩:arg0`.
//! - A call's result: `⟨<s>⟩:res` for slot 0; `⟨<s>⟩:res<i>` for `i > 0`.
//! - A global: as a `Root`'s static field, `$C.f` with `.` special in `f`.
//!
//! The holder of a row is its first procedure column ([`Column::holder`]); a
//! row with none prints in the global frame, which only matters for a
//! parameter or a return, and such a row holds neither.
//!
//! **`AccessPath`** is its root followed by its accessors as a `Path`:
//! `par_1@getP["cur"]`, `ret@p.f[π]`, `⟨S1⟩:arg1.f`.
//!
//! **`PtVal`**: a path `w` is `w` as an `AccessPath`; a tag `l` is `{l}` and
//! a constant `c` is `{c}`, the escaped name in braces.
//!
//! **`Option<T>`**: `None`, or `Some(<t>)`.
//!
//! **`Guard`**, where `<outcomes>` is the single outcome's escaped name when
//! there is one, and otherwise `{`, the escaped names sorted and joined by
//! `, ` (comma, space), and `}`:
//! - a dispatch guard is `<recv> : <outcomes>`, its classes, e.g.
//!   `par_1@FacadeImpl.foo : Y`, `par_1@f : {Y, Z}`. The simple design
//!   wrote `<recv> ⇝ <callees>` instead (U+21DD), its guard naming the
//!   call's callee rather than the receiver's classes;
//! - an index guard on constants is `<index> ∋ <outcomes>` (U+220B);
//! - an index guard on an allocation is `<index> ∋ new`.
//!
//! **`Cond`**: `true` for the empty conjunction; otherwise its guards, each
//! written as above, sorted by their text and joined by ` ∧ ` (U+2227 between
//! single spaces).
//!
//! **`Conds`** (a lattice column): `{`, its conditions, each written as a
//! `Cond`, sorted by their text and joined by ` | `, and `}`. `{true}` holds
//! always and `{}` never. The antichain is written as it is held, minimal
//! elements only, so equal values are written equally.
//!
//! **`Fact`** (`raw`): an edge is `<a> ⊇ <b>` (U+2287) and a points-to fact
//! `<a> ∋ <v>`, with `a` and `b` as `AccessPath`s and `v` as a `PtVal`.
//!
//! **`Decision`**, which the simple design never dumps: a callee is its
//! escaped name, an accessor is written as an accessor (`["cur"]`, `[π]`).
//!
//! **`path_set`**, the one relation whose single row holds a set, is written
//! as [`write_path_set`] writes a path set: `path_set.tsv` with one *suffix*
//! per line instead of one row, each a `Path`, sorted like rows. The empty
//! suffix, if a member, is an empty line.
//!
//! # Example
//!
//! With TAB shown as `→`, Figure 1's `assign.tsv` starts
//!
//! ```text
//! L19→tv→→x@id→
//! ```
//!
//! (statement, destination root, empty destination path, source root, empty
//! source path; the last TAB separates the last, empty, column), and a row
//! of its `pub_edge.tsv` reads
//!
//! ```text
//! FacadeImpl.foo→ret@FacadeImpl.foo→par_2@FacadeImpl.foo→{par_1@FacadeImpl.foo : Y}
//! ```

use std::fs;
use std::io;
use std::path::Path as FsPath;

use ctadl_index::facts::{
    CallDispatchKey, CallTargetObject, DeepResultId, FlowVariable, FunctionId, InsnId, Str,
};
use ctadl_index::index_engine::site::DeepOn;
use ctadl_ir::cir::{Offset, PathSegment, Symbol};

use crate::access_path::{AccessPath, Base, BaseExt, Cx, PtVal, Show};
use crate::analysis::{Decision, Fact, HybridAnalysis};
use crate::cond::{Classes, Cond, Conds, Guard};
use crate::ir::{FormalType, GLOBAL_FRAME, IntentKind, Path, Program, Slot};
use crate::names;

/// The extension of every relation file.
pub const EXTENSION: &str = "tsv";

/// The file name of the path set.
pub const PATH_SET_FILE: &str = "path_set.tsv";

// =========================================================================
// The relation tables
// =========================================================================

/// Calls `$m!` with `[$args]` and every relation of [`crate::ir::edb`], in
/// declaration order, each with the [`codec`] of each column. The reader and
/// the writers are driven by it, and the compiler checks the codecs against
/// the `Program` fields. `reads_the_s_edb_format` checks that no relation is
/// missing.
macro_rules! edb_relations {
    ($m:ident $(, $args:tt)*) => {
        $m! {
            [$($args),*]
            procedure(Proc),
            proc_type(Proc, Type),
            proc_sig(Proc, Sig),
            entry(Proc),
            in_proc(Stmt, Proc, Line),
            alloc(Stmt, Var, Alloc),
            alloc_type(Alloc, Type),
            const_assign(Stmt, Var, Const),
            assign(Stmt, Root, Path, Root, Path),
            load_index_var(Stmt, Var, Var, Var),
            store_index_var(Stmt, Var, Var, Var),
            direct_call(Stmt, Proc),
            virtual_call(Stmt, Var, Sig),
            indirect_call(Stmt, Var),
            actual_arg(Stmt, ArgIdx, Var, Path),
            intent_send(Stmt, IntentKind),
            intent_component(Const, IntentKind, Proc),
            intent_filter(Const, Const, IntentKind, Proc),
            bind_ret(Stmt, RetIdx, Var),
            formal(Proc, ArgIdx, Var),
            formal_type(Proc, ArgIdx, FormalType),
            ret(Proc, RetIdx, Var),
            direct_subtype(Type, Type),
            lookup(Type, Sig, Proc),
        }
    };
}

macro_rules! edb_names {
    ([] $($name:ident($($ty:ident),*)),* $(,)?) => {
        &[$(stringify!($name)),*]
    };
}

/// The names of the EDB relations, in declaration order.
pub const EDB_RELATIONS: &[&str] = edb_relations!(edb_names);

#[doc(hidden)]
macro_rules! write_edb_fields {
    ([$dir:expr, $src:expr] $($name:ident($($ty:ident),*)),* $(,)?) => {
        $($crate::dump::write_relation_as::<($($crate::dump::codec::$ty,)*)>(
            $dir,
            stringify!($name),
            &$src.$name,
        )?;)*
    };
}

/// `write_edb_relations!(dir, src)` writes every EDB relation of `src`, a
/// [`Program`] or an analysis that includes [`crate::ir::edb`], to
/// `dir/<relation>.tsv`, in the EDB's notation, and returns early with any
/// `io::Error`. `dir` and `src` must be identifiers (or `self`).
macro_rules! write_edb_relations {
    ($dir:ident, $src:tt) => {
        $crate::dump::edb_relations!(write_edb_fields, $dir, $src)
    };
}

#[allow(unused_imports)]
pub(crate) use {edb_relations, write_edb_fields, write_edb_relations};

impl Program {
    /// Writes every EDB relation to `dir/<relation>.tsv`, creating `dir` if
    /// needed. See the module docs for the format.
    pub fn write_edb(&self, dir: impl AsRef<FsPath>) -> io::Result<()> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        write_edb_relations!(dir, self);
        Ok(())
    }

    /// Reads the EDB [`Program::write_edb`] wrote to `dir` and applies the
    /// simple design's class hierarchy analysis ([`Program::apply_cha_k1`]),
    /// which its rules do first and the port's rules leave to whatever builds
    /// the program.
    pub fn read_edb(dir: impl AsRef<FsPath>) -> io::Result<Program> {
        let mut prog = Program::read_edb_as_written(dir)?;
        prog.apply_cha_k1();
        Ok(prog)
    }

    /// Reads the EDB [`Program::write_edb`] wrote to `dir`, row for row. Every
    /// relation's file must exist; other files (the path set, a relation
    /// dump's derived relations) are ignored.
    ///
    /// Every procedure and statement name is numbered first, in name order
    /// ([`names::NameTable::number_in_order`]), so on a fresh name table
    /// ([`names::reset_names`]) the ids follow the simple design's order.
    pub fn read_edb_as_written(dir: impl AsRef<FsPath>) -> io::Result<Program> {
        let dir = dir.as_ref();
        let mut texts = Vec::with_capacity(EDB_RELATIONS.len());
        for name in EDB_RELATIONS {
            let file = dir.join(format!("{name}.{EXTENSION}"));
            let text = fs::read_to_string(&file)?;
            texts.push((file, text));
        }
        let (mut functions, mut statements) = (Vec::new(), Vec::new());
        {
            let mut texts = texts.iter();
            macro_rules! collect_all {
                ([] $($name:ident($($ty:ident),*)),* $(,)?) => {$(
                    let (file, text) = texts.next().expect("a file per relation");
                    collect_names::<($(codec::$ty,)*)>(file, text, &mut functions, &mut statements)?;
                )*};
            }
            edb_relations!(collect_all);
        }
        names::names().number_in_order(functions, statements);
        let mut prog = Program::default();
        let mut texts = texts.iter();
        macro_rules! read_all {
            ([] $($name:ident($($ty:ident),*)),* $(,)?) => {$(
                let (file, text) = texts.next().expect("a file per relation");
                prog.$name = read_rows::<($(codec::$ty,)*)>(file, text)?;
            )*};
        }
        edb_relations!(read_all);
        Ok(prog)
    }
}

/// Writes `paths` to `dir/path_set.tsv`, one suffix per line, sorted.
pub fn write_path_set(
    dir: impl AsRef<FsPath>,
    paths: impl IntoIterator<Item = Path>,
) -> io::Result<()> {
    let dir = dir.as_ref();
    fs::create_dir_all(dir)?;
    let lines = paths
        .into_iter()
        .map(|suffix| {
            let mut s = String::new();
            put_path(&mut s, suffix);
            s
        })
        .collect();
    fs::write(dir.join(PATH_SET_FILE), join_sorted_lines(lines))
}

/// Reads the path set [`write_path_set`] wrote to `dir`: its suffixes, in the
/// file's order, each in ctadl's normal form.
pub fn read_path_set(dir: impl AsRef<FsPath>) -> io::Result<Vec<Path>> {
    let file = dir.as_ref().join(PATH_SET_FILE);
    let text = fs::read_to_string(&file)?;
    text.split_terminator('\n')
        .enumerate()
        .map(|(n, line)| parse_path(line).map_err(|e| bad_data(&file, n, e)))
        .collect()
}

impl HybridAnalysis {
    /// Writes every relation of the analysis to `dir/<relation>.tsv`,
    /// creating `dir` if needed: the EDB as the analysis holds it (in the
    /// EDB's notation, [`write_edb_relations!`]), every derived relation
    /// ([`write_relation`]), and `path_set` as [`write_path_set`] writes it.
    /// See the module docs for the format.
    pub fn write_relations(&self, dir: impl AsRef<FsPath>) -> io::Result<()> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        write_edb_relations!(dir, self);
        // Every derived relation of the `ascent!` program, in declaration
        // order.
        macro_rules! write_derived {
            ($($name:ident),* $(,)?) => {
                $(write_relation(dir, stringify!($name), &self.$name)?;)*
            };
        }
        write_derived!(
            eff_direct,
            critical,
            known_proc,
            crit_origin,
            call_crit,
            load_crit,
            store_crit,
            index_crit,
            intent_crit,
            delivery_arg,
            crit_sig,
            decisive_slot,
            decisive_key,
            formal_ty,
            edge,
            points,
            path_used,
            edge_at_offset,
            call_in,
            pub_root,
            out_root,
            pub_edge,
            pub_points,
            call_site,
            arg_points,
            demand,
            demand_arg,
            witness,
            witness_const,
            witness_alloc,
            resolve,
            intent_str,
            index_acc,
            raw,
            global_frame,
            frame_key,
            frame_offset_key,
            global_store,
            open_guard,
            guard_alt,
            deep_on,
            deep_summary,
            deep_assign,
            deep_str_at,
            deep_under,
            deep_above,
            deep_out,
            site_out,
            site_nest,
            site_dst,
        );
        let [(paths,)] = &self.path_set[..] else {
            panic!("path_set holds {} rows, not one", self.path_set.len());
        };
        write_path_set(dir, paths.iter())
    }
}

/// Writes `rows` to `dir/<name>.tsv`, each row in its columns' notation, sorted
/// by its text. `dir` must exist.
pub fn write_relation<R: DumpRow>(dir: &FsPath, name: &str, rows: &[R]) -> io::Result<()> {
    let lines = rows
        .iter()
        .map(|r| {
            let mut s = String::new();
            r.put_row(&mut s);
            s
        })
        .collect();
    write_lines(dir, name, lines)
}

/// Writes `rows` to `dir/<name>.tsv` through the codecs `C`, sorted.
#[doc(hidden)]
pub fn write_relation_as<C: CodecRow>(dir: &FsPath, name: &str, rows: &[C::T]) -> io::Result<()> {
    let lines = rows
        .iter()
        .map(|r| {
            let mut s = String::new();
            C::put_row(r, &mut s);
            s
        })
        .collect();
    write_lines(dir, name, lines)
}

fn write_lines(dir: &FsPath, name: &str, lines: Vec<String>) -> io::Result<()> {
    fs::write(
        dir.join(format!("{name}.{EXTENSION}")),
        join_sorted_lines(lines),
    )
}

fn join_sorted_lines(mut lines: Vec<String>) -> String {
    lines.sort();
    let mut text = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for l in lines {
        text.push_str(&l);
        text.push('\n');
    }
    text
}

fn collect_names<C: CodecRow>(
    file: &FsPath,
    text: &str,
    functions: &mut Vec<String>,
    statements: &mut Vec<String>,
) -> io::Result<()> {
    for (n, line) in text.split_terminator('\n').enumerate() {
        let cols: Vec<&str> = line.split('\t').collect();
        C::names_in(&cols, functions, statements).map_err(|e| bad_data(file, n, e))?;
    }
    Ok(())
}

fn read_rows<C: CodecRow>(file: &FsPath, text: &str) -> io::Result<Vec<C::T>> {
    text.split_terminator('\n')
        .enumerate()
        .map(|(n, line)| {
            let cols: Vec<&str> = line.split('\t').collect();
            C::get_row(&cols).map_err(|e| bad_data(file, n, e))
        })
        .collect()
}

fn bad_data(file: &FsPath, n: usize, e: String) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}:{}: {e}", file.display(), n + 1),
    )
}

// =========================================================================
// The EDB's codecs
// =========================================================================

/// How an EDB column is written and read. One ctadl type can stand for two of
/// the EDB's column types, which are written differently (a variable and a
/// root are both a [`FlowVariable`]), so the EDB's columns are written by
/// these rather than by their type's [`Column`].
pub trait Codec {
    type T;
    fn put(v: &Self::T, out: &mut String);
    fn get(s: &str) -> Result<Self::T, String>;
    /// Adds the procedure or statement name `s` holds, if it is one.
    fn names_in(
        s: &str,
        functions: &mut Vec<String>,
        statements: &mut Vec<String>,
    ) -> Result<(), String> {
        let _ = (s, functions, statements);
        Ok(())
    }
}

/// A row of [`Codec`]s.
pub trait CodecRow {
    type T;
    fn put_row(row: &Self::T, out: &mut String);
    fn get_row(cols: &[&str]) -> Result<Self::T, String>;
    fn names_in(
        cols: &[&str],
        functions: &mut Vec<String>,
        statements: &mut Vec<String>,
    ) -> Result<(), String>;
}

/// The EDB's column types, each a [`Codec`].
pub mod codec {
    use super::*;

    macro_rules! codecs {
        ($($(#[$m:meta])* $name:ident: $t:ty),* $(,)?) => {$(
            $(#[$m])*
            pub struct $name;
        )*};
    }

    codecs! {
        /// A procedure name.
        Proc: FunctionId,
        /// A statement name.
        Stmt: InsnId,
        /// A variable name: a local.
        Var: FlowVariable,
        /// A constant.
        Const: Str,
        /// An allocation site's name.
        Alloc: CallTargetObject,
        /// A type's name.
        Type: CallTargetObject,
        /// A signature's name.
        Sig: CallDispatchKey,
        /// A statement's line.
        Line: usize,
        /// An argument slot.
        ArgIdx: i16,
        /// A result slot.
        RetIdx: i16,
        /// An `assign` side's root.
        Root: FlowVariable,
        /// An accessor path.
        Path: crate::ir::Path,
        /// An intent kind.
        IntentKind: crate::ir::IntentKind,
        /// A formal type.
        FormalType: crate::ir::FormalType,
    }

    impl Codec for Proc {
        type T = FunctionId;
        fn put(v: &FunctionId, out: &mut String) {
            put_name(out, &names::names().function_name(*v));
        }
        fn get(s: &str) -> Result<FunctionId, String> {
            unesc(s).map(|n| names::proc_(&n))
        }
        fn names_in(
            s: &str,
            functions: &mut Vec<String>,
            _: &mut Vec<String>,
        ) -> Result<(), String> {
            functions.push(unesc(s)?);
            Ok(())
        }
    }

    impl Codec for Stmt {
        type T = InsnId;
        fn put(v: &InsnId, out: &mut String) {
            put_name(out, &names::names().statement_name(*v));
        }
        fn get(s: &str) -> Result<InsnId, String> {
            unesc(s).map(|n| names::stmt(&n))
        }
        fn names_in(
            s: &str,
            _: &mut Vec<String>,
            statements: &mut Vec<String>,
        ) -> Result<(), String> {
            statements.push(unesc(s)?);
            Ok(())
        }
    }

    impl Codec for Var {
        type T = FlowVariable;
        /// A local is its name. Any other variable, which only a program a
        /// front end loaded may hold here, is written as a root of an access
        /// path in the global frame.
        fn put(v: &FlowVariable, out: &mut String) {
            match v.as_local() {
                Some(n) => put_name(out, n.as_str()),
                None => put_base(out, names::cx(GLOBAL_FRAME), v),
            }
        }
        fn get(s: &str) -> Result<FlowVariable, String> {
            unesc(s).map(|n| names::var(&n))
        }
    }

    impl Codec for Const {
        type T = Str;
        fn put(v: &Str, out: &mut String) {
            put_name(out, v.as_str());
        }
        fn get(s: &str) -> Result<Str, String> {
            unesc(s).map(|n| names::cnst(&n))
        }
    }

    impl Codec for Alloc {
        type T = CallTargetObject;
        fn put(v: &CallTargetObject, out: &mut String) {
            put_name(out, &names::object_name(*v));
        }
        fn get(s: &str) -> Result<CallTargetObject, String> {
            unesc(s).map(|n| names::alloc(&n))
        }
    }

    impl Codec for Type {
        type T = CallTargetObject;
        fn put(v: &CallTargetObject, out: &mut String) {
            put_name(out, &names::object_name(*v));
        }
        fn get(s: &str) -> Result<CallTargetObject, String> {
            unesc(s).map(|n| names::ty(&n))
        }
    }

    impl Codec for Sig {
        type T = CallDispatchKey;
        fn put(v: &CallDispatchKey, out: &mut String) {
            put_name(out, &names::sig_name(*v));
        }
        fn get(s: &str) -> Result<CallDispatchKey, String> {
            unesc(s).map(|n| names::sig(&n))
        }
    }

    impl Codec for Line {
        type T = usize;
        fn put(v: &usize, out: &mut String) {
            out.push_str(&v.to_string());
        }
        fn get(s: &str) -> Result<usize, String> {
            s.parse().map_err(|e| format!("{s:?} is not a usize: {e}"))
        }
    }

    impl Codec for ArgIdx {
        type T = i16;
        fn put(v: &i16, out: &mut String) {
            out.push_str(&Slot(*v).to_string());
        }
        fn get(s: &str) -> Result<i16, String> {
            let n: u64 = s.parse().map_err(|e| format!("{s:?} is not a slot: {e}"))?;
            Slot::from_number(n)
                .map(|slot| slot.0)
                .ok_or_else(|| format!("{s:?} is not a slot ctadl can hold"))
        }
    }

    impl Codec for RetIdx {
        type T = i16;
        fn put(v: &i16, out: &mut String) {
            out.push_str(&v.to_string());
        }
        fn get(s: &str) -> Result<i16, String> {
            let n: u16 = s
                .parse()
                .map_err(|e| format!("{s:?} is not a result slot: {e}"))?;
            i16::try_from(n).map_err(|e| format!("{s:?} is not a result slot: {e}"))
        }
    }

    impl Codec for Root {
        type T = FlowVariable;
        fn put(v: &FlowVariable, out: &mut String) {
            put_base(out, names::cx(GLOBAL_FRAME), v);
        }
        fn get(s: &str) -> Result<FlowVariable, String> {
            let Some(rest) = s.strip_prefix('$') else {
                return Ok(names::var(&unesc(s)?));
            };
            let dot =
                last_unescaped(rest, '.').ok_or_else(|| format!("{s:?}: a global needs `$C.f`"))?;
            Ok(names::global(
                &unesc(&rest[..dot])?,
                &unesc(&rest[dot + 1..])?,
            ))
        }
    }

    impl Codec for Path {
        type T = crate::ir::Path;
        fn put(v: &crate::ir::Path, out: &mut String) {
            put_path(out, *v);
        }
        fn get(s: &str) -> Result<crate::ir::Path, String> {
            parse_path(s)
        }
    }

    impl Codec for IntentKind {
        type T = crate::ir::IntentKind;
        fn put(v: &crate::ir::IntentKind, out: &mut String) {
            out.push_str(&format!("{v:?}"));
        }
        fn get(s: &str) -> Result<crate::ir::IntentKind, String> {
            use crate::ir::IntentKind as K;
            Ok(match s {
                "Activity" => K::Activity,
                "Receiver" => K::Receiver,
                "StartedService" => K::StartedService,
                "BoundService" => K::BoundService,
                _ => return Err(format!("{s:?} is not an IntentKind")),
            })
        }
    }

    impl Codec for FormalType {
        type T = crate::ir::FormalType;
        fn put(v: &crate::ir::FormalType, out: &mut String) {
            out.push_str(&format!("{v:?}"));
        }
        fn get(s: &str) -> Result<crate::ir::FormalType, String> {
            use crate::ir::FormalType as F;
            Ok(match s {
                "Copied" => F::Copied,
                "Shared" => F::Shared,
                "SharedFields" => F::SharedFields,
                _ => return Err(format!("{s:?} is not a FormalType")),
            })
        }
    }
}

macro_rules! tuple_rows {
    ($n:literal: $($t:ident $i:tt),+) => {
        impl<$($t: Codec),+> CodecRow for ($($t,)+) {
            type T = ($($t::T,)+);
            fn put_row(row: &Self::T, out: &mut String) {
                let mut first = true;
                $(
                    if !std::mem::take(&mut first) {
                        out.push('\t');
                    }
                    $t::put(&row.$i, out);
                )+
            }
            fn get_row(cols: &[&str]) -> Result<Self::T, String> {
                if cols.len() != $n {
                    return Err(format!("{} columns, expected {}", cols.len(), $n));
                }
                Ok(($($t::get(cols[$i]).map_err(|e| format!("column {}: {e}", $i + 1))?,)+))
            }
            fn names_in(cols: &[&str], functions: &mut Vec<String>, statements: &mut Vec<String>) -> Result<(), String> {
                if cols.len() != $n {
                    return Err(format!("{} columns, expected {}", cols.len(), $n));
                }
                $($t::names_in(cols[$i], functions, statements)
                    .map_err(|e| format!("column {}: {e}", $i + 1))?;)+
                Ok(())
            }
        }

        impl<$($t: Column),+> DumpRow for ($($t,)+) {
            fn put_row(&self, out: &mut String) {
                let holder = None$(.or_else(|| self.$i.holder()))+.unwrap_or(GLOBAL_FRAME);
                let cx = names::cx(holder);
                let mut first = true;
                $(
                    if !std::mem::take(&mut first) {
                        out.push('\t');
                    }
                    self.$i.put(cx, out);
                )+
            }
        }
    };
}

tuple_rows!(1: A 0);
tuple_rows!(2: A 0, B 1);
tuple_rows!(3: A 0, B 1, C 2);
tuple_rows!(4: A 0, B 1, C 2, D 3);
tuple_rows!(5: A 0, B 1, C 2, D 3, E 4);

// =========================================================================
// Relation rows
// =========================================================================

/// A relation's row, written as its columns joined by TAB. Every tuple of up
/// to five [`Column`]s is one; its holder is its first column with one.
pub trait DumpRow {
    fn put_row(&self, out: &mut String);
}

/// A column value of a relation dump, written in its notation (see the module
/// docs) in `cx`, whose holder is the row's.
pub trait Column {
    /// The procedure this column makes the row's holder: a procedure column's
    /// own value.
    fn holder(&self) -> Option<FunctionId> {
        None
    }
    fn put(&self, cx: Cx<'_>, out: &mut String);
}

impl Column for FunctionId {
    fn holder(&self) -> Option<FunctionId> {
        Some(*self)
    }
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.function(*self));
    }
}

impl Column for InsnId {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.statement(cx.holder, *self));
    }
}

/// A root of an access path.
impl Column for FlowVariable {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_base(out, cx, self);
    }
}

/// A deep-read site, as the root it is.
impl Column for DeepResultId {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_base(out, cx, &FlowVariable::site(*self));
    }
}

/// The deep-read rules' gate: its presence is the row.
impl Column for DeepOn {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str("on");
    }
}

impl Column for Path {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_path(out, *self);
    }
}

impl Column for AccessPath {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_access_path(out, cx, self);
    }
}

impl Column for PtVal {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_pt_val(out, cx, self);
    }
}

impl Column for PathSegment {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_accessor(out, self);
    }
}

/// An argument or result slot.
impl Column for i16 {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&Slot(*self).to_string());
    }
}

impl Column for usize {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&self.to_string());
    }
}

impl Column for i64 {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&self.to_string());
    }
}

impl Column for FormalType {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&format!("{self:?}"));
    }
}

impl Column for IntentKind {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&format!("{self:?}"));
    }
}

impl Column for CallDispatchKey {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.signature(*self));
    }
}

impl Column for CallTargetObject {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.object(*self));
    }
}

/// A constant.
impl Column for Str {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_name(out, self.as_str());
    }
}

/// A field.
impl Column for Symbol {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_name(out, self);
    }
}

impl<T: Column> Column for Option<T> {
    fn holder(&self) -> Option<FunctionId> {
        self.as_ref().and_then(Column::holder)
    }
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        match self {
            None => out.push_str("None"),
            Some(v) => {
                out.push_str("Some(");
                v.put(cx, out);
                out.push(')');
            }
        }
    }
}

impl Column for Guard {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_guard(out, cx, self);
    }
}

/// Written as a guard's outcomes.
impl Column for Classes {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_classes(out, cx, self.as_slice());
    }
}

impl Column for Cond {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_cond(out, cx, self);
    }
}

impl Column for Conds {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        let conds: Vec<&Cond> = self.iter().collect();
        out.push('{');
        put_sorted(out, &conds, " | ", |o, c| put_cond(o, cx, c));
        out.push('}');
    }
}

impl Column for Fact {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        match self {
            Fact::Edge(a, b) => {
                put_access_path(out, cx, a);
                out.push_str(" ⊇ ");
                put_access_path(out, cx, b);
            }
            Fact::Points(a, v) => {
                put_access_path(out, cx, a);
                out.push_str(" ∋ ");
                put_pt_val(out, cx, v);
            }
        }
    }
}

impl Column for Decision {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        match self {
            Decision::Call(p) => put_name(out, &cx.names.function(*p)),
            Decision::Index(a) => put_accessor(out, a),
        }
    }
}

// =========================================================================
// Columns: writing
// =========================================================================

/// Appends `s` escaped: `\`, TAB, LF and CR always, each of `specials`, and
/// the first character when `escape_first`. The empty string is `\e`.
fn esc(out: &mut String, s: &str, specials: &[char], escape_first: bool) {
    if s.is_empty() {
        out.push_str("\\e");
        return;
    }
    for (i, c) in s.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if specials.contains(&c) || (i == 0 && escape_first) => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
}

/// Appends the name `s`, escaped with no specials.
pub fn put_name(out: &mut String, s: &str) {
    esc(out, s, &[], false);
}

/// A local's name, which never starts with an unescaped `$`.
pub fn put_local(out: &mut String, v: &str) {
    esc(out, v, &[], v.starts_with('$'));
}

/// `$C.f`.
fn put_global(out: &mut String, t: &str, f: &str) {
    out.push('$');
    put_name(out, t);
    out.push('.');
    esc(out, f, &['.'], false);
}

/// Appends one accessor.
pub fn put_accessor(out: &mut String, a: &PathSegment) {
    match a {
        PathSegment::Field(f) => {
            out.push('.');
            esc(out, f, &['.', '['], f.starts_with('#') || &**f == "deref");
        }
        PathSegment::Index(c) => {
            out.push('[');
            esc(out, c, &[']'], &**c == "π");
            out.push(']');
        }
        PathSegment::IndexUnknown => out.push_str("[π]"),
        PathSegment::Offset(Offset(k)) => {
            out.push_str(".[");
            out.push_str(&k.to_string());
            out.push(']');
        }
        PathSegment::Deref => out.push_str(".deref"),
        PathSegment::Value => out.push_str(".#value"),
    }
}

/// Appends a path's accessors.
pub fn put_path(out: &mut String, p: Path) {
    for a in p.iter() {
        put_accessor(out, a);
    }
}

/// Appends a root of an access path, in `cx`.
pub fn put_base(out: &mut String, cx: Cx<'_>, b: &FlowVariable) {
    match b.base() {
        Base::Var(v) => put_local(out, &cx.names.variable(v)),
        Base::Param(i) => {
            out.push_str(&format!("par_{}@", Slot(i)));
            put_name(out, &cx.names.function(cx.holder));
        }
        Base::Ret(i) => {
            if i == 0 {
                out.push_str("ret@");
            } else {
                out.push_str(&format!("ret{i}@"));
            }
            put_name(out, &cx.names.function(cx.holder));
        }
        Base::Arg(s, i) => {
            out.push('⟨');
            put_name(out, &cx.names.statement(cx.holder, s));
            out.push_str(&format!("⟩:arg{}", Slot(i)));
        }
        Base::ArgRet(s, i) => {
            out.push('⟨');
            put_name(out, &cx.names.statement(cx.holder, s));
            if i == 0 {
                out.push_str("⟩:res");
            } else {
                out.push_str(&format!("⟩:res{i}"));
            }
        }
        Base::Global(g) => {
            let (t, f) = names::global_parts(g);
            put_global(out, &t, &f);
        }
        // Not in the simple design's notation, which has no deep reads: by its key, as
        // ctadl's dump prints a site, since ids follow the order the run found the sites.
        Base::Site(s) => {
            let (q, y, d) = *s.get();
            out.push_str("site<");
            put_name(out, &cx.names.function(q));
            out.push(' ');
            put_access_path(out, Cx::new(cx.names, q), &AccessPath::with_accessors(y, d));
            out.push('>');
        }
    }
}

/// Appends an access path, in `cx`.
pub fn put_access_path(out: &mut String, cx: Cx<'_>, w: &AccessPath) {
    put_base(out, cx, &w.base);
    put_path(out, w.accessors);
}

/// Appends a points-to value, in `cx`.
pub fn put_pt_val(out: &mut String, cx: Cx<'_>, v: &PtVal) {
    match v {
        PtVal::Path(w) => put_access_path(out, cx, w),
        PtVal::Tag(l) => {
            out.push('{');
            put_name(out, &cx.names.object(*l));
            out.push('}');
        }
        PtVal::Const(c) => {
            out.push('{');
            put_name(out, c.as_str());
            out.push('}');
        }
    }
}

/// `items` each written by `put`, sorted by their text and joined by `sep`.
pub fn put_sorted<T>(out: &mut String, items: &[T], sep: &str, put: impl Fn(&mut String, &T)) {
    let mut texts: Vec<String> = items
        .iter()
        .map(|t| {
            let mut s = String::new();
            put(&mut s, t);
            s
        })
        .collect();
    texts.sort();
    out.push_str(&texts.join(sep));
}

/// A guard's outcomes, given by their names: the one name, or `{a, b, ...}`
/// sorted.
pub fn put_outcomes<T: AsRef<str>>(out: &mut String, items: &[T]) {
    match items {
        [one] => put_name(out, one.as_ref()),
        many => {
            out.push('{');
            put_sorted(out, many, ", ", |o, t| put_name(o, t.as_ref()));
            out.push('}');
        }
    }
}

/// Appends a guard, in `cx`.
fn put_guard(out: &mut String, cx: Cx<'_>, g: &Guard) {
    match g {
        Guard::Class { recv, classes } => {
            put_access_path(out, cx, recv);
            out.push_str(" : ");
            put_classes(out, cx, classes.as_slice());
        }
        Guard::IndexConst { index, values } => {
            put_access_path(out, cx, index);
            out.push_str(" ∋ ");
            let names: Vec<&str> = values.as_slice().iter().map(Str::as_str).collect();
            put_outcomes(out, &names);
        }
        Guard::IndexAlloc { index } => {
            put_access_path(out, cx, index);
            out.push_str(" ∋ new");
        }
    }
}

/// Appends classes as a guard's outcomes, in `cx`.
fn put_classes(out: &mut String, cx: Cx<'_>, classes: &[CallTargetObject]) {
    let names: Vec<_> = classes.iter().map(|t| cx.names.object(*t)).collect();
    put_outcomes(out, &names);
}

/// Appends a condition, in `cx`.
fn put_cond(out: &mut String, cx: Cx<'_>, c: &Cond) {
    if c.is_always() {
        out.push_str("true");
    } else {
        put_sorted(out, c.guards(), " ∧ ", |o, g| put_guard(o, cx, g));
    }
}

/// `v` printed with [`Show`] in `cx`, for a [`Column`] impl that needs no
/// escapes.
pub fn shown<T: Show + ?Sized>(v: &T, cx: Cx<'_>) -> String {
    v.show(cx).to_string()
}

// =========================================================================
// Columns: reading
// =========================================================================

/// Decodes the escapes of the module docs.
fn unesc(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('e') => {}
            Some(c) => out.push(c),
            None => return Err(format!("{s:?} ends in a lone `\\`")),
        }
    }
    Ok(out)
}

/// The byte offset of the last `c` in `s` that no `\` escapes.
fn last_unescaped(s: &str, c: char) -> Option<usize> {
    let mut last = None;
    let mut it = s.char_indices();
    while let Some((i, d)) = it.next() {
        if d == '\\' {
            it.next();
        } else if d == c {
            last = Some(i);
        }
    }
    last
}

/// The raw (still escaped) text of `s` up to the first unescaped character
/// in `stops`, and the rest of `s`, starting at that character (empty at the
/// end).
fn split_at_unescaped<'a>(s: &'a str, stops: &[char]) -> (&'a str, &'a str) {
    let mut it = s.char_indices();
    while let Some((i, d)) = it.next() {
        if d == '\\' {
            it.next();
        } else if stops.contains(&d) {
            return (&s[..i], &s[i..]);
        }
    }
    (s, "")
}

fn parse_path(s: &str) -> Result<Path, String> {
    let mut out = Vec::new();
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix(".[") {
            let (k, r) = r
                .split_once(']')
                .ok_or_else(|| format!("{s:?}: an offset has no `]`"))?;
            let k = k.parse().map_err(|e| format!("{s:?}: offset {k:?}: {e}"))?;
            out.push(PathSegment::Offset(Offset(k)));
            rest = r;
        } else if let Some(r) = rest.strip_prefix('.') {
            let (raw, r) = split_at_unescaped(r, &['.', '[']);
            out.push(match raw {
                "deref" => PathSegment::Deref,
                "#value" => PathSegment::Value,
                _ => {
                    let f = unesc(raw)?;
                    if f.is_empty() {
                        return Err(format!("{s:?}: ctadl has no empty field"));
                    }
                    PathSegment::Field(Symbol::from(f.as_str()))
                }
            });
            rest = r;
        } else if let Some(r) = rest.strip_prefix('[') {
            let (raw, r) = split_at_unescaped(r, &[']']);
            let r = r
                .strip_prefix(']')
                .ok_or_else(|| format!("{s:?}: an index has no `]`"))?;
            out.push(match raw {
                "π" => PathSegment::IndexUnknown,
                _ => PathSegment::Index(Symbol::from(unesc(raw)?.as_str())),
            });
            rest = r;
        } else {
            return Err(format!("{s:?}: an accessor starts with `.` or `[`"));
        }
    }
    Ok(Path::from_accesses(out))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use super::*;
    use crate::ir::{CALLEE_SLOT, INTENT_SLOT};

    /// A fresh directory under the temporary directory, for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("simple-dump-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn figure1() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/parity/figure1")
    }

    /// Figure 1's EDB, as the simple design wrote it, reads into a program
    /// that `validate` accepts and writes back byte for byte.
    #[test]
    fn reads_the_s_edb_format() {
        let summary = Program::default().relation_sizes_summary();
        let declared: BTreeSet<&str> = summary
            .lines()
            .filter_map(|line| line.split_once(" size: "))
            .map(|(name, _)| name.trim())
            .collect();
        assert_eq!(
            declared,
            EDB_RELATIONS.iter().copied().collect(),
            "edb_relations does not list exactly the edb schema"
        );

        names::reset_names();
        let edb = figure1().join("edb");
        let prog = Program::read_edb_as_written(&edb).unwrap();
        prog.validate().unwrap();
        let dir = scratch("figure1");
        prog.write_edb(&dir).unwrap();
        for name in EDB_RELATIONS {
            let file = format!("{name}.{EXTENSION}");
            assert_eq!(
                fs::read_to_string(dir.join(&file)).unwrap(),
                fs::read_to_string(edb.join(&file)).unwrap(),
                "{file}"
            );
        }
        let paths = read_path_set(&edb).unwrap();
        write_path_set(&dir, paths).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(PATH_SET_FILE)).unwrap(),
            fs::read_to_string(edb.join(PATH_SET_FILE)).unwrap()
        );
        fs::remove_dir_all(&dir).unwrap();

        // Procedures are numbered in name order.
        let bar1 = names::proc_("FacadeImpl.bar1");
        assert!(bar1 < names::proc_("FacadeImpl.foo"));
        assert!(names::proc_("Y.poly") < names::proc_("Z.poly"));

        // `L25`'s `poly(Obj)` has two targets, so it stays critical.
        let read = Program::read_edb(&edb).unwrap();
        read.validate().unwrap();
        assert_eq!(read.virtual_call, prog.virtual_call);
        assert_eq!(read.direct_call, prog.direct_call);
        assert_eq!(read.virtual_call.len(), 1);
    }

    fn row(r: &dyn DumpRow) -> String {
        let mut s = String::new();
        r.put_row(&mut s);
        s
    }

    /// Asserts that `line` is a row of `relation` in the simple design's
    /// dump `fixture`.
    fn assert_dumped(fixture: &str, relation: &str, line: &str) {
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/parity")
            .join(fixture)
            .join("relations")
            .join(format!("{relation}.{EXTENSION}"));
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.lines().any(|l| l == line),
            "{line:?} is not a row of {}",
            file.display()
        );
    }

    /// Guards, conditions and facts are written as the simple design wrote
    /// Figure 1's relations, except that a dispatch guard names the
    /// receiver's classes where the simple design named the callee: those
    /// lines are checked against the text, not against its dump.
    #[test]
    fn guards_conditions_and_facts_are_written_as_in_figure1s_dump() {
        names::reset_names();
        let [foo, mid, bar1, y, z] = [
            "FacadeImpl.foo",
            "FacadeImpl.mid",
            "FacadeImpl.bar1",
            "Y.poly",
            "Z.poly",
        ]
        .map(names::proc_);
        let [l25, l28, l31b] = ["L25", "L28", "L31b"].map(names::stmt);
        let [ty, tz] = ["Y", "Z"].map(names::ty);
        let to = |recv, class| Guard::class_is(recv, class);
        let when = |g| Conds::single(Cond::from_guards([g]));

        let line = row(&(bar1, to(AccessPath::arg(l31b, 1), ty)));
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:arg1 : Y");

        let line = row(&(
            mid,
            to(AccessPath::arg(l28, 1), tz),
            Some(to(AccessPath::param(1), tz)),
            Conds::always(),
        ));
        assert_eq!(
            line,
            "FacadeImpl.mid\t⟨L28⟩:arg1 : Z\tSome(par_1@FacadeImpl.mid : Z)\t{true}"
        );
        let line = row(&(
            bar1,
            to(AccessPath::arg(l31b, 1), ty),
            None::<Guard>,
            Conds::always(),
        ));
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:arg1 : Y\tNone\t{true}");

        let line = row(&(foo, l25, z, when(to(AccessPath::param(1), tz))));
        assert_eq!(line, "FacadeImpl.foo\tL25\tZ.poly\t{par_1@FacadeImpl.foo : Z}");

        let l14 = PtVal::Tag(names::alloc("l14"));
        let line = row(&(
            bar1,
            Fact::Points(AccessPath::arg_ret(l31b), l14),
            Cond::from_guards([to(AccessPath::arg(l31b, 1), tz)]),
        ));
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:res ∋ {l14}\t⟨L31b⟩:arg1 : Z");
        let line = row(&(
            bar1,
            Fact::Edge(AccessPath::arg_ret(l31b), AccessPath::arg(l31b, 2)),
            Cond::always(),
        ));
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:res ⊇ ⟨L31b⟩:arg2\ttrue");
        assert_dumped("figure1", "raw", &line);

        let line = row(&(foo, Decision::Call(y)));
        assert_eq!(line, "FacadeImpl.foo\tY.poly");
    }

    /// Conjunctions and alternatives are written sorted by their text, not
    /// in the order they are held (ids here are out of name order), and
    /// index guards as the simple design wrote them.
    #[test]
    fn conditions_are_written_sorted_by_their_text() {
        names::reset_names();
        let [d, c, b, a] = ["polyD", "polyC", "polyB", "polyA"].map(names::ty);
        let foo = names::proc_("foo");
        let to = |class| Guard::class_is(AccessPath::param(0), class);
        let conds = Conds::from_conds([c, b, a].map(|x| Cond::from_guards([to(d), to(x)])));
        let line = row(&(
            foo,
            AccessPath::ret().field("dst"),
            AccessPath::param(1).field("src"),
            conds,
        ));
        assert_eq!(
            line,
            "foo\tret@foo.dst\tpar_1@foo.src\t{par_0@foo : polyA ∧ par_0@foo : polyD \
             | par_0@foo : polyB ∧ par_0@foo : polyD | par_0@foo : polyC ∧ par_0@foo : polyD}"
        );

        let go = names::proc_("go");
        let has = |w: AccessPath, v: &str| Guard::index_is(w, names::cnst(v));
        let line = row(&(
            go,
            names::stmt("G1"),
            names::proc_("R1.onReceive"),
            Conds::single(Cond::from_guards([
                has(AccessPath::param(0).field("<type>"), "image/png"),
                has(AccessPath::param(0).field("<action>"), "A"),
            ])),
        ));
        assert_eq!(
            line,
            "go\tG1\tR1.onReceive\t{par_0@go.<action> ∋ A ∧ par_0@go.<type> ∋ image/png}"
        );
        assert_dumped("intent_filter_conjunction", "resolve", &line);

        let line = row(&(
            go,
            names::stmt("G2"),
            names::proc_("R.onCreate"),
            Conds::from_conds([
                Cond::from_guards([has(AccessPath::param(1), "LR;")]),
                Cond::from_guards([has(AccessPath::param(0).field("<component>"), "LR;")]),
            ]),
        ));
        assert_eq!(
            line,
            "go\tG2\tR.onCreate\t{par_0@go.<component> ∋ LR; | par_1@go ∋ LR;}"
        );
        assert_dumped("intent_component_string", "resolve", &line);

        let get_p = names::proc_("getP");
        let line = row(&(
            get_p,
            names::stmt("L2"),
            PathSegment::IndexUnknown,
            Conds::single(Cond::from_guards([Guard::index_alloc(AccessPath::param(
                2,
            ))])),
        ));
        assert_eq!(line, "getP\tL2\t[π]\t{par_2@getP ∋ new}");
        assert_dumped("index_alloc", "index_acc", &line);
        assert_eq!(
            row(&(get_p, Decision::Index(PathSegment::IndexUnknown))),
            "getP\t[π]"
        );

        // Several outcomes are written in braces, sorted by name.
        let line = row(&(
            foo,
            Guard::class_any(AccessPath::param(1), [d, a]),
            Guard::index_any(AccessPath::param(2), [names::cnst("b"), names::cnst("a")]),
        ));
        assert_eq!(line, "foo\tpar_1@foo : {polyA, polyD}\tpar_2@foo ∋ {a, b}");
        assert_eq!(row(&(foo, Conds::default())), "foo\t{}");
    }

    #[test]
    fn names_and_paths_round_trip_through_the_codecs() {
        fn round<C: Codec>(s: &str) {
            let v = C::get(s).unwrap();
            let mut out = String::new();
            C::put(&v, &mut out);
            assert_eq!(out, s);
        }
        for s in ["s\\t1\\\\", "\\e", "a\\nb\\rc"] {
            round::<codec::Stmt>(s);
            round::<codec::Proc>(s);
            round::<codec::Const>(s);
        }
        for s in ["\\$r1", "$com.A$B.f\\.g", "$\\e.\\e", "x@id", "$x::ram.\\e"] {
            round::<codec::Root>(s);
        }
        for s in [
            "",
            ".\\deref.\\#value",
            "[\\π].a\\.b\\[c][π][x\\]y\\\\].[-8].deref.[4]",
            ".f.#value",
            ".\\[]",
        ] {
            round::<codec::Path>(s);
        }
        round::<codec::ArgIdx>("18446744073709551615");
        assert_eq!(codec::ArgIdx::get("18446744073709551615"), Ok(CALLEE_SLOT));
        assert_eq!(codec::ArgIdx::get("18446744073709551614"), Ok(INTENT_SLOT));
        assert!(codec::ArgIdx::get("32766").is_err());
        round::<codec::Sig>("$fnptr");
        round::<codec::Sig>("poly(Obj)");
        assert!(codec::Path::get(".\\e").is_err());
    }
}
