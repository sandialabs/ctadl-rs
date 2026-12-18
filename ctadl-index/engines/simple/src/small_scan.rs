//! Ascent's own provider, except that under `ascent_par!` a `[]` read of fewer than
//! [`PAR_MIN`] rows runs on the calling thread: `#[ds(crate::small_scan)] relation r(…);`
//! behaves as `relation r(…);` does.
//!
//! Ascent's `[]` index ([`CRelNoIndex`]) keeps one vector per thread of the pool it was made in
//! and reads them with a nested `par_iter`, so every read splits and joins across the pool even
//! when the relation holds one row. A rule that reads a one-row relation such as `path_set` as its
//! second clause does that once per row of its first. This provider's `[]` index is Ascent's,
//! read sequentially when it is small; every other index, the relation's field, and the serial
//! program's indices are Ascent's own.

use ascent::internal::{
    CRelIndexRead, CRelIndexReadAll, CRelIndexWrite, CRelNoIndex, Freezable, RelIndexMerge,
    RelIndexRead, RelIndexReadAll, RelIndexWrite, ToRelIndex,
};
use ascent::rayon::iter::Either;

use crate::lat::{PAR_MIN, SeqPar};

pub use ascent::rel::{rel, rel_codegen, rel_full_ind, rel_ind_common};

macro_rules! small_scan_rel_ind {
    ($name:ident, $ft:ty, $indices:tt, par, (), [], $key:ty, $val:ty) => {
        $crate::small_scan::NoIndex<$val>
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), $ind:tt, $key:ty, $val:ty) => {
        ascent::rel::rel_ind!($name, $ft, $indices, $par, (), $ind, $key, $val)
    };
}
pub(crate) use small_scan_rel_ind as rel_ind;

/// Ascent's `[]` index under `ascent_par!`, read on the calling thread when it is small.
pub struct NoIndex<V>(CRelNoIndex<V>);

impl<V> Default for NoIndex<V> {
    #[inline]
    fn default() -> Self {
        Self(CRelNoIndex::default())
    }
}

impl<V> Freezable for NoIndex<V> {
    #[inline]
    fn freeze(&mut self) {
        self.0.freeze();
    }
    #[inline]
    fn unfreeze(&mut self) {
        self.0.unfreeze();
    }
}

impl<'a, V: 'a> RelIndexRead<'a> for NoIndex<V> {
    type Key = ();
    type Value = &'a V;
    type IteratorType = <CRelNoIndex<V> as RelIndexRead<'a>>::IteratorType;
    #[inline]
    fn index_get(&'a self, key: &()) -> Option<Self::IteratorType> {
        self.0.index_get(key)
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.len_estimate()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.is_empty()
    }
}

impl<'a, V: 'a> RelIndexReadAll<'a> for NoIndex<V> {
    type Key = &'a ();
    type Value = &'a V;
    type ValueIteratorType = <Self as RelIndexRead<'a>>::IteratorType;
    type AllIteratorType = std::iter::Once<(&'a (), Self::ValueIteratorType)>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        self.0.iter_all()
    }
}

impl<'a, V: 'a + Sync + Send> CRelIndexRead<'a> for NoIndex<V> {
    type Key = ();
    type Value = &'a V;
    type IteratorType = Either<
        SeqPar<<CRelNoIndex<V> as RelIndexRead<'a>>::IteratorType>,
        <CRelNoIndex<V> as CRelIndexRead<'a>>::IteratorType,
    >;
    #[inline]
    fn c_index_get(&'a self, key: &()) -> Option<Self::IteratorType> {
        let rows = self.0.index_get(key)?;
        let len: usize = self
            .0
            .vec
            .iter()
            // SAFETY: `index_get` asserts the index is frozen, so no thread writes the vectors.
            .map(|v| unsafe { &*v.data_ptr() }.len())
            .sum();
        if len < PAR_MIN {
            Some(Either::Left(SeqPar(rows)))
        } else {
            self.0.c_index_get(key).map(Either::Right)
        }
    }
}

impl<'a, V: 'a + Sync + Send> CRelIndexReadAll<'a> for NoIndex<V> {
    type Key = &'a ();
    type Value = &'a V;
    type ValueIteratorType = <Self as CRelIndexRead<'a>>::IteratorType;
    type AllIteratorType = ascent::rayon::iter::Once<(&'a (), Self::ValueIteratorType)>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        ascent::rayon::iter::once((&(), self.c_index_get(&()).unwrap()))
    }
}

impl<V> RelIndexWrite for NoIndex<V> {
    type Key = ();
    type Value = V;
    #[inline]
    fn index_insert(&mut self, key: (), value: V) {
        RelIndexWrite::index_insert(&mut self.0, key, value);
    }
}

impl<V> CRelIndexWrite for NoIndex<V> {
    type Key = ();
    type Value = V;
    #[inline]
    fn index_insert(&self, key: (), value: V) {
        CRelIndexWrite::index_insert(&self.0, key, value);
    }
}

impl<V> RelIndexMerge for NoIndex<V> {
    #[inline]
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        CRelNoIndex::move_index_contents(&mut from.0, &mut to.0);
    }
    #[inline]
    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        CRelNoIndex::merge_delta_to_total_new_to_delta(&mut new.0, &mut delta.0, &mut total.0);
    }
    #[inline]
    fn init(new: &mut Self, delta: &mut Self, total: &mut Self) {
        CRelNoIndex::init(&mut new.0, &mut delta.0, &mut total.0);
    }
}

impl<V, Rel> ToRelIndex<Rel> for NoIndex<V> {
    type RelIndex<'a>
        = &'a Self
    where
        Self: 'a,
        Rel: 'a;
    #[inline(always)]
    fn to_rel_index<'a>(&'a self, _rel: &'a Rel) -> Self::RelIndex<'a> {
        self
    }

    type RelIndexWrite<'a>
        = &'a mut Self
    where
        Self: 'a,
        Rel: 'a;
    #[inline(always)]
    fn to_rel_index_write<'a>(&'a mut self, _rel: &'a mut Rel) -> Self::RelIndexWrite<'a> {
        self
    }
}
