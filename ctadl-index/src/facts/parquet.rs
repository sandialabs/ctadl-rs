//! Read/write facts as parquet files.
#![allow(unused_parens)]

use std::{fs::File, sync::Arc};

use arrow::{
    array::{
        Array, ArrayRef, BooleanArray, GenericStringArray, GenericStringBuilder, Int8Array,
        Int16Array, Int32Array, Int64Array, UInt8Array, UInt16Array, UInt32Array, UInt64Array,
    },
    datatypes as arrowd,
    record_batch::RecordBatch,
};
use internment::ArcIntern;
use itertools::{Itertools, izip, multiunzip};
use parquet::arrow::*;
use parquet::{
    arrow::arrow_reader::ParquetRecordBatchReaderBuilder, basic::Compression,
    file::properties::WriterProperties,
};
use paste::paste;

use crate::error::{Error, ErrorContext};
use crate::facts::{self, QueryEndpoint};

type Str = facts::Str;

pub trait Encoder<T> {
    type Output;

    fn encode(&mut self, value: T);
    fn finish(self) -> Self::Output;
}

pub trait Decoder<T> {
    type Input;
    fn new(input: Self::Input) -> Self;
    fn decode(&mut self) -> Option<T>;
}

mod encoders {
    #![allow(unused, dead_code)]
    use super::*;

    pub struct Nullable<E> {
        inner: E,
        def_levels: Vec<u8>,
    }

    impl<T, E> Encoder<Option<T>> for Nullable<E>
    where
        E: Encoder<T>,
    {
        type Output = (Vec<u8>, E::Output);

        fn encode(&mut self, v: Option<T>) {
            match v {
                Some(x) => {
                    self.def_levels.push(1);
                    self.inner.encode(x);
                }
                None => {
                    self.def_levels.push(0);
                }
            }
        }

        fn finish(self) -> Self::Output {
            (self.def_levels, self.inner.finish())
        }
    }
}

mod decoders {
    #![allow(unused, dead_code)]
    use super::*;

    pub struct Nullable<D> {
        inner: D,
        def_levels: Vec<u8>,
        pos: usize,
    }

    impl<T, D> Decoder<Option<T>> for Nullable<D>
    where
        D: Decoder<T>,
    {
        type Input = (Vec<u8>, D::Input);

        fn new((def_levels, input): Self::Input) -> Self {
            Self {
                inner: D::new(input),
                def_levels,
                pos: 0,
            }
        }

        fn decode(&mut self) -> Option<Option<T>> {
            if self.pos >= self.def_levels.len() {
                return None;
            }

            let def = self.def_levels[self.pos];
            self.pos += 1;
            if def == 0 {
                Some(None)
            } else {
                Some(Some(self.inner.decode()?))
            }
        }
    }
}

// dyn arrow::array::Array is what all the columnar data goes to

pub trait EncodeColumns<T> {
    /// Encodes a vec of tuples into fields and arrays
    fn encode_all(names: &[&str], data: Vec<T>) -> (Vec<arrowd::Field>, Vec<ArrayRef>);
}

pub trait DecodeColumns<T> {
    /// Decodes tuples from the given batch, or says which column does not decode.
    fn decode_tuples(names: &[&str], batch: &RecordBatch) -> Result<Vec<T>, Error>;
}

pub trait EncodeColumn<T> {
    /// Encodes a column vec into a corresponding fields and arrays. The method can output multiple
    /// fields. This way a complex type can be encoded into multiple columns.
    fn encode_column(name: &str, col: Vec<T>) -> (Vec<arrowd::Field>, Vec<ArrayRef>);
}

pub trait DecodeColumn<T> {
    /// Decodes the records from the given batch, or says why the column does not decode.
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<T>, Error>;
}

// ---------------------------------------------------------------------------
// Impl

pub struct Reader {
    path: std::path::PathBuf,
}

impl Reader {
    /// Reads from the given path
    pub fn new<P: AsRef<std::path::Path>>(path: P) -> Self {
        Self {
            path: path.as_ref().into(),
        }
    }

    /// Read a parquet file into a vec. The vec rows are read using the given column names
    pub fn read_vec<T>(&self, column_names: &[&str]) -> Result<Vec<T>, Error>
    where
        DefaultDecoder: DecodeColumns<T>,
    {
        let file = File::open(&self.path)
            .map_err(Error::from)
            .err_context(|| format!("opening parquet file: {}", self.path.display()))?;
        let mut rdr = ParquetRecordBatchReaderBuilder::try_new(file)
            .and_then(|b| b.build())
            .map_err(Error::Parquet)
            .err_context(|| format!("reading parquet file: {}", self.path.display()))?;
        let context = || format!("reading parquet file: {}", self.path.display());
        let mut result = Vec::new();
        // Some damaged pages trip an assertion inside the parquet crate rather than returning an
        // error. `rdr` is not used again after a panic, so its state cannot be observed broken.
        while let Some(batch) =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rdr.next()))
                .map_err(|payload| Error::ParquetPanic(panic_message(payload.as_ref())))
                .err_context(context)?
        {
            let batch = batch.map_err(Error::Arrow).err_context(context)?;
            result
                .extend(DefaultDecoder::decode_tuples(column_names, &batch).err_context(context)?);
        }
        result.shrink_to_fit();
        Ok(result)
    }
}

/// The message a panic carries, when it is a string.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    match payload.downcast_ref::<&str>() {
        Some(message) => (*message).to_owned(),
        None => payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "a panic with no message".to_owned()),
    }
}

/// Rows per row group of a written file.
pub const ROWS_PER_GROUP: usize = 64 * 1024;

pub struct Writer {
    path: std::path::PathBuf,
}

impl Writer {
    /// Writes to the given path
    pub fn new<P: AsRef<std::path::Path>>(path: P) -> Self {
        Self {
            path: path.as_ref().into(),
        }
    }

    /// Writes the rows to a parquet file, using the given column names, [`ROWS_PER_GROUP`] rows
    /// at a time: each batch is encoded, written out as a row group of its own and dropped
    /// before the next is taken, so memory holds one batch's columns, not the whole table's.
    pub fn write_iter<T>(
        &mut self,
        column_names: &[&str],
        rows: impl IntoIterator<Item = T>,
    ) -> Result<(), Error>
    where
        DefaultEncoder: EncodeColumns<T>,
    {
        let context = || format!("writing parquet file: {}", self.path.display());
        let file = File::create(&self.path)
            .map_err(Error::from)
            .err_context(|| format!("creating parquet file: {}", self.path.display()))?;
        let props = WriterProperties::builder()
            .set_compression(Compression::SNAPPY)
            .set_max_row_group_row_count(Some(ROWS_PER_GROUP))
            .build();
        let mut file = Some(file);
        let mut writer: Option<ArrowWriter<File>> = None;
        let mut rows = rows.into_iter();
        loop {
            let batch: Vec<T> = rows.by_ref().take(ROWS_PER_GROUP).collect();
            let last = batch.len() < ROWS_PER_GROUP;
            // Past the first batch, an empty one has nothing to add.
            if batch.is_empty() && writer.is_some() {
                break;
            }
            let (fields, arrays) = DefaultEncoder::encode_all(column_names, batch);
            let batch = RecordBatch::try_new(Arc::new(arrowd::Schema::new(fields)), arrays)
                .map_err(Error::Arrow)?;
            if writer.is_none() {
                writer = Some(
                    ArrowWriter::try_new(file.take().unwrap(), batch.schema(), Some(props.clone()))
                        .map_err(Error::Parquet)
                        .err_context(context)?,
                );
            }
            let wtr = writer.as_mut().unwrap();
            wtr.write(&batch)
                .and_then(|()| wtr.flush())
                .map_err(Error::Parquet)
                .err_context(context)?;
            if last {
                break;
            }
        }
        writer
            .unwrap()
            .close()
            .map_err(Error::Parquet)
            .err_context(context)?;
        Ok(())
    }
}

/// Encoder struct for all the encoding traits. Not for instantiating
pub struct DefaultEncoder {}

/// Decoder struct for all the decoding traits. Not for instantiating
pub struct DefaultDecoder {}

/// The error for column `column` of a fact file, which does not decode: `what` says why.
fn corrupt(column: &str, what: impl std::fmt::Display) -> Error {
    Error::CorruptColumn {
        column: column.to_owned(),
        what: what.to_string(),
    }
}

/// The column `name` of `batch`, as the arrow array `A`.
fn column<'a, A: Array + 'static>(name: &str, batch: &'a RecordBatch) -> Result<&'a A, Error> {
    let col = batch
        .column_by_name(name)
        .ok_or_else(|| corrupt(name, "missing"))?;
    col.as_any().downcast_ref::<A>().ok_or_else(|| {
        corrupt(
            name,
            format!(
                "holds {}, not {}",
                col.data_type(),
                std::any::type_name::<A>()
            ),
        )
    })
}

/// `v`, or an error naming column `column` and saying `what` it lacks.
fn expect<T>(column: &str, v: Option<T>, what: &str) -> Result<T, Error> {
    v.ok_or_else(|| corrupt(column, what))
}

/// A row of a column read as non-null: null is an error.
fn present<T>(column: &str, v: Option<T>) -> Result<T, Error> {
    expect(column, v, "null where a value is required")
}

macro_rules! type_as_underscore {
    ($t:ty) => {
        _
    };
}

/// Encoding impl for tuples
macro_rules! impl_encode {
    ($($T:ident),+) => {
        impl <$($T),+>
        EncodeColumns<($($T,)+)> for DefaultEncoder
        where
            $(
                $T: Clone,
            )+
            $(
                Self: EncodeColumn<$T>,
            )+
        {
            #[allow(non_snake_case, unused_assignments)]
            fn encode_all(
                names: &[&str],
                data: Vec<($($T,)+)>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                paste!{
                    let mut i = 0;
                    let mut fvec = Vec::new();
                    let mut cvec = Vec::new();
                    let ($([<c_ $T>],)+): ($(Vec<type_as_underscore!($T)>,)+) = multiunzip(data);
                    $(
                        let ([<f_ $T>], [<c_ $T>]) = Self::encode_column(names[i], [<c_ $T>]);
                        fvec.extend([<f_ $T>]);
                        cvec.extend([<c_ $T>]);
                        i += 1;
                    )+
                    return (fvec, cvec);
                }
            }
        }
        impl <$($T),+>
        DecodeColumns<($($T,)+)> for DefaultDecoder
        where
            $(
                $T: Clone,
            )+
            $(
                Self: DecodeColumn<$T>,
            )+
        {
            #[allow(non_snake_case, unused_assignments)]
            fn decode_tuples(
                names: &[&str],
                batch: &RecordBatch,
            ) -> Result<Vec<($($T,)+)>, Error> {
                paste!{
                    let mut index = 0;
                    $(
                        let [<arr_ $T>] = <DefaultDecoder as DecodeColumn::<$T>>::into_decode_array(
                            names[index], &batch)?;
                        index += 1;
                    )+
                    Ok(izip![$([<arr_ $T>]),+]
                        .map(|($([<v_ $T>]),+)| ($([<v_ $T>],)+))
                        .collect())
                }
            }
        }
    }
}

impl_encode!(T0);
impl_encode!(T0, T1);
impl_encode!(T0, T1, T2);
impl_encode!(T0, T1, T2, T3);
impl_encode!(T0, T1, T2, T3, T4);
impl_encode!(T0, T1, T2, T3, T5, T6);
impl_encode!(T0, T1, T2, T3, T5, T6, T7);
impl_encode!(T0, T1, T2, T3, T5, T6, T7, T8);
impl_encode!(T0, T1, T2, T3, T5, T6, T7, T8, T9);
impl_encode!(T0, T1, T2, T3, T5, T6, T7, T8, T9, T10);
impl_encode!(T0, T1, T2, T3, T5, T6, T7, T8, T9, T10, T11);

/// Impls to decode array of primitives and an array of primitive options
macro_rules! impl_encode_primitive {
    ($rustty:ty, $arraycon:path, $parquetty:ty, $arrowty:expr) => {
        impl EncodeColumn<$rustty> for DefaultEncoder {
            #[inline]
            fn encode_column(name: &str, col: Vec<$rustty>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                let array = Arc::new($arraycon(col));
                let f = arrowd::Field::new(name, $arrowty, false);
                (vec![f], vec![array])
            }
        }
        impl DecodeColumn<$rustty> for DefaultDecoder {
            #[inline]
            fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<$rustty>, Error> {
                column::<$parquetty>(name, batch)?
                    .iter()
                    .map(|o| present(name, o))
                    .collect()
            }
        }
        impl EncodeColumn<Option<$rustty>> for DefaultEncoder {
            #[inline]
            fn encode_column(
                name: &str,
                col: Vec<Option<$rustty>>,
            ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                let array = Arc::new($arraycon(col));
                let f = arrowd::Field::new(name, $arrowty, true);
                (vec![f], vec![array])
            }
        }
        impl DecodeColumn<Option<$rustty>> for DefaultDecoder {
            #[inline]
            fn into_decode_array(
                name: &str,
                batch: &RecordBatch,
            ) -> Result<Vec<Option<$rustty>>, Error> {
                Ok(column::<$parquetty>(name, batch)?.iter().collect())
            }
        }
    };
}

impl_encode_primitive!(
    bool,
    BooleanArray::from,
    BooleanArray,
    arrowd::DataType::Boolean
);
impl_encode_primitive!(i8, Int8Array::from, Int8Array, arrowd::DataType::Int8);
impl_encode_primitive!(u8, UInt8Array::from, UInt8Array, arrowd::DataType::UInt8);
impl_encode_primitive!(i16, Int16Array::from, Int16Array, arrowd::DataType::Int16);
impl_encode_primitive!(
    u16,
    UInt16Array::from,
    UInt16Array,
    arrowd::DataType::UInt16
);
impl_encode_primitive!(i32, Int32Array::from, Int32Array, arrowd::DataType::Int32);
impl_encode_primitive!(
    u32,
    UInt32Array::from,
    UInt32Array,
    arrowd::DataType::UInt32
);
impl_encode_primitive!(i64, Int64Array::from, Int64Array, arrowd::DataType::Int64);
impl_encode_primitive!(
    u64,
    UInt64Array::from,
    UInt64Array,
    arrowd::DataType::UInt64
);

macro_rules! impl_encode_column {
    ($rustty:ty, $arraycon:path, $parquetty:ty, $fieldty:expr) => {
        impl EncodeColumn<$rustty> for DefaultEncoder {
            #[inline]
            fn encode_column(name: &str, col: Vec<$rustty>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                let array = Arc::new($arraycon(col.iter().map(|s| s.as_ref()).collect_vec()));
                let f = arrowd::Field::new(name, $fieldty, false);
                (vec![f], vec![array])
            }
        }
        impl DecodeColumn<$rustty> for DefaultDecoder {
            #[inline]
            fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<$rustty>, Error> {
                column::<$parquetty>(name, batch)?
                    .iter()
                    .map(|o| present(name, o).map(Into::into))
                    .collect()
            }
        }

        impl EncodeColumn<Option<$rustty>> for DefaultEncoder {
            #[inline]
            fn encode_column(
                name: &str,
                col: Vec<Option<$rustty>>,
            ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                let array = Arc::new($arraycon(
                    col.iter()
                        .map(|s| s.as_ref().map(|s| s.as_ref()))
                        .collect_vec(),
                ));
                let f = arrowd::Field::new(name, $fieldty, true);
                (vec![f], vec![array])
            }
        }
        impl DecodeColumn<Option<$rustty>> for DefaultDecoder {
            #[inline]
            fn into_decode_array(
                name: &str,
                batch: &RecordBatch,
            ) -> Result<Vec<Option<$rustty>>, Error> {
                Ok(column::<$parquetty>(name, batch)?
                    .iter()
                    .map(|s| s.map(|v| v.into()))
                    .collect())
            }
        }
    };
}

impl_encode_column!(
    String,
    GenericStringArray::<i64>::from,
    GenericStringArray<i64>,
    arrowd::DataType::LargeUtf8
);
impl_encode_column!(
    ArcIntern<str>,
    GenericStringArray::<i64>::from,
    GenericStringArray<i64>,
    arrowd::DataType::LargeUtf8
);
impl_encode_column!(
    Str,
    GenericStringArray::<i64>::from,
    GenericStringArray<i64>,
    arrowd::DataType::LargeUtf8
);

macro_rules! impl_encode_newtype {
    ($newty:path, $rustty:ty, $parquetty:ty) => {
        impl EncodeColumn<$newty> for DefaultEncoder {
            #[inline]
            fn encode_column(name: &str, col: Vec<$newty>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                <Self as EncodeColumn<$rustty>>::encode_column(
                    name,
                    col.into_iter().map(|s| s.0.clone()).collect_vec(),
                )
            }
        }
        impl DecodeColumn<$newty> for DefaultDecoder {
            #[inline]
            fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<$newty>, Error> {
                Ok(
                    <Self as DecodeColumn<$rustty>>::into_decode_array(name, batch)?
                        .into_iter()
                        .map(|o| $newty(o.into()))
                        .collect(),
                )
            }
        }
        impl EncodeColumn<Option<$newty>> for DefaultEncoder {
            #[inline]
            fn encode_column(
                name: &str,
                col: Vec<Option<$newty>>,
            ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                <Self as EncodeColumn<Option<$rustty>>>::encode_column(
                    name,
                    col.into_iter()
                        .map(|s| s.as_ref().map(|o| o.0.clone()))
                        .collect_vec(),
                )
            }
        }
        impl DecodeColumn<Option<$newty>> for DefaultDecoder {
            #[inline]
            fn into_decode_array(
                name: &str,
                batch: &RecordBatch,
            ) -> Result<Vec<Option<$newty>>, Error> {
                Ok(column::<$parquetty>(name, batch)?
                    .iter()
                    .map(|s| s.map(|v| $newty(v.into())))
                    .collect())
            }
        }
    };
}

// A `Path` is stored as its canonical string (`Path::to_dot_string`), which `Path::parse` reads
// back. Both go straight between the string column and the path, so encoding interns no `Str`.
impl EncodeColumn<facts::Path> for DefaultEncoder {
    #[inline]
    fn encode_column(name: &str, col: Vec<facts::Path>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        use ctadl_ir::cir::{PathSegment, write_segment};
        // A column repeats a few distinct paths over many rows: spell each one once, into
        // `spellings`, end to end. And the paths repeat a few distinct segments: spell each of
        // those once too, `.` included, so a path's spelling is its segments' spellings end to
        // end, as `Path::to_dot_string` writes them. With every row's spelling known, the
        // column's bytes are allocated once.
        let mut spelled: hashbrown::HashMap<
            facts::Path,
            (usize, usize),
            rustc_hash::FxBuildHasher,
        > = Default::default();
        let mut segments: hashbrown::HashMap<PathSegment, (usize, usize)> = Default::default();
        let mut segment_spellings = String::new();
        let mut spellings = String::new();
        let mut rows = Vec::with_capacity(col.len());
        let mut bytes = 0;
        for p in &col {
            let (start, end) = *spelled.entry(*p).or_insert_with(|| {
                let start = spellings.len();
                for seg in p.iter() {
                    let (a, b) = match segments.get(seg) {
                        Some(&range) => range,
                        None => {
                            let a = segment_spellings.len();
                            segment_spellings.push('.');
                            write_segment(&mut segment_spellings, seg);
                            let range = (a, segment_spellings.len());
                            segments.insert(seg.clone(), range);
                            range
                        }
                    };
                    spellings.push_str(&segment_spellings[a..b]);
                }
                (start, spellings.len())
            });
            rows.push((start, end));
            bytes += end - start;
        }
        let mut builder = GenericStringBuilder::<i64>::with_capacity(col.len(), bytes);
        for (start, end) in rows {
            builder.append_value(&spellings[start..end]);
        }
        let array = Arc::new(builder.finish());
        let f = arrowd::Field::new(name, arrowd::DataType::LargeUtf8, false);
        (vec![f], vec![array])
    }
}

impl DecodeColumn<facts::Path> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<facts::Path>, Error> {
        column::<GenericStringArray<i64>>(name, batch)?
            .iter()
            .map(|s| {
                let s = present(name, s)?;
                if s.is_empty() {
                    return Ok(facts::Path::empty());
                }
                s.parse().map_err(|e| {
                    corrupt(
                        name,
                        format!(
                            "corrupt access path {s:?}: {e}\n\
                             this index was written by an incompatible build; re-run `ctadl index`"
                        ),
                    )
                })
            })
            .collect()
    }
}
impl_encode_newtype!(facts::Function, Str, GenericStringArray<i64>);
impl_encode_newtype!(facts::Label, Str, GenericStringArray<i64>);
impl_encode_newtype!(facts::FormalIndex, i16, Int16Array);
impl_encode_newtype!(facts::GlobalId, Str, GenericStringArray<i64>);
impl_encode_newtype!(source_info::FileSpanId, u32, UInt32Array);
impl_encode_newtype!(facts::ImportId, u32, UInt32Array);
impl_encode_newtype!(facts::CondId, u32, UInt32Array);

macro_rules! impl_encode_newtype_field {
    ($newty:path, $newcon:path, $rustty:ty, $fld:ident, $parquetty:ty) => {
        impl EncodeColumn<$newty> for DefaultEncoder {
            #[inline]
            fn encode_column(name: &str, col: Vec<$newty>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                <Self as EncodeColumn<$rustty>>::encode_column(
                    name,
                    col.into_iter().map(|s| s.$fld.clone()).collect_vec(),
                )
            }
        }
        impl DecodeColumn<$newty> for DefaultDecoder {
            #[inline]
            fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<$newty>, Error> {
                Ok(
                    <Self as DecodeColumn<$rustty>>::into_decode_array(name, batch)?
                        .into_iter()
                        .map(|o| $newcon(o.into()))
                        .collect(),
                )
            }
        }
        impl EncodeColumn<Option<$newty>> for DefaultEncoder {
            #[inline]
            fn encode_column(
                name: &str,
                col: Vec<Option<$newty>>,
            ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                <Self as EncodeColumn<Option<$rustty>>>::encode_column(
                    name,
                    col.into_iter()
                        .map(|s| s.as_ref().map(|o| o.$fld.clone()))
                        .collect_vec(),
                )
            }
        }
        impl DecodeColumn<Option<$newty>> for DefaultDecoder {
            #[inline]
            fn into_decode_array(
                name: &str,
                batch: &RecordBatch,
            ) -> Result<Vec<Option<$newty>>, Error> {
                Ok(column::<$parquetty>(name, batch)?
                    .iter()
                    .map(|s| s.map(|v| $newcon(v.into())))
                    .collect())
            }
        }
    };
}

// Use From impl in both directions
macro_rules! impl_encode_newtype_from {
    ($newty:path, $rustty:ty, $parquetty:ty) => {
        impl EncodeColumn<$newty> for DefaultEncoder {
            #[inline]
            fn encode_column(name: &str, col: Vec<$newty>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                <Self as EncodeColumn<$rustty>>::encode_column(
                    name,
                    col.into_iter().map(|s| s.into()).collect_vec(),
                )
            }
        }
        impl DecodeColumn<$newty> for DefaultDecoder {
            #[inline]
            fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<$newty>, Error> {
                Ok(
                    <Self as DecodeColumn<$rustty>>::into_decode_array(name, batch)?
                        .into_iter()
                        .map(|o| o.into())
                        .collect(),
                )
            }
        }
        impl EncodeColumn<Option<$newty>> for DefaultEncoder {
            #[inline]
            fn encode_column(
                name: &str,
                col: Vec<Option<$newty>>,
            ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
                <Self as EncodeColumn<Option<$rustty>>>::encode_column(
                    name,
                    col.into_iter()
                        .map(|s| s.as_ref().map(|o| (*o).into()))
                        .collect_vec(),
                )
            }
        }
        impl DecodeColumn<Option<$newty>> for DefaultDecoder {
            #[inline]
            fn into_decode_array(
                name: &str,
                batch: &RecordBatch,
            ) -> Result<Vec<Option<$newty>>, Error> {
                Ok(column::<$parquetty>(name, batch)?
                    .iter()
                    .map(|s| s.map(|v| v.into()))
                    .collect())
            }
        }
    };
}

impl_encode_newtype_field!(
    facts::FunctionId,
    facts::FunctionId::new,
    u32,
    id,
    UInt32Array
);
impl_encode_newtype_field!(facts::InsnId, facts::InsnId::new, u64, id, UInt64Array);
impl_encode_newtype_from!(ctadl_ir::BasicBlockIdx, u32, UInt32Array);
impl_encode_newtype_from!(ctadl_ir::StatementIdx, u32, UInt32Array);

impl EncodeColumn<facts::FormalType> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::FormalType>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        use facts::FormalType::*;
        <Self as EncodeColumn<u8>>::encode_column(
            name,
            col.into_iter()
                .map(|t| match t {
                    SharedFields => 0,
                    Shared => 1,
                    Copied => 2,
                })
                .collect_vec(),
        )
    }
}

impl DecodeColumn<facts::FormalType> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<facts::FormalType>, Error> {
        use facts::FormalType::*;
        <Self as DecodeColumn<u8>>::into_decode_array(name, batch)?
            .into_iter()
            .map(|i| match i {
                0 => Ok(SharedFields),
                1 => Ok(Shared),
                2 => Ok(Copied),
                t => Err(corrupt(name, format!("{t} is not a FormalType tag"))),
            })
            .collect()
    }
}

impl EncodeColumn<facts::PackedInsnSiteId> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::PackedInsnSiteId>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<[u8; 8]>>::encode_column(
            name,
            col.into_iter().map(|s| s.0).collect_vec(),
        )
    }
}

impl EncodeColumn<Option<facts::PackedInsnSiteId>> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<Option<facts::PackedInsnSiteId>>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<Option<[u8; 8]>>>::encode_column(
            name,
            col.into_iter().map(|s| s.map(|s| s.0)).collect_vec(),
        )
    }
}

impl EncodeColumn<[u8; 8]> for DefaultEncoder {
    #[inline]
    fn encode_column(name: &str, col: Vec<[u8; 8]>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        let fld = vec![arrowd::Field::new(name, arrowd::DataType::UInt64, false)];
        let arr: Vec<ArrayRef> = vec![Arc::new(UInt64Array::from_iter_values(
            col.into_iter().map(u64::from_be_bytes),
        ))];
        (fld, arr)
    }
}

impl EncodeColumn<Option<[u8; 8]>> for DefaultEncoder {
    /// TaintDirection is encoded as a boolean. 'true' is the forward direction, 'false' is the
    /// backward direction.
    #[inline]
    fn encode_column(name: &str, col: Vec<Option<[u8; 8]>>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        let fld = vec![arrowd::Field::new(name, arrowd::DataType::UInt64, true)];
        let arr: Vec<ArrayRef> = vec![Arc::new(UInt64Array::from(
            col.into_iter()
                .map(|arr| arr.map(u64::from_be_bytes))
                .collect_vec(),
        ))];
        (fld, arr)
    }
}

impl DecodeColumn<[u8; 8]> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<[u8; 8]>, Error> {
        column::<UInt64Array>(name, batch)?
            .iter()
            .map(|i| present(name, i).map(u64::to_be_bytes))
            .collect()
    }
}

impl DecodeColumn<Option<[u8; 8]>> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<Option<[u8; 8]>>, Error> {
        Ok(column::<UInt64Array>(name, batch)?
            .iter()
            .map(|opt| opt.map(u64::to_be_bytes))
            .collect())
    }
}

impl DecodeColumn<facts::PackedInsnSiteId> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<facts::PackedInsnSiteId>, Error> {
        Ok(
            <Self as DecodeColumn<[u8; 8]>>::into_decode_array(name, batch)?
                .into_iter()
                .map(facts::PackedInsnSiteId)
                .collect(),
        )
    }
}

impl DecodeColumn<Option<facts::PackedInsnSiteId>> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<Option<facts::PackedInsnSiteId>>, Error> {
        Ok(
            <Self as DecodeColumn<Option<[u8; 8]>>>::into_decode_array(name, batch)?
                .into_iter()
                .map(|o| o.map(facts::PackedInsnSiteId))
                .collect(),
        )
    }
}

// A `FlowEdge` spans two arrow columns: a `<name>_tag` byte (0 = Intra, 1 =
// Call, 2 = Return, 3 = Global) and a nullable `<name>_site` holding the anchoring call
// instruction for Call/Return edges (null for Intra).
impl EncodeColumn<facts::FlowEdge> for DefaultEncoder {
    #[inline]
    fn encode_column(name: &str, col: Vec<facts::FlowEdge>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        use facts::FlowEdge::*;
        let tag_column_name = name.to_owned() + "_tag";
        let site_column_name = name.to_owned() + "_site";
        let (mut fields, mut arrays) = <Self as EncodeColumn<u8>>::encode_column(
            &tag_column_name,
            col.iter()
                .map(|e| match e {
                    Intra => 0u8,
                    Call(_) => 1,
                    Return(_) => 2,
                    Global => 3,
                })
                .collect_vec(),
        );
        let (site_fields, site_arrays) =
            <Self as EncodeColumn<Option<facts::PackedInsnSiteId>>>::encode_column(
                &site_column_name,
                col.into_iter().map(|e| e.site()).collect_vec(),
            );
        fields.extend(site_fields);
        arrays.extend(site_arrays);
        (fields, arrays)
    }
}

impl DecodeColumn<facts::FlowEdge> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<facts::FlowEdge>, Error> {
        use facts::FlowEdge::*;
        let tag_column_name = name.to_owned() + "_tag";
        let site_column_name = name.to_owned() + "_site";
        let tags = <Self as DecodeColumn<u8>>::into_decode_array(&tag_column_name, batch)?;
        let sites = <Self as DecodeColumn<Option<facts::PackedInsnSiteId>>>::into_decode_array(
            &site_column_name,
            batch,
        )?;
        let site = |site, what| expect(&site_column_name, site, what);
        izip![tags, sites]
            .map(|(tag, s)| match tag {
                0 => Ok(Intra),
                1 => Ok(Call(site(s, "call FlowEdge missing anchoring site")?)),
                2 => Ok(Return(site(s, "return FlowEdge missing anchoring site")?)),
                3 => Ok(Global),
                t => Err(corrupt(
                    &tag_column_name,
                    format!("{t} is not a FlowEdge tag"),
                )),
            })
            .collect()
    }
}

// A `CallTargetObject` spans three arrow columns: a `<name>_tag` byte (0 =
// FunctionId, 1 = Symbol, 2 = LuaClass, 3 = CilClass), a nullable `<name>_func` holding the target
// function id (present iff the variant is `FunctionId`), and a nullable `<name>_symbol` holding
// the class name (present iff the variant is `Symbol`, `LuaClass` or `CilClass`). An
// `Option<CallTargetObject>` is the same three columns with the tag nullable too: `None` is null in
// all three.
fn encode_call_targets(
    name: &str,
    col: &[Option<&facts::CallTargetObject>],
    nullable: bool,
) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
    use facts::CallTargetObjectKind::*;
    let tag_column_name = name.to_owned() + "_tag";
    let func_column_name = name.to_owned() + "_func";
    let symbol_column_name = name.to_owned() + "_symbol";
    let tags = col.iter().map(|o| {
        o.map(|o| match o.kind() {
            FunctionId(_) => 0u8,
            Symbol(_) => 1,
            LuaClass(_) => 2,
            CilClass(_) => 3,
        })
    });
    let (mut fields, mut arrays) = if nullable {
        <DefaultEncoder as EncodeColumn<Option<u8>>>::encode_column(
            &tag_column_name,
            tags.collect_vec(),
        )
    } else {
        <DefaultEncoder as EncodeColumn<u8>>::encode_column(
            &tag_column_name,
            tags.map(|t| t.expect("a non-null call target column holds no None"))
                .collect_vec(),
        )
    };
    let (func_fields, func_arrays) =
        <DefaultEncoder as EncodeColumn<Option<facts::FunctionId>>>::encode_column(
            &func_column_name,
            col.iter()
                .map(|o| match o.map(|o| o.kind()) {
                    Some(FunctionId(f)) => Some(*f),
                    Some(Symbol(_) | LuaClass(_) | CilClass(_)) | None => None,
                })
                .collect_vec(),
        );
    let (symbol_fields, symbol_arrays) =
        <DefaultEncoder as EncodeColumn<Option<ArcIntern<str>>>>::encode_column(
            &symbol_column_name,
            col.iter()
                .map(|o| match o.map(|o| o.kind()) {
                    Some(FunctionId(_)) | None => None,
                    Some(Symbol(s) | LuaClass(s) | CilClass(s)) => Some(s.clone()),
                })
                .collect_vec(),
        );
    fields.extend(func_fields);
    arrays.extend(func_arrays);
    fields.extend(symbol_fields);
    arrays.extend(symbol_arrays);
    (fields, arrays)
}

/// The call targets of column `name`, `None` where the tag is null, as [`encode_call_targets`]
/// writes them. A null tag with a payload is an error.
fn decode_call_targets(
    name: &str,
    batch: &RecordBatch,
) -> Result<Vec<Option<facts::CallTargetObject>>, Error> {
    use facts::CallTargetObjectKind::*;
    let tag_column_name = name.to_owned() + "_tag";
    let func_column_name = name.to_owned() + "_func";
    let symbol_column_name = name.to_owned() + "_symbol";
    let tags =
        <DefaultDecoder as DecodeColumn<Option<u8>>>::into_decode_array(&tag_column_name, batch)?;
    let funcs = <DefaultDecoder as DecodeColumn<Option<facts::FunctionId>>>::into_decode_array(
        &func_column_name,
        batch,
    )?;
    let symbols = <DefaultDecoder as DecodeColumn<Option<ArcIntern<str>>>>::into_decode_array(
        &symbol_column_name,
        batch,
    )?;
    let func = |f, what| expect(&func_column_name, f, what);
    let symbol = |s, what| expect(&symbol_column_name, s, what);
    izip![tags, funcs, symbols]
        .map(|(tag, f, s)| {
            let kind = match tag {
                None if f.is_none() && s.is_none() => return Ok(None),
                None => {
                    return Err(corrupt(
                        &tag_column_name,
                        "a CallTargetObject payload with a null tag",
                    ));
                }
                Some(0) => FunctionId(func(f, "FunctionId CallTargetObject missing func id")?),
                Some(1) => Symbol(symbol(s, "Symbol CallTargetObject missing symbol")?),
                Some(2) => LuaClass(symbol(s, "LuaClass CallTargetObject missing symbol")?),
                Some(3) => CilClass(symbol(s, "CilClass CallTargetObject missing symbol")?),
                Some(t) => {
                    return Err(corrupt(
                        &tag_column_name,
                        format!("{t} is not a CallTargetObject tag"),
                    ));
                }
            };
            Ok(Some(facts::CallTargetObject::from(kind)))
        })
        .collect()
}

impl EncodeColumn<facts::CallTargetObject> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::CallTargetObject>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        encode_call_targets(name, &col.iter().map(Some).collect_vec(), false)
    }
}

impl DecodeColumn<facts::CallTargetObject> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<facts::CallTargetObject>, Error> {
        let tag_column_name = name.to_owned() + "_tag";
        decode_call_targets(name, batch)?
            .into_iter()
            .map(|t| present(&tag_column_name, t))
            .collect()
    }
}

impl EncodeColumn<Option<facts::CallTargetObject>> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<Option<facts::CallTargetObject>>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        encode_call_targets(name, &col.iter().map(Option::as_ref).collect_vec(), true)
    }
}

impl DecodeColumn<Option<facts::CallTargetObject>> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<Option<facts::CallTargetObject>>, Error> {
        decode_call_targets(name, batch)
    }
}

impl EncodeColumn<facts::GuardKind> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::GuardKind>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<u8>>::encode_column(
            name,
            col.into_iter()
                .map(|kind| match kind {
                    facts::GuardKind::Class => 0,
                    facts::GuardKind::IndexConst => 1,
                    facts::GuardKind::IndexAlloc => 2,
                })
                .collect_vec(),
        )
    }
}

impl DecodeColumn<facts::GuardKind> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<facts::GuardKind>, Error> {
        <Self as DecodeColumn<u8>>::into_decode_array(name, batch)?
            .into_iter()
            .map(|tag| match tag {
                0 => Ok(facts::GuardKind::Class),
                1 => Ok(facts::GuardKind::IndexConst),
                2 => Ok(facts::GuardKind::IndexAlloc),
                t => Err(corrupt(name, format!("{t} is not a GuardKind tag"))),
            })
            .collect()
    }
}

// A `CallDispatchKey` spans three arrow columns: a `<name>_tag` byte (0 = Java, 1 = C,
// 2 = Lua, 3 = Cil), and nullable `<name>_name` / `<name>_desc` symbol columns (both present
// iff the variant is `Java` or `Cil`, both null for `C`; `Lua` populates only `<name>_name`).
// Same tag + nullable pattern as `CallTargetObject`.
impl EncodeColumn<facts::CallDispatchKey> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::CallDispatchKey>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        use facts::CallDispatchKeyKind::*;
        let tag_column_name = name.to_owned() + "_tag";
        let name_column_name = name.to_owned() + "_name";
        let desc_column_name = name.to_owned() + "_desc";
        let (mut fields, mut arrays) = <Self as EncodeColumn<u8>>::encode_column(
            &tag_column_name,
            col.iter()
                .map(|c| match c.kind() {
                    Java(_, _) => 0u8,
                    C => 1,
                    Lua(_) => 2,
                    Cil(_, _) => 3,
                })
                .collect_vec(),
        );
        let (name_fields, name_arrays) =
            <Self as EncodeColumn<Option<ArcIntern<str>>>>::encode_column(
                &name_column_name,
                col.iter()
                    .map(|c| match c.kind() {
                        Java(n, _) | Lua(n) | Cil(n, _) => Some(n.clone()),
                        C => None,
                    })
                    .collect_vec(),
            );
        let (desc_fields, desc_arrays) =
            <Self as EncodeColumn<Option<ArcIntern<str>>>>::encode_column(
                &desc_column_name,
                col.iter()
                    .map(|c| match c.kind() {
                        Java(_, d) | Cil(_, d) => Some(d.clone()),
                        C | Lua(_) => None,
                    })
                    .collect_vec(),
            );
        fields.extend(name_fields);
        arrays.extend(name_arrays);
        fields.extend(desc_fields);
        arrays.extend(desc_arrays);
        (fields, arrays)
    }
}

impl DecodeColumn<facts::CallDispatchKey> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<facts::CallDispatchKey>, Error> {
        use facts::CallDispatchKeyKind::*;
        let tag_column_name = name.to_owned() + "_tag";
        let name_column_name = name.to_owned() + "_name";
        let desc_column_name = name.to_owned() + "_desc";
        let tags = <Self as DecodeColumn<u8>>::into_decode_array(&tag_column_name, batch)?;
        let names = <Self as DecodeColumn<Option<ArcIntern<str>>>>::into_decode_array(
            &name_column_name,
            batch,
        )?;
        let descs = <Self as DecodeColumn<Option<ArcIntern<str>>>>::into_decode_array(
            &desc_column_name,
            batch,
        )?;
        let name = |n, what| expect(&name_column_name, n, what);
        let desc = |d, what| expect(&desc_column_name, d, what);
        izip![tags, names, descs]
            .map(|(tag, n, d)| {
                let kind = match tag {
                    0 => Java(
                        name(n, "Java CallDispatchKey missing simple name")?,
                        desc(d, "Java CallDispatchKey missing descriptor")?,
                    ),
                    1 => C,
                    2 => Lua(name(n, "Lua CallDispatchKey missing method name")?),
                    3 => Cil(
                        name(n, "Cil CallDispatchKey missing simple name")?,
                        desc(d, "Cil CallDispatchKey missing descriptor")?,
                    ),
                    t => {
                        return Err(corrupt(
                            &tag_column_name,
                            format!("{t} is not a CallDispatchKey tag"),
                        ));
                    }
                };
                Ok(facts::CallDispatchKey::from(kind))
            })
            .collect()
    }
}

impl EncodeColumn<facts::TaintState> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::TaintState>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<bool>>::encode_column(
            name,
            col.into_iter()
                .map(|s| match s {
                    facts::TaintState::Free => true,
                    facts::TaintState::Restricted => false,
                })
                .collect_vec(),
        )
    }
}

impl DecodeColumn<facts::TaintState> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<facts::TaintState>, Error> {
        Ok(
            <Self as DecodeColumn<bool>>::into_decode_array(name, batch)?
                .into_iter()
                .map(|s| match s {
                    true => facts::TaintState::Free,
                    false => facts::TaintState::Restricted,
                })
                .collect(),
        )
    }
}

impl EncodeColumn<facts::TaintDirection> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::TaintDirection>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<bool>>::encode_column(
            name,
            col.into_iter()
                .map(|s| match s {
                    facts::TaintDirection::Forward => true,
                    facts::TaintDirection::Backward => false,
                })
                .collect_vec(),
        )
    }
}

impl DecodeColumn<facts::TaintDirection> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<facts::TaintDirection>, Error> {
        Ok(
            <Self as DecodeColumn<bool>>::into_decode_array(name, batch)?
                .into_iter()
                .map(|s| match s {
                    true => facts::TaintDirection::Forward,
                    false => facts::TaintDirection::Backward,
                })
                .collect(),
        )
    }
}

impl EncodeColumn<facts::IntentPairKind> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::IntentPairKind>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<u8>>::encode_column(
            name,
            col.into_iter()
                .map(|kind| match kind {
                    facts::IntentPairKind::Explicit => 0,
                    facts::IntentPairKind::Implicit => 1,
                })
                .collect_vec(),
        )
    }
}

impl DecodeColumn<facts::IntentPairKind> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<facts::IntentPairKind>, Error> {
        <Self as DecodeColumn<u8>>::into_decode_array(name, batch)?
            .into_iter()
            .map(|tag| match tag {
                0 => Ok(facts::IntentPairKind::Explicit),
                1 => Ok(facts::IntentPairKind::Implicit),
                t => Err(corrupt(name, format!("{t} is not an IntentPairKind tag"))),
            })
            .collect()
    }
}

impl EncodeColumn<QueryEndpoint> for DefaultEncoder {
    #[inline]
    fn encode_column(name: &str, col: Vec<QueryEndpoint>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        DefaultEncoder::encode_all(
            &[
                &(name.to_owned() + "_infunc"),
                &(name.to_owned() + "_var"),
                &(name.to_owned() + "_path"),
                &(name.to_owned() + "_labels"),
                &(name.to_owned() + "_direction"),
                &(name.to_owned() + "_call_site"),
            ],
            col.into_iter()
                .map(|e| {
                    (
                        e.infunc,
                        e.vertex.0,
                        e.vertex.1,
                        facts::labels_text(&e.labels),
                        e.direction,
                        e.call_site,
                    )
                })
                .collect(),
        )
    }
}

impl DecodeColumn<QueryEndpoint> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<QueryEndpoint>, Error> {
        let labels_column_name = name.to_owned() + "_labels";
        DefaultDecoder::decode_tuples(
            &[
                &(name.to_owned() + "_infunc"),
                &(name.to_owned() + "_var"),
                &(name.to_owned() + "_path"),
                &(name.to_owned() + "_labels"),
                &(name.to_owned() + "_direction"),
                &(name.to_owned() + "_call_site"),
            ],
            batch,
        )?
        .into_iter()
        .map(
            |(infunc, var, path, labels, direction, call_site): (_, _, _, String, _, _)| {
                Ok(QueryEndpoint {
                    infunc,
                    vertex: facts::FlowVertex::new(var, path),
                    labels: facts::labels_from_text(&labels).ok_or_else(|| {
                        corrupt(
                            &labels_column_name,
                            format!(
                                "corrupt kinds {labels:?}\n\
                                 this index was written by an incompatible build; re-run `ctadl index`"
                            ),
                        )
                    })?,
                    direction,
                    call_site,
                    // Not persisted: `saturating` is a search-graph concern re-derived from the
                    // model each query.
                    saturating: false,
                })
            },
        )
        .collect()
    }
}

impl EncodeColumn<facts::PackedCallArg> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::PackedCallArg>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<[u8; 8]>>::encode_column(
            name,
            col.into_iter().map(|s| *s).collect_vec(),
        )
    }
}

impl EncodeColumn<Option<facts::PackedCallArg>> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<Option<facts::PackedCallArg>>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        <Self as EncodeColumn<Option<[u8; 8]>>>::encode_column(
            name,
            col.into_iter().map(|s| s.map(|s| *s)).collect_vec(),
        )
    }
}

impl DecodeColumn<facts::PackedCallArg> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<facts::PackedCallArg>, Error> {
        Ok(
            <Self as DecodeColumn<[u8; 8]>>::into_decode_array(name, batch)?
                .into_iter()
                .map(facts::PackedCallArg)
                .collect(),
        )
    }
}

impl DecodeColumn<Option<facts::PackedCallArg>> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<Option<facts::PackedCallArg>>, Error> {
        Ok(
            <Self as DecodeColumn<Option<[u8; 8]>>>::into_decode_array(name, batch)?
                .into_iter()
                .map(|o| o.map(facts::PackedCallArg))
                .collect(),
        )
    }
}

type FlowVariableRefEncoding = (
    Option<Str>,
    Option<facts::FormalIndex>,
    Option<facts::PackedCallArg>,
);

/// A [`facts::Root`] is two columns, `<name>_index` (the formal, null for a global) and
/// `<name>_global` (the global's name, null for a formal). A site root has no encoding: sites
/// are numbered per run and never saved, so encoding one panics.
impl EncodeColumn<facts::Root> for DefaultEncoder {
    #[inline]
    fn encode_column(name: &str, col: Vec<facts::Root>) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        let names = [format!("{name}_index"), format!("{name}_global")];
        let names = names.iter().map(|s| s.as_ref()).collect_vec();
        <Self as EncodeColumns<(Option<facts::FormalIndex>, Option<Str>)>>::encode_all(
            &names,
            col.into_iter()
                .map(|r| match r.kind() {
                    facts::RootKind::Formal(i) => (Some(i), None),
                    facts::RootKind::Global(g) => (None, Some(g.name())),
                    facts::RootKind::Site(s) => {
                        panic!("internal error: {s} in column {name}: a site root is never saved")
                    }
                })
                .collect_vec(),
        )
    }
}

impl DecodeColumn<facts::Root> for DefaultDecoder {
    #[inline]
    fn into_decode_array(name: &str, batch: &RecordBatch) -> Result<Vec<facts::Root>, Error> {
        let names = [format!("{name}_index"), format!("{name}_global")];
        let names = names.iter().map(|s| s.as_ref()).collect_vec();
        <Self as DecodeColumns<(Option<facts::FormalIndex>, Option<Str>)>>::decode_tuples(
            &names, batch,
        )?
        .into_iter()
        .map(|cols| match cols {
            (Some(i), None) => Ok(facts::Root::formal(i)),
            (None, Some(g)) => Ok(facts::Root::global(facts::GlobalId(g))),
            _ => Err(corrupt(
                name,
                "a root is a formal or a global, and this row is neither or both",
            )),
        })
        .collect()
    }
}

/// A [`facts::FlowVariable`] is four columns: `<name>_tag` (its kind), and `<name>_ref_name`,
/// `<name>_ref_ind` and `<name>_ref_arg`, of which the kind's own one is set and the rest null.
/// All four are built in one pass over the variables.
impl EncodeColumn<facts::FlowVariable> for DefaultEncoder {
    #[inline]
    fn encode_column(
        name: &str,
        col: Vec<facts::FlowVariable>,
    ) -> (Vec<arrowd::Field>, Vec<ArrayRef>) {
        use arrow::array::{Int16Builder, UInt64Builder};
        use facts::FlowVariableKind::*;
        let n = col.len();
        let mut tags = Vec::with_capacity(n);
        let mut names = GenericStringBuilder::<i64>::with_capacity(n, 0);
        let mut inds = Int16Builder::with_capacity(n);
        let mut args = UInt64Builder::with_capacity(n);
        for v in &col {
            let (tag, name, ind, arg) = match v.kind() {
                Local(s) => (0, Some(s.as_str()), None, None),
                Formal(i) => (1, None, Some(*i), None),
                CallArg(packed) => (2, None, None, Some(u64::from_be_bytes(packed.0))),
                Uninit => (3, None, None, None),
                Global(g) => (4, Some(g.name().as_str()), None, None),
                Site(s) => panic!("a deep-read site {s} is never saved"),
            };
            tags.push(tag);
            names.append_option(name);
            inds.append_option(ind);
            args.append_option(arg);
        }
        let fields = vec![
            arrowd::Field::new(format!("{name}_tag"), arrowd::DataType::UInt8, false),
            arrowd::Field::new(
                format!("{name}_ref_name"),
                arrowd::DataType::LargeUtf8,
                true,
            ),
            arrowd::Field::new(format!("{name}_ref_ind"), arrowd::DataType::Int16, true),
            arrowd::Field::new(format!("{name}_ref_arg"), arrowd::DataType::UInt64, true),
        ];
        let arrays: Vec<ArrayRef> = vec![
            Arc::new(UInt8Array::from(tags)),
            Arc::new(names.finish()),
            Arc::new(inds.finish()),
            Arc::new(args.finish()),
        ];
        (fields, arrays)
    }
}

impl DecodeColumn<facts::FlowVariable> for DefaultDecoder {
    #[inline]
    fn into_decode_array(
        name: &str,
        batch: &RecordBatch,
    ) -> Result<Vec<facts::FlowVariable>, Error> {
        let tag_column_name = format!("{name}_tag");
        let ref_column_name = name.to_owned() + "_ref";
        let ref_col_names = [
            (ref_column_name.to_owned() + "_name"),
            (ref_column_name.to_owned() + "_ind"),
            (ref_column_name.to_owned() + "_arg"),
        ];
        let [ref_name, ref_ind, ref_arg] = ref_col_names.each_ref().map(String::as_str);
        let tags = <Self as DecodeColumn<u8>>::into_decode_array(&tag_column_name, batch)?;
        let vals = <Self as DecodeColumns<FlowVariableRefEncoding>>::decode_tuples(
            &[ref_name, ref_ind, ref_arg],
            batch,
        )?;
        izip![tags, vals]
            .map(|(tag, (n, i, a))| match tag {
                0 => Ok(facts::FlowVariable::local(expect(
                    ref_name,
                    n,
                    "local variable missing name",
                )?)),
                1 => Ok(facts::FlowVariable::formal_index(expect(
                    ref_ind,
                    i,
                    "formal variable missing index",
                )?)),
                2 => Ok(facts::FlowVariable::call_arg_packed(expect(
                    ref_arg,
                    a,
                    "call argument variable missing argument",
                )?)),
                3 => Ok(facts::FlowVariable::default()),
                4 => Ok(facts::FlowVariable::global(facts::GlobalId(expect(
                    ref_name,
                    n,
                    "global variable missing name",
                )?))),
                t => Err(corrupt(
                    &tag_column_name,
                    format!("{t} is not a flow variable tag"),
                )),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path column holds each row's `Path::to_dot_string`, however its spelling was put
    /// together, including fields that need escaping.
    #[test]
    fn path_column_spells_each_row() {
        let paths: Vec<facts::Path> = ["", ".a.[4].b", ".b.[4].b", ".a.[4].b", ".deref.#value"]
            .iter()
            .map(|s| s.parse().unwrap())
            .chain([facts::Path::from_symbol_names(["x.y", "deref"])])
            .collect();
        let (_, arrays) =
            <DefaultEncoder as EncodeColumn<facts::Path>>::encode_column("p", paths.clone());
        let column = arrays[0]
            .as_any()
            .downcast_ref::<GenericStringArray<i64>>()
            .unwrap();
        let spelled: Vec<&str> = column.iter().map(Option::unwrap).collect();
        let expected: Vec<String> = paths.iter().map(facts::Path::to_dot_string).collect();
        assert_eq!(spelled, expected);
    }

    /// The index segments `[c]` and `[π]` round-trip through a path column, beside an offset
    /// and a field spelled like an index.
    #[test]
    fn path_column_round_trips_index_segments() {
        use ctadl_ir::cir::PathSegment;
        let paths = vec![
            facts::Path::from_accesses([
                PathSegment::field("a"),
                PathSegment::Index("c".into()),
                PathSegment::IndexUnknown,
            ]),
            facts::Path::from_accesses([
                PathSegment::offset(8),
                PathSegment::Index("8".into()),
                PathSegment::Index("π".into()),
                PathSegment::field("[c]"),
                PathSegment::Deref,
            ]),
        ];
        let (fields, arrays) =
            <DefaultEncoder as EncodeColumn<facts::Path>>::encode_column("p", paths.clone());
        let batch = RecordBatch::try_new(Arc::new(arrowd::Schema::new(fields)), arrays).unwrap();
        let decoded: Vec<facts::Path> =
            <DefaultDecoder as DecodeColumn<facts::Path>>::into_decode_array("p", &batch).unwrap();
        assert_eq!(decoded, paths);
    }

    /// Writes `rows` under `columns` to a fresh file in `dir` and returns its path.
    fn write_table<T>(dir: &std::path::Path, columns: &[&str], rows: Vec<T>) -> std::path::PathBuf
    where
        DefaultEncoder: EncodeColumns<T>,
    {
        let path = dir.join("t.parquet");
        Writer::new(&path).write_iter(columns, rows).unwrap();
        path
    }

    /// Reads `path` as `T` under `columns`, catching a panic: `Err(())` if the read panicked.
    fn read_catching<T>(
        path: &std::path::Path,
        columns: &[&str],
    ) -> Result<Result<Vec<T>, Error>, ()>
    where
        DefaultDecoder: DecodeColumns<T>,
    {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Reader::new(path).read_vec::<T>(columns)
        }))
        .map_err(|_| ())
    }

    /// A byte flipped inside a data page passes the footer checks, so the file opens; reading
    /// the page must then fail with an error, not panic. The flips are offsets into column
    /// "s"'s data page: the first byte of its header, which then names no page type, and two
    /// bytes of its body that trip assertions inside the parquet crate (59.3.0, at
    /// `util/bit_util.rs:697` and `column/reader/decoder.rs:213`).
    #[test]
    fn flipped_byte_in_data_page_reads_as_err() {
        let dir = tempfile::tempdir().unwrap();
        let rows: Vec<(u32, String)> = (0..1000).map(|i| (i, format!("row {i}"))).collect();
        let path = write_table(dir.path(), &["n", "s"], rows);
        let meta = {
            let file = File::open(&path).unwrap();
            ParquetRecordBatchReaderBuilder::try_new(file)
                .unwrap()
                .metadata()
                .clone()
        };
        let page = meta.row_group(0).column(1).data_page_offset() as usize;
        let intact = std::fs::read(&path).unwrap();
        for flip in [0, 25, 1444] {
            let mut bytes = intact.clone();
            bytes[page + flip] ^= 0xff;
            std::fs::write(&path, &bytes).unwrap();
            let read = read_catching::<(u32, String)>(&path, &["n", "s"])
                .unwrap_or_else(|()| panic!("read with byte {flip} of the page flipped panicked"));
            assert!(read.is_err(), "byte {flip} of the page flipped read as Ok");
        }
    }

    /// A file whose columns do not match what the reader asks for is an error, not a panic:
    /// a missing column, a column of another type, a null in a column read as non-null, and a
    /// tag no variant has.
    #[test]
    fn mismatched_schema_reads_as_err() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_table(dir.path(), &["a"], vec![(1u32,), (2,)]);
        let missing = read_catching::<(u32,)>(&path, &["b"]).expect("missing column panicked");
        assert!(missing.is_err());
        let wrong_type =
            read_catching::<(String,)>(&path, &["a"]).expect("wrong column type panicked");
        assert!(wrong_type.is_err());

        let path = write_table(dir.path(), &["a"], vec![(Some(1u32),), (None,)]);
        let null = read_catching::<(u32,)>(&path, &["a"]).expect("null in non-null panicked");
        assert!(null.is_err());

        let path = write_table(dir.path(), &["a"], vec![(0u8,), (7,)]);
        let bad_tag =
            read_catching::<(facts::FormalType,)>(&path, &["a"]).expect("bad tag panicked");
        assert!(bad_tag.is_err());
    }
}
