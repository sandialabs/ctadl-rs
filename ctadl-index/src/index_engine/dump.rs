//! `CTADL_DUMP_RELATIONS=<dir>`: writes every relation of the index engine to `<dir>`, one file
//! per relation, once the fixpoint is reached or a limit stops it. `scripts/fact-dump-diff.sh`
//! sorts and compares these dumps to check that two builds derive the same sets.
//!
//! `CTADL_DUMP_FORMAT` picks the files' format. `tsv`, the default, writes `<relation>.tsv`: a row
//! is one line, its columns separated by tabs and escaped as [`push_escaped`] does. `parquet`
//! writes `<relation>.parquet`, zstd-compressed, one string column per column, named `c0`, `c1`,
//! ..., each holding the same text unescaped. Every column is printed by content, never by an
//! intern id: a function by its name, and a string, path or call target by its text. Rows come
//! out in whatever order the engine holds them, which differs between runs; only the sorted file
//! is comparable.
//!
//! Every relation of the program must be written, or [`RelationDump::finish`] panics naming the
//! ones that were not, so a relation added to the rules and not to the engine's list of relations
//! to dump (`ctadl-index-simple`'s `stats.rs`) is caught on its first dump.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use arrow::array::{ArrayRef, StringBuilder};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::{RecordBatch, RecordBatchOptions};
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;

use crate::facts::{
    CallDispatchKey, CallTargetObject, CallTargetObjectKind, DeepResultId, FlowVariable,
    FlowVertex, FormalIndex, FormalType, FunctionId, IdMap, InsnId, IntentKind, IntentPairKind,
    PackedInsnSiteId, Path, Root, Str,
};
use crate::index_engine::path_set::PathSetRef;
use crate::index_engine::site::DeepOn;
use crate::index_engine::{CondMode, IndexConfig, unpack_site};

/// The environment variable that turns the dump on and names its directory.
pub const DUMP_ENV: &str = "CTADL_DUMP_RELATIONS";

/// The environment variable that picks the dump's format: `tsv` (the default) or `parquet`.
pub const DUMP_FORMAT_ENV: &str = "CTADL_DUMP_FORMAT";

/// The rows a parquet dump buffers before writing them out as one row group.
const PARQUET_ROWS_PER_GROUP: usize = 64 * 1024;

/// The bytes of text a parquet dump buffers before writing a row group, whatever its row count. A
/// string column of one row group holds under 2 GiB (arrow's offsets are 32-bit), and a row's
/// conditions can run to many kilobytes. Small under test, so a test can cross it.
const PARQUET_BYTES_PER_GROUP: usize = if cfg!(test) { 1 << 16 } else { 512 << 20 };

/// How a dump writes each relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpFormat {
    Tsv,
    Parquet,
}

impl DumpFormat {
    /// The format `CTADL_DUMP_FORMAT` names, TSV when it is unset.
    fn from_env() -> Self {
        match std::env::var(DUMP_FORMAT_ENV).as_deref() {
            Err(_) | Ok("tsv") => DumpFormat::Tsv,
            Ok("parquet") => DumpFormat::Parquet,
            Ok(other) => panic!("{DUMP_FORMAT_ENV}: {other:?} is not tsv or parquet"),
        }
    }

    fn extension(self) -> &'static str {
        match self {
            DumpFormat::Tsv => "tsv",
            DumpFormat::Parquet => "parquet",
        }
    }
}

/// What a column needs to print itself by content.
pub struct Cx<'a> {
    id_map: Option<&'a IdMap>,
}

impl<'a> Cx<'a> {
    /// `id_map` names function ids.
    pub fn new(id_map: Option<&'a IdMap>) -> Self {
        Cx { id_map }
    }

    fn function(&self, f: FunctionId, out: &mut String) {
        match self.id_map.and_then(|m| m.get_function(f)) {
            Some(name) => out.push_str(name.0.as_ref()),
            // Only a run without an id map (a unit test) gets here.
            None => write!(out, "#{}", f.id).unwrap(),
        }
    }
}

/// One column of a dumped row.
pub trait DumpCol {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String);
}

impl<T: DumpCol + ?Sized> DumpCol for &T {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String) {
        (**self).dump_col(cx, out)
    }
}

macro_rules! dump_display {
    ($($t:ty),*) => {$(
        impl DumpCol for $t {
            fn dump_col(&self, _: &Cx<'_>, out: &mut String) {
                write!(out, "{self}").unwrap()
            }
        }
    )*};
}
dump_display!(
    i64,
    u32,
    String,
    FormalIndex,
    crate::facts::GlobalId,
    FlowVariable,
    FlowVertex,
    Path,
    Str,
    CallDispatchKey
);

macro_rules! dump_debug {
    ($($t:ty),*) => {$(
        impl DumpCol for $t {
            fn dump_col(&self, _: &Cx<'_>, out: &mut String) {
                write!(out, "{self:?}").unwrap()
            }
        }
    )*};
}
dump_debug!(
    FormalType,
    IntentKind,
    IntentPairKind,
    crate::facts::TaintState
);

impl DumpCol for FunctionId {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String) {
        cx.function(*self, out)
    }
}

/// A site by its key, `site<f y.d>`, since ids are numbered in the order an index engine finds the
/// sites.
impl DumpCol for DeepResultId {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String) {
        let (f, y, d) = *self.get();
        out.push_str("site<");
        cx.function(f, out);
        write!(out, " {y}{}>", d.to_dot_string()).unwrap()
    }
}

/// A formal or a global as its `Display`, a site as [`DeepResultId`]'s column.
impl DumpCol for Root {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String) {
        match self.as_site() {
            Some(s) => s.dump_col(cx, out),
            None => write!(out, "{self}").unwrap(),
        }
    }
}

/// The gate's presence is the row; its count of scans is not something the rules derive.
impl DumpCol for DeepOn {
    fn dump_col(&self, _: &Cx<'_>, out: &mut String) {
        out.push_str("on")
    }
}

impl DumpCol for InsnId {
    fn dump_col(&self, _: &Cx<'_>, out: &mut String) {
        write!(out, "{}", self.id).unwrap()
    }
}

impl DumpCol for PackedInsnSiteId {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String) {
        let site = unpack_site(self);
        cx.function(site.func_id, out);
        write!(out, ":{}", site.insn_id.id).unwrap()
    }
}

impl<A: DumpCol, B: DumpCol> DumpCol for (A, B) {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String) {
        self.0.dump_col(cx, out);
        out.push(' ');
        self.1.dump_col(cx, out);
    }
}

impl DumpCol for CallTargetObject {
    fn dump_col(&self, cx: &Cx<'_>, out: &mut String) {
        match self.kind() {
            CallTargetObjectKind::FunctionId(f) => {
                out.push_str("ptr<");
                cx.function(*f, out);
                out.push('>');
            }
            _ => write!(out, "{self}").unwrap(),
        }
    }
}

/// The settings that change what is derived. The limits are left out: they stop a run, and
/// leaving them out lets a stopped run's dump be compared with another's. So is the thread
/// count, which changes how the fixpoint runs, not what it derives. The condition mode is
/// written only when it is not the default, so a DNF dump's config row is `deref_paths=…` alone.
impl DumpCol for IndexConfig {
    fn dump_col(&self, _: &Cx<'_>, out: &mut String) {
        let IndexConfig {
            deref_paths,
            index_timeout: _,
            index_memory_limit: _,
            force_partial: _,
            engine: _,
            fixpoint_threads: _,
            cond_mode,
        } = self;
        write!(out, "deref_paths={deref_paths}").unwrap();
        if *cond_mode != CondMode::default() {
            write!(out, " conds={cond_mode}").unwrap();
        }
    }
}

/// The set's size; its paths are the `paths` relation.
impl DumpCol for PathSetRef {
    fn dump_col(&self, _: &Cx<'_>, out: &mut String) {
        write!(out, "{} paths", self.0.len()).unwrap()
    }
}

/// A whole row: a tuple of columns.
pub trait DumpRow {
    /// The row as one TSV line, without its newline.
    fn dump_row(&self, cx: &Cx<'_>, out: &mut String);

    /// Each column's text, unescaped, in `cols[0..n]`, `n` the row's arity. Reuses the strings
    /// `cols` holds.
    fn dump_columns(&self, cx: &Cx<'_>, cols: &mut Vec<String>);
}

macro_rules! dump_row_tuple {
    ($first:ident $(, $rest:ident)*) => {
        impl<$first: DumpCol $(, $rest: DumpCol)*> DumpRow for ($first, $($rest,)*) {
            #[allow(non_snake_case)]
            fn dump_row(&self, cx: &Cx<'_>, out: &mut String) {
                let ($first, $($rest,)*) = self;
                push_col($first, cx, out);
                $(
                    out.push('\t');
                    push_col($rest, cx, out);
                )*
            }

            #[allow(non_snake_case)]
            fn dump_columns(&self, cx: &Cx<'_>, cols: &mut Vec<String>) {
                let ($first, $($rest,)*) = self;
                let mut i = 0;
                for col in [$first as &dyn DumpCol $(, $rest as &dyn DumpCol)*] {
                    if cols.len() == i {
                        cols.push(String::new());
                    }
                    cols[i].clear();
                    col.dump_col(cx, &mut cols[i]);
                    i += 1;
                }
                cols.truncate(i);
            }
        }
    };
}
dump_row_tuple!(A);
dump_row_tuple!(A, B);
dump_row_tuple!(A, B, C);
dump_row_tuple!(A, B, C, D);
dump_row_tuple!(A, B, C, D, E);
dump_row_tuple!(A, B, C, D, E, F);
dump_row_tuple!(A, B, C, D, E, F, G);
dump_row_tuple!(A, B, C, D, E, F, G, H);

/// Prints `col`, escaped as [`push_escaped`] does.
fn push_col(col: &impl DumpCol, cx: &Cx<'_>, out: &mut String) {
    push_escaped(out, |out| col.dump_col(cx, out))
}

/// Appends what `write` appends to `out`, escaping what would break the line-per-row,
/// tab-per-column format.
pub fn push_escaped(out: &mut String, write: impl FnOnce(&mut String)) {
    let start = out.len();
    write(out);
    if out[start..].contains(['\\', '\t', '\n', '\r']) {
        let raw = out.split_off(start);
        for c in raw.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\t' => out.push_str("\\t"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                c => out.push(c),
            }
        }
    }
}

/// The dump of one run, in progress. Relations may be written from several threads at once.
pub struct RelationDump<'a> {
    dir: PathBuf,
    format: DumpFormat,
    cx: Cx<'a>,
    written: std::sync::Mutex<Vec<String>>,
}

/// The file of one relation, in progress.
pub struct RelationWriter<'c, 'a> {
    cx: &'c Cx<'a>,
    sink: Sink,
    path: PathBuf,
}

enum Sink {
    Tsv {
        out: std::io::BufWriter<std::fs::File>,
        line: String,
    },
    Parquet(ParquetSink),
}

/// A relation's parquet file: the rows not yet written, one builder per column, and the writer,
/// made with the first row group, once the arity is known.
struct ParquetSink {
    file: Option<std::fs::File>,
    writer: Option<ArrowWriter<std::fs::File>>,
    cols: Vec<String>,
    builders: Vec<StringBuilder>,
    rows: usize,
    /// The text bytes of the buffered rows.
    bytes: usize,
}

impl ParquetSink {
    fn row(&mut self, cx: &Cx<'_>, row: &impl DumpRow) -> parquet::errors::Result<()> {
        row.dump_columns(cx, &mut self.cols);
        if self.builders.is_empty() {
            self.builders = self.cols.iter().map(|_| StringBuilder::new()).collect();
        }
        assert_eq!(
            self.cols.len(),
            self.builders.len(),
            "a relation's rows differ in arity"
        );
        for (b, c) in self.builders.iter_mut().zip(&self.cols) {
            b.append_value(c);
            self.bytes += c.len();
        }
        self.rows += 1;
        if self.rows == PARQUET_ROWS_PER_GROUP || self.bytes >= PARQUET_BYTES_PER_GROUP {
            self.write_group()?;
        }
        Ok(())
    }

    /// Writes the buffered rows as a row group, making the writer first if need be.
    fn write_group(&mut self) -> parquet::errors::Result<()> {
        let fields: Vec<Field> = (0..self.builders.len())
            .map(|i| Field::new(format!("c{i}"), DataType::Utf8, false))
            .collect();
        let schema = Arc::new(Schema::new(fields));
        let arrays: Vec<ArrayRef> = self
            .builders
            .iter_mut()
            .map(|b| Arc::new(b.finish()) as ArrayRef)
            .collect();
        let batch = RecordBatch::try_new_with_options(
            schema.clone(),
            arrays,
            &RecordBatchOptions::new().with_row_count(Some(self.rows)),
        )?;
        if self.writer.is_none() {
            let props = WriterProperties::builder()
                .set_compression(Compression::ZSTD(ZstdLevel::default()))
                .set_max_row_group_row_count(Some(PARQUET_ROWS_PER_GROUP))
                .build();
            let file = self
                .file
                .take()
                .expect("the file, until the writer takes it");
            self.writer = Some(ArrowWriter::try_new(file, schema, Some(props))?);
        }
        let writer = self.writer.as_mut().unwrap();
        writer.write(&batch)?;
        // Ends the row group here, so a group holds no more than one batch's bytes.
        writer.flush()?;
        self.rows = 0;
        self.bytes = 0;
        Ok(())
    }

    /// Writes what is left and the footer. A relation with no rows is a file with no columns:
    /// with no row, its arity is unknown.
    fn finish(mut self) -> parquet::errors::Result<()> {
        if self.rows > 0 || self.writer.is_none() {
            self.write_group()?;
        }
        self.writer.take().unwrap().close()?;
        Ok(())
    }
}

impl RelationWriter<'_, '_> {
    pub fn row(&mut self, row: &impl DumpRow) {
        let written = match &mut self.sink {
            Sink::Tsv { out, line } => {
                line.clear();
                row.dump_row(self.cx, line);
                line.push('\n');
                out.write_all(line.as_bytes()).map_err(|e| e.to_string())
            }
            Sink::Parquet(p) => p.row(self.cx, row).map_err(|e| e.to_string()),
        };
        written.unwrap_or_else(|e| panic!("{DUMP_ENV}: writing {}: {e}", self.path.display()));
    }

    fn finish(self) {
        let done = match self.sink {
            Sink::Tsv { mut out, .. } => out.flush().map_err(|e| e.to_string()),
            Sink::Parquet(p) => p.finish().map_err(|e| e.to_string()),
        };
        done.unwrap_or_else(|e| panic!("{DUMP_ENV}: writing {}: {e}", self.path.display()));
    }
}

impl<'a> RelationDump<'a> {
    /// The dump `CTADL_DUMP_RELATIONS` asks for, if it is set, in the format
    /// `CTADL_DUMP_FORMAT` names. Creates the directory.
    pub fn from_env(id_map: Option<&'a IdMap>) -> Option<Self> {
        let dir = PathBuf::from(std::env::var_os(DUMP_ENV)?);
        Some(Self::with_format(dir, DumpFormat::from_env(), id_map))
    }

    /// A TSV dump to `dir`, whatever the environment says. Creates the directory.
    pub fn new(dir: PathBuf, id_map: Option<&'a IdMap>) -> Self {
        Self::with_format(dir, DumpFormat::Tsv, id_map)
    }

    /// A dump to `dir` in `format`. Creates the directory.
    pub fn with_format(dir: PathBuf, format: DumpFormat, id_map: Option<&'a IdMap>) -> Self {
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("{DUMP_ENV}: creating {}: {e}", dir.display()));
        log::info!(
            "dumping the index relations to {} as {format:?}",
            dir.display()
        );
        RelationDump {
            dir,
            format,
            cx: Cx::new(id_map),
            written: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Writes relation `name`, whose rows `fill` passes to the writer. Refuses to overwrite an
    /// earlier dump, so a second index run in one process cannot silently replace the first.
    pub fn relation(&self, name: &str, fill: impl FnOnce(&mut RelationWriter<'_, 'a>)) {
        let path = self.dir.join(format!("{name}.{}", self.format.extension()));
        let file = std::fs::File::create_new(&path)
            .unwrap_or_else(|e| panic!("{DUMP_ENV}: creating {}: {e}", path.display()));
        let sink = match self.format {
            DumpFormat::Tsv => Sink::Tsv {
                out: std::io::BufWriter::with_capacity(1 << 20, file),
                line: String::new(),
            },
            DumpFormat::Parquet => Sink::Parquet(ParquetSink {
                file: Some(file),
                writer: None,
                cols: Vec::new(),
                builders: Vec::new(),
                rows: 0,
                bytes: 0,
            }),
        };
        let mut w = RelationWriter {
            cx: &self.cx,
            sink,
            path,
        };
        fill(&mut w);
        w.finish();
        self.written.lock().unwrap().push(name.to_string());
    }

    /// Checks that every relation in `relations`, the program's, was written.
    pub fn finish<'n>(self, relations: impl IntoIterator<Item = &'n str>) {
        let written = self.written.into_inner().unwrap();
        let missing: Vec<_> = relations
            .into_iter()
            .filter(|name| !written.iter().any(|w| w == name))
            .collect();
        assert!(
            missing.is_empty(),
            "{DUMP_ENV}: relations not dumped: {}; list them in the engine's dump",
            missing.join(", ")
        );
        log::info!(
            "dumped {} relations to {}",
            written.len(),
            self.dir.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use arrow::array::{Array, StringArray};
    use arrow::record_batch::RecordBatchReader as _;
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

    use super::*;

    /// The rows of a parquet dump file, each column's text in order.
    fn read_parquet(path: &std::path::Path) -> (Vec<String>, Vec<Vec<String>>) {
        let file = std::fs::File::open(path).unwrap();
        let reader = ParquetRecordBatchReaderBuilder::try_new(file)
            .unwrap()
            .build()
            .unwrap();
        let schema = reader.schema();
        let names: Vec<String> = schema
            .fields()
            .iter()
            .map(|f| f.name().to_string())
            .collect();
        let mut rows = Vec::new();
        for batch in reader {
            let batch = batch.unwrap();
            let cols: Vec<&StringArray> = batch
                .columns()
                .iter()
                .map(|c| c.as_any().downcast_ref::<StringArray>().unwrap())
                .collect();
            for i in 0..batch.num_rows() {
                rows.push(cols.iter().map(|c| c.value(i).to_string()).collect());
            }
        }
        (names, rows)
    }

    /// A parquet dump holds the rows a TSV dump holds, unescaped, one string column per column,
    /// across row groups; a relation with no rows is a readable file with no columns.
    #[test]
    fn a_parquet_dump_holds_the_tsv_dumps_rows() {
        let base = std::env::temp_dir().join(format!("ctadl-dump-parquet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let n = PARQUET_ROWS_PER_GROUP as i64 + 5;
        let rows: Vec<(String, i64)> = (0..n).map(|i| (format!("a\tb\\{i}\n"), i)).collect();
        let write = |format, dir: &std::path::Path| {
            let dump = RelationDump::with_format(dir.to_path_buf(), format, None);
            dump.relation("r", |w| rows.iter().for_each(|r| w.row(r)));
            dump.relation("empty", |_| {});
            dump.finish(["r", "empty"]);
        };
        write(DumpFormat::Tsv, &base.join("tsv"));
        write(DumpFormat::Parquet, &base.join("parquet"));

        let (names, got) = read_parquet(&base.join("parquet/r.parquet"));
        assert_eq!(names, ["c0", "c1"]);
        let want: Vec<Vec<String>> = rows
            .iter()
            .map(|(s, i)| vec![s.clone(), i.to_string()])
            .collect();
        assert_eq!(got, want);
        let tsv = std::fs::read_to_string(base.join("tsv/r.tsv")).unwrap();
        assert_eq!(tsv.lines().count(), rows.len());
        assert_eq!(tsv.lines().next().unwrap(), "a\\tb\\\\0\\n\t0");

        let (names, got) = read_parquet(&base.join("parquet/empty.parquet"));
        assert!(names.is_empty() && got.is_empty(), "{names:?} {got:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Rows with long text end a row group by its bytes, well before its row count, and read
    /// back whole.
    #[test]
    fn a_parquet_dump_ends_row_groups_by_bytes() {
        let dir = std::env::temp_dir().join(format!("ctadl-dump-bytes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let row_bytes = PARQUET_BYTES_PER_GROUP / 4 + 1;
        let rows: Vec<(String,)> = (0..10)
            .map(|i| (format!("{i}").repeat(row_bytes),))
            .collect();
        let dump = RelationDump::with_format(dir.clone(), DumpFormat::Parquet, None);
        dump.relation("long", |w| rows.iter().for_each(|r| w.row(r)));
        dump.finish(["long"]);

        let path = dir.join("long.parquet");
        let (_, got) = read_parquet(&path);
        let want: Vec<Vec<String>> = rows.iter().map(|(s,)| vec![s.clone()]).collect();
        assert_eq!(got, want);
        let meta =
            parquet::file::reader::SerializedFileReader::new(std::fs::File::open(&path).unwrap())
                .unwrap();
        use parquet::file::reader::FileReader as _;
        // Four rows reach the bound, so ten rows make three groups.
        assert_eq!(meta.metadata().num_row_groups(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
