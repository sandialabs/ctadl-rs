//! An append-only interner whose lookups take no lock, for the conditions' records.
//!
//! [`Interner`] maps a record to a 32-bit id and back, and never frees. It has `S` shards,
//! chosen by a value's hash. Each shard holds
//! - an open-addressing table of `AtomicU64` entries, `tag << 32 | id`, at most half full, so a
//!   probe always reaches an empty entry. A lookup loads the table and probes it without a
//!   lock; a writer, under the shard's lock, writes the record, then stores its entry with
//!   Release. A full table is copied into one twice its size and the new one published; the
//!   old one is leaked, so a reader still probing it stays sound, and a reader that misses
//!   there looks again under the lock;
//! - the records, in buckets of `FIRST << b` slots allocated on demand, written once each;
//! - an arena of the caller's (`A`) for the records' slices, used only under the lock.
//!
//! Ids are `(local + 1) << log2 S | shard`, never 0.

use std::alloc::{Layout, alloc, handle_alloc_error};
use std::ptr::{self, NonNull};
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

/// Slots in a shard's first bucket of records; bucket `b` holds `FIRST << b`.
const FIRST: u64 = 16;
/// Enough buckets for `2^32` records.
const BUCKETS: usize = 29;
/// Entries in a shard's first table.
const FIRST_TABLE: usize = 16;

/// Allocates room for `n` values of `U`, uninitialized and never freed.
fn alloc_uninit<U>(n: usize) -> *mut U {
    let layout = Layout::array::<U>(n).expect("interner allocation overflows isize");
    if layout.size() == 0 {
        return NonNull::dangling().as_ptr();
    }
    // SAFETY: `layout` has nonzero size.
    let p = unsafe { alloc(layout) };
    if p.is_null() {
        handle_alloc_error(layout);
    }
    p.cast()
}

/// Bucket `b` and index `i` within it of the `n`th slot, where bucket `b` holds `FIRST << b`.
#[inline]
fn split(n: u64) -> (usize, usize) {
    let x = n + FIRST;
    let b = x.ilog2() - FIRST.ilog2();
    (b as usize, (x - (FIRST << b)) as usize)
}

/// An open-addressing table of `tag << 32 | id` entries, 0 for empty. Never freed.
struct Table {
    mask: usize,
    entries: *const AtomicU64,
}

impl Table {
    fn new(cap: usize) -> &'static Table {
        let entries = alloc_uninit::<AtomicU64>(cap);
        for i in 0..cap {
            // SAFETY: `i < cap`, inside the allocation, which nothing else holds yet.
            unsafe { entries.add(i).write(AtomicU64::new(0)) };
        }
        Box::leak(Box::new(Table {
            mask: cap - 1,
            entries,
        }))
    }

    #[inline]
    fn entry(&self, i: usize) -> &AtomicU64 {
        // SAFETY: `i & mask < cap`, and every entry was initialized in `new`.
        unsafe { &*self.entries.add(i & self.mask) }
    }

    /// Stores `e` in the first empty entry from its tag on. Only under the shard's lock.
    fn insert(&self, e: u64) {
        let mut i = (e >> 32) as usize;
        while self.entry(i).load(Ordering::Relaxed) != 0 {
            i += 1;
        }
        self.entry(i).store(e, Ordering::Release);
    }
}

/// A shard's state that only its lock may change.
struct Writer<A> {
    len: u32,
    table_len: usize,
    bytes: usize,
    arena: A,
}

#[repr(align(128))]
struct Shard<R: 'static, A> {
    table: AtomicPtr<Table>,
    recs: [AtomicPtr<R>; BUCKETS],
    lock: Mutex<Writer<A>>,
}

/// A record type's arena, for the slices records point into.
pub(super) trait Arena: Send + Sized {
    /// An empty arena.
    const EMPTY: Self;

    /// Heap bytes the arena holds.
    fn bytes(&self) -> usize;
}

impl Arena for () {
    const EMPTY: Self = ();

    fn bytes(&self) -> usize {
        0
    }
}

/// A sharded, append-only interner of records `R`, whose ids fit in `BITS` bits.
pub(super) struct Interner<R: 'static, A, const S: usize, const BITS: u32> {
    shards: [Shard<R, A>; S],
}

// SAFETY: records are written once, under the shard's lock, before any thread can reach them,
// and then only read; `R: Sync` lets them be read from any thread. The arena is used only
// under the lock.
unsafe impl<R: Send + Sync, A: Send, const S: usize, const BITS: u32> Sync
    for Interner<R, A, S, BITS>
{
}

impl<R: Send + Sync + 'static, A: Arena, const S: usize, const BITS: u32> Interner<R, A, S, BITS> {
    const LOG2_S: u32 = S.trailing_zeros();

    /// An empty interner, for a `static`.
    pub const fn new() -> Self {
        const { assert!(S.is_power_of_two() && BITS <= 32 && BITS > S.trailing_zeros()) };
        Self {
            shards: [const {
                Shard {
                    table: AtomicPtr::new(ptr::null_mut()),
                    recs: [const { AtomicPtr::new(ptr::null_mut()) }; BUCKETS],
                    lock: Mutex::new(Writer {
                        len: 0,
                        table_len: 0,
                        bytes: 0,
                        arena: A::EMPTY,
                    }),
                }
            }; S],
        }
    }

    #[inline]
    fn shard(&self, h: u64) -> &Shard<R, A> {
        &self.shards[h as usize & (S - 1)]
    }

    /// The record of `id`, without a lock.
    ///
    /// `id` must have been issued by this interner, and the caller must happen after its
    /// issue: it got the id from `find` or `insert`, or from something that synchronized with
    /// a thread that did.
    #[inline]
    pub fn get(&self, id: u32) -> &'static R {
        let shard = &self.shards[id as usize & (S - 1)];
        let local = (id >> Self::LOG2_S) - 1;
        let (b, i) = split(local as u64);
        let bucket = shard.recs[b].load(Ordering::Acquire);
        // SAFETY: the caller's contract: `insert` wrote slot `i` of bucket `b` and stored the
        // bucket pointer before issuing `id`, and neither is ever freed or written again.
        unsafe { &*bucket.add(i) }
    }

    /// The id of the record hashed `h` that `eq` accepts, if one was interned. No lock.
    #[inline]
    pub fn find(&self, h: u64, eq: impl Fn(&'static R) -> bool) -> Option<u32> {
        let t = self.shard(h).table.load(Ordering::Acquire);
        if t.is_null() {
            return None;
        }
        // SAFETY: a published table is never freed.
        Self::probe(unsafe { &*t }, h, |id| eq(self.get(id)))
    }

    #[inline]
    fn probe(t: &Table, h: u64, eq: impl Fn(u32) -> bool) -> Option<u32> {
        let tag = (h >> 32) as u32;
        let mut i = tag as usize;
        loop {
            let e = t.entry(i).load(Ordering::Acquire);
            if e == 0 {
                return None;
            }
            if (e >> 32) as u32 == tag && eq(e as u32) {
                return Some(e as u32);
            }
            i += 1;
        }
    }

    /// The id of the record hashed `h` that `eq` accepts, interning `make(id, arena)` if
    /// there is none.
    pub fn intern(
        &self,
        h: u64,
        eq: impl Fn(&'static R) -> bool,
        make: impl FnOnce(u32, &mut A) -> R,
    ) -> u32 {
        if let Some(id) = self.find(h, &eq) {
            return id;
        }
        let shard = self.shard(h);
        let mut w = shard.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut t = shard.table.load(Ordering::Acquire);
        if !t.is_null()
            // SAFETY: as in `find`.
            && let Some(id) = Self::probe(unsafe { &*t }, h, |id| eq(self.get(id)))
        {
            return id;
        }
        let local = w.len;
        let id = (local as u64 + 1) << Self::LOG2_S | (h & (S as u64 - 1));
        if id >= 1 << BITS {
            panic!(
                "cond interner of {} is full",
                std::any::type_name::<R>()
            );
        }
        let id = id as u32;
        let (b, i) = split(local as u64);
        let mut bucket = shard.recs[b].load(Ordering::Relaxed);
        if bucket.is_null() {
            let n = (FIRST << b) as usize;
            bucket = alloc_uninit::<R>(n);
            w.bytes += n * size_of::<R>();
            shard.recs[b].store(bucket, Ordering::Release);
        }
        let rec = make(id, &mut w.arena);
        // SAFETY: `i < FIRST << b`, the bucket's length; slot `local` was never written, the
        // lock excludes other writers, and no reader has `id` yet.
        unsafe { bucket.add(i).write(rec) };
        w.len = local + 1;
        // Keep the table at most half full.
        if t.is_null() || 2 * (w.len as usize) > w.table_len {
            let cap = if t.is_null() {
                FIRST_TABLE
            } else {
                2 * w.table_len
            };
            let new = Table::new(cap);
            w.bytes += cap * size_of::<AtomicU64>();
            if !t.is_null() {
                // SAFETY: as in `find`.
                let old = unsafe { &*t };
                for j in 0..w.table_len {
                    let e = old.entry(j).load(Ordering::Relaxed);
                    if e != 0 {
                        new.insert(e);
                    }
                }
            }
            w.table_len = cap;
            t = ptr::from_ref(new).cast_mut();
            shard.table.store(t, Ordering::Release);
        }
        // SAFETY: as in `find`.
        unsafe { &*t }.insert((h >> 32) << 32 | id as u64);
        id
    }

    /// How many records there are and the heap bytes they take.
    pub fn stats(&self) -> immortal::Stats {
        let mut s = immortal::Stats::default();
        for shard in &self.shards {
            let w = shard.lock.lock().unwrap_or_else(|e| e.into_inner());
            s.entries += w.len as usize;
            s.bytes += w.bytes + w.arena.bytes();
        }
        s
    }
}

/// A bump arena of `T`s, never freed: chunks of at least `MIN_CHUNK` values, each twice the
/// last up to `MAX_CHUNK`. A slice never straddles chunks.
pub(super) struct Bump<T> {
    ptr: *mut T,
    left: usize,
    next: usize,
    bytes: usize,
}

const MIN_CHUNK: usize = 64;
const MAX_CHUNK: usize = 1 << 16;

// SAFETY: the arena owns its chunks, and only `alloc`, through `&mut self`, writes them.
unsafe impl<T: Send> Send for Bump<T> {}

impl<T> Bump<T> {
    pub const fn new() -> Self {
        Self {
            ptr: ptr::null_mut(),
            left: 0,
            next: MIN_CHUNK,
            bytes: 0,
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Copies `items` into the arena, for good.
    pub fn alloc(&mut self, items: impl ExactSizeIterator<Item = T>) -> &'static [T] {
        let n = items.len();
        if n == 0 {
            return &[];
        }
        if n > self.left {
            let cap = self.next.max(n);
            self.ptr = alloc_uninit::<T>(cap);
            self.left = cap;
            self.bytes += cap * size_of::<T>();
            self.next = (2 * self.next).min(MAX_CHUNK);
        }
        let start = self.ptr;
        let mut k = 0;
        for x in items.take(n) {
            // SAFETY: `k < n <= left`, inside the current chunk, never written before.
            unsafe { start.add(k).write(x) };
            k += 1;
        }
        assert_eq!(k, n, "an ExactSizeIterator of the length it said");
        // SAFETY: `n <= left`.
        self.ptr = unsafe { start.add(n) };
        self.left -= n;
        // SAFETY: the `n` values at `start` were just written, and the chunk is never freed or
        // written again.
        unsafe { std::slice::from_raw_parts(start, n) }
    }
}
