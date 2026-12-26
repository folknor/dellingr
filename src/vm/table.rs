use crate::vm::lua_val::ValKind;
use std::cell::Cell;
use std::hash::{Hash, Hasher};

mod hash_slots;

use hash_slots::HashSlots;

// Storage reports key, growth and snapshot-shape failures locally. The conversion to
// VM `Error` preserves script-visible text; snapshot loading keeps its
// location in `LoadError` when it consumes the local reason directly.
use super::Error;
use super::TypeError;
use super::Val;
use super::caches::TableKeySlot;
use super::object::{GcHeap, Markable, ObjectPtr, ResidentBytes, StringPtr, TablePtr};
#[cfg(feature = "snapshot")]
use crate::error::{InternalFault, SnapshotTableFault};

use crate::limits::tuning::RESIDENT_BYTES_PER_ARRAY_SLOT;
use crate::limits::tuning::TABLE_INLINE_CAPACITY as INLINE_CAPACITY;

/// Tag bit marking a slot index (as handed to inline caches and the `pairs`
/// cursor) as an array-part slot. Untagged indices are hash-part positions.
/// A tagged index carries the absolute key minus one, not a position in the
/// physical window, so moving the window invalidates no cached index, and
/// tagging keeps hash positions independent of the array's length, so
/// growing the array invalidates none either.
const ARRAY_SLOT_TAG: usize = 1 << (usize::BITS - 1);

/// The largest logical array length a table can reach. It is a
/// representation limit, not a semantic one: below it every key in
/// `1..=len + 1` is an exact, distinct `f64`, `len + 1` cannot overflow, and
/// `ARRAY_SLOT_TAG | (key - 1)` cannot collide with the tag. Growing past it
/// returns a table-growth error. Snapshot loading rejects a larger length.
/// Physical array growth also returns an error if its reservation fails.
pub(super) const MAX_ARRAY_LEN: usize = {
    const EXACT_F64_LIMIT: u64 = (1 << 53) - 2;
    let tag_limit = (ARRAY_SLOT_TAG - 2) as u64;
    (if tag_limit < EXACT_F64_LIMIT {
        tag_limit
    } else {
        EXACT_F64_LIMIT
    }) as usize
};

/// How many already-nil slots past the dead-prefix hint one append, or one
/// nil write at the hint, may step over. A fixed bound keeps every operation
/// O(1) while letting a FIFO-shaped workload close any lag between the hint
/// and the true dead prefix within O(lag / LEAD_CATCH_UP) pushes.
const LEAD_CATCH_UP: usize = 8;

/// Capacity a window keeps when it is emptied, so a queue that drains and
/// refills does not reallocate on every cycle while a large emptied array
/// still returns its storage.
const EMPTIED_WINDOW_CAPACITY: usize = 16;

/// The table-key forms rejected by Lua before hashing or equality is used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InvalidTableKey {
    Nil,
    Nan,
}

#[derive(Debug)]
pub(super) enum TableError {
    InvalidKey(InvalidTableKey),
    GrowthFailed,
    #[cfg(feature = "snapshot")]
    InvalidSnapshot(SnapshotTableFault),
}

impl From<TableError> for Error {
    fn from(error: TableError) -> Self {
        match error {
            TableError::GrowthFailed => Self::new(crate::error::ErrorKind::TableGrowthFailed, 0, 0),
            TableError::InvalidKey(InvalidTableKey::Nil) => Self::new(TypeError::TableKeyNil, 0, 0),
            TableError::InvalidKey(InvalidTableKey::Nan) => Self::new(TypeError::TableKeyNan, 0, 0),
            #[cfg(feature = "snapshot")]
            TableError::InvalidSnapshot(fault) => {
                Self::internal_fault(InternalFault::SnapshotTable(fault))
            }
        }
    }
}

/// A non-negative integral number bounded by a collection's maximum index.
#[inline]
#[expect(
    clippy::float_cmp,
    reason = "An exact integrality test: a key is an index only when it equals its floor."
)]
pub(super) fn integer_index(value: f64, maximum: usize) -> Option<usize> {
    (value >= 0.0 && value <= maximum as f64 && value == value.floor()).then_some(value as usize)
}

/// Convert a Lua array key in `1..=len` to a zero-based slot.
#[inline]
pub(super) fn array_index(value: f64, len: usize) -> Option<usize> {
    if value >= 1.0 {
        integer_index(value, len).map(|index| index - 1)
    } else {
        None
    }
}

/// Whether a numeric key extends an array of the given length.
#[inline]
#[expect(
    clippy::float_cmp,
    reason = "Only the exact next index extends the array."
)]
pub(super) fn is_append_key(value: f64, len: usize) -> bool {
    value == (len + 1) as f64
}

/// A table key before applying the VM's canonical numeric equality rule.
// Snapshot keys use different payload types but share the same normalizer.
pub(super) enum TableKeyInput<S, O, F> {
    Nil,
    Bool(bool),
    Number(f64),
    String(S),
    Object(O),
    RustFn(F),
}

/// A table key represented with negative zero canonicalized and invalid keys
/// removed. The reference payload types are chosen by the caller.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum NormalizedTableKey<S, O, F> {
    Bool(bool),
    Number(u64),
    String(S),
    Object(O),
    RustFn(F),
}

/// Apply the common table-key validity and equality rule.
///
/// Iteration preserves the key that opened the slot, including the sign of
/// zero. Live updates and in-place revivals keep it. Re-adding a deleted
/// key at the back opens a new slot with the incoming representation.
/// Load validation uses the returned key to compare serialized values.
#[inline]
pub(super) fn normalize_table_key<S, O, F>(
    key: TableKeyInput<S, O, F>,
) -> std::result::Result<NormalizedTableKey<S, O, F>, InvalidTableKey> {
    match key {
        TableKeyInput::Nil => Err(InvalidTableKey::Nil),
        TableKeyInput::Bool(value) => Ok(NormalizedTableKey::Bool(value)),
        TableKeyInput::Number(value) => {
            if value.is_nan() {
                Err(InvalidTableKey::Nan)
            } else {
                let bits = value.to_bits();
                Ok(NormalizedTableKey::Number(if bits << 1 == 0 {
                    0
                } else {
                    bits
                }))
            }
        }
        TableKeyInput::String(value) => Ok(NormalizedTableKey::String(value)),
        TableKeyInput::Object(value) => Ok(NormalizedTableKey::Object(value)),
        TableKeyInput::RustFn(value) => Ok(NormalizedTableKey::RustFn(value)),
    }
}

impl Val {
    /// Validate and normalize a runtime table key without dereferencing it.
    #[inline]
    pub(super) fn table_key(
        self,
    ) -> std::result::Result<
        NormalizedTableKey<super::object::StringPtr, ObjectPtr, super::RustFnId>,
        InvalidTableKey,
    > {
        let value = self;
        let input = match value.kind() {
            ValKind::Nil => TableKeyInput::Nil,
            ValKind::Bool(value) => TableKeyInput::Bool(value),
            ValKind::Num(value) => TableKeyInput::Number(value),
            ValKind::Str(value) => TableKeyInput::String(value),
            ValKind::Obj(value) => TableKeyInput::Object(value),
            ValKind::RustFn(value) => TableKeyInput::RustFn(value),
        };
        normalize_table_key(input)
    }
}

/// A valid Lua table key: a value that passed the table-key normalizer, so
/// it is neither nil nor NaN. It keeps its original `Val` for iteration,
/// including negative zero.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TableKey(Val);

// `Val` is only `PartialEq` because NaN is unequal to itself. A
// `TableKey` has passed the table-key normalizer, so it is never NaN, and
// equality here is reflexive.
impl Eq for TableKey {}

impl TableKey {
    /// Validate a runtime value and wrap it as a table-storage key.
    #[inline]
    pub(super) fn new(value: Val) -> std::result::Result<Self, InvalidTableKey> {
        value.table_key().map(|_| Self(value))
    }

    /// Wrap a key already validated by the bytecode verifier or by an earlier
    /// table insertion. The debug assertion checks that proof without adding
    /// work to release template construction or inline-table promotion.
    #[inline]
    pub(super) fn from_prevalidated(value: Val) -> Self {
        debug_assert!(
            Self::new(value).is_ok(),
            "prevalidated table keys must satisfy the table-key normalizer"
        );
        Self(value)
    }

    /// Return the value carried by this key.
    #[inline]
    pub(super) fn value(self) -> Val {
        self.0
    }
}

/// Hash a table key consistently with `Val` equality: numeric keys hash their
/// normalized bits (so -0.0 and +0.0 collide), and other key types hash their
/// pointer or scalar payload directly. `Val` deliberately has no `Hash` impl;
/// this is the only hash of runtime key values.
///
/// Forced inline: every hash-part lookup and insert runs it, and the `#[inline]`
/// hint alone was dropped when unrelated changes reshaped the field-read miss
/// path, which made a record-reading workload spend more cycles calling it
/// than looking keys up. It is a scalar match that neither allocates nor
/// re-enters, so it adds nothing to frames live across native re-entry.
#[inline(always)]
fn hash_table_key_value<H: Hasher>(value: Val, hasher: &mut H) {
    match value.kind() {
        ValKind::Nil => (),
        ValKind::Bool(value) => value.hash(hasher),
        ValKind::Num(number) => {
            let bits = match normalize_table_key::<(), (), ()>(TableKeyInput::Number(number)) {
                Ok(NormalizedTableKey::Number(bits)) => bits,
                Err(InvalidTableKey::Nan) => {
                    crate::numeral::CANONICAL_NAN_BITS.hash(hasher);
                    return;
                }
                Err(InvalidTableKey::Nil) | Ok(_) => {
                    unreachable!("numeric table keys normalize to numeric keys")
                }
            };
            bits.hash(hasher);
        }
        ValKind::Str(ptr) => ptr.hash(hasher),
        ValKind::Obj(ptr) => ptr.hash(hasher),
        ValKind::RustFn(function) => function.hash(hasher),
    }
}

/// A key value hashed with the table-key hash, for the hash part's own
/// index (`HashSlots`), without giving `Val` a general-purpose `Hash`.
#[derive(Clone, Copy)]
struct TableLookupKey(Val);

impl Hash for TableLookupKey {
    #[inline(always)]
    fn hash<H: Hasher>(&self, hasher: &mut H) {
        hash_table_key_value(self.0, hasher);
    }
}

/// Cheap rejection for the only runtime values that cannot be table keys.
/// Valid keys are hashed and compared using the shared table-key semantics.
#[inline]
fn is_valid_table_key(value: &Val) -> bool {
    !value.is_nil() && !matches!(value.kind(), ValKind::Num(number) if number.is_nan())
}

impl Hash for TableKey {
    #[inline]
    fn hash<H: Hasher>(&self, hasher: &mut H) {
        hash_table_key_value(self.0, hasher);
    }
}

/// Storage for the hash part. Small parts (<=4 entries) use inline array
/// storage for better cache locality and reduced allocation overhead. Larger
/// parts use `HashSlots`, an insertion-ordered slot vector with its own
/// lookup index, for deterministic `pairs()` iteration.
///
/// Dead slots retain their keys as strong references until compaction. This
/// keeps cleared traversal controls valid across collection and snapshot load.
///
/// Footprint, measured on x86_64: the enum is 72 bytes, the four inline pairs
/// 64 of them plus `len` and the tag; `HashSlots` is 56 and `SlotPolicy` 2.
/// The inline pairs are not dead space in a map or pure-array table: storing
/// `HashSlots` and `SlotPolicy` directly, with no inline variant, would round
/// to 64 bytes with this layout, so dropping inline storage recovers one
/// word of the table slot, not 64 bytes. The other one-word shapes (the tag
/// folded into the tally's spare bits under a hand-tagged union, or
/// `hash_migratable` moved into the map arm and rescanned from the inline
/// pairs) were declined: the first trades an enum-enforced invariant for
/// unsafe drop bookkeeping, the second turns the `== 0` gates on array
/// appends into a scan, each for 8 bytes nobody has measured. The larger
/// lever, the array window fields of `Table`, was tried and declined: see
/// the `Table` doc.
#[derive(Debug)]
enum TableStorage {
    /// Inline storage for small tables. Stores key-value pairs directly.
    /// `len` tracks how many slots are used (0..=INLINE_CAPACITY).
    Inline {
        entries: [(Val, Val); INLINE_CAPACITY],
        len: u8,
    },
    /// Slot-vector storage for larger tables. Maintains insertion order.
    ///
    /// Only map storage carries a slot policy (`Table::set_slot_policy`), so
    /// it costs no space in the larger inline variant.
    Map(HashSlots, SlotPolicy),
}

// The measured storage size the doc above reasons from; a change here moves
// the table arena stride pinned in `object.rs`.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<TableStorage>() == 72);

/// How a map keeps its hash slots. The default is every table's; the global
/// table uses the other two settings (see `vm/global_env.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SlotPolicy {
    /// A tombstoned key written live again takes its old slot back, keeping
    /// its place in `pairs` order, instead of moving to the back. No slot is
    /// vacated, so the slot count never grows from re-adding a key.
    pub(super) revive_in_place: bool,
    /// Tombstones are never compacted: every key once written keeps its slot.
    pub(super) retain_dead: bool,
}

/// A table's snapshot form, borrowed (`Table::snapshot_view`). Entries are
/// the live array span with its implied numeric keys, then the map-storage
/// marker when the hash part is a map, then every physical hash slot.
#[cfg(feature = "snapshot")]
#[derive(Clone, Copy)]
pub(super) struct SnapshotView<'a> {
    vlen: usize,
    /// The key of `array[0]`.
    first_key: usize,
    array: &'a [Val],
    map_marker: bool,
    hash: &'a [(Val, Val)],
}

#[cfg(feature = "snapshot")]
impl SnapshotView<'_> {
    /// The logical array length.
    pub(super) fn array_len(&self) -> usize {
        self.vlen
    }

    /// How many leading entries are array slots.
    pub(super) fn array_slots(&self) -> usize {
        self.array.len()
    }

    pub(super) fn len(&self) -> usize {
        self.array.len() + usize::from(self.map_marker) + self.hash.len()
    }

    /// Entry `index`, which must be below `len()`.
    pub(super) fn entry(&self, index: usize) -> (Val, Val) {
        if let Some(value) = self.array.get(index) {
            return (Val::num((self.first_key + index) as f64), *value);
        }
        let index = index - self.array.len();
        if self.map_marker {
            if index == 0 {
                return (Val::NIL, Val::boolean(true));
            }
            return self.hash[index - 1];
        }
        self.hash[index]
    }
}

/// Iterates occupied hash slots in insertion order, yielding only keys whose
/// values are live. The index is the original physical slot, including any
/// tombstones skipped before it.
#[cfg(test)]
enum LiveHashEntries<'a> {
    Inline {
        entries: &'a [(Val, Val)],
        len: usize,
        index: usize,
    },
    Map {
        entries: std::slice::Iter<'a, (Val, Val)>,
        index: usize,
    },
}

#[cfg(test)]
impl Iterator for LiveHashEntries<'_> {
    type Item = (usize, Val, Val);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            LiveHashEntries::Inline {
                entries,
                len,
                index,
            } => {
                // bounded: the cursor advances through at most INLINE_CAPACITY slots.
                while *index < *len {
                    let current = *index;
                    *index += 1;
                    let (key, value) = entries[current];
                    if !value.is_nil() {
                        return Some((current, key, value));
                    }
                }
                None
            }
            LiveHashEntries::Map { entries, index } => {
                // bounded: each step consumes one remaining hash slot.
                for (key, value) in entries.by_ref() {
                    let current = *index;
                    *index += 1;
                    // A vacant slot's value is nil too.
                    if !value.is_nil() {
                        return Some((current, *key, *value));
                    }
                }
                None
            }
        }
    }
}

/// The result of advancing a table iterator.
pub(super) enum TableNext {
    Pair(Val, Val),
    End,
    InvalidKey,
}

/// The result of advancing a table iterator, retaining the physical storage
/// index of a returned pair for the `pairs` cursor cache.
#[derive(Debug)]
pub(super) enum TableNextWithIndex {
    Pair { index: usize, key: Val, value: Val },
    End,
    InvalidKey,
}

/// A position in iteration order: the array part first, then the hash part.
#[derive(Clone, Copy)]
enum Position {
    Array(usize),
    Hash(usize),
}

impl Default for TableStorage {
    fn default() -> Self {
        TableStorage::Inline {
            entries: Default::default(),
            len: 0,
        }
    }
}

// Slot tokens: what an inline cache holds to find a key again without a
// keyed lookup. Their fields are private, so only `Table` mints them (from a
// lookup by key) and only `Table` interprets them; no code outside this file
// compares a shape version (the global environment reads and sets one only to
// allocate stamps, `version_stamp`). Every token rests on one rule, which
// the version-bump sites below keep and the debug shape witness checks:
//
//   While a table's shape version is unchanged, every existing hash slot
//   keeps its key. A slot may die and revive in place, and new slots may be
//   appended, but nothing is removed, reordered or renamed. Every operation
//   that does one of those moves the version (`compact_dead`, the inline
//   shift-out and the vacate-rename in `insert`, `rebuild_from_snapshot`).
//   `swap_contents` replaces the whole contents, which carry their own
//   version; it is sound because the global environment, its only caller,
//   never installs two contents with the same version (`restricted_stamp`
//   in `global_env.rs`).
//
// Array-part tokens carry tagged indices naming absolute keys, which survive
// any window move, so the array part never moves the version.
//
// A token names a position, not a table: Table does not know its own heap
// handle. Applying a token to another table answers about that table's slot,
// so every holder keeps the table's handle beside the token and checks the
// table's identity itself (inline caches also rely on collection clearing
// entries whose table was freed before its slot's generation can wrap,
// `RuntimeCaches::drop_dead_entries`). Nor
// does a token record its key: a holder that skips the key comparison (a
// current-version read) relies on its cache slot serving one key, which the
// bytecode verifier proves for every cached operand, saved ones included.

/// A slot that held a live value for some key when [`Table::find_slot`]
/// minted it. On that same table an unchanged version names that key's slot
/// (which may since have died); after a change, [`Table::renew_slot`]
/// re-checks the key at the same position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SlotRef {
    version: u64,
    index: usize,
}

/// What [`Table::probe_hash`] found for a key in a table that revives keys
/// in place (the global table), checked by one version comparison:
///
/// - The key's hash slot, live or a tombstone. Under an unchanged version a
///   nil there is the key's answer, not a miss: the key keeps this slot
///   while it is dead, and no other slot can take it.
/// - Proof that the key had no hash slot at this slot count. A key with no
///   slot can gain one only by appending a slot, which grows the count, and
///   everything else moves the version. This proves the key absent from
///   the table only for a key that cannot live in the array part (the
///   global table's string keys); for a number it says nothing about the
///   array.
///
/// Flat rather than an enum: the store is forced inline into the dispatch
/// loop, and in a dev build a match binding there is a stack slot of every
/// native level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HashProbe {
    version: u64,
    /// The slot's index when `present`, else the hash slot count.
    at: usize,
    present: bool,
}

impl HashProbe {
    /// Whether the key had a hash slot, live or dead.
    pub(super) fn has_slot(self) -> bool {
        self.present
    }
}

/// A slot position whose key is re-checked on every use
/// ([`Table::value_if_key`]), independent of the shape version.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct KeyedIndex(usize);

impl KeyedIndex {
    /// The position in 32 bits, saturating: every position from `u32::MAX`
    /// up narrows to `u32::MAX`, which a cache storing the narrow form
    /// reserves as its empty marker and so keeps no guess for.
    pub(super) fn narrow(self) -> u32 {
        crate::saturate::saturating_cast(self.0)
    }

    pub(super) fn widen(narrow: u32) -> Self {
        // Saturating: a position past the address space reads as missing.
        Self(crate::saturate::saturating_cast(narrow))
    }
}

/// What the debug shape witness last saw: the version, the number of hash
/// slots, and a fingerprint of their keys in physical order.
#[cfg(debug_assertions)]
#[derive(Clone, Copy, Debug)]
struct ShapeWitness {
    version: u64,
    len: usize,
    fingerprint: u64,
}

/// A Lua table: an array part for keys `1..=vlen` beside an
/// insertion-ordered hash part for everything else.
///
/// The array part is logical: `vlen` is its length, and only a window of it,
/// keys `base + 1..=base + array.len()`, is stored. Every array key outside
/// the window is nil. Which keys are array keys, `#`, `pairs` order and
/// where a later write lands depend only on `vlen` and the live values, never
/// on where the window sits, so moving the window is invisible to scripts.
///
/// Shape rules, which every mutation preserves:
///
/// - Key `k` with `1 <= k <= vlen` is an array key: it lives only in the
///   window (a nil there, or a key outside the window, means absent). The
///   hash part may still hold a dead tombstone for such a key, left by
///   migration, but never a live one.
/// - `vlen` grows only by appending key `vlen + 1`, after which any live hash
///   entries for the following keys migrate into the array. So the hash part
///   never holds a live entry for key `vlen + 1`. `vlen` never shrinks
///   outside a snapshot rebuild: an array key stays one for the table's
///   lifetime.
/// - The window moves only when a live value is written to an absent key or
///   the array is appended to: its dead prefix is dropped at an append, an
///   all-dead window (`array_live == 0`, whatever order its slots were
///   cleared in) is re-anchored at the next append or write outside it, and a live
///   write outside it extends it. Assigning nil never moves it, so a `pairs`
///   traversal can assign nil to any visited key; adding keys during a
///   traversal is undefined in Lua, and even then a control key in
///   `1..=vlen` resumes the scan correctly. GC and saving never move it, so
///   its position cannot depend on collection timing or on a save.
///
/// `pairs()` visits live array slots in ascending key order, then the hash
/// part in insertion order. Both are deterministic functions of the
/// operation history, and a snapshot preserves `vlen` so a loaded table
/// continues identically.
///
/// Footprint: the array state (`array`, `base`, `vlen`, `lead`,
/// `array_live`, 56 bytes on x86_64) sits in every table, records that never
/// have an array part included. Overlapping it with the hash part was
/// built and measured on 2026-12-01: an enum of a hash arm (`TableStorage`
/// inline, array state implicitly default) and an array arm (array state
/// inline, hash part boxed), which took the release table slot from 168 to
/// 112 bytes. On bygg, matched against c60b9d3, `record_tables` ran 9-14%
/// slower and `list_literals` 10-15% slower under all five code-alignment
/// recipes (`numeric_index` +3%; `short_tables` and `table_mixed` 1-2%
/// faster). Pure-hash records paid a second tag test on every hash access,
/// and every list constructor paid the move into the array arm; half of
/// `list_literals`' constructors are mixed and pay the hash box as well.
/// Matching the three arms directly at the hot sites could win back the
/// record case, not the mixed-constructor one. A shape still open: keep
/// both payload headers (`Vec` and `TableStorage`) inline and overlap only
/// the cold window metadata, deriving `base` and `vlen` for the common
/// window that starts at key 1 and ends at `vlen`.
#[derive(Debug)]
pub(super) struct Table {
    /// The stored window of the array part: `array[i]` holds key
    /// `base + i + 1`.
    array: Vec<Val>,
    /// Number of array keys below the window.
    base: usize,
    /// The logical array length. `base + array.len() <= vlen`.
    vlen: usize,
    /// A lower bound on the window's dead prefix: `array[..lead]` are all
    /// nil. Storage metadata only; nothing observable depends on it.
    lead: usize,
    /// Exact number of non-nil slots, independent of the bounded prefix hint.
    /// This cannot be narrowed to u32: the window can exceed u32::MAX slots
    /// on 64-bit hosts. The logical key limit needs 53 bits, as do base and
    /// lead, so pairing these counters in one usize would truncate valid
    /// tables. Keep this exact unless storage metadata is redesigned together.
    array_live: usize,
    storage: TableStorage,
    metatable: Option<TablePtr>,
    /// Shape version for hash-part key/index stability (the rule is at the
    /// slot tokens above). Value updates do not bump this, and neither does
    /// anything in the array part, whose tagged indices name absolute keys
    /// and so survive window moves.
    version: Cell<u64>,
    /// The hash part's tombstone count and the array part's `dense` proof,
    /// sharing one word so the proof costs no table (and so no object slot)
    /// any size.
    tally: TombstonesAndDense,
    /// Exact number of live hash entries whose key could ever migrate into
    /// the array part (`may_migrate`). While it is zero no append can pull a
    /// key in, so appends to a table with named fields push directly and a
    /// positional batch extends in one step instead of probing the hash for
    /// `vlen + 2`. Maintained wherever a hash entry turns live or dead:
    /// `hash_remove` owns the decrement migration relies on.
    hash_migratable: usize,
    /// The last shape `debug_assert_invariants` observed, against which it
    /// checks the version rule; `None` when the last check was skipped.
    #[cfg(debug_assertions)]
    shape_witness: Cell<Option<ShapeWitness>>,
}

/// Four table facts in one word:
/// `(dead << 3) | (on_route << 2) | (no_newindex << 1) | !dense`.
///
/// `on_route` says an inherited-route cache entry may depend on this table
/// (`RouteLookupCacheEntry`). It is set under a shared borrow when a route
/// is filled through the table, and taken by any write that may change a
/// route (`TableEditor` classifies them; a raw `GcHeap::as_table` borrow
/// always counts), which moves the heap's route epoch and so retires every
/// route at once; a clear bit is only a table no live route reads.
/// Never saved, and a fresh, copied or rebuilt table starts without it.
///
/// `dead` is the number of occupied hash slots whose nil value makes them
/// logically absent. It never exceeds the slots of an allocated slot vector,
/// at most `isize::MAX / size_of::<(Val, Val)>()`, so the shift loses no bit.
///
/// `no_newindex` is a proof about this table's own raw contents, sound when
/// set: no hash slot holds a live value under the key `__newindex`. A store
/// into a receiver whose metatable carries it is a raw store, with no
/// presence lookup on the receiver and no `__newindex` lookup on the
/// metatable (`State::newindex_absent`). It is learned under a shared borrow
/// (hence the `Cell`) when a `__newindex` lookup on this table answers nil,
/// and forgotten whenever a hash slot may have turned live: every
/// `insert_hash` call, and every tombstone revived (`sub_dead`, which every
/// dead-to-live write goes through). Array writes cannot touch it, since
/// `__newindex` is a string. A clear bit only costs the lookups. Never
/// saved: a fresh, copied or rebuilt table starts without it.
///
/// `dense` is a proof, sound when set: the live array keys are exactly
/// `1..=array_live`, so `array_live` is the only border in the logical array
/// and `array_len` returns it without searching. Push and pop at the tail
/// keep it (`Table::note_live`); a write that might leave a hole clears it,
/// and a clear bit only costs the search. It is recovered where that is
/// O(1): when the array empties, or a write lands at key 1 of an empty
/// array. Never saved; a load recomputes it. The default is zero dead slots
/// and a set proof (an empty array).
#[derive(Debug, Default, Clone)]
struct TombstonesAndDense(Cell<usize>);

const DEAD_SHIFT: u32 = 3;
const NOT_DENSE_BIT: usize = 1;
const NO_NEWINDEX_BIT: usize = 2;
const ON_ROUTE_BIT: usize = 4;
const FLAG_BITS: usize = NOT_DENSE_BIT | NO_NEWINDEX_BIT | ON_ROUTE_BIT;

impl TombstonesAndDense {
    #[inline]
    fn word(&self) -> usize {
        self.0.get()
    }

    #[inline]
    fn dead(&self) -> usize {
        self.word() >> DEAD_SHIFT
    }

    #[inline]
    fn add_dead(&mut self, n: usize) {
        debug_assert!(n <= (usize::MAX >> DEAD_SHIFT) - self.dead());
        self.0.set(self.word() + (n << DEAD_SHIFT));
    }

    /// Fewer tombstones: some slot was revived or dropped, so the
    /// `no_newindex` proof is forgotten whenever `n` is not zero.
    #[inline]
    fn sub_dead(&mut self, n: usize) {
        debug_assert!(n <= self.dead(), "tombstone count underflow");
        let mut word = self.word() - (n << DEAD_SHIFT);
        if n != 0 {
            word &= !NO_NEWINDEX_BIT;
        }
        self.0.set(word);
    }

    /// Set the count outright. Callers only drop tombstones this way
    /// (compaction) or count fresh dead slots, neither of which makes a
    /// key live, so the `no_newindex` proof is kept.
    #[inline]
    fn set_dead(&mut self, n: usize) {
        self.0.set((n << DEAD_SHIFT) | (self.word() & FLAG_BITS));
    }

    #[inline]
    fn dense(&self) -> bool {
        self.word() & NOT_DENSE_BIT == 0
    }

    #[inline]
    fn set_dense(&mut self, dense: bool) {
        self.0
            .set((self.word() & !NOT_DENSE_BIT) | if dense { 0 } else { NOT_DENSE_BIT });
    }

    #[inline]
    fn no_newindex(&self) -> bool {
        self.word() & NO_NEWINDEX_BIT != 0
    }

    /// Record that a `__newindex` lookup on this table just answered nil.
    #[inline]
    fn learn_no_newindex(&self) {
        self.0.set(self.word() | NO_NEWINDEX_BIT);
    }

    #[inline]
    fn forget_no_newindex(&mut self) {
        self.0.set(self.word() & !NO_NEWINDEX_BIT);
    }

    #[inline]
    fn mark_on_route(&self) {
        self.0.set(self.word() | ON_ROUTE_BIT);
    }

    #[inline]
    fn on_route(&self) -> bool {
        self.word() & ON_ROUTE_BIT != 0
    }

    /// Clear the route mark, reporting whether it was set.
    #[inline]
    fn take_on_route(&mut self) -> bool {
        let word = self.word();
        self.0.set(word & !ON_ROUTE_BIT);
        word & ON_ROUTE_BIT != 0
    }
}

/// The hash part every table from one constructor template starts with: its
/// keys, all dead, in source order. Built once per template and State (the
/// keys are that State's interned literals, rooted by its bytecode runtime)
/// on the template's first execution, then copied into each new table, so a
/// construction hashes and probes no key. The copy keeps the slot order, the
/// index layout and the reserved capacity of a fresh build, so `pairs`
/// order, snapshots and the backing charged to the collector are those of
/// reserving the same dead slots key by key. The copies share the
/// prototype's index allocation copy-on-write (`hash_slots::Index`). This
/// moves no charge since no index is charged by its own size. The slot
/// vector, keys included, stays per table: a field hit reads its key and
/// value from one slot, and a key-free value block
/// beside a shared key list would split them.
///
/// Source compilation selects this layout only for unique, all-named
/// constructors, whose bytecode initializes slots with pinned writes in
/// source order. Such a constructor has no positional or computed key
/// insert to compact the reserved tombstones before those writes. The
/// general insert path still handles other table mutations and a missed
/// pinned lookup.
///
/// A pinned nil initializer leaves a named dead slot. Ordinary insertion
/// of nil for an absent key creates none (for example with a computed
/// field or an exhausted template quota). See `Table::next_with_index` for
/// the replay-visible difference.
#[derive(Debug)]
pub(super) struct TemplatePrototype {
    slots: HashSlots,
    /// The slot capacity a fresh build reserves: one per key id, even when
    /// a duplicate id (rejected by the verifier) adds no slot.
    reserved: usize,
}

impl TemplatePrototype {
    pub(super) fn build(key_ids: &[u16], literals: &[Val]) -> Self {
        let mut slots = HashSlots::with_capacity(key_ids.len());
        // bounded: one pass over the template's key ids
        for key_id in key_ids {
            let key = TableKey::from_prevalidated(literals[usize::from(*key_id)]);
            slots.push_if_absent(key.value(), Val::NIL);
        }
        slots.share_index();
        Self {
            slots,
            reserved: key_ids.len(),
        }
    }
}

impl Default for Table {
    fn default() -> Self {
        Self {
            array: Vec::new(),
            base: 0,
            vlen: 0,
            lead: 0,
            array_live: 0,
            storage: TableStorage::default(),
            metatable: None,
            version: Cell::new(0),
            tally: TombstonesAndDense::default(),
            hash_migratable: 0,
            #[cfg(debug_assertions)]
            shape_witness: Cell::new(None),
        }
    }
}

/// Whether a live hash entry under `key` could ever migrate into the array
/// part: a positive integer no larger than `MAX_ARRAY_LEN + 1`. The bound
/// includes `MAX_ARRAY_LEN + 1` because a live key there is what makes
/// `append_growth` refuse the append that would reach `MAX_ARRAY_LEN`.
#[inline]
fn may_migrate(key: &Val) -> bool {
    matches!((*key).kind(), ValKind::Num(n) if n >= 1.0 && integer_index(n, MAX_ARRAY_LEN + 1).is_some())
}

impl Table {
    pub(super) fn resident_bytes(&self) -> u64 {
        let hash = match &self.storage {
            TableStorage::Inline { .. } => 0,
            TableStorage::Map(map, _) => map.resident_bytes(),
        };
        self.array.capacity() as u64 * RESIDENT_BYTES_PER_ARRAY_SLOT + hash
    }

    pub(super) fn edit<'a>(
        &'a mut self,
        resident: &'a mut ResidentBytes,
        routes: &'a mut RouteState,
    ) -> TableEditor<'a> {
        TableEditor {
            table: self,
            resident,
            routes,
        }
    }

    pub(super) fn with_capacity(capacity: usize) -> Self {
        if capacity <= INLINE_CAPACITY {
            Self::default()
        } else {
            Self {
                storage: TableStorage::Map(
                    HashSlots::with_capacity(capacity),
                    SlotPolicy::default(),
                ),
                ..Self::default()
            }
        }
    }

    #[cfg(test)]
    fn with_template_keys(key_ids: &[u16], literals: &[Val]) -> Self {
        Self::from_template(&TemplatePrototype::build(key_ids, literals))
    }

    /// A fresh constructor-template table: the prototype's slots, all dead,
    /// copied rather than rebuilt (`TemplatePrototype` says why).
    pub(super) fn from_template(prototype: &TemplatePrototype) -> Self {
        let map = prototype.slots.copy_with_capacity(prototype.reserved);
        // Count the slots actually created, not the ids supplied: the bytecode
        // verifier rejects duplicate template keys, but a duplicate that got
        // through would otherwise leave phantom tombstones and underflow
        // `map.len() - dead_count`. Keep this defensive in debug builds too:
        // duplicate keys must not create phantom tombstones or underflow.
        // Template keys are verified to be strings, so none belongs in the
        // array part.
        let mut tally = TombstonesAndDense::default();
        tally.set_dead(map.len());
        let table = Self {
            storage: TableStorage::Map(map, SlotPolicy::default()),
            tally,
            ..Self::default()
        };
        #[cfg(debug_assertions)]
        table.debug_assert_invariants();
        table
    }

    /// The window position holding `key`, if `key` is an integer in
    /// `base + 1..=base + array.len()`.
    #[inline]
    fn array_slot(&self, key: &Val) -> Option<usize> {
        let key = integer_index(key.as_num()?, self.base + self.array.len())?;
        key.checked_sub(self.base + 1)
    }

    /// The integer value of `key` if it is an array key, `1..=vlen`, whether
    /// or not the window stores it.
    #[inline]
    fn array_key(&self, key: &Val) -> Option<usize> {
        array_index(key.as_num()?, self.vlen).map(|slot| slot + 1)
    }

    /// Whether `key` is `vlen + 1`, the key that extends the array.
    #[inline]
    fn is_array_append_key(&self, key: &Val) -> bool {
        key.as_num().is_some_and(|n| is_append_key(n, self.vlen))
    }

    /// The window position of absolute array slot `slot` (key `slot + 1`).
    #[inline]
    fn window_position(&self, slot: usize) -> Option<usize> {
        slot.checked_sub(self.base)
            .filter(|position| *position < self.array.len())
    }

    /// The value at array key `key`, nil outside the window.
    #[inline]
    fn array_value(&self, key: usize) -> Val {
        key.checked_sub(1)
            .and_then(|slot| self.window_position(slot))
            .map_or(Val::NIL, |position| self.array[position])
    }

    /// The shape version. Private: outside this file a version is only ever
    /// held inside a slot token (bar the global environment's stamp
    /// allocator, `version_stamp`).
    #[inline]
    fn version(&self) -> u64 {
        self.version.get()
    }

    #[inline]
    fn bump_version(&self) {
        self.version.set(self.version.get().wrapping_add(1));
    }

    /// Check the table shape and tombstone count while developing the VM.
    ///
    /// The window lies inside the logical array. Only the last 64 slots of
    /// its hinted dead prefix are checked for nil. A live hash key at the
    /// append position would be migrated into the array before becoming
    /// visible. The tombstone count tracks every nil-valued hash slot,
    /// including vacant map entries. Hash keys are unique (inline storage is
    /// checked; a map's index must hold every real key at its own slot and
    /// no vacant one, `HashSlots::index_is_exact`). Under an unchanged version the hash slots seen at the last
    /// check keep their keys (`check_shape_witness`). Large maps check only
    /// the counter bound, avoiding a full walk on each mutation.
    #[cfg(debug_assertions)]
    fn debug_assert_invariants(&self) {
        debug_assert!(
            self.base + self.array.len() <= self.vlen && self.vlen <= MAX_ARRAY_LEN,
            "array window must lie inside the logical array"
        );
        debug_assert!(
            self.lead <= self.array.len()
                && self.array[self.lead.saturating_sub(64)..self.lead]
                    .iter()
                    .all(|value| value.is_nil()),
            "the sampled tail of the dead-prefix hint must contain only nil slots"
        );
        debug_assert!(self.array_live <= self.array.len() - self.lead);
        if self.tally.dense() && self.array_live != 0 {
            let live = self.array_live;
            debug_assert!(
                self.base == 0
                    && self.array[live.saturating_sub(64)..live]
                        .iter()
                        .all(|value| !value.is_nil())
                    && self.array[live..(live + 64).min(self.array.len())]
                        .iter()
                        .all(|value| value.is_nil()),
                "a set dense bit must mean the live array keys are 1..=array_live"
            );
        }
        let assert_hash_key_outside_array = |key: &Val| {
            debug_assert!(
                self.array_key(key).is_none() && !self.is_array_append_key(key),
                "live hash key overlaps the array part or its append slot"
            );
        };

        let mut migratable = 0;
        let mut count_live = |key: &Val| {
            assert_hash_key_outside_array(key);
            migratable += usize::from(may_migrate(key));
        };
        let dead_count = match &self.storage {
            TableStorage::Inline { entries, len } => {
                debug_assert!((*len as usize) <= INLINE_CAPACITY);
                let mut dead_count = 0;
                // bounded: at most INLINE_CAPACITY slots.
                for (position, (key, value)) in entries.iter().take(*len as usize).enumerate() {
                    debug_assert!(
                        entries[..position]
                            .iter()
                            .all(|(earlier, _)| earlier != key),
                        "an inline hash key occupies one slot"
                    );
                    if value.is_nil() {
                        dead_count += 1;
                    } else {
                        count_live(key);
                    }
                }
                dead_count
            }
            TableStorage::Map(map, _) => {
                // Past a small size, check only the O(1) counter bound. The
                // witness is dropped: a later check must not compare against
                // a shape from before an interval nobody observed.
                if map.len() > crate::limits::tuning::TABLE_DEBUG_FULL_WALK_LIMIT {
                    debug_assert!(
                        self.tally.dead() <= map.len()
                            && self.hash_migratable <= map.len() - self.tally.dead(),
                        "dead_count and hash_migratable must fit the hash slots"
                    );
                    self.shape_witness.set(None);
                    return;
                }
                debug_assert!(
                    map.index_is_exact(),
                    "the hash index must hold every real key at its own slot and nothing else"
                );
                let mut dead_count = 0;
                // bounded: the full debug walk stops at TABLE_DEBUG_FULL_WALK_LIMIT slots.
                for (key, value) in map.slots() {
                    if value.is_nil() {
                        dead_count += 1;
                    } else {
                        count_live(key);
                    }
                }
                dead_count
            }
        };

        debug_assert_eq!(
            self.tally.dead(),
            dead_count,
            "dead_count must equal the number of nil-valued hash slots"
        );
        debug_assert_eq!(
            self.hash_migratable, migratable,
            "hash_migratable must equal the number of live hash keys that may migrate"
        );
        self.check_shape_witness();
    }

    /// The version rule at the slot tokens, checked between two observed
    /// shapes: if the version has not moved since the last check, the hash
    /// slots seen then are a prefix of the slots now, key for key. Then the
    /// current shape becomes the witness. Probabilistic (a fingerprint, not
    /// the keys), and blind to anything a fresh table replaces wholesale:
    /// a rebuild's version move has its own test.
    #[cfg(debug_assertions)]
    fn check_shape_witness(&self) {
        let len = self.hash_slot_count();
        if let Some(witness) = self.shape_witness.get()
            && witness.version == self.version()
        {
            debug_assert!(
                witness.len <= len && self.shape_fingerprint(witness.len) == witness.fingerprint,
                "a hash slot was removed, reordered or renamed without a shape version change"
            );
        }
        self.shape_witness.set(Some(ShapeWitness {
            version: self.version(),
            len,
            fingerprint: self.shape_fingerprint(len),
        }));
    }

    /// An order-sensitive fingerprint of the first `count` hash keys, dead
    /// ones included. Each key is tagged before its payload (real or
    /// vacant, then the value's variant), because the table-key hash alone
    /// gives a vacant slot's nil no input at all.
    #[cfg(debug_assertions)]
    fn shape_fingerprint(&self, count: usize) -> u64 {
        use std::hash::BuildHasher;
        fn live<H: Hasher>(value: Val, hasher: &mut H) {
            0_u8.hash(hasher);
            std::mem::discriminant(&value.kind()).hash(hasher);
            hash_table_key_value(value, hasher);
        }
        let mut hasher = crate::det_hash::FixedState::default().build_hasher();
        // Both walks are short: inline storage has at most INLINE_CAPACITY
        // slots, and the witness is kept only for maps within
        // TABLE_DEBUG_FULL_WALK_LIMIT.
        match &self.storage {
            TableStorage::Inline { entries, .. } => {
                // bounded: at most INLINE_CAPACITY slots.
                for (key, _) in entries.iter().take(count) {
                    live(*key, &mut hasher);
                }
            }
            TableStorage::Map(map, _) => {
                // bounded: at most count slots of the witnessed map.
                for (key, _) in map.slots().iter().take(count) {
                    if key.is_nil() {
                        1_u8.hash(&mut hasher);
                    } else {
                        live(*key, &mut hasher);
                    }
                }
            }
        }
        hasher.finish()
    }

    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub(super) fn get(&self, key: &Val) -> Val {
        // An array key outside the window is nil: the hash part can hold at
        // most a dead tombstone for it, so it is answered without a probe.
        if let Some(key) = self.array_key(key) {
            return self.array_value(key);
        }
        self.hash_get(key)
    }

    /// `get` with the number key `key`, its array window answered inline:
    /// the typed loop regions' element reads, whose runner is instantiated
    /// for several body shapes and stopped inlining `get` into them.
    #[inline(always)]
    pub(super) fn get_number(&self, key: f64) -> Val {
        match array_index(key, self.vlen) {
            Some(slot) => self.array_value(slot + 1),
            // Through `get`, not `hash_get`: another inlined probe site moved
            // the hash-part probe out of line from the field reads.
            None => self.get(&Val::num(key)),
        }
    }

    #[inline]
    fn hash_get(&self, key: &Val) -> Val {
        if !is_valid_table_key(key) {
            return Val::NIL;
        }
        match &self.storage {
            TableStorage::Inline { entries, len } => {
                // bounded: at most INLINE_CAPACITY slots.
                for (entry_key, entry_value) in entries.iter().take(*len as usize) {
                    if entry_key == key {
                        return *entry_value;
                    }
                }
                Val::NIL
            }
            TableStorage::Map(map, _) => map
                .find(*key)
                .and_then(|position| map.get(position))
                .map_or(Val::NIL, |(_, value)| *value),
        }
    }

    #[inline]
    pub(super) fn get_with_index(&self, key: &Val) -> Option<(usize, Val)> {
        // As in `get`, an array key outside the window is absent without a
        // hash probe.
        if let Some(key) = self.array_key(key) {
            let slot = key - 1;
            let position = self.window_position(slot)?;
            let value = self.array[position];
            return (!value.is_nil()).then_some((ARRAY_SLOT_TAG | slot, value));
        }
        if !is_valid_table_key(key) {
            return None;
        }
        match &self.storage {
            TableStorage::Inline { entries, len } => {
                // bounded: at most INLINE_CAPACITY slots.
                for (idx, (entry_key, entry_value)) in
                    entries.iter().take(*len as usize).enumerate()
                {
                    if entry_key == key {
                        return (!entry_value.is_nil()).then_some((idx, *entry_value));
                    }
                }
                None
            }
            TableStorage::Map(map, _) => {
                let idx = map.find(*key)?;
                let (_, value) = map.get(idx)?;
                (!value.is_nil()).then_some((idx, *value))
            }
        }
    }

    #[inline]
    pub(super) fn get_index(&self, index: usize) -> Option<(Val, Val)> {
        if index & ARRAY_SLOT_TAG != 0 {
            let slot = index & !ARRAY_SLOT_TAG;
            return self.window_position(slot).and_then(|position| {
                let value = self.array[position];
                (!value.is_nil()).then_some((Val::num((slot + 1) as f64), value))
            });
        }
        match &self.storage {
            TableStorage::Inline { entries, len } => {
                if index < *len as usize {
                    (!entries[index].1.is_nil()).then_some(entries[index])
                } else {
                    None
                }
            }
            TableStorage::Map(map, _) => map
                .get(index)
                .and_then(|&(key, value)| (!value.is_nil()).then_some((key, value))),
        }
    }

    /// The live value in `slot`'s hash position if that slot holds the
    /// string `key`, whatever the slot's version or the table that minted
    /// it: a key-checked position, so it answers about this table only and
    /// never needs the version. `None` for any other key, a tombstone, a
    /// vacant or missing position. The key compare is the interned pointer,
    /// not the generic `Val` equality, which the release build outlined.
    /// Forced inline: it is the GET_FIELD dispatch hit over many receivers.
    #[inline(always)]
    pub(super) fn string_value_at(&self, slot: SlotRef, key: Val) -> Option<Val> {
        self.string_value_at_keyed(KeyedIndex(slot.index), key)
    }

    /// The position `slot` names, as a key-checked position.
    #[inline(always)]
    pub(super) fn keyed_position(slot: SlotRef) -> KeyedIndex {
        KeyedIndex(slot.index)
    }

    /// [`Self::string_value_at`] for a bare position.
    #[inline(always)]
    pub(super) fn string_value_at_keyed(&self, at: KeyedIndex, key: Val) -> Option<Val> {
        let index = at.0;
        let (slot_key, value) = match &self.storage {
            TableStorage::Inline { entries, len } => entries[..usize::from(*len)].get(index)?,
            TableStorage::Map(map, _) => map.get(index)?,
        };
        let same = key.is_string() && key.same_bits(*slot_key);
        (same && !value.is_nil()).then_some(*value)
    }

    /// The value half of [`Self::get_index`], for cached reads that never look
    /// at the key. `Option<Val>` comes back in two registers, whereas the
    /// key/value pair goes through a stack out-parameter that the caller
    /// re-reads as overlapping byte/word loads, defeating store forwarding.
    #[inline]
    fn get_index_value(&self, index: usize) -> Option<Val> {
        let value = if index & ARRAY_SLOT_TAG != 0 {
            let position = self.window_position(index & !ARRAY_SLOT_TAG)?;
            self.array[position]
        } else {
            match &self.storage {
                TableStorage::Inline { entries, len } => {
                    if index >= *len as usize {
                        return None;
                    }
                    entries[index].1
                }
                TableStorage::Map(map, _) => map.get(index)?.1,
            }
        };
        (!value.is_nil()).then_some(value)
    }

    /// The value in hash slot `index`, nil for a tombstone or vacant slot;
    /// `None` only past the last slot. [`Self::read_probe`] reads this:
    /// under an unchanged version the slot still holds the cached key, so a
    /// nil here is the answer, not a miss.
    #[inline]
    fn hash_slot_value(&self, index: usize) -> Option<Val> {
        match &self.storage {
            TableStorage::Inline { entries, len } => {
                (index < usize::from(*len)).then(|| entries[index].1)
            }
            TableStorage::Map(map, _) => map.get(index).map(|(_, value)| *value),
        }
    }

    /// The hash slot holding `key`, live or a tombstone, and its value (nil
    /// for a tombstone). Unlike [`Self::get_with_index`] it finds dead keys
    /// too; the global table caches their slot, because a revived global
    /// takes the same slot back.
    #[inline]
    fn hash_slot_of(&self, key: &Val) -> Option<(usize, Val)> {
        if !is_valid_table_key(key) {
            return None;
        }
        match &self.storage {
            TableStorage::Inline { entries, len } => entries
                .iter()
                .take(usize::from(*len))
                .position(|(entry_key, _)| entry_key == key)
                .map(|index| (index, entries[index].1)),
            TableStorage::Map(map, _) => map
                .find(*key)
                .and_then(|index| map.get(index).map(|(_, value)| (index, *value))),
        }
    }

    /// Write `value` into hash slot `index` in place, whether the slot is
    /// live or a tombstone: nil makes it a tombstone, a live value revives
    /// one. For a table that revives keys in place
    /// (`SlotPolicy::revive_in_place`), whose caller found the slot by its
    /// key under the current version; no index moves, so the version stays.
    /// False, changing nothing, for a vacant or missing slot. Outlined: the
    /// global table's steady-state store is `set_at_index`. `value` is a
    /// reference so its inlined callers in the dispatch loop can pass the
    /// source register without a stack copy ([`Self::store_probe`]).
    #[inline(never)]
    fn write_slot(&mut self, index: usize, value: &Val) -> bool {
        let value = *value;
        debug_assert!(
            matches!(&self.storage, TableStorage::Map(_, policy) if policy.revive_in_place),
            "only a table that revives keys in place writes slots directly"
        );
        let (key, slot) = match &mut self.storage {
            TableStorage::Inline { entries, len } if index < usize::from(*len) => {
                let (key, value) = &mut entries[index];
                (*key, value)
            }
            TableStorage::Map(map, _) => match map.get_mut(index) {
                Some((key, slot)) if !key.is_nil() => (key, slot),
                _ => return false,
            },
            TableStorage::Inline { .. } => return false,
        };
        let was_dead = slot.is_nil();
        let now_dead = value.is_nil();
        *slot = value;
        self.tally.add_dead(usize::from(now_dead));
        self.tally.sub_dead(usize::from(was_dead));
        if was_dead != now_dead && may_migrate(&key) {
            if now_dead {
                self.hash_migratable -= 1;
            } else {
                self.hash_migratable += 1;
            }
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        true
    }

    // Slot tokens (the rule they rest on is at their definitions). The live
    // family serves field, method and string-method caches; the probe
    // serves the global table, which revives keys in place. The accessors
    // are inline hints, like the primitives they wrap: forcing them inline
    // measured no faster on the method-cache path and grew the SET_FIELD
    // path's native frame.

    /// The live slot holding `key`, and its value: [`Self::get_with_index`]
    /// as a token.
    #[inline]
    pub(super) fn find_slot(&self, key: &Val) -> Option<(SlotRef, Val)> {
        let (index, value) = self.get_with_index(key)?;
        Some((
            SlotRef {
                version: self.version(),
                index,
            },
            value,
        ))
    }

    /// The slot's value if `slot` is current: `None` when the version has
    /// moved, `Some(None)` when the slot has died since. A current slot's
    /// key is the one it was minted for, so the key is not read.
    #[inline]
    pub(super) fn slot_value(&self, slot: SlotRef) -> Option<Option<Val>> {
        self.slot_version_matches(slot)
            .then(|| self.get_index_value(slot.index))
    }

    /// The live value of a current `slot`; `None` for a stale or dead one,
    /// which only means "not answered here". The hit-only probe.
    #[inline]
    pub(super) fn read_slot(&self, slot: SlotRef) -> Option<Val> {
        self.slot_value(slot).flatten()
    }

    /// After a version or receiver change, check the position against
    /// `key` on this table and return this table's live token and value.
    /// Even equal versions on different tables need this check. Forced inline:
    /// a typed loop region's record sites renew on every record, and the runner,
    /// instantiated for several body shapes, stopped inlining it.
    #[inline(always)]
    pub(super) fn renew_slot(&self, slot: SlotRef, key: Val) -> Option<(SlotRef, Val)> {
        let (slot_key, value) = self.get_index(slot.index)?;
        (slot_key == key).then_some((
            SlotRef {
                version: self.version(),
                index: slot.index,
            },
            value,
        ))
    }

    /// Compare versions only. The caller must already have established
    /// table identity and the site's key before skipping a key read.
    /// Forced inline: SET_FIELD's steady state is this comparison, and a hinted validation
    /// returning the token measured slower on a method-call workload.
    #[inline(always)]
    pub(super) fn slot_version_matches(&self, slot: SlotRef) -> bool {
        slot.version == self.version()
    }

    /// Overwrite a live slot just found or validated on this table, with
    /// no intervening layout change. A grouped edit must resolve each
    /// foreign hint with [`Self::renew_slot`] under the destination borrow.
    /// The version assertion below cannot detect a foreign token. False,
    /// changing nothing, if the slot has died: reviving it is a new key's
    /// store, whose `__newindex` the keyed path must consult. `value` must
    /// not be nil (assigning nil removes, which is the keyed path's job).
    #[inline]
    pub(super) fn store_slot(&mut self, slot: SlotRef, value: Val) -> bool {
        debug_assert_eq!(
            slot.version,
            self.version(),
            "a store token is validated just before the store"
        );
        self.set_at_index(slot.index, value)
    }

    /// Remove the live entry a token [`Self::find_slot`] just returned, as
    /// [`Self::remove_at_index`] does.
    #[inline]
    pub(super) fn remove_slot(&mut self, slot: SlotRef) -> bool {
        debug_assert_eq!(
            slot.version,
            self.version(),
            "a removal token is the one just found"
        );
        self.remove_at_index(slot.index)
    }

    /// Probe for `key`: its hash slot, live or a tombstone, or its absence;
    /// with its value (nil for a tombstone or an absent key).
    #[inline]
    pub(super) fn probe_hash(&self, key: &Val) -> (HashProbe, Val) {
        let (at, present, value) = match self.hash_slot_of(key) {
            Some((index, value)) => (index, true, value),
            None => (self.hash_slot_count(), false, Val::NIL),
        };
        (
            HashProbe {
                version: self.version(),
                at,
                present,
            },
            value,
        )
    }

    /// The key's value if `probe` still answers for it, nil included;
    /// `None` when it no longer does.
    #[inline]
    pub(super) fn read_probe(&self, probe: HashProbe) -> Option<Val> {
        if probe.version != self.version() {
            return None;
        }
        if probe.present {
            self.hash_slot_value(probe.at)
        } else {
            (probe.at == self.hash_slot_count()).then_some(Val::NIL)
        }
    }

    /// Store `value`, nil included, into the slot `probe` found, if it is
    /// still current. False, changing nothing, when the version has moved,
    /// the key had no slot, or the slot is vacant; the caller then takes the
    /// keyed path. A live store over a live value, the steady state, needs
    /// no tombstone accounting; the rest is the outlined `write_slot`.
    /// Forced inline: SET_GLOBAL's steady state is this store, and as a
    /// call it measured a sixth slower on a global-write workload. `probe`
    /// is a reference for the reason `value` is: a by-value copy is a dev
    /// build stack slot of every native level.
    ///
    /// `probe.at` is always an untagged hash index, so `set_at_index`'s
    /// array-part branch never runs here. A hash-only setter without that
    /// branch was tried (2026-11-25, bygg, over 3e4a5d8): native bytes per
    /// level unchanged in dev and release, default and snapshot, and
    /// `bench/write` 1.8% slower in 5 of 5 matched pairs. Refused on that
    /// measurement; the cause is unattributed (layout was not swept).
    #[inline(always)]
    pub(super) fn store_probe(&mut self, probe: &HashProbe, value: &Val) -> bool {
        if probe.version != self.version() || !probe.present {
            return false;
        }
        if value.is_nil() || !self.set_at_index(probe.at, *value) {
            return self.write_slot(probe.at, value);
        }
        true
    }

    /// A current probe naming hash slot `index`, whatever the slot holds,
    /// so a test can present a slot no lookup would find (one past the end).
    #[cfg(test)]
    pub(super) fn probe_for_test(&self, index: usize) -> HashProbe {
        HashProbe {
            version: self.version(),
            at: index,
            present: true,
        }
    }

    /// The live slot holding `key` as a key-checked position.
    #[inline]
    pub(super) fn find_keyed(&self, key: &Val) -> Option<(KeyedIndex, Val)> {
        let (index, value) = self.get_with_index(key)?;
        Some((KeyedIndex(index), value))
    }

    /// The raw value of the string `key`, trying the position `hint` holds
    /// first and refilling it from the lookup when that misses: one match on
    /// the storage form for both, and no array-key or valid-key test, which
    /// a string never needs. Nil is a raw miss (absent or a tombstone). A
    /// hint is refilled only from a live slot, so it only ever names an
    /// untagged hash position.
    #[inline]
    pub(super) fn string_get_hinted(&self, hint: &TableKeySlot, key: Val) -> Val {
        debug_assert!(key.is_string());
        let guess = hint.get();
        match &self.storage {
            TableStorage::Inline { entries, len } => {
                let live = &entries[..usize::from(*len)];
                if let Some((slot_key, value)) = guess.and_then(|at| live.get(at.0))
                    && *slot_key == key
                    && !value.is_nil()
                {
                    return *value;
                }
                // bounded: an inline part holds a fixed handful of entries.
                for (at, (entry_key, entry_value)) in live.iter().enumerate() {
                    if *entry_key == key {
                        if !entry_value.is_nil() {
                            hint.set(KeyedIndex(at));
                        }
                        return *entry_value;
                    }
                }
                Val::NIL
            }
            TableStorage::Map(map, _) => {
                if let Some((slot_key, value)) = guess.and_then(|at| map.get(at.0))
                    && *slot_key == key
                    && !value.is_nil()
                {
                    return *value;
                }
                match map.find_slot(key) {
                    Some((at, value)) => {
                        if !value.is_nil() {
                            hint.set(KeyedIndex(at));
                        }
                        value
                    }
                    None => Val::NIL,
                }
            }
        }
    }

    /// The live value at `at` if the key there is `key`, whatever the version.
    #[inline]
    pub(super) fn value_if_key(&self, at: KeyedIndex, key: Val) -> Option<Val> {
        let (slot_key, value) = self.get_index(at.0)?;
        (slot_key == key).then_some(value)
    }

    /// The number of occupied hash slots, tombstones and vacant slots
    /// included. A key with no slot at all can gain one only by appending a
    /// slot, which grows this; everything that removes or reorders slots
    /// (compaction, a rebuild) bumps the version, and a content swap installs
    /// contents whose version no other contents of the table ever had. So the
    /// pair (version, slot count) proves that a key which had no slot still has
    /// none.
    #[inline]
    pub(super) fn hash_slot_count(&self) -> usize {
        match &self.storage {
            TableStorage::Inline { len, .. } => usize::from(*len),
            TableStorage::Map(map, _) => map.len(),
        }
    }

    /// Reserve room for `additional` more hash slots. Inline storage has its
    /// fixed capacity and reserves nothing. Infallible like all hash-part
    /// allocation; `reserve_array` says why only array growth can fail.
    fn reserve_hash_tracked(&mut self, resident: &mut ResidentBytes, additional: usize) {
        if let TableStorage::Map(map, _) = &mut self.storage {
            map.reserve(additional, resident);
        }
    }

    /// Put `incoming` into this table and return what it held, each contents
    /// keeping its own version (and debug shape witness). The global table
    /// swaps its contents with a restricted environment's this way, keeping
    /// its identity. Tokens minted against either contents stay true of that
    /// contents, so the caller owns the one rule that makes this sound: no
    /// two contents ever installed in the same table may share a version
    /// (`GlobalEnv` partitions the version space, see `restricted_stamp`).
    fn swap_contents(&mut self, mut incoming: Table) -> Table {
        std::mem::swap(self, &mut incoming);
        incoming
    }

    /// The shape version, for the global environment's stamp allocator
    /// only: everywhere else a version is held inside a slot token.
    pub(super) fn version_stamp(&self) -> u64 {
        self.version()
    }

    /// Give detached contents the version `stamp` before they are swapped
    /// into the global table. Moving a version never makes a token current
    /// that was not, as long as the stamp was never issued to other contents
    /// of the same table.
    pub(super) fn restamp(&mut self, stamp: u64) {
        self.version.set(stamp);
    }

    /// Iterate live hash entries in insertion order with their physical slots.
    /// Dead keys (tombstones and vacant slots) are never yielded.
    #[cfg(test)]
    pub(super) fn live_hash_entries(&self) -> impl Iterator<Item = (usize, Val, Val)> + '_ {
        match &self.storage {
            TableStorage::Inline { entries, len } => LiveHashEntries::Inline {
                entries,
                len: *len as usize,
                index: 0,
            },
            TableStorage::Map(map, _) => LiveHashEntries::Map {
                entries: map.slots().iter(),
                index: 0,
            },
        }
    }

    /// The snapshot form: the logical array length, the number of leading
    /// entries that are array slots, and the entry list. The array slots run
    /// from the first live array key to the last one, with nil values for the
    /// empty slots between them; every array key outside that span is nil.
    /// All hash slots follow in insertion order; (nil, nil) marks a vacant slot.
    ///
    /// The form is canonical: it depends on the logical contents and `vlen`
    /// and hash-slot history, never on where the window sits. Tables with the
    /// same logical shape save the same entries whatever their window history,
    /// and saving does not touch the table. `rebuild_from_snapshot` inverts
    /// it.
    #[cfg(feature = "snapshot")]
    pub(super) fn snapshot_entries(&self) -> (usize, usize, Vec<(Val, Val)>) {
        let view = self.snapshot_view();
        let entries = (0..view.len()).map(|index| view.entry(index)).collect();
        (view.array_len(), view.array_slots(), entries)
    }

    /// The snapshot form of `snapshot_entries`, borrowed instead of copied:
    /// entry `i` is computed from the live array span or the hash slots on
    /// demand. The save walker reads tables through this, so a save copies
    /// no per-table entry list. Keep even never-live template names in the
    /// hash part so a restored `next` accepts the same controls.
    #[cfg(feature = "snapshot")]
    pub(super) fn snapshot_view(&self) -> SnapshotView<'_> {
        let live = |value: &Val| !value.is_nil();
        let (first, last) = match (
            self.array.iter().position(live),
            self.array.iter().rposition(live),
        ) {
            (Some(first), Some(last)) => (first, last + 1),
            _ => (0, 0),
        };
        let (map_marker, hash) = self.snapshot_hash_part();
        SnapshotView {
            vlen: self.vlen,
            first_key: self.base + first + 1,
            array: &self.array[first..last],
            map_marker,
            hash,
        }
    }

    /// All physical hash slots, including dead controls and vacant positions.
    /// Maps begin with a (nil, true) storage marker, which is not a slot.
    #[cfg(feature = "snapshot")]
    pub(super) fn snapshot_hash_slots(&self) -> Vec<(Val, Val)> {
        let (map_marker, hash) = self.snapshot_hash_part();
        map_marker
            .then_some((Val::NIL, Val::boolean(true)))
            .into_iter()
            .chain(hash.iter().copied())
            .collect()
    }

    /// Whether the hash part is map storage, and its physical slots. A map
    /// saves a leading (nil, true) storage-kind marker, which is not a slot:
    /// templates can be maps even with fewer than INLINE_CAPACITY keys.
    #[cfg(feature = "snapshot")]
    fn snapshot_hash_part(&self) -> (bool, &[(Val, Val)]) {
        match &self.storage {
            TableStorage::Inline { entries, len } => (false, &entries[..*len as usize]),
            TableStorage::Map(map, _) => (true, map.slots()),
        }
    }

    /// Rebuild from `snapshot_entries` output: `vlen` is the logical array
    /// length, the first `array_slots` entries are array slots with
    /// consecutive keys inside `1..=vlen` (nil values for empty slots), the
    /// rest hash slots in insertion order, including tombstones and the
    /// optional map marker. The stored array slots become the window, and
    /// the exact live-slot count is recomputed from them. Every caller,
    /// environment deltas included, passes the canonical live span; the
    /// rebuild also accepts a wider span with nil ends.
    ///
    /// The hash index is rebuilt with the fixed seed, so a crafted save's
    /// numeric keys can cluster here; that is slow, not wrong, and accepted
    /// because loading is a trusted-input operation (`State::load_state`).
    #[cfg(feature = "snapshot")]
    fn rebuild_from_snapshot(
        &mut self,
        vlen: usize,
        array_slots: usize,
        entries: Vec<(Val, Val)>,
    ) -> std::result::Result<(), TableError> {
        if array_slots > entries.len() {
            return Err(TableError::InvalidSnapshot(
                SnapshotTableFault::ArrayLengthExceedsEntries,
            ));
        }
        if vlen > MAX_ARRAY_LEN {
            return Err(TableError::InvalidSnapshot(
                SnapshotTableFault::ArrayLengthExceedsLimit,
            ));
        }
        let base = match entries.first().and_then(|(key, _)| key.as_num()) {
            Some(n) if array_slots > 0 => match array_index(n, vlen) {
                Some(slot) if slot + array_slots <= vlen => slot,
                _ => {
                    return Err(TableError::InvalidSnapshot(
                        SnapshotTableFault::ArraySlotHasWrongKey,
                    ));
                }
            },
            _ if array_slots > 0 => {
                return Err(TableError::InvalidSnapshot(
                    SnapshotTableFault::ArraySlotHasWrongKey,
                ));
            }
            _ => 0,
        };
        // Build into a local shell sized for the incoming hash entries, then
        // re-insert in order so `pairs()` iteration order round-trips.
        // with_capacity picks inline vs map storage from the count. Keep the
        // old table intact until every entry validates, so an error preserves
        // its contents, version and metatable.
        //
        // The rebuild may move keys to new indices, so the version must move
        // past every value an inline cache could have captured for these
        // contents (the global table's restricted contents use a disjoint
        // range, `RESTRICTED_STAMPS` in `global_env.rs`)
        // (load setup can run Lua against environment tables before this).
        // Resetting it to 0 would let a cache warmed at version 0 return the
        // wrong slot. A per-table bump suffices: caches key on table identity,
        // which the rebuild preserves.
        let next_version = self.version().wrapping_add(1);
        let is_map = entries.get(array_slots) == Some(&(Val::NIL, Val::boolean(true)));
        let capacity = entries.len() - array_slots - usize::from(is_map);
        let mut rebuilt = Table::with_capacity(if is_map {
            capacity.max(INLINE_CAPACITY + 1)
        } else {
            capacity
        });
        let mut entries = entries.into_iter();
        let mut array = Vec::new();
        // Only the stored window needs backing. Keep the old table in place
        // if the additional allocation fails while the decoded pairs are live.
        let window_capacity = array_slots;
        #[cfg(test)]
        let window_capacity = if window_capacity != 0 && tests::REFUSE_RESTORE_ARRAY.replace(false)
        {
            usize::MAX
        } else {
            window_capacity
        };
        array
            .try_reserve_exact(window_capacity)
            .map_err(|_| TableError::GrowthFailed)?;
        // bounded: at most array_slots entries from the decoded snapshot.
        for (position, (key, value)) in entries.by_ref().take(array_slots).enumerate() {
            if !matches!(key.kind(), ValKind::Num(n) if array_index(n, vlen) == Some(base + position))
            {
                return Err(TableError::InvalidSnapshot(
                    SnapshotTableFault::ArraySlotHasWrongKey,
                ));
            }
            array.push(value);
        }
        rebuilt.array_live = array.iter().filter(|value| !value.is_nil()).count();
        rebuilt.tally.set_dense(
            rebuilt.array_live == 0
                || base == 0
                    && array[..rebuilt.array_live]
                        .iter()
                        .all(|value| !value.is_nil()),
        );
        rebuilt.array = array;
        rebuilt.base = base;
        rebuilt.vlen = vlen;
        if is_map {
            let _ = entries.next();
        }
        // bounded: one pass over the remaining decoded hash entries.
        for (key, value) in entries {
            let dead = value.is_nil();
            if !dead && (rebuilt.array_key(&key).is_some() || rebuilt.is_array_append_key(&key)) {
                return Err(TableError::InvalidSnapshot(
                    SnapshotTableFault::HashEntryBelongsInArray,
                ));
            }
            match &mut rebuilt.storage {
                TableStorage::Inline { entries, len } => {
                    // Vacant slots arise only in map storage, whose marker
                    // keeps it a map on restore, so a nil key is invalid here.
                    TableKey::new(key).map_err(TableError::InvalidKey)?;
                    entries[*len as usize] = (key, value);
                    *len += 1;
                }
                TableStorage::Map(map, _) => {
                    if key.is_nil() && dead {
                        map.push_vacant();
                    } else {
                        let key = TableKey::new(key).map_err(TableError::InvalidKey)?;
                        // Both snapshot loaders reject duplicate hash keys,
                        // saved and materialized, before rebuilding.
                        let (_, added) = map.push_if_absent(key.value(), value);
                        debug_assert!(added, "snapshot hash keys are unique");
                    }
                }
            }
            rebuilt.tally.add_dead(usize::from(dead));
            rebuilt.hash_migratable += usize::from(!dead && may_migrate(&key));
        }
        rebuilt.version.set(next_version);
        #[cfg(debug_assertions)]
        rebuilt.debug_assert_invariants();
        *self = rebuilt;
        Ok(())
    }

    /// Update the value at a specific entry index. Returns true on success,
    /// false for a dead or missing slot.
    ///
    /// For a caller that has just found the key at `index` (by a keyed
    /// lookup, or through a slot token's validation): the value must be
    /// non-nil (assigning nil is remove-semantics and must go through the
    /// slow path), and the entry at `index` must be the intended key. Does
    /// not bump version (value-only change preserves (key, index) bindings).
    #[inline]
    pub(super) fn set_at_index(&mut self, index: usize, value: Val) -> bool {
        debug_assert!(!value.is_nil(), "set_at_index requires a non-nil value");
        let updated = if index & ARRAY_SLOT_TAG != 0 {
            // A live slot is never inside the dead-prefix hint, so a
            // live-to-live update leaves the hint alone.
            match self
                .window_position(index & !ARRAY_SLOT_TAG)
                .map(|position| &mut self.array[position])
            {
                Some(slot) if !slot.is_nil() => {
                    *slot = value;
                    true
                }
                _ => false,
            }
        } else {
            match &mut self.storage {
                TableStorage::Inline { entries, len } => {
                    if index < *len as usize && !entries[index].1.is_nil() {
                        entries[index].1 = value;
                        true
                    } else {
                        false
                    }
                }
                TableStorage::Map(map, _) => {
                    let Some((_, v)) = map.get_mut(index) else {
                        return false;
                    };
                    if v.is_nil() {
                        false
                    } else {
                        *v = value;
                        true
                    }
                }
            }
        };
        #[cfg(debug_assertions)]
        if updated {
            self.debug_assert_invariants();
        }
        updated
    }

    /// Remove a live entry found by `get_with_index`, without hashing again.
    /// Keep tombstones and array-prefix bookkeeping identical to keyed removal.
    pub(super) fn remove_at_index(&mut self, index: usize) -> bool {
        if index & ARRAY_SLOT_TAG != 0 {
            let Some(position) = self.window_position(index & !ARRAY_SLOT_TAG) else {
                return false;
            };
            if self.array[position].is_nil() {
                return false;
            }
            self.write_window(position, Val::NIL);
        } else {
            let (key, slot) = match &mut self.storage {
                TableStorage::Inline { entries, len } => {
                    if index >= usize::from(*len) {
                        return false;
                    }
                    let (key, value) = &mut entries[index];
                    (*key, value)
                }
                TableStorage::Map(map, _) => {
                    let Some((key, value)) = map.get_mut(index) else {
                        return false;
                    };
                    (key, value)
                }
            };
            // A vacant slot's value is nil, so it is refused here too.
            if slot.is_nil() {
                return false;
            }
            *slot = Val::NIL;
            self.tally.add_dead(1);
            self.hash_migratable -= usize::from(may_migrate(&key));
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        true
    }

    /// Initializes a reserved template slot without exposing dead slots to caches.
    pub(super) fn init_at_index(&mut self, index: usize, key: Val, value: Val) -> bool {
        if index & ARRAY_SLOT_TAG != 0 {
            return false;
        }
        // Account for both transitions. Compiled code initializes each pinned
        // slot once, so only nil -> live occurs there, but forged snapshot
        // bytecode can initialize the same slot live -> nil -> live; counting
        // only activations would underflow `dead_count`. Keeping the counter
        // exact for any sequence makes this safe without the verifier having
        // to prove single initialization.
        let (was_live, now_live) = match &mut self.storage {
            TableStorage::Inline { entries, len } if index < *len as usize => {
                let (existing_key, existing_value) = &mut entries[index];
                if *existing_key != key {
                    return false;
                }
                let was_live = !existing_value.is_nil();
                *existing_value = value;
                (was_live, !value.is_nil())
            }
            TableStorage::Map(map, _) => {
                let Some((existing_key, existing_value)) = map.get_mut(index) else {
                    return false;
                };
                // A vacant slot's nil key never names a template key.
                if existing_key != key || key.is_nil() {
                    return false;
                }
                let was_live = !existing_value.is_nil();
                *existing_value = value;
                (was_live, !value.is_nil())
            }
            TableStorage::Inline { .. } => return false,
        };
        let migratable = usize::from(may_migrate(&key));
        match (was_live, now_live) {
            (false, true) => {
                self.tally.sub_dead(1);
                self.hash_migratable += migratable;
            }
            (true, false) => {
                self.tally.add_dead(1);
                self.hash_migratable -= migratable;
            }
            _ => {}
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        true
    }

    /// Returns a "border" of the table per the Lua `#` operator.
    /// A border is any non-negative integer N where `t[N]` is non-nil (or N == 0)
    /// and `t[N+1]` is nil. For a sequence (no nil holes) this is the length.
    ///
    /// Only the array part is consulted: if
    /// key `vlen` is live, `vlen` is a border (the hash part never holds a
    /// live entry for the next key); otherwise a binary search over the
    /// logical array `1..=vlen` finds one, reading nil for keys outside the
    /// window. The result is a pure function of `vlen` and the live array
    /// values, which snapshots preserve, never of the window's position, and
    /// costs O(1) for a full array and O(log vlen) otherwise.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub(super) fn array_len(&self) -> usize {
        if self.base + self.array.len() == self.vlen
            && matches!(self.array.last(), Some(last) if !last.is_nil())
        {
            return self.vlen;
        }
        // When the live keys are exactly `1..=array_live` (an all-dead array
        // included), that is the only border, which the search below would
        // also reach after O(log vlen) steps over a long history. Push/pop
        // stacks, whose popped slots stay behind as a nil tail, keep the
        // `dense` proof on every operation.
        //
        // A cache of the last search result was declined: it would be
        // invalidated by every nil/live transition and growth on the hot
        // array write path, and push/pop stacks change occupancy on every
        // operation, so it would never hit there. A stateless O(1) check
        // (base 0, slot `array_live` live, the next one nil) is no proof:
        // live keys {3, 5, 6} in an 8-key array pass it while the search
        // returns 0. Any shortcut must return the border the search picks,
        // which is replay-visible on holey tables.
        if self.tally.dense() || self.array_live == 0 {
            return self.array_live;
        }
        // Invariant: lo == 0 or t[lo] is non-nil; t[hi] is nil (or hi == 0).
        let mut lo = 0;
        let mut hi = self.vlen;
        // bounded: each step halves the remaining border search interval (rounded up).
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.array_value(mid).is_nil() {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        lo
    }

    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn insert_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        key: Val,
        value: Val,
    ) -> std::result::Result<(), TableError> {
        if let Some(position) = self.array_slot(&key) {
            self.write_window(position, value);
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Ok(());
        }

        let table_key = match TableKey::new(key) {
            Ok(key) => key,
            Err(error) => return Err(TableError::InvalidKey(error)),
        };
        let key = table_key.value();

        // In Lua, assigning nil deletes the key rather than storing a nil value.
        // An array key outside the window is already absent, and the hash
        // part holds no live entry for it.
        if value.is_nil() {
            self.hash_remove(&key);
            return Ok(());
        }

        if self.is_array_append_key(&key) {
            self.append_tracked(resident, value)?;
            return Ok(());
        }

        if let Some(array_key) = self.array_key(&key) {
            self.write_outside_window(resident, array_key, value)?;
            return Ok(());
        }

        self.insert_hash(resident, table_key, value);
        Ok(())
    }

    /// Store a non-nil `value` under the string `key`, raw, and return the
    /// live slot it now occupies, at the version the store left behind. A
    /// string never routes to the array part, so this is `insert`'s hash
    /// half and cannot fail. The caller decides `__newindex` beforehand:
    /// this revives a dead slot like any raw insert.
    fn store_string_key_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        key: StringPtr,
        value: Val,
    ) -> SlotRef {
        let index = self.insert_hash(resident, TableKey::from_prevalidated(Val::str(key)), value);
        SlotRef {
            version: self.version(),
            index,
        }
    }

    /// The hash half of `insert`: `key` is valid and not an array key,
    /// `value` is non-nil. Returns the hash index now holding `key`, live;
    /// any version move the store made has happened by the time it returns.
    fn insert_hash(
        &mut self,
        resident: &mut ResidentBytes,
        table_key: TableKey,
        value: Val,
    ) -> usize {
        debug_assert!(!value.is_nil(), "a hash insert stores a value");
        // Any branch but a live update makes `key` live; forgetting on
        // every call keeps the rule in one place.
        self.tally.forget_no_newindex();
        let key = table_key.value();
        if self.tally.dead() == 0 {
            return self.insert_without_tombstones(resident, table_key, value);
        }

        let updated_live_inline_entry = match &mut self.storage {
            TableStorage::Inline { entries, len } => {
                let found = entries
                    .iter()
                    .take(*len as usize)
                    .position(|entry| entry.0 == key && !entry.1.is_nil());
                if let Some(index) = found {
                    entries[index].1 = value;
                }
                found
            }
            TableStorage::Map(..) => None,
        };
        if let Some(index) = updated_live_inline_entry {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return index;
        }

        let index = match &mut self.storage {
            TableStorage::Inline { entries, len } => {
                if let Some(index) = entries
                    .iter()
                    .take(*len as usize)
                    .position(|entry| entry.0 == key)
                {
                    // bounded: at most INLINE_CAPACITY slots.
                    for shift in index..*len as usize - 1 {
                        entries[shift] = std::mem::take(&mut entries[shift + 1]);
                    }
                    *len -= 1;
                    self.tally.sub_dead(1);
                    self.bump_version();
                } else if self.tally.dead() >= *len as usize - self.tally.dead()
                    || *len as usize == INLINE_CAPACITY
                {
                    self.compact_dead();
                }
                let TableStorage::Inline { entries, len } = &mut self.storage else {
                    unreachable!("inline compaction cannot promote storage");
                };
                if (*len as usize) < INLINE_CAPACITY {
                    let index = *len as usize;
                    entries[index] = (key, value);
                    *len += 1;
                    self.hash_migratable += usize::from(may_migrate(&key));
                    index
                } else {
                    self.promote_to_map(resident, table_key, value)
                }
            }
            TableStorage::Map(..) => {
                self.insert_into_map_with_tombstones(resident, table_key, value)
            }
        };
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        index
    }

    /// Write `value` into window position `position`, keeping the
    /// dead-prefix hint a lower bound.
    #[inline]
    fn write_window(&mut self, position: usize, value: Val) {
        let was_live = !self.array[position].is_nil();
        let is_live = !value.is_nil();
        if was_live != is_live {
            self.note_live(self.base + position + 1, is_live);
        }
        self.array_live -= usize::from(was_live);
        self.array_live += usize::from(is_live);
        self.array[position] = value;
        if position <= self.lead {
            self.note_prefix_write(position, value);
        }
    }

    /// Keep the `dense` proof across array key `key` turning live (`is_live`)
    /// or nil, before `array_live` is updated. Absolute keys make it
    /// independent of where the window sits: a live key lands at
    /// `array_live + 1` (a push; on an empty array, key 1 re-establishes the
    /// proof), a nil at `array_live` (a pop; emptying the array re-establishes
    /// it). Anything else clears it.
    #[inline]
    fn note_live(&mut self, key: usize, is_live: bool) {
        let live = self.array_live;
        let dense = self.tally.dense();
        self.tally.set_dense(if is_live {
            (dense || live == 0) && key == live + 1
        } else {
            dense && key == live || live == 1
        });
    }

    /// Adjust the dead-prefix hint after a write at or below it: a live
    /// value below it lowers it, a nil at it extends it.
    fn note_prefix_write(&mut self, position: usize, value: Val) {
        if !value.is_nil() {
            self.lead = self.lead.min(position);
        } else if position == self.lead {
            self.lead += 1;
            self.advance_lead();
        }
    }

    /// Step the dead-prefix hint over at most `LEAD_CATCH_UP` nil slots.
    fn advance_lead(&mut self) {
        let end = (self.lead + LEAD_CATCH_UP).min(self.array.len());
        // bounded: at most LEAD_CATCH_UP slots.
        while self.lead < end && self.array[self.lead].is_nil() {
            self.lead += 1;
        }
    }

    /// Make room for a window of `len` slots, fallibly. Growth paths call this
    /// before touching the logical length or removing migrated hash keys, so a
    /// refusal leaves the table logically unchanged. A snapshot may
    /// legitimately omit an arbitrarily long nil tail, so neither rejecting
    /// that tail on load nor discarding live slots is safe; the gap's
    /// allocation is what has to be able to fail.
    ///
    /// The hash part has no counterpart on purpose. Its allocations follow
    /// the physical slots already inserted or decoded, or an explicit
    /// capacity bounded by bytecode, a library constant or host input, never
    /// a numeric key or saved logical length, so no write can demand a
    /// reservation out of proportion to what the table holds. An allocator
    /// refusal there aborts like any other VM allocation (`docs/limits.md`,
    /// "State-local growth").
    fn reserve_array_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        len: usize,
    ) -> std::result::Result<(), TableError> {
        if len > self.array.capacity() {
            let old = self.array.capacity();
            self.array
                .try_reserve(len - self.array.len())
                .map_err(|_| TableError::GrowthFailed)?;
            resident.add((self.array.capacity() - old) as u64 * RESIDENT_BYTES_PER_ARRAY_SLOT);
        }
        Ok(())
    }

    /// Refuse `n` more logical array keys past `MAX_ARRAY_LEN`.
    fn check_vlen_growth(&self, n: usize) -> std::result::Result<(), TableError> {
        if n > MAX_ARRAY_LEN - self.vlen {
            return Err(TableError::GrowthFailed);
        }
        Ok(())
    }

    /// How many keys an append adds to the logical array: the appended key
    /// plus every live hash key `migrate_from_hash` will then pull in. Refused
    /// when that run would pass `MAX_ARRAY_LEN`, so migration itself never
    /// has to check the limit. This read-only walk deliberately precedes
    /// migration: both the complete reservation and the logical limit check
    /// must succeed before any hash key is removed. Combining the walks
    /// would need staging storage or rollback to preserve failure atomicity.
    fn append_growth(&self) -> std::result::Result<usize, TableError> {
        self.check_vlen_growth(1)?;
        if self.hash_migratable == 0 {
            // With no live hash key that could migrate there is no run to
            // count, so named fields cost an append no keyed probes.
            return Ok(1);
        }
        let mut end = self.vlen + 1;
        // bounded: keys past the append key live only in the hash part, so
        // each step finds another stored entry.
        while !self.get(&Val::num((end + 1) as f64)).is_nil() {
            if end == MAX_ARRAY_LEN {
                return Err(TableError::GrowthFailed);
            }
            end += 1;
        }
        Ok(end - self.vlen)
    }

    fn reserve_append(
        &mut self,
        resident: &mut ResidentBytes,
    ) -> std::result::Result<(), TableError> {
        let end = self.vlen + self.append_growth()?;
        let len = if self.array_live == 0 {
            end - self.vlen
        } else {
            end - self.base
        };
        self.reserve_array_tracked(resident, len)
    }

    /// Whether an append, and every append after it with no other write in
    /// between, is a bare push: the window's first slot is live (so the
    /// dead-prefix hint is 0 and cannot advance, and no prefix is dropped or
    /// window reset), the window ends at `vlen`, and the hash part holds no
    /// live entry to migrate. Appends keep all three true, nil values
    /// included.
    #[inline]
    fn appends_are_plain(&self) -> bool {
        matches!(self.array.first(), Some(first) if !first.is_nil())
            && self.base + self.array.len() == self.vlen
            && self.hash_migratable == 0
    }

    /// Append `value` at key `vlen + 1`, then migrate the following keys from
    /// the hash part. A nil value is still a structural append: constructors
    /// and `table.insert` inside a full sequence extend the array with it.
    /// Ordinary nil writes never reach here.
    #[inline]
    fn append_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        value: Val,
    ) -> std::result::Result<(), TableError> {
        self.advance_lead();
        let len = self.array.len();
        if self.vlen == MAX_ARRAY_LEN
            || self.array_live == 0
            || self.lead * 2 >= len
            || self.base + len < self.vlen
            || len == self.array.capacity()
            || self.hash_migratable != 0
        {
            return self.append_slow(resident, value);
        }
        let is_live = !value.is_nil();
        if is_live {
            self.note_live(self.vlen + 1, true);
        }
        self.vlen += 1;
        self.array.push(value);
        self.array_live += usize::from(is_live);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Ok(())
    }

    /// Finish an append after lead catch-up when window maintenance, growth
    /// or hash migration is needed. Keep fallible allocation off the hot path.
    #[cold]
    #[inline(never)]
    fn append_slow(
        &mut self,
        resident: &mut ResidentBytes,
        value: Val,
    ) -> std::result::Result<(), TableError> {
        self.check_vlen_growth(1)?;
        self.prepare_append_after_lead(resident)?;
        self.reserve_append(resident)?;
        // After the window preparation, whose reset would set the proof.
        let is_live = !value.is_nil();
        if is_live {
            self.note_live(self.vlen + 1, true);
        }
        self.vlen += 1;
        self.array.push(value);
        self.array_live += usize::from(is_live);
        self.migrate_from_hash();
        Ok(())
    }

    /// Make the window end at `vlen` so an append can push. An all-dead
    /// window restarts at the append key, and a dead prefix of at least
    /// half the window is dropped. Clearing keys during traversal never
    /// moves the window.
    fn prepare_append(
        &mut self,
        resident: &mut ResidentBytes,
    ) -> std::result::Result<(), TableError> {
        self.advance_lead();
        self.prepare_append_after_lead(resident)
    }

    /// Release dead storage and fill a saved nil tail after lead catch-up.
    /// Cold: `append` reaches it only through `append_slow`, and
    /// `prepare_list_append` skips it for the empty or plain windows
    /// constructors normally have. Without the hint, bench/queue measured
    /// 2601-2701 ms on plantasjen against 2101 ms with it (measured on top
    /// of 30bbdcc), while constructor workloads were flat either way.
    #[cold]
    #[inline(never)]
    fn prepare_append_after_lead(
        &mut self,
        resident: &mut ResidentBytes,
    ) -> std::result::Result<(), TableError> {
        let len = self.array.len();
        if self.array_live == 0 {
            if len > 0 || self.base != self.vlen {
                self.reset_window(resident, self.vlen);
            }
            return Ok(());
        }
        if self.lead * 2 >= len {
            self.drop_dead_prefix(resident);
        }
        if self.base + self.array.len() < self.vlen {
            // A snapshot omits trailing nil slots, even after structural nil
            // appends. The gap is therefore legitimate and unbounded by the
            // saved span. Resetting this window would discard its live values.
            self.reserve_array_tracked(resident, self.vlen - self.base)?;
            self.array.resize(self.vlen - self.base, Val::NIL);
        }
        Ok(())
    }

    /// Drop the hinted dead prefix from the window. The memmove costs at most
    /// the prefix length, which the hint paid for one step at a time.
    fn drop_dead_prefix(&mut self, resident: &mut ResidentBytes) {
        self.array.drain(..self.lead);
        self.base += self.lead;
        self.lead = 0;
        let keep = self.array.len().max(EMPTIED_WINDOW_CAPACITY);
        if self.array.capacity() > 4 * keep {
            self.shrink_array(2 * keep, resident);
        }
    }

    fn shrink_array(&mut self, minimum: usize, resident: &mut ResidentBytes) {
        let old = self.array.capacity();
        self.array.shrink_to(minimum);
        resident.remove((old - self.array.capacity()) as u64 * RESIDENT_BYTES_PER_ARRAY_SLOT);
    }

    /// Empty the window and restart it just above key `base`.
    fn reset_window(&mut self, resident: &mut ResidentBytes, base: usize) {
        self.array.clear();
        self.array_live = 0;
        self.tally.set_dense(true);
        self.shrink_array(EMPTIED_WINDOW_CAPACITY, resident);
        self.base = base;
        self.lead = 0;
    }

    /// Reserve the storage `write_outside_window(key, ..)` will need once the
    /// window has grown by `extra` pushed slots and gained `live_delta` live
    /// values. Migrated hash entries increase both counts; a pushed nil only
    /// increases the slot count. The arithmetic mirrors that function's three
    /// cases and must change with it.
    fn reserve_outside_window(
        &mut self,
        resident: &mut ResidentBytes,
        key: usize,
        extra: usize,
        live_delta: usize,
    ) -> std::result::Result<(), TableError> {
        let len = self.array.len() + extra;
        let live = self.array_live + live_delta;
        let needed = if live == 0 {
            1
        } else if key <= self.base {
            let pad = (key - 1).min(live.div_ceil(2));
            len.checked_add(self.base - (key - 1 - pad))
                .ok_or(TableError::GrowthFailed)?
        } else {
            key - self.base
        };
        self.reserve_array_tracked(resident, needed)
    }

    /// Store a live `value` at array key `key`, which lies outside the
    /// window. An all-dead window restarts at `key`; otherwise the window
    /// extends to cover it with nil fill. Extending downward pads below `key`
    /// by about half the window's live count, so repeated pushes at the front
    /// of a deque stay amortized O(1).
    fn write_outside_window(
        &mut self,
        resident: &mut ResidentBytes,
        key: usize,
        value: Val,
    ) -> std::result::Result<(), TableError> {
        self.reserve_outside_window(resident, key, 0, 0)?;
        debug_assert!(!value.is_nil());
        if self.array_live == 0 {
            self.reset_window(resident, key - 1);
            self.array.push(value);
        } else if key <= self.base {
            let pad = (key - 1).min(self.array_live.div_ceil(2));
            let new_base = key - 1 - pad;
            let grow = self.base - new_base;
            self.array.splice(0..0, std::iter::repeat_n(Val::NIL, grow));
            self.base = new_base;
            self.lead = pad;
            self.array[pad] = value;
        } else {
            self.array.resize(key - self.base, Val::NIL);
            self.array[key - self.base - 1] = value;
        }
        // After any reset above, which would otherwise overwrite it.
        self.note_live(key, true);
        self.array_live += 1;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Ok(())
    }

    /// After the array grew, move any live hash entries for the keys that now
    /// follow it into the array, restoring "no live hash entry at the append
    /// key". Each migrated entry leaves a tombstone, exactly as a removal does,
    /// so no cached hash index moves; after the run the tombstones are compacted
    /// if they have reached the live entries' count.
    fn migrate_from_hash(&mut self) {
        if self.hash_migratable == 0 {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return;
        }
        // The caller has just appended, so the window ends at `vlen`.
        debug_assert_eq!(self.base + self.array.len(), self.vlen);
        let mut migrated = false;
        // bounded: each migration decrements hash_migratable. The
        // run ends without a probe once the last migratable key has moved.
        while self.hash_migratable != 0 {
            let next = Val::num((self.vlen + 1) as f64);
            match self.hash_remove(&next) {
                Some(value) => {
                    self.note_live(self.vlen + 1, true);
                    self.vlen += 1;
                    self.array.push(value);
                    self.array_live += 1;
                    migrated = true;
                }
                None => break,
            }
        }
        if migrated && self.tally.dead() >= self.hash_live_len() {
            self.compact_dead();
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    fn hash_live_len(&self) -> usize {
        let occupied = match &self.storage {
            TableStorage::Inline { len, .. } => *len as usize,
            TableStorage::Map(map, _) => map.len(),
        };
        occupied - self.tally.dead()
    }

    fn insert_into_map_with_tombstones(
        &mut self,
        resident: &mut ResidentBytes,
        key: TableKey,
        value: Val,
    ) -> usize {
        let key = key.value();
        let TableStorage::Map(map, policy) = &mut self.storage else {
            unreachable!("map insertion requires map storage");
        };
        let policy = *policy;
        // Both a new key and a re-added one add a slot; compacting once the
        // tombstones (a re-added key's own included) reach the live count
        // keeps the part within twice its live size at amortised O(1) per
        // write. The count is taken before the slot is added, as it always
        // has been: moving it would change when compaction runs, and with it
        // which cleared keys stay valid `next` controls and what saves hold.
        let compacts = self.tally.dead() >= map.len() - self.tally.dead() && !policy.retain_dead;
        // The one probe: a dead key is still indexed, so this finds a live
        // key, a tombstone, or proves the key has no slot. The handle keeps
        // the key's index entry, so a relocation retargets it unprobed.
        let found = map.find_mut(key);
        if let Some(mut slot) = found {
            let index = slot.position();
            let live = !slot.value_mut().is_nil();
            if live || policy.revive_in_place {
                *slot.value_mut() = value;
                if !live {
                    // The key keeps its slot and index; only the value
                    // changes, so no cached index moves and the version
                    // stays put.
                    self.tally.sub_dead(1);
                    self.hash_migratable += usize::from(may_migrate(&key));
                }
                #[cfg(debug_assertions)]
                self.debug_assert_invariants();
                return index;
            }
            // Re-adding a tombstoned key moves it to the back of `pairs()`
            // order. Its index changes, so caches holding the old one must
            // re-resolve: the version moves. The version is a field apart
            // from the storage the handle borrows.
            self.version.set(self.version.get().wrapping_add(1));
            let index = if compacts {
                // Compaction drops the old tombstone with every other one,
                // so the key has no slot left to vacate.
                self.compact_dead();
                self.map_mut().push_tracked(key, value, resident)
            } else {
                // The old slot turns vacant, still a dead slot, so
                // `dead_count` is unchanged.
                slot.relocate(key, value, resident)
            };
            self.hash_migratable += usize::from(may_migrate(&key));
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return index;
        }
        if compacts {
            self.compact_dead();
        }
        let index = self.map_mut().push_tracked(key, value, resident);
        self.hash_migratable += usize::from(may_migrate(&key));
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        index
    }

    /// The map storage, for a caller that has established it.
    #[inline]
    fn map_mut(&mut self) -> &mut HashSlots {
        match &mut self.storage {
            TableStorage::Map(map, _) => map,
            TableStorage::Inline { .. } => unreachable!("map insertion requires map storage"),
        }
    }

    /// Returns the hash index now holding `key`.
    fn insert_without_tombstones(
        &mut self,
        resident: &mut ResidentBytes,
        key: TableKey,
        value: Val,
    ) -> usize {
        let key_value = key.value();
        let index = match &mut self.storage {
            TableStorage::Inline { entries, len } => {
                if let Some(index) = entries
                    .iter()
                    .take(*len as usize)
                    .position(|(entry_key, _)| *entry_key == key_value)
                {
                    entries[index].1 = value;
                    index
                } else if (*len as usize) < INLINE_CAPACITY {
                    let index = *len as usize;
                    entries[index] = (key_value, value);
                    *len += 1;
                    self.hash_migratable += usize::from(may_migrate(&key_value));
                    index
                } else {
                    self.promote_to_map(resident, key, value)
                }
            }
            TableStorage::Map(map, _) => {
                // With no tombstones an existing slot is live, so only a
                // new slot adds a live key.
                if let Some(index) = map.find(key_value) {
                    let (_, slot) = map.get_mut(index).expect("the index was just found");
                    *slot = value;
                    index
                } else {
                    self.hash_migratable += usize::from(may_migrate(&key_value));
                    map.push_tracked(key_value, value, resident)
                }
            }
        };
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        index
    }

    /// Promote from inline storage to map storage, adding the new key-value
    /// pair, which its callers have proved absent. Every moved entry keeps
    /// its index; returns the new key's.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn promote_to_map(
        &mut self,
        resident: &mut ResidentBytes,
        new_key: TableKey,
        new_value: Val,
    ) -> usize {
        debug_assert_eq!(self.tally.dead(), 0);
        let old_storage = std::mem::take(&mut self.storage);
        let TableStorage::Inline { mut entries, len } = old_storage else {
            unreachable!("only inline storage promotes");
        };
        {
            // INLINE_CAPACITY + 1 would guarantee a rehash almost immediately
            // for a growing table; start at 8 to skip that first rehash.
            let mut map = HashSlots::with_capacity((INLINE_CAPACITY + 1).next_power_of_two());
            // bounded: at most INLINE_CAPACITY slots.
            for entry in entries.iter_mut().take(len as usize) {
                let (k, v) = std::mem::take(entry);
                let key = TableKey::from_prevalidated(k);
                map.push_new(key.value(), v);
            }
            // The moved entries keep their count; only the new key adds one.
            self.hash_migratable += usize::from(may_migrate(&new_key.value()));
            let index = map.push_new(new_key.value(), new_value);
            resident.add(map.resident_bytes());
            self.storage = TableStorage::Map(map, SlotPolicy::default());
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            index
        }
    }

    /// Set how the hash part keeps its slots (`SlotPolicy`). The global table
    /// revives keys in place, which keeps a global's place in `pairs(_G)`
    /// while its tombstone remains. Until the environment is sealed, every
    /// tombstone is retained, which is what lets a snapshot remember every
    /// name initialization wrote. After sealing, inserting a new global can
    /// compact a tombstone away; redefining that global then appends it at
    /// the end.
    ///
    /// Only map storage carries a policy: inline storage shifts a re-added
    /// key out and compacts to make room before it promotes. Inline storage
    /// is therefore moved to a map first, every slot (tombstones included) at
    /// the same index, so no cached index moves and the version stays put.
    /// A snapshot rebuild resets the policy; its owner sets it again.
    fn set_slot_policy_tracked(&mut self, resident: &mut ResidentBytes, policy: SlotPolicy) {
        if let TableStorage::Inline { entries, len } = &mut self.storage {
            let mut map = HashSlots::with_capacity((INLINE_CAPACITY + 1).next_power_of_two());
            // bounded: at most INLINE_CAPACITY slots.
            for (key, value) in entries.iter_mut().take(usize::from(*len)) {
                let (key, value) = (std::mem::take(key), std::mem::take(value));
                map.push_new(TableKey::from_prevalidated(key).value(), value);
            }
            resident.add(map.resident_bytes());
            self.storage = TableStorage::Map(map, policy);
        } else if let TableStorage::Map(_, current) = &mut self.storage {
            *current = policy;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Remove a key and return its value (if any).
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn remove(&mut self, key: &Val) -> Option<Val> {
        if let Some(slot) = self.array_slot(key) {
            let removed = self.array[slot];
            self.write_window(slot, Val::NIL);
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return (!removed.is_nil()).then_some(removed);
        }
        self.hash_remove(key)
    }

    /// Tombstone a hash-part key and return its value (if any).
    fn hash_remove(&mut self, key: &Val) -> Option<Val> {
        let removed = match &mut self.storage {
            TableStorage::Inline { entries, len } => {
                let mut removed = None;
                // bounded: at most INLINE_CAPACITY slots.
                for (entry_key, entry_value) in entries.iter_mut().take(*len as usize) {
                    if entry_key == key {
                        let value = std::mem::replace(entry_value, Val::NIL);
                        if !value.is_nil() {
                            self.tally.add_dead(1);
                            removed = Some(value);
                        }
                        break;
                    }
                }
                removed
            }
            TableStorage::Map(map, _) => {
                let (_, value) = map.get_mut(map.find(*key)?)?;
                let removed = std::mem::replace(value, Val::NIL);
                if removed.is_nil() {
                    None
                } else {
                    self.tally.add_dead(1);
                    Some(removed)
                }
            }
        };
        if removed.is_some() {
            self.hash_migratable -= usize::from(may_migrate(key));
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        removed
    }

    /// Stably remove logically absent hash slots, moving the version when
    /// any goes (later slots shift down, and a freed position can be reused
    /// by another key). A retaining map (`SlotPolicy::retain_dead`) keeps
    /// them all.
    fn compact_dead(&mut self) {
        if self.tally.dead() == 0
            || matches!(self.storage, TableStorage::Map(_, policy) if policy.retain_dead)
        {
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return;
        }
        match &mut self.storage {
            TableStorage::Inline { entries, len } => {
                let mut write = 0;
                let mut packed: [(Val, Val); INLINE_CAPACITY] = Default::default();
                let mut packed_slots = packed.iter_mut();
                // bounded: at most INLINE_CAPACITY slots.
                for entry in entries.iter_mut().take(*len as usize) {
                    let entry = std::mem::take(entry);
                    if !entry.1.is_nil() {
                        *packed_slots
                            .next()
                            .expect("packed table must have room for every live entry") = entry;
                        write += 1;
                    }
                }
                *entries = packed;
                *len = write as u8;
            }
            TableStorage::Map(map, _) => map.retain_live(),
        }
        self.tally.set_dead(0);
        // Before the check below, which holds the result to the version rule.
        self.bump_version();
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Reserve a positional batch against the window the append will keep.
    fn prepare_list_append(
        &mut self,
        resident: &mut ResidentBytes,
        count: usize,
    ) -> std::result::Result<(), TableError> {
        // Constructors normally have an empty or already plain window. Keep
        // their reservation independent of the cold window-maintenance path.
        if !(self.appends_are_plain() || self.array.is_empty() && self.base == self.vlen) {
            self.prepare_append(resident)?;
        }
        self.reserve_array_tracked(resident, self.array.len().saturating_add(count))
    }

    /// Stores the values of a table constructor's positional fields at keys
    /// `first..`. Like reference Lua, which presizes the array part for them,
    /// a nil positional value still occupies its array slot, so
    /// `#{1, nil, 3}` is 3.
    ///
    /// When the batch reaches the append position, it prepares the window
    /// before reserving room for the batch's last key, so its positional part
    /// costs one allocation rather than a doubling sequence. The reservation
    /// is capacity only: the per-key loop below still decides, key by key,
    /// between appending (nil included) and a hash insert, and migration after
    /// each append can extend the array past the reservation.
    ///
    /// Reserving a constructor's whole fixed positional total at its first
    /// batch was declined. Only constructors with more than
    /// `MAX_TABLE_BATCH_SIZE` positional fields have a later batch, doubling
    /// already keeps their build linear, and the total has no operand to ride
    /// on (SET_LIST's spare byte cannot hold it). Above all, array capacity is
    /// resident bytes, which pace automatic collection: a different capacity
    /// between or after the batches moves collection timing, a replay-visible
    /// change, to save one reallocation of a one-off literal.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn set_list_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        first: usize,
        values: &[Val],
    ) -> std::result::Result<(), TableError> {
        let mut reserved = false;
        // bounded: one write per value in the supplied batch.
        for (at, &value) in values.iter().enumerate() {
            let key = first + at;
            if key == self.vlen + 1
                && (matches!(self.array.first(), Some(first) if !first.is_nil())
                    && self.base + self.array.len() == self.vlen
                    || self.array.is_empty() && self.base == self.vlen && !value.is_nil())
                && self.hash_migratable == 0
            {
                // Every remaining key is an append whose window
                // preparation and hash migration would do nothing, so
                // the rest of the batch lands in one extend with the
                // same end state.
                let rest = &values[at..];
                self.check_vlen_growth(rest.len())?;
                self.reserve_array_tracked(resident, self.array.len().saturating_add(rest.len()))?;
                let live = rest.iter().filter(|v| !v.is_nil()).count();
                // An all-live run keeps the proof exactly when its first key
                // would (`note_live`); a nil-only run moves no live key. A
                // mixed run gives it up rather than locate its nils.
                if live == rest.len() {
                    self.note_live(self.vlen + 1, true);
                } else if live != 0 {
                    self.tally.set_dense(false);
                }
                self.vlen += rest.len();
                // The complete batch was reserved fallibly above, so the
                // copy needs no per-element capacity check. It is a slice
                // copy on purpose: an element-wise `extend` over an
                // iterator adapter, once outlined, spilled each `Val`
                // through overlapping stack slots and stalled on store
                // forwarding (bench/list_literals ran about 15% slower).
                self.array_live += live;
                self.array.extend_from_slice(rest);
                break;
            }
            if key == self.vlen + 1 && !reserved {
                // The bulk path above needs no window maintenance. Other
                // appends release dead storage before reserving the batch.
                self.prepare_list_append(resident, values.len() - at)?;
                reserved = true;
            }
            if key == self.vlen + 1 {
                self.append_tracked(resident, value)?;
            } else {
                self.insert_tracked(resident, Val::num(key as f64), value)?;
            }
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Ok(())
    }

    /// Inserts a value at the given array position, shifting elements up.
    /// Position is 1-based and must lie in `1..=array_len() + 1`.
    ///
    /// The border always lies inside the logical array, so the shift is one
    /// memmove of the stored elements from `pos` to the border; keys below
    /// the window are nil, and shifting nil into nil changes nothing. When
    /// the border is `vlen` the array grows by one key, nil included, exactly
    /// like an append. No slot moves to another key's index, so the version
    /// is untouched.
    ///
    /// `len` is `array_len()`, which the caller has already computed to
    /// validate `pos`; nothing may change the table in between.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn array_insert_at_len_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        pos: usize,
        len: usize,
        value: Val,
    ) -> std::result::Result<(), TableError> {
        debug_assert_eq!(len, self.array_len(), "stale border passed to array_insert");
        debug_assert!(
            (1..=len + 1).contains(&pos),
            "insert position {pos} outside 1..={len}+1"
        );
        if pos == len + 1 {
            // Nothing shifts. Nil is a no-op, as `t[#t + 1] = nil` is.
            self.insert_tracked(resident, Val::num(pos as f64), value)?;
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Ok(());
        }
        // `pos <= len`, so key `len` is live and lies inside the window; key
        // `len + 1` is nil and becomes the slot the rotation consumes.
        let structural = len == self.vlen;
        let extra = if structural {
            let growth = self.append_growth()?;
            // Moving the live border up is an append. Trim before planning
            // the rotation and reservation: even a pos inside the old window
            // can now need a downward extension after migration.
            self.prepare_append(resident)?;
            growth
        } else {
            usize::from(len == self.base + self.array.len())
        };
        if pos <= self.base && !value.is_nil() {
            // The rotation preserves the live count, but migration runs before
            // the downward write and increases its padding requirement. Reserve
            // for that final count before changing slots or removing hash keys.
            let live_delta = if structural { extra - 1 } else { 0 };
            self.reserve_outside_window(resident, pos, extra, live_delta)?;
        } else {
            self.reserve_array_tracked(resident, self.array.len() + extra)?;
        }
        // The rotation opens a hole the write below fills, so the proof is
        // held aside for the shift: a live value shifted into a dense prefix,
        // migrated keys included, leaves it dense; a nil one leaves a hole.
        let was_dense = self.tally.dense() && !value.is_nil();
        self.tally.set_dense(false);
        if structural {
            self.vlen += 1;
            self.array.push(Val::NIL);
        } else if len == self.base + self.array.len() {
            self.array.push(Val::NIL);
        }
        let low = pos.max(self.base + 1) - self.base - 1;
        let high = len - self.base;
        // The rotation moves nil into `low` and shifts `low..high` up by one,
        // so every slot below the dead-prefix hint stays nil.
        self.array[low..=high].rotate_right(1);
        if structural {
            // Restore "no live hash entry at the append key" before the
            // write, whose own checks assume it.
            self.migrate_from_hash();
        }
        if pos > self.base {
            self.write_window(pos - self.base - 1, value);
        } else if !value.is_nil() {
            self.write_outside_window(resident, pos, value)?;
        }
        self.tally.set_dense(self.tally.dense() || was_dense);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Ok(())
    }

    /// Removes and returns the value at the given position, shifting later
    /// elements down, with reference Lua's `tremove` semantics: for a
    /// position outside `1..=array_len()` (only 0 for an empty sequence, or
    /// `array_len() + 1`) it returns `t[pos]` and clears it. `len` is
    /// `array_len()`, already computed by the caller to validate `pos`.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn array_remove_at_len_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        pos: usize,
        len: usize,
    ) -> std::result::Result<Val, TableError> {
        debug_assert_eq!(len, self.array_len(), "stale border passed to array_remove");
        if (1..=len).contains(&pos) {
            // Key `len` is live, so it lies inside the window.
            if pos <= self.base && !self.array[0].is_nil() {
                // The shift resets lead to zero before extending downward.
                let pad = (self.base - 1).min(self.array.len().div_ceil(2));
                self.reserve_array_tracked(resident, self.array.len() + 1 + pad)?;
            }
            // Shifting down within a dense prefix leaves it dense. The proof
            // is held aside while the shift passes through states the point
            // rule does not describe; the downward branch's own write may
            // re-establish it.
            let was_dense = self.tally.dense();
            self.tally.set_dense(false);
            let removed = self.array_value(pos);
            let end = len - self.base;
            if pos > self.base {
                let position = pos - self.base - 1;
                self.array.copy_within(position + 1..end, position);
                self.array[end - 1] = Val::NIL;
                self.array_live -= usize::from(!removed.is_nil());
                self.lead = self.lead.min(position);
            } else {
                // Keys `pos..base` are nil and stay nil; key `base` receives
                // the window's first value.
                let first = self.array[0];
                self.array.copy_within(1..end, 0);
                self.array[end - 1] = Val::NIL;
                self.array_live -= usize::from(!first.is_nil());
                self.lead = 0;
                if !first.is_nil() {
                    self.write_outside_window(resident, self.base, first)?;
                }
            }
            self.tally
                .set_dense(self.tally.dense() || was_dense || self.array_live == 0);
            #[cfg(debug_assertions)]
            self.debug_assert_invariants();
            return Ok(removed);
        }
        let key = Val::num(pos as f64);
        let removed = self.get(&key);
        self.remove(&key);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Ok(removed)
    }

    #[cfg(test)]
    pub(super) fn array_insert(
        &mut self,
        pos: usize,
        value: Val,
    ) -> std::result::Result<(), TableError> {
        let mut resident = ResidentBytes::new(self.resident_bytes());
        self.array_insert_at_len_tracked(&mut resident, pos, self.array_len(), value)
    }

    #[cfg(test)]
    pub(super) fn array_remove(&mut self, pos: usize) -> std::result::Result<Val, TableError> {
        let mut resident = ResidentBytes::new(self.resident_bytes());
        self.array_remove_at_len_tracked(&mut resident, pos, self.array_len())
    }

    /// The caller has at least one copy, so pos is within the border.
    pub(super) fn shift_starts_at_hole(&self, pos: usize) -> bool {
        !self.tally.dense() && self.array_value(pos).is_nil()
    }

    /// Returns the sequence `t[1..=#t]` as a Vec for sorting.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub(super) fn get_array(&self) -> std::result::Result<Vec<Val>, TableError> {
        let mut out = Vec::new();
        self.append_array_to(&mut out)?;
        Ok(out)
    }

    /// Appends the sequence `t[1..=#t]` to `out`, reserving its room
    /// fallibly first; on failure `out` is unchanged.
    pub(super) fn append_array_to(
        &self,
        out: &mut Vec<Val>,
    ) -> std::result::Result<(), TableError> {
        let len = self.array_len();
        // Key `len` (when nonzero) is live, so `1..=len` ends inside the window.
        let below = self.base.min(len);
        out.try_reserve_exact(len)
            .map_err(|_| TableError::GrowthFailed)?;
        out.resize(out.len() + below, Val::NIL);
        out.extend_from_slice(&self.array[..len - below]);
        Ok(())
    }

    /// Writes sorted values back to keys `1..=values.len()`. Entries beyond
    /// the original sort range survive even if a comparator added them.
    /// Each write is O(1), so the writeback is linear in the sorted range.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn set_array_tracked(
        &mut self,
        resident: &mut ResidentBytes,
        values: &[Val],
    ) -> std::result::Result<(), TableError> {
        // bounded: one write per element in the sorted slice.
        for (i, &v) in values.iter().enumerate() {
            self.insert_tracked(resident, Val::num((i + 1) as f64), v)?;
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
        Ok(())
    }

    /// A trimmed prefix starts with nil and must take the generic path.
    pub(super) fn string_prefix(&self, n: usize) -> Option<&[Val]> {
        (self.base == 0 && self.array[..n].iter().all(|v| v.is_string())).then(|| &self.array[..n])
    }

    /// Each key names the source slot for its destination. Finish each
    /// cycle with one saved value and mark visited slots as fixed points.
    /// No live slot becomes nil and no storage metadata changes.
    pub(super) fn permute_strings(&mut self, keys: &mut [(u32, u32)]) {
        debug_assert_eq!(self.base, 0, "the string prefix starts the window");
        let slots = &mut self.array[..keys.len()];
        // bounded: one cycle start per sort key, including fixed points.
        for start in 0..keys.len() {
            let first = slots[start];
            let mut dest = start;
            // bounded: each edge of the permutation is visited once.
            while keys[dest].1 as usize != start {
                let source = keys[dest].1 as usize;
                slots[dest] = slots[source];
                keys[dest].1 = u32::try_from(dest).expect("sort length fits i32");
                dest = source;
            }
            slots[dest] = first;
            keys[dest].1 = u32::try_from(dest).expect("sort length fits i32");
        }
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Overwrites keys `1..=values.len()` with a permutation of the values
    /// they already hold, as a successful default `table.sort` produces.
    /// That sort compares every element of a range of two or more, and the
    /// default comparison rejects nil, so the range is a run of live slots at
    /// the start of the window: permuting it moves no key and changes no
    /// storage metadata (`array_live`, `lead`, `version`, the hash part).
    pub(super) fn overwrite_live_prefix(&mut self, values: &[Val]) {
        debug_assert!(self.base == 0 || values.is_empty());
        let slots = &mut self.array[..values.len()];
        debug_assert!(slots.iter().all(|v| !v.is_nil()));
        debug_assert!(values.iter().all(|v| !v.is_nil()));
        slots.copy_from_slice(values);
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Returns the metatable of this table, if any.
    pub(super) fn get_metatable(&self) -> Option<TablePtr> {
        self.metatable
    }

    /// Whether this table is known to hold no live `__newindex` entry (the
    /// `no_newindex` proof on `TombstonesAndDense`). False means unknown.
    #[inline]
    pub(super) fn known_no_newindex(&self) -> bool {
        self.tally.no_newindex()
    }

    /// Record that this table's raw `__newindex` lookup just answered nil.
    /// The caller must have read that answer from this table with no write
    /// since.
    #[inline]
    pub(super) fn learn_no_newindex(&self) {
        self.tally.learn_no_newindex();
    }

    /// Record that an inherited-route cache entry is about to depend on this
    /// table's contents and metatable (the `on_route` bit).
    #[inline]
    pub(super) fn mark_on_route(&self) {
        self.tally.mark_on_route();
    }

    /// Whether an inherited route may depend on this table (the `on_route`
    /// bit), without clearing it.
    #[inline]
    pub(super) fn is_on_route(&self) -> bool {
        self.tally.on_route()
    }

    /// Clear the `on_route` bit, reporting whether it was set. Only route
    /// retirement calls this ([`RouteState::retire_through`]), moving the
    /// route epoch on true.
    #[inline]
    pub(super) fn take_on_route(&mut self) -> bool {
        self.tally.take_on_route()
    }

    /// Sets the metatable of this table.
    pub(super) fn set_metatable(&mut self, mt: Option<TablePtr>) {
        self.metatable = mt;
        #[cfg(debug_assertions)]
        self.debug_assert_invariants();
    }

    /// Scan from `position` in iteration order, skipping nil slots.
    fn next_live_from(&self, position: Position) -> TableNextWithIndex {
        let hash_start = match position {
            Position::Array(start) => {
                // `start` is an absolute slot (key - 1); array keys below the
                // window and inside the dead-prefix hint are nil.
                let first = start.saturating_sub(self.base).max(self.lead);
                if let Some((position, value)) = self
                    .array
                    .iter()
                    .enumerate()
                    .skip(first)
                    .find(|(_, value)| !value.is_nil())
                {
                    let slot = self.base + position;
                    return TableNextWithIndex::Pair {
                        index: ARRAY_SLOT_TAG | slot,
                        key: Val::num((slot + 1) as f64),
                        value: *value,
                    };
                }
                0
            }
            Position::Hash(start) => start,
        };
        match &self.storage {
            TableStorage::Inline { entries, len } => entries
                .iter()
                .take(*len as usize)
                .enumerate()
                .skip(hash_start)
                .find(|(_, (_, value))| !value.is_nil())
                .map_or(TableNextWithIndex::End, |(index, (key, value))| {
                    TableNextWithIndex::Pair {
                        index,
                        key: *key,
                        value: *value,
                    }
                }),
            TableStorage::Map(map, _) => map
                .slots()
                .iter()
                .enumerate()
                .skip(hash_start)
                .find(|(_, (_, value))| !value.is_nil())
                .map_or(TableNextWithIndex::End, |(index, (key, value))| {
                    TableNextWithIndex::Pair {
                        index,
                        key: *key,
                        value: *value,
                    }
                }),
        }
    }

    /// Advance from `control`, retaining physical storage indices. A dead
    /// control slot remains valid. This includes a template slot that was
    /// never live: `next({a=nil,b=1,c=2,d=3,e=4}, 'a')` resumes at b, while
    /// spelling the first field `['a']=nil` leaves no slot and gives an
    /// invalid control. Never-live keys have no validity guarantee. Keep
    /// the distinction since changing either result would affect replays.
    ///
    /// `hint` is a cursor's index from an earlier step (the TFOR_CALL `next`
    /// cursor). It can only spare the hash lookup, so it is consulted after
    /// the control has been classified: an array key resumes the array scan
    /// whatever the hint says. That order is load-bearing, because a key in
    /// `1..=vlen` can still own a dead hash slot (left by migration, or by a
    /// removal before the key was appended directly), and a hint naming that
    /// slot would otherwise resume in the hash part. A hint that does not hold
    /// `control` falls back to the lookup, so the answer never depends on it.
    pub(super) fn next_with_index(&self, control: &Val, hint: Option<usize>) -> TableNextWithIndex {
        if control.is_nil() {
            return self.next_live_from(Position::Array(0));
        }
        if !is_valid_table_key(control) {
            return TableNextWithIndex::InvalidKey;
        }
        // Any array key resumes the array scan, stored or not: the window may
        // have moved since the traversal visited it.
        if let Some(key) = self.array_key(control) {
            return self.next_live_from(Position::Array(key));
        }
        let index = match hint {
            Some(index) if self.hash_slot_holds(index, control) => Some(index),
            _ => match &self.storage {
                TableStorage::Inline { entries, len } => entries
                    .iter()
                    .take(*len as usize)
                    .position(|(key, _)| key == control),
                TableStorage::Map(map, _) => map.find(*control),
            },
        };
        index.map_or(TableNextWithIndex::InvalidKey, |index| {
            self.next_live_from(Position::Hash(index.saturating_add(1)))
        })
    }

    /// Whether hash slot `index` holds the valid key `control`, live or
    /// tombstoned. A non-array key has at most one hash slot, so for one a hit
    /// is the slot the lookup would find. A tagged array index never matches.
    fn hash_slot_holds(&self, index: usize, control: &Val) -> bool {
        match &self.storage {
            TableStorage::Inline { entries, len } => {
                index < *len as usize && entries[index].0 == *control
            }
            // `control` is valid, so it never equals a vacant slot's nil.
            TableStorage::Map(map, _) => map.get(index).is_some_and(|(key, _)| key == control),
        }
    }

    /// Returns the next key-value pair after the given key.
    /// If key is nil, returns the first key-value pair. Distinguishes the end
    /// of iteration from an invalid control key.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub(super) fn next(&self, key: &Val) -> TableNext {
        match self.next_with_index(key, None) {
            TableNextWithIndex::Pair { key, value, .. } => TableNext::Pair(key, value),
            TableNextWithIndex::End => TableNext::End,
            TableNextWithIndex::InvalidKey => TableNext::InvalidKey,
        }
    }
}

impl Table {
    /// Mark all values contained in this table as reachable.
    /// Called by the GC during the mark phase.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub(super) fn mark_values(&self, heap: &GcHeap, worklist: &mut Vec<ObjectPtr>) {
        // Scalar slots are scanned on purpose. Reference summaries (a
        // count or bitmap of string and object slots, so that this loop
        // could skip regions with no references) were weighed and refused.
        // Every array write route would have to keep them exact, and one
        // missed update frees a live object. They would add cost to the
        // array write paths, and they help only scalar arrays: a large
        // array of references would still be rescanned on every
        // collection. The real problem was how often collections run, which
        // collection pacing answers: resident table and string bytes count
        // toward the automatic threshold (`docs/limits.md`, "Garbage
        // collection policy").
        // bounded: one scan of the stored array suffix.
        for value in &self.array[self.lead..] {
            value.mark_reachable(heap, worklist);
        }
        match &self.storage {
            TableStorage::Inline { entries, len } => {
                // bounded: at most INLINE_CAPACITY slots.
                for (key, value) in entries.iter().take(*len as usize) {
                    key.mark_reachable(heap, worklist);
                    value.mark_reachable(heap, worklist);
                }
            }
            TableStorage::Map(map, _) => {
                // A vacant slot's nil key and value mark nothing. A pinned
                // nil field still owns its name as a possible `next` control.
                // bounded: one scan of the allocated hash slots.
                for (key, value) in map.slots() {
                    key.mark_reachable(heap, worklist);
                    value.mark_reachable(heap, worklist);
                }
            }
        }
        if let Some(mt) = &self.metatable {
            heap.mark((*mt).into(), worklist);
        }
    }
}

/// The heap's inherited-route witness: the epoch every route entry records
/// (`GcHeap::route_epoch`) and the interned `__index` name, the one key
/// whose live overwrite can relink a route.
#[derive(Debug, Default)]
pub(super) struct RouteState {
    /// Moves (saturating) when a write that may change a route reaches a
    /// table carrying the `on_route` bit.
    pub(super) epoch: u64,
    /// The State's interned `__index`; `None` before it is interned, when
    /// every key counts as a possible link.
    pub(super) link_key: Option<StringPtr>,
}

impl RouteState {
    /// A write that may change a route is about to reach `table`: if a
    /// route may read it, move the epoch (retiring every route) and clear
    /// the mark. The next fill through the table marks it again.
    #[inline(always)]
    pub(super) fn retire_through(&mut self, table: &mut Table) {
        if table.take_on_route() {
            self.epoch = self.epoch.saturating_add(1);
        }
    }

    /// Whether a live overwrite under `key` could change a route: only an
    /// `__index` value is a route's link.
    #[inline]
    pub(super) fn is_link_key(&self, key: &Val) -> bool {
        self.link_key.is_none_or(|link| *key == Val::str(link))
    }
}

/// A table, the heap meter for its backing and the route witness. Shared
/// reads can use the table directly, while mutable operations go through
/// explicit methods.
///
/// Route retirement is classified here, per mutation, not at the handout.
/// On a table no route reads (`on_route` clear) every method is the plain
/// operation. On a marked table, a store that overwrites a live entry with
/// a non-nil value under a key other than `__index` leaves routes standing,
/// and every other mutation retires them first. Such an overwrite creates
/// and removes no key, so no miss a route recorded turns into a hit, and
/// changes no metatable link, `__index` value or table version; a route
/// ending at the entry reads it live. The proof is the write itself: the
/// classifying lookup finds the entry index the overwrite then writes, so
/// no second probe can disagree with it. A new mutation method retires
/// unless it proves the same.
pub(super) struct TableEditor<'a> {
    table: &'a mut Table,
    resident: &'a mut ResidentBytes,
    routes: &'a mut RouteState,
}

impl std::ops::Deref for TableEditor<'_> {
    type Target = Table;

    fn deref(&self) -> &Table {
        self.table
    }
}

impl TableEditor<'_> {
    /// The conservative default: retire routes through this table if it is
    /// marked.
    #[inline(always)]
    fn retire(&mut self) {
        self.routes.retire_through(self.table);
    }

    /// On a marked table: the live entry index a store of `value` under
    /// `key` would overwrite without changing a route, if it is one.
    #[inline]
    fn neutral_overwrite_index(&self, key: &Val, value: &Val) -> Option<usize> {
        if value.is_nil() || self.routes.is_link_key(key) {
            return None;
        }
        self.table.get_with_index(key).map(|(index, _)| index)
    }

    pub(super) fn reserve_hash(&mut self, additional: usize) {
        self.retire();
        self.table.reserve_hash_tracked(self.resident, additional);
    }

    // The marked-table halves below are outlined: the unmarked test is all
    // that the dispatch loop's inlined stores carry into its native frame.
    // The marked halves take the editor's parts, not `&mut self`: a call
    // through the editor's address would spill its three references into
    // every inlining caller's frame.

    pub(super) fn insert(&mut self, key: Val, value: Val) -> Result<(), TableError> {
        if self.table.is_on_route() {
            return Self::insert_marked(self.table, self.resident, self.routes, key, value);
        }
        self.table.insert_tracked(self.resident, key, value)
    }

    #[inline(never)]
    fn insert_marked(
        table: &mut Table,
        resident: &mut ResidentBytes,
        routes: &mut RouteState,
        key: Val,
        value: Val,
    ) -> Result<(), TableError> {
        let mut editor = table.edit(resident, routes);
        if let Some(index) = editor.neutral_overwrite_index(&key, &value) {
            let stored = editor.table.set_at_index(index, value);
            debug_assert!(stored, "the entry was just found live");
            return Ok(());
        }
        editor.retire();
        editor.table.insert_tracked(editor.resident, key, value)
    }

    pub(super) fn store_string_key(&mut self, key: StringPtr, value: Val) -> SlotRef {
        if self.table.is_on_route() {
            return Self::store_string_key_marked(
                self.table,
                self.resident,
                self.routes,
                key,
                value,
            );
        }
        self.table
            .store_string_key_tracked(self.resident, key, value)
    }

    #[inline(never)]
    fn store_string_key_marked(
        table: &mut Table,
        resident: &mut ResidentBytes,
        routes: &mut RouteState,
        key: StringPtr,
        value: Val,
    ) -> SlotRef {
        let mut editor = table.edit(resident, routes);
        editor.store_string_key_classified(key, value)
    }

    #[inline(always)]
    fn store_string_key_classified(&mut self, key: StringPtr, value: Val) -> SlotRef {
        if let Some(index) = self.neutral_overwrite_index(&Val::str(key), &value) {
            let stored = self.table.set_at_index(index, value);
            debug_assert!(stored, "the entry was just found live");
            return SlotRef {
                version: self.table.version(),
                index,
            };
        }
        self.retire();
        self.table
            .store_string_key_tracked(self.resident, key, value)
    }

    pub(super) fn set_slot_policy(&mut self, policy: SlotPolicy) {
        self.retire();
        self.table.set_slot_policy_tracked(self.resident, policy);
    }

    pub(super) fn set_list(&mut self, first: usize, values: &[Val]) -> Result<(), TableError> {
        self.retire();
        self.table.set_list_tracked(self.resident, first, values)
    }

    /// Copy a nonempty paid prefix of a one-key shift in overlap order.
    /// Only the stored window and one edge can matter, even when the
    /// logical border is trillions of keys above the first destination.
    pub(super) fn shift_prefix(
        &mut self,
        from: usize,
        to: usize,
        count: usize,
    ) -> Result<(), TableError> {
        debug_assert_eq!(from.abs_diff(to), 1);
        debug_assert_ne!(count, 0);
        self.retire();
        let table = &mut *self.table;
        if from < to {
            // Insert starts at the live border. Its ordinary first write
            // can trim the dead prefix, grow the window and migrate hash
            // keys. Clip only afterwards, keeping the first stored key
            // even when its source is implicit nil.
            let last = table.array_value(from);
            table.insert_tracked(self.resident, Val::num(to as f64), last)?;
            let stored = (to - (count - 1)).max(table.base + 1)..to;
            debug_assert!(stored.len() <= table.array.len());
            // bounded: the clipped copy range fits the stored window.
            for key in stored.rev() {
                let value = table.array_value(key - 1);
                table.write_window(key - table.base - 1, value);
            }
        } else {
            // Removal can copy the first stored value one key below the
            // window. Extending there may add padding, so remember the old
            // edge and leave the earlier nil-to-nil copies implicit.
            let edge = table.base;
            let end = to + count;
            if (to..end).contains(&edge) && !table.array[0].is_nil() {
                table.write_outside_window(self.resident, edge, table.array[0])?;
            }
            let stored = to.max(edge + 1)..end;
            debug_assert!(stored.len() <= table.array.len());
            // bounded: the clipped copy range fits the stored window.
            for key in stored {
                let value = table.array_value(key + 1);
                table.write_window(key - table.base - 1, value);
            }
        }
        #[cfg(debug_assertions)]
        table.debug_assert_invariants();
        Ok(())
    }

    pub(super) fn array_insert_at_len(
        &mut self,
        pos: usize,
        len: usize,
        value: Val,
    ) -> Result<(), TableError> {
        self.retire();
        self.table
            .array_insert_at_len_tracked(self.resident, pos, len, value)
    }

    pub(super) fn array_remove_at_len(
        &mut self,
        pos: usize,
        len: usize,
    ) -> Result<Val, TableError> {
        self.retire();
        self.table
            .array_remove_at_len_tracked(self.resident, pos, len)
    }

    pub(super) fn set_array(&mut self, values: &[Val]) -> Result<(), TableError> {
        self.retire();
        self.table.set_array_tracked(self.resident, values)
    }

    pub(super) fn store_slot(&mut self, slot: SlotRef, value: Val) -> bool {
        if self.table.is_on_route() {
            Self::classify_overwrite(self.table, self.routes, Some(slot), slot.index, &value);
        }
        self.table.store_slot(slot, value)
    }

    /// On a marked table, before an overwrite of entry `index` (named by a
    /// token `slot`, which must be current, when there is one): retire
    /// routes unless the write is route-neutral.
    #[inline(never)]
    fn classify_overwrite(
        table: &mut Table,
        routes: &mut RouteState,
        slot: Option<SlotRef>,
        index: usize,
        value: &Val,
    ) {
        let neutral = slot.is_none_or(|slot| table.slot_version_matches(slot))
            && !value.is_nil()
            && table
                .get_index(index)
                .is_some_and(|(key, _)| !routes.is_link_key(&key));
        if !neutral {
            routes.retire_through(table);
        }
    }

    pub(super) fn remove_slot(&mut self, slot: SlotRef) -> bool {
        self.retire();
        self.table.remove_slot(slot)
    }

    /// A stale or absent probe writes nothing, so it retires nothing; a
    /// current one naming a tombstone revives a key in place without moving
    /// the version, so it retires like any new key.
    pub(super) fn store_probe(&mut self, probe: &HashProbe, value: &Val) -> bool {
        if self.table.is_on_route() {
            Self::classify_probe_store(self.table, self.routes, probe, value);
        }
        self.table.store_probe(probe, value)
    }

    /// On a marked table, before `table.store_probe(probe, value)`: retire
    /// routes unless the store is a route-neutral live overwrite.
    #[inline(never)]
    fn classify_probe_store(
        table: &mut Table,
        routes: &mut RouteState,
        probe: &HashProbe,
        value: &Val,
    ) {
        if probe.version == table.version() && probe.present {
            Self::classify_overwrite(table, routes, None, probe.at, value);
        }
    }

    pub(super) fn init_at_index(&mut self, index: usize, key: Val, value: Val) -> bool {
        self.retire();
        self.table.init_at_index(index, key, value)
    }

    #[cfg(feature = "snapshot")]
    pub(super) fn set_metatable(&mut self, mt: Option<TablePtr>) {
        self.retire();
        self.table.set_metatable(mt);
    }

    pub(super) fn set_at_index(&mut self, index: usize, value: Val) -> bool {
        if self.table.is_on_route() {
            Self::classify_overwrite(self.table, self.routes, None, index, &value);
        }
        self.table.set_at_index(index, value)
    }

    pub(super) fn remove_at_index(&mut self, index: usize) -> bool {
        self.retire();
        self.table.remove_at_index(index)
    }

    pub(super) fn swap_contents(&mut self, incoming: Table) -> Table {
        self.retire();
        self.table.swap_contents(incoming)
    }

    #[cfg(feature = "snapshot")]
    pub(super) fn rebuild_from_snapshot(
        &mut self,
        array_len: usize,
        array_slots: usize,
        entries: Vec<(Val, Val)>,
    ) -> Result<(), TableError> {
        self.retire();
        let old = self.table.resident_bytes();
        self.table
            .rebuild_from_snapshot(array_len, array_slots, entries)?;
        self.resident.replace(old, self.table.resident_bytes());
        Ok(())
    }

    #[cfg(test)]
    fn replace_for_test(&mut self, incoming: Table) {
        self.retire();
        self.resident
            .replace(self.table.resident_bytes(), incoming.resident_bytes());
        *self.table = incoming;
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
impl Table {
    fn insert(&mut self, key: Val, value: Val) -> Result<(), TableError> {
        let mut resident = ResidentBytes::new(self.resident_bytes());
        self.insert_tracked(&mut resident, key, value)
    }

    fn set_list(&mut self, first: usize, values: &[Val]) -> Result<(), TableError> {
        let mut resident = ResidentBytes::new(self.resident_bytes());
        self.set_list_tracked(&mut resident, first, values)
    }

    fn set_array(&mut self, values: &[Val]) -> Result<(), TableError> {
        let mut resident = ResidentBytes::new(self.resident_bytes());
        self.set_array_tracked(&mut resident, values)
    }

    fn append(&mut self, value: Val) -> Result<(), TableError> {
        let mut resident = ResidentBytes::new(self.resident_bytes());
        self.append_tracked(&mut resident, value)
    }

    fn reserve_array(&mut self, len: usize) -> Result<(), TableError> {
        let mut resident = ResidentBytes::new(self.resident_bytes());
        self.reserve_array_tracked(&mut resident, len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Force a real TryReserveError at the next nonempty snapshot array on
    // this thread, without disturbing decoding or other heap allocations.
    #[cfg(feature = "snapshot")]
    std::thread_local! {
        pub(super) static REFUSE_RESTORE_ARRAY: Cell<bool> = const { Cell::new(false) };
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn restore_array_reservation_failure_identifies_the_table() {
        use crate::snapshot::{LoadError, SnapshotError, TableLoadLocation, TableRestoreFailure};
        use crate::{ArgCount, DefaultCallbacks, Program, RetCount, State};

        let failure_location = |source: &str| {
            let mut state = State::new();
            state
                .load(&Program::compile(source, None).unwrap())
                .unwrap();
            state.call(ArgCount::Fixed(0), RetCount::Fixed(0)).unwrap();
            let save = state.save_state().unwrap();
            let load =
                || State::load_state::<()>(&save.bytes, Box::new(DefaultCallbacks), |_| Ok(()));
            REFUSE_RESTORE_ARRAY.set(true);
            let Err(LoadError::Snapshot(SnapshotError::InvalidTable {
                location,
                failure: TableRestoreFailure::GrowthFailed,
            })) = load()
            else {
                panic!("expected a table growth failure for {source}");
            };
            load().unwrap();
            location
        };
        assert!(matches!(
            failure_location("t = {42}"),
            TableLoadLocation::Object(_)
        ));
        assert_eq!(failure_location("_G[1] = 42"), TableLoadLocation::Globals);
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn refused_restore_array_leaves_the_old_table_intact() {
        let mut table = Table::default();
        table.insert(n(1), n(2)).unwrap();
        table.insert(h(1), n(3)).unwrap();
        let before = (table.version(), table.snapshot_entries());
        REFUSE_RESTORE_ARRAY.set(true);
        assert!(matches!(
            table.rebuild_from_snapshot(1, 1, vec![(n(1), n(4))]),
            Err(TableError::GrowthFailed)
        ));
        assert_eq!((table.version(), table.snapshot_entries()), before);
    }

    #[test]
    fn equal_slot_versions_on_different_tables_still_require_a_key_check() {
        let mut source = Table::default();
        let mut target = Table::default();
        source.insert(h(1), n(1)).unwrap();
        target.insert(h(2), n(2)).unwrap();
        let (hint, _) = source.find_slot(&h(1)).unwrap();
        assert_eq!(target.find_slot(&h(2)).unwrap().0, hint);
        assert!(target.slot_version_matches(hint));
        assert!(target.renew_slot(hint, h(1)).is_none());
        let (slot, value) = target.renew_slot(hint, h(2)).unwrap();
        assert_eq!(value, n(2));
        assert!(target.store_slot(slot, n(3)));
        assert_eq!(target.get(&h(2)), n(3));
    }

    fn n(x: usize) -> Val {
        Val::num(x as f64)
    }

    /// A table whose logical array length is `vlen` and whose array window
    /// holds one live slot at `live_key` (or no window), set directly rather
    /// than through the snapshot loader, so the growth-limit tests run in
    /// every sweep.
    fn window_table(vlen: usize, live_key: Option<usize>) -> Table {
        let mut table = Table::default();
        if let Some(key) = live_key {
            table.array = vec![Val::boolean(true)];
            table.base = key - 1;
            table.array_live = 1;
            table.tally.set_dense(key == 1);
        }
        table.vlen = vlen;
        #[cfg(debug_assertions)]
        table.debug_assert_invariants();
        table
    }

    /// The array part's shape, to compare a refused growth against.
    fn array_shape(table: &Table) -> (usize, usize, Vec<Val>, usize) {
        (
            table.vlen,
            table.base,
            table.array.clone(),
            table.array_live,
        )
    }

    /// A number key that can never live in the array part.
    fn h(x: usize) -> Val {
        Val::num(x as f64 + 0.5)
    }

    fn fill(t: &mut Table, range: std::ops::RangeInclusive<usize>) {
        for i in range {
            t.insert(n(i), Val::boolean(true)).unwrap();
        }
    }

    fn fill_hash(t: &mut Table, range: std::ops::RangeInclusive<usize>) {
        for i in range {
            t.insert(h(i), Val::boolean(true)).unwrap();
        }
    }

    #[test]
    fn nil_and_nan_reads_are_rejected_on_the_hash_path() {
        let mut table = Table::default();
        fill_hash(&mut table, 1..=6);

        for key in [Val::NIL, Val::num(f64::NAN)] {
            assert!(!is_valid_table_key(&key));
            assert!(key.table_key().is_err());
            assert_eq!(table.get(&key), Val::NIL);
            assert_eq!(table.get_with_index(&key), None);
        }

        assert!(matches!(
            table.next_with_index(&Val::num(f64::NAN), None),
            TableNextWithIndex::InvalidKey
        ));
        let (index, _) = table.get_with_index(&h(1)).expect("hash key exists");
        assert!(matches!(
            table.next_with_index(&Val::num(f64::NAN), Some(index)),
            TableNextWithIndex::InvalidKey
        ));
    }

    /// The array-part semantics before the window existed: one physical
    /// slot per logical array key, never shrinking, beside an
    /// insertion-ordered hash part. The real table must be indistinguishable
    /// from it through every observable: `pairs` order, `#`, reads and the
    /// sequence operations.
    #[derive(Default)]
    struct Model {
        array: Vec<Val>,
        hash: Vec<(Val, Val)>,
    }

    impl Model {
        fn hash_slot(&self, key: Val) -> Option<usize> {
            self.hash.iter().position(|(k, _)| *k == key)
        }

        fn array_key(&self, key: Val) -> Option<usize> {
            match key.kind() {
                ValKind::Num(x) => array_index(x, self.array.len()),
                _ => None,
            }
        }

        fn take_hash(&mut self, key: Val) -> Val {
            match self.hash_slot(key) {
                Some(i) => std::mem::take(&mut self.hash[i].1),
                None => Val::NIL,
            }
        }

        fn push(&mut self, value: Val) {
            self.array.push(value);
            loop {
                let next = n(self.array.len() + 1);
                let value = self.take_hash(next);
                if value.is_nil() {
                    break;
                }
                self.array.push(value);
            }
        }

        fn insert(&mut self, key: Val, value: Val) {
            if let Some(slot) = self.array_key(key) {
                self.array[slot] = value;
            } else if value.is_nil() {
                self.take_hash(key);
            } else if key == n(self.array.len() + 1) {
                self.push(value);
            } else {
                match self.hash_slot(key) {
                    Some(i) if !self.hash[i].1.is_nil() => self.hash[i].1 = value,
                    Some(i) => {
                        self.hash.remove(i);
                        self.hash.push((key, value));
                    }
                    None => self.hash.push((key, value)),
                }
            }
        }

        fn get(&self, key: Val) -> Val {
            match self.array_key(key) {
                Some(slot) => self.array[slot],
                None => self.hash_slot(key).map_or(Val::NIL, |i| self.hash[i].1),
            }
        }

        fn border(&self) -> usize {
            match self.array.last() {
                None => 0,
                Some(last) if !last.is_nil() => self.array.len(),
                Some(_) => {
                    let (mut lo, mut hi) = (0, self.array.len());
                    while hi - lo > 1 {
                        let mid = lo + (hi - lo) / 2;
                        if self.array[mid - 1].is_nil() {
                            hi = mid;
                        } else {
                            lo = mid;
                        }
                    }
                    lo
                }
            }
        }

        fn array_insert(&mut self, pos: usize, value: Val) {
            let len = self.border();
            if len < self.array.len() {
                self.array[pos - 1..=len].rotate_right(1);
                self.array[pos - 1] = value;
            } else if pos == len + 1 {
                self.insert(n(pos), value);
            } else {
                self.array.insert(pos - 1, value);
                let last = self.array.pop().expect("just inserted");
                self.push(last);
            }
        }

        fn array_remove(&mut self, pos: usize) -> Val {
            let len = self.border();
            if (1..=len).contains(&pos) {
                let removed = self.array[pos - 1];
                self.array.copy_within(pos..len, pos - 1);
                self.array[len - 1] = Val::NIL;
                return removed;
            }
            let removed = self.get(n(pos));
            self.insert(n(pos), Val::NIL);
            removed
        }

        fn pairs(&self) -> Vec<(Val, Val)> {
            self.array
                .iter()
                .enumerate()
                .map(|(slot, value)| (n(slot + 1), *value))
                .chain(self.hash.iter().copied())
                .filter(|(_, value)| !value.is_nil())
                .collect()
        }
    }

    fn pairs(t: &Table) -> Vec<(Val, Val)> {
        let mut control = Val::NIL;
        let mut out = Vec::new();
        while let TableNext::Pair(key, value) = t.next(&control) {
            out.push((key, value));
            control = key;
        }
        out
    }

    /// A set `dense` bit must mean the logical array `logical` (key `i + 1`
    /// at index `i`) holds live values at exactly `1..=array_live`.
    fn assert_dense_proof(t: &Table, logical: &[Val]) {
        if t.tally.dense() {
            let live = t.array_live;
            assert!(logical[..live].iter().all(|v| !v.is_nil()));
            assert!(logical[live..].iter().all(|v| v.is_nil()));
        }
    }

    /// The logical array `1..=vlen` of `t`, nil outside the window.
    fn logical_array(t: &Table) -> Vec<Val> {
        (1..=t.vlen).map(|key| t.array_value(key)).collect()
    }

    /// The tombstone count and the dense proof share a word: no count
    /// update, compaction's reset included, may set or clear the proof.
    #[test]
    fn tombstone_count_updates_leave_the_dense_proof_alone() {
        for dense in [true, false] {
            let mut tally = TombstonesAndDense::default();
            tally.set_dense(dense);
            tally.add_dead(3);
            tally.sub_dead(1);
            assert_eq!((tally.dead(), tally.dense()), (2, dense));
            tally.sub_dead(2);
            tally.set_dead(0);
            assert_eq!((tally.dead(), tally.dense()), (0, dense));
            tally.set_dead(7);
            tally.set_dense(!dense);
            assert_eq!((tally.dead(), tally.dense()), (7, !dense));
        }
    }

    /// The `no_newindex` proof survives count additions, compaction's reset
    /// and dense updates, and is forgotten by any tombstone revival.
    #[test]
    fn the_newindex_proof_is_forgotten_only_by_a_revival() {
        let mut tally = TombstonesAndDense::default();
        assert!(!tally.no_newindex(), "a fresh table proves nothing");
        tally.learn_no_newindex();
        tally.add_dead(4);
        tally.set_dense(false);
        tally.set_dead(2);
        tally.sub_dead(0);
        assert!(tally.no_newindex());
        assert_eq!((tally.dead(), tally.dense()), (2, false));
        tally.sub_dead(1);
        assert!(!tally.no_newindex());
        assert_eq!((tally.dead(), tally.dense()), (1, false));
        tally.learn_no_newindex();
        tally.forget_no_newindex();
        assert!(!tally.no_newindex());
    }

    /// A stack driven by `t[#t + 1] = v` and `t[#t] = nil` keeps a nil tail
    /// after its pops, and the `dense` proof answers `#` without the search
    /// through every push and pop. A hole drops the proof; filling it does
    /// not restore it, but emptying the table does.
    #[test]
    fn stack_pushes_and_pops_keep_the_dense_proof() {
        let mut t = Table::default();
        for i in 1..=1000 {
            let len = t.array_len();
            t.insert(n(len + 1), Val::num(i as f64)).unwrap();
        }
        for _ in 0..600 {
            let len = t.array_len();
            t.insert(n(len), Val::NIL).unwrap();
        }
        assert!(t.tally.dense());
        assert_eq!((t.array_len(), t.vlen), (400, 1000));
        for round in 0..300 {
            let len = t.array_len();
            if round % 3 == 2 {
                t.insert(n(len), Val::NIL).unwrap();
            } else {
                t.insert(n(len + 1), Val::boolean(true)).unwrap();
            }
            assert!(t.tally.dense(), "round {round}");
            assert_dense_proof(&t, &logical_array(&t));
        }
        let len = t.array_len();
        assert_eq!(len, 500);

        // A raw table.remove from the top and table.insert at the top keep
        // it; one in the middle shifts a dense prefix and keeps it too.
        t.array_remove(len).unwrap();
        t.array_insert(len, Val::boolean(true)).unwrap();
        t.array_remove(10).unwrap();
        t.array_insert(10, Val::boolean(true)).unwrap();
        assert!(t.tally.dense());
        assert_eq!(t.array_len(), 500);

        // A nil inserted in the middle punches a hole: the search answers.
        t.array_insert(3, Val::NIL).unwrap();
        assert!(!t.tally.dense());
        assert_eq!(t.array_len(), 501);
        assert_dense_proof(&t, &logical_array(&t));

        // Clearing every key re-establishes the proof.
        for key in 1..=t.vlen {
            t.insert(n(key), Val::NIL).unwrap();
        }
        assert!(t.tally.dense());
        assert_eq!(t.array_len(), 0);
        t.insert(n(1), Val::boolean(true)).unwrap();
        assert!(t.tally.dense());
        assert_eq!(t.array_len(), 1);

        // A live write past an all-nil window must not borrow the proof.
        let mut u = Table::default();
        u.set_list(1, &[Val::NIL, Val::NIL, Val::NIL]).unwrap();
        u.insert(n(2), Val::boolean(true)).unwrap();
        assert!(!u.tally.dense());
        assert_eq!(u.array_len(), 0);
    }

    /// Drives the table and the model through queue, deque, stack, sparse
    /// and sequence-library operations from a fixed-seed generator, and
    /// requires every observable to agree after each step.
    #[test]
    fn moving_the_window_is_unobservable() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move |bound: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as usize) % bound
        };
        for round in 0..40 {
            let mut t = Table::default();
            let mut m = Model::default();
            let mut head = 1;
            let mut tail = 0;
            for step in 0..600 {
                let value = Val::num((round * 1000 + step) as f64);
                match next(10) {
                    // Queue push and pop.
                    0 | 1 => {
                        tail += 1;
                        t.insert(n(tail), value).unwrap();
                        m.insert(n(tail), value);
                    }
                    2 | 3 => {
                        if head <= tail {
                            t.insert(n(head), Val::NIL).unwrap();
                            m.insert(n(head), Val::NIL);
                            head += 1;
                        }
                    }
                    // Deque push at the front, or a queue reset.
                    4 => {
                        if head > 1 && next(2) == 0 {
                            head -= 1;
                            t.insert(n(head), value).unwrap();
                            m.insert(n(head), value);
                        } else if head > tail {
                            head = 1;
                            tail = 0;
                        }
                    }
                    // A write or clear anywhere near the logical array.
                    5 | 6 => {
                        let key = n(1 + next(m.array.len() + 3));
                        let value = if next(3) == 0 { Val::NIL } else { value };
                        t.insert(key, value).unwrap();
                        m.insert(key, value);
                    }
                    // A hash key, sometimes cleared.
                    7 => {
                        let key = h(next(6));
                        let value = if next(2) == 0 { Val::NIL } else { value };
                        t.insert(key, value).unwrap();
                        m.insert(key, value);
                    }
                    // table.insert / table.remove at a legal position.
                    8 => {
                        let len = m.border();
                        let pos = 1 + next(len + 1);
                        let value = if next(4) == 0 { Val::NIL } else { value };
                        t.array_insert(pos, value).unwrap();
                        m.array_insert(pos, value);
                    }
                    _ => {
                        let len = m.border();
                        let pos = if len == 0 { next(2) } else { 1 + next(len + 1) };
                        assert_eq!(t.array_remove(pos).unwrap(), m.array_remove(pos));
                    }
                }
                assert_eq!(t.array_len(), m.border(), "round {round} step {step}");
                assert_dense_proof(&t, &m.array);
                assert_eq!(
                    t.array_live,
                    t.array.iter().filter(|value| !value.is_nil()).count()
                );
                assert_eq!(t.vlen, m.array.len(), "round {round} step {step}");
                assert_eq!(pairs(&t), m.pairs(), "round {round} step {step}");
                assert_eq!(t.get_array().unwrap(), m.array[..m.border()].to_vec());
                for key in 0..m.array.len() + 3 {
                    assert_eq!(t.get(&n(key)), m.get(n(key)));
                }
            }
        }
    }

    /// A FIFO that runs far keeps a window proportional to its live length,
    /// including after a stray out-of-order clear, and a drained queue
    /// that restarts at key 1 does not regrow its history.
    #[test]
    fn queue_window_stays_bounded() {
        let mut t = Table::default();
        fill(&mut t, 1..=3);
        t.insert(n(2), Val::NIL).unwrap();
        t.insert(n(1), Val::NIL).unwrap();
        let (mut head, mut tail) = (3, 3);
        while tail < 100_000 {
            tail += 1;
            t.insert(n(tail), Val::boolean(true)).unwrap();
            t.insert(n(head), Val::NIL).unwrap();
            head += 1;
        }
        assert!(
            t.array.len() <= 4,
            "window {} for one live key",
            t.array.len()
        );
        assert!(t.array.capacity() <= 4 * EMPTIED_WINDOW_CAPACITY);
        assert_eq!(t.array_len(), 100_000);
        // Drain, then restart from key 1 the way a reset queue does.
        t.insert(n(head), Val::NIL).unwrap();
        for i in 1..=5 {
            t.insert(n(i), Val::boolean(true)).unwrap();
        }
        assert!(t.array.len() <= 5);
        assert_eq!(t.vlen, 100_000);
        assert_eq!(keys(&t), (1..=5).map(n).collect::<Vec<_>>());
    }

    #[test]
    fn positional_insert_keeps_a_moving_sentinel_bounded() {
        let mut t = Table::default();
        fill(&mut t, 1..=2);
        for head in 1..=1024 {
            let border = t.array_len();
            assert_eq!(border, head + 1);
            t.array_insert(border, n(head)).unwrap();
            t.insert(n(head), Val::NIL).unwrap();
            assert_eq!(t.array_live, 2);
            assert_eq!(t.get(&n(border)), n(head));
            assert_eq!(t.get(&n(border + 1)), Val::boolean(true));
            assert!(t.array.len() <= 5);
            assert!(t.array.capacity() <= 4 * EMPTIED_WINDOW_CAPACITY);
        }
    }

    fn sentinel_with_hash_run() -> Table {
        let mut t = Table::default();
        fill(&mut t, 1..=128);
        for key in 1..=126 {
            t.insert(n(key), Val::NIL).unwrap();
        }
        fill(&mut t, 130..=131);
        t
    }

    #[test]
    fn positional_insert_extends_back_into_the_trimmed_prefix() {
        let mut t = sentinel_with_hash_run();
        t.array_insert(125, Val::boolean(false)).unwrap();
        // Key 125 was inside the original window. Trimming moves the base
        // to 126, then four live keys after migration give two padding slots.
        assert_eq!(t.base, 122);
        assert_eq!(keys(&t), [125, 128, 129, 130, 131].map(n));
        assert_eq!(t.get(&n(125)), Val::boolean(false));
    }

    #[test]
    fn positional_insert_trims_before_migration_at_both_budget_cuts() {
        use crate::error::ErrorKind;
        use crate::{ArgCount, Program, RetCount, State};

        let program = Program::compile("table.insert(t, 128, false)", None).unwrap();
        for paid in [1, 2] {
            let mut state = State::new();
            state.new_table().unwrap();
            let ptr = state.stack[0].as_table_ptr().unwrap();
            state
                .heap
                .edit_table(ptr)
                .replace_for_test(sentinel_with_hash_run());
            state.set_global("t").unwrap();
            state.load(&program).unwrap();
            state.set_cost_budget(paid).unwrap();
            let result = state.call(ArgCount::Fixed(0), RetCount::Fixed(0));
            if paid == 1 {
                assert!(matches!(
                    result.unwrap_err().kind(),
                    ErrorKind::BudgetExceeded { .. }
                ));
            } else {
                result.unwrap();
            }
            let table = state.heap.table(ptr);
            assert_eq!((table.base, table.array_live, table.vlen), (126, 5, 131));
            assert!(table.array.capacity() <= 4 * EMPTIED_WINDOW_CAPACITY);
            assert_eq!(table.hash_live_len(), 0);
            assert_eq!(table.get(&n(128)), Val::boolean(paid == 1));
            for key in [127, 129, 130, 131] {
                assert_eq!(table.get(&n(key)), Val::boolean(true));
            }
        }
    }

    fn keys(t: &Table) -> Vec<Val> {
        let mut control = Val::NIL;
        let mut keys = Vec::new();
        while let TableNext::Pair(key, _) = t.next(&control) {
            keys.push(key);
            control = key;
        }
        keys
    }

    fn is_border(t: &Table, len: usize) -> bool {
        let after = t.get(&n(len + 1)).is_nil();
        let here = len == 0 || !t.get(&n(len)).is_nil();
        here && after
    }

    #[test]
    fn empty_table_has_border_zero() {
        let t = Table::default();
        assert_eq!(t.array_len(), 0);
    }

    #[test]
    fn small_dense_array_returns_exact_length() {
        let mut t = Table::default();
        fill(&mut t, 1..=INLINE_CAPACITY);
        assert_eq!(t.array_len(), INLINE_CAPACITY);
    }

    #[test]
    fn large_dense_array_returns_exact_length() {
        let mut t = Table::default();
        fill(&mut t, 1..=500);
        assert_eq!(t.array_len(), 500);
    }

    #[test]
    fn length_tracks_inserts_beyond_the_border() {
        let mut t = Table::default();
        fill(&mut t, 1..=10);
        assert_eq!(t.array_len(), 10);
        t.insert(n(20), Val::boolean(true)).unwrap();
        let len = t.array_len();
        assert!(is_border(&t, len), "len={len} is not a border");
    }

    #[test]
    fn dense_with_single_hole_returns_a_border() {
        // 1..=1000 with hole at 500. Borders are 499 and 1000.
        // Reference Lua 5.2/5.4 both return 1000 here.
        let mut t = Table::default();
        fill(&mut t, 1..=1000);
        t.insert(n(500), Val::NIL).unwrap();
        assert_eq!(t.array_len(), 1000);
    }

    #[test]
    fn trailing_holes_binary_search_to_a_border() {
        let mut t = Table::default();
        fill(&mut t, 1..=100);
        for key in 40..=100 {
            t.insert(n(key), Val::NIL).unwrap();
        }
        assert_eq!(t.array_len(), 39);
        t.insert(n(1), Val::NIL).unwrap();
        let len = t.array_len();
        assert!(is_border(&t, len), "len={len} is not a border");
    }

    #[test]
    fn two_dense_runs_returns_a_border() {
        // 1..=3 dense, gap at 4, 5..=7 dense. Borders: 3 and 7.
        let mut t = Table::default();
        fill(&mut t, 1..=3);
        fill(&mut t, 5..=7);
        let len = t.array_len();
        assert!(is_border(&t, len), "len={len} is not a border");
    }

    #[test]
    fn nil_at_one_returns_zero() {
        let mut t = Table::default();
        t.insert(n(2), Val::boolean(true)).unwrap();
        t.insert(n(3), Val::boolean(true)).unwrap();
        assert_eq!(t.array_len(), 0);
    }

    #[test]
    fn appending_the_gap_migrates_later_hash_keys() {
        let mut t = Table::default();
        t.insert(Val::boolean(true), Val::boolean(true)).unwrap();
        t.insert(n(3), Val::num(3.0)).unwrap();
        t.insert(n(2), Val::num(2.0)).unwrap();
        t.insert(n(5), Val::num(5.0)).unwrap();
        assert_eq!(t.array_len(), 0);
        t.insert(n(1), Val::num(1.0)).unwrap();
        assert_eq!(t.array_len(), 3);
        assert_eq!(t.array, vec![Val::num(1.0), Val::num(2.0), Val::num(3.0)]);
        assert_eq!(keys(&t), vec![n(1), n(2), n(3), Val::boolean(true), n(5)]);
        // The migrated keys left tombstones; once they outnumbered the live
        // hash entries the part was compacted, which moves hash indices.
        assert_eq!(t.tally.dead(), 0);
        assert_eq!(t.version(), 1);
        assert_eq!(t.hash_migratable, 1);
    }

    #[test]
    fn only_live_integral_hash_keys_hold_appends_off_the_fast_path() {
        let mut t = Table::default();
        for key in [
            Val::boolean(true),
            Val::num(0.0),
            Val::num(-3.0),
            Val::num(2.5),
        ] {
            t.insert(key, Val::boolean(true)).unwrap();
        }
        // Keys that can never join the array do not count.
        assert_eq!(t.hash_migratable, 0);
        t.insert(n(4), Val::boolean(true)).unwrap();
        assert_eq!(t.hash_migratable, 1);
        t.insert(n(4), Val::NIL).unwrap();
        assert_eq!(t.hash_migratable, 0);
        t.insert(n(4), Val::boolean(true)).unwrap();
        // Too large to ever join the array.
        t.insert(Val::num(1e300), Val::boolean(true)).unwrap();
        for key in 0..INLINE_CAPACITY {
            t.insert(Val::num(key as f64 + 0.5), Val::boolean(true))
                .unwrap();
        }
        // Promotion to map storage moves the count with the entries.
        assert!(matches!(t.storage, TableStorage::Map(..)));
        assert_eq!(t.hash_migratable, 1);
        fill(&mut t, 1..=3);
        // Appending 3 migrated key 4 through `hash_remove`.
        assert_eq!((t.vlen, t.hash_migratable), (4, 0));
        t.set_list(5, &[Val::num(5.0), Val::num(6.0)]).unwrap();
        assert_eq!(t.array_len(), 6);
    }

    #[test]
    fn array_keys_outside_the_window_read_nil_without_the_hash() {
        let mut t = Table::default();
        fill(&mut t, 1..=40);
        for key in 1..=30 {
            t.insert(n(key), Val::NIL).unwrap();
        }
        t.insert(n(41), Val::num(41.0)).unwrap();
        assert!(t.base > 0);
        assert!(t.get(&n(1)).is_nil());
        assert!(t.get_with_index(&n(1)).is_none());
        assert!(t.get(&n(41)).as_num().is_some());
        assert_eq!(
            t.get_with_index(&n(31)).map(|(index, _)| index),
            Some(ARRAY_SLOT_TAG | 30)
        );
    }

    #[test]
    fn single_element_returns_one() {
        let mut t = Table::default();
        t.insert(n(1), Val::boolean(true)).unwrap();
        assert_eq!(t.array_len(), 1);
    }

    #[test]
    fn power_of_two_boundary() {
        let mut t = Table::default();
        fill(&mut t, 1..=8);
        assert_eq!(t.array_len(), 8);
    }

    #[test]
    fn set_list_keeps_nil_positional_slots_in_the_array() {
        let mut t = Table::default();
        t.set_list(1, &[Val::num(1.0), Val::NIL, Val::num(3.0)])
            .unwrap();
        assert_eq!(t.array.len(), 3);
        assert_eq!(t.array_len(), 3);
        t.set_list(1, &[Val::num(1.0), Val::NIL]).unwrap();
        t.insert(n(3), Val::NIL).unwrap();
        assert_eq!(t.array_len(), 1);
    }

    /// `set_list` extends a plain run of appends in one step; the table it
    /// leaves must match key-by-key appends exactly, window included.
    #[test]
    fn set_list_bulk_appends_match_key_by_key_appends() {
        fn key_by_key(t: &mut Table, first: usize, values: &[Val]) {
            for (key, value) in (first..).zip(values.iter().copied()) {
                if key == t.vlen + 1 {
                    t.append(value).unwrap();
                } else {
                    t.insert(n(key), value).unwrap();
                }
            }
        }
        let live = Val::boolean(true);
        let batches: [&[Val]; 6] = [
            &[live, Val::NIL, live, live],
            &[Val::NIL, live, live, Val::NIL],
            &[live; 9],
            &[Val::NIL, Val::NIL, live],
            &[Val::NIL; 9],
            &[live; 64],
        ];
        let setups: [fn(&mut Table); 8] = [
            |_| {},
            |t| t.insert(Val::boolean(false), Val::boolean(true)).unwrap(),
            |t| {
                *t = Table::with_capacity(INLINE_CAPACITY + 1);
                t.insert(Val::boolean(false), Val::boolean(true)).unwrap();
            },
            |t| {
                // A map whose live keys are nonnumeric but which also holds
                // a Vacant slot (re-added key) and a dead numeric tombstone.
                *t = Table::with_capacity(INLINE_CAPACITY + 1);
                t.insert(Val::boolean(false), Val::boolean(true)).unwrap();
                t.insert(Val::boolean(true), Val::boolean(true)).unwrap();
                t.insert(h(1), Val::boolean(true)).unwrap();
                t.insert(Val::boolean(true), Val::NIL).unwrap();
                t.insert(Val::boolean(true), Val::boolean(true)).unwrap();
                t.insert(h(1), Val::NIL).unwrap();
                assert_eq!((map_slots(t), t.hash_live_len()), (4, 2));
            },
            |t| fill(t, 1..=3),
            |t| t.insert(n(3), Val::boolean(false)).unwrap(),
            |t| fill_hash(t, 1..=2),
            |t| {
                fill(t, 1..=20);
                for i in 1..=15 {
                    t.insert(n(i), Val::NIL).unwrap();
                }
            },
        ];
        for setup in setups {
            for batch in batches {
                let mut bulk = Table::default();
                let mut reference = Table::default();
                setup(&mut bulk);
                setup(&mut reference);
                let first = bulk.vlen + 1;
                bulk.set_list(first, batch).unwrap();
                key_by_key(&mut reference, first, batch);
                assert_eq!(bulk.array, reference.array);
                assert_eq!(bulk.array_live, reference.array_live);
                assert_eq!(
                    (bulk.base, bulk.vlen, bulk.lead),
                    (reference.base, reference.vlen, reference.lead)
                );
                assert_eq!(bulk.hash_live_len(), reference.hash_live_len());
                assert_eq!(
                    bulk.get(&Val::boolean(false)),
                    reference.get(&Val::boolean(false))
                );
                assert_eq!(
                    bulk.get(&Val::boolean(true)),
                    reference.get(&Val::boolean(true))
                );
                assert_eq!(keys(&bulk), keys(&reference));
                for key in 1..=40 {
                    assert_eq!(bulk.get(&n(key)), reference.get(&n(key)));
                    assert_eq!(bulk.get(&h(key)), reference.get(&h(key)));
                }
            }
        }
    }

    #[test]
    fn array_remove_shifts_in_place_without_reordering() {
        let mut t = Table::default();
        t.insert(Val::boolean(false), Val::boolean(true)).unwrap();
        fill(&mut t, 1..=1000);
        for i in 1..=1000 {
            t.insert(n(i), Val::num(i as f64)).unwrap();
        }
        let version = t.version();
        assert_eq!(t.array_remove(1).unwrap(), Val::num(1.0));
        assert_eq!(t.array_len(), 999);
        assert_eq!(t.get(&n(1)), Val::num(2.0));
        assert_eq!(t.get(&n(999)), Val::num(1000.0));
        assert_eq!(t.get(&n(1000)), Val::NIL);
        assert_eq!(t.version(), version);
        let order = keys(&t);
        assert_eq!(order.first(), Some(&n(1)));
        assert_eq!(order.last(), Some(&Val::boolean(false)));
        // Queue idiom: push at the border, pop the front.
        t.array_insert(1000, Val::num(-1.0)).unwrap();
        assert_eq!(t.array.len(), 1000);
        assert_eq!(t.array_len(), 1000);
        assert_eq!(t.array_remove(1000).unwrap(), Val::num(-1.0));
    }

    #[test]
    fn array_remove_outside_the_sequence_reads_and_clears_the_key() {
        let mut t = Table::default();
        t.insert(n(0), Val::boolean(true)).unwrap();
        assert_eq!(t.array_remove(0).unwrap(), Val::boolean(true));
        assert_eq!(t.get(&n(0)), Val::NIL);
        assert_eq!(t.array_remove(0).unwrap(), Val::NIL);
    }

    #[test]
    fn array_insert_reserves_downward_padding_after_migration() {
        let mut t = Table::default();
        fill(&mut t, 1..=100);
        for key in 1..=60 {
            t.insert(n(key), Val::NIL).unwrap();
        }
        t.insert(n(101), Val::boolean(true)).unwrap();
        fill(&mut t, 103..=104);
        assert_eq!((t.base, t.array.len(), t.array_live), (60, 41, 41));
        let extra = t.append_growth().unwrap();
        assert_eq!(extra, 3);

        // Before migration the pad is ceil(41 / 2) = 21, but afterward it
        // is ceil(43 / 2) = 22. The final window needs 44 + (60 - 27) = 77
        // slots. Give it only the old reservation's 76 so allocator rounding
        // cannot hide the missing slot in the reservation calculation.
        let mut array = Vec::with_capacity(76);
        array.extend_from_slice(&t.array);
        t.array = array;
        let before = array_shape(&t);
        let mut resident = ResidentBytes::new(t.resident_bytes());
        t.reserve_outside_window(&mut resident, 50, extra, extra - 1)
            .unwrap();
        assert_eq!(array_shape(&t), before);
        assert!(t.array.capacity() >= 77);
        let capacity = t.array.capacity();

        t.array_insert(50, Val::boolean(false)).unwrap();
        assert_eq!(t.array.capacity(), capacity);
        assert_eq!((t.base, t.array.len(), t.array_live), (27, 77, 44));
        assert_eq!(t.vlen, 104);
        assert_eq!(t.get(&n(50)), Val::boolean(false));
        assert_eq!(t.get(&n(61)), Val::NIL);
        assert_eq!(t.get(&n(62)), Val::boolean(true));
        assert_eq!(t.get(&n(102)), Val::boolean(true));
        assert_eq!(t.get(&n(103)), Val::boolean(true));
        assert_eq!(t.get(&n(104)), Val::boolean(true));
        assert_eq!(t.hash_live_len(), 0);
    }

    #[test]
    fn array_insert_shifts_up_and_migrates() {
        let mut t = Table::default();
        fill(&mut t, 1..=3);
        t.insert(n(5), Val::num(5.0)).unwrap();
        t.array_insert(1, Val::num(0.0)).unwrap();
        assert_eq!(t.array_len(), 5);
        assert_eq!(t.get(&n(1)), Val::num(0.0));
        assert_eq!(t.get(&n(5)), Val::num(5.0));
        assert_eq!(keys(&t), (1..=5).map(n).collect::<Vec<_>>());
        // Appending nil is a no-op.
        t.array_insert(6, Val::NIL).unwrap();
        assert_eq!(t.array.len(), 5);
    }

    #[test]
    fn positional_batch_reserves_after_releasing_dead_storage() {
        let mut table = Table::default();
        fill(&mut table, 1..=4096);
        for key in (1..=4096).rev() {
            table.insert(n(key), Val::NIL).unwrap();
        }
        assert_eq!(table.array_live, 0);
        let mut resident = ResidentBytes::new(table.resident_bytes());
        table.prepare_list_append(&mut resident, 32).unwrap();
        assert_eq!(table.base, 4096);
        assert!(table.array.is_empty());
        assert!(table.array.capacity() < 4096);
        table
            .set_list(4097, &[Val::NIL, Val::boolean(true)])
            .unwrap();
        assert_eq!(table.vlen, 4098);
        assert_eq!(table.get(&n(4097)), Val::NIL);
        assert_eq!(keys(&table), vec![n(4098)]);
    }

    #[test]
    fn top_down_clear_releases_the_window_on_append_or_outside_write() {
        for key in [1, 2002] {
            let mut table = Table::default();
            fill(&mut table, 1..=2000);
            for key in 1..=1000 {
                table.insert(n(key), Val::NIL).unwrap();
            }
            table.insert(n(2001), Val::boolean(true)).unwrap();
            for key in (1001..=2001).rev() {
                table.insert(n(key), Val::NIL).unwrap();
            }
            assert!(table.lead < table.array.len());
            assert_eq!(table.array_live, 0);
            table.insert(n(key), Val::boolean(true)).unwrap();
            assert_eq!(table.base, key - 1);
            assert_eq!(table.array.len(), 1);
            assert_eq!(table.array_live, 1);
            assert_eq!(keys(&table), vec![n(key)]);
            match table.next_with_index(&n(1500), None) {
                TableNextWithIndex::End => assert_eq!(key, 1),
                TableNextWithIndex::Pair { key: next, .. } => {
                    assert_eq!(key, 2002);
                    assert_eq!(next, n(key));
                }
                TableNextWithIndex::InvalidKey => panic!("logical array control stays valid"),
            }
            #[cfg(feature = "snapshot")]
            assert_eq!(
                table.snapshot_entries(),
                (2001.max(key), 1, vec![(n(key), Val::boolean(true))])
            );
        }
    }

    #[test]
    fn shift_prefix_matches_scalar_writes_at_every_cut() {
        fn fixture(first: usize, cleared: usize, tail: usize) -> Table {
            let mut table = window_table(first, Some(first));
            for key in first + 1..=8 {
                table.append(n(key)).unwrap();
            }
            for key in 1..=cleared {
                table.insert(n(key), Val::NIL).unwrap();
            }
            if first > 1 || cleared > 0 {
                table.insert(n(7), Val::NIL).unwrap();
            }
            // Either migrate key 10 on append or leave a structural nil
            // tail so the first copy stays inside the logical array.
            if tail == 0 {
                table.insert(n(10), n(10)).unwrap();
            } else {
                table.vlen += tail;
            }
            assert_eq!(table.array_len(), 8);
            table
        }

        // A compact window, a prefix trimmed by the first append, and
        // a border inside a longer logical array.
        for (first, cleared, tail) in [(4, 0, 0), (1, 5, 0), (1, 0, 8)] {
            for (from, to, copies) in [(8, 9, 8), (2, 1, 7), (6, 5, 3)] {
                let mut scalar = fixture(first, cleared, tail);
                for count in 1..=copies {
                    let step = count - 1;
                    let (src, dst) = if from < to {
                        (from - step, to - step)
                    } else {
                        (from + step, to + step)
                    };
                    scalar.insert(n(dst), scalar.get(&n(src))).unwrap();

                    let mut actual = fixture(first, cleared, tail);
                    let mut resident = ResidentBytes::new(actual.resident_bytes());
                    actual
                        .edit(&mut resident, &mut RouteState::default())
                        .shift_prefix(from, to, count)
                        .unwrap();
                    assert_eq!(array_shape(&actual), array_shape(&scalar));
                    assert_eq!(actual.lead, scalar.lead);
                    assert_eq!(actual.tally.dense(), scalar.tally.dense());
                    assert_eq!(actual.hash_migratable, scalar.hash_migratable);
                    assert_eq!(actual.get(&n(10)), scalar.get(&n(10)));
                }
            }
        }
    }

    #[test]
    fn refused_raw_shifts_charge_the_gap_and_copy_only_the_window() {
        use crate::error::ErrorKind;
        use crate::{ArgCount, Program, RetCount, State};

        const INSERT: &str = "table.insert(t, 1, false)";
        const REMOVE: &str = "table.remove(t, 1)";
        let huge = MAX_ARRAY_LEN / 2;
        for (source, len, paid, live_keys) in [
            (INSERT, 5, 0, &[5][..]),
            (INSERT, 5, 1, &[5, 6][..]),
            (INSERT, 5, 2, &[6][..]),
            (REMOVE, 5, 3, &[5][..]),
            (REMOVE, 5, 4, &[4, 5][..]),
            (INSERT, huge, huge / 2, &[huge + 1][..]),
            (REMOVE, huge, huge / 2, &[huge][..]),
            (INSERT, MAX_ARRAY_LEN, 1, &[MAX_ARRAY_LEN][..]),
        ] {
            let mut state = State::new();
            state.new_table().unwrap();
            let ptr = state.stack[0].as_table_ptr().unwrap();
            state
                .heap
                .edit_table(ptr)
                .replace_for_test(window_table(len, Some(len)));
            state.set_global("t").unwrap();
            state
                .load(&Program::compile(source, None).unwrap())
                .unwrap();
            state.set_cost_budget(i64::try_from(paid).unwrap()).unwrap();
            let error = state
                .call(ArgCount::Fixed(0), RetCount::Fixed(0))
                .unwrap_err();
            if len == MAX_ARRAY_LEN {
                assert!(matches!(error.kind(), ErrorKind::TableGrowthFailed));
            } else {
                assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
            }
            assert_eq!(state.cost_used(), paid as u64);
            let table = state.heap.table(ptr);
            assert!(table.array.len() <= 3);
            assert_eq!(table.array_live, live_keys.len());
            for &key in live_keys {
                assert_eq!(table.get(&n(key)), Val::boolean(true));
            }
        }
    }

    #[test]
    fn sequence_copy_refuses_an_unallocatable_gap() {
        let table = window_table(MAX_ARRAY_LEN, Some(MAX_ARRAY_LEN));
        let before = array_shape(&table);
        assert!(matches!(table.get_array(), Err(TableError::GrowthFailed)));
        assert_eq!(array_shape(&table), before);
    }

    /// The same limit reached through the snapshot loader: a loaded table
    /// refuses growth exactly as one built in place does.
    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_load_reaches_the_growth_limit() {
        let mut table = Table::default();
        table
            .rebuild_from_snapshot(
                MAX_ARRAY_LEN,
                1,
                vec![(n(MAX_ARRAY_LEN), Val::boolean(true))],
            )
            .unwrap();
        let before = table.snapshot_entries();
        assert!(matches!(table.get_array(), Err(TableError::GrowthFailed)));
        assert!(matches!(
            table.array_insert(1, Val::boolean(false)),
            Err(TableError::GrowthFailed)
        ));
        assert_eq!(table.snapshot_entries(), before);
    }

    #[test]
    fn set_array_writes_back_in_place() {
        let mut t = Table::default();
        t.insert(Val::boolean(true), Val::boolean(true)).unwrap();
        for i in 1..=5 {
            t.insert(n(i), Val::num((6 - i) as f64)).unwrap();
        }
        let mut values = t.get_array().unwrap();
        values.reverse();
        t.set_array(&values).unwrap();
        assert_eq!(t.get(&n(1)), Val::num(1.0));
        assert_eq!(t.get(&n(5)), Val::num(5.0));
        assert_eq!(t.tally.dead(), 0);
        assert_eq!(t.version(), 0);
        assert_eq!(keys(&t).last(), Some(&Val::boolean(true)));
    }

    #[test]
    fn next_distinguishes_end_from_invalid_key_array() {
        let mut t = Table::default();
        fill(&mut t, 1..=3);

        assert!(matches!(
            t.next(&Val::NIL),
            TableNext::Pair(key, value) if key == Val::num(1.0) && value == Val::boolean(true)
        ));
        assert!(matches!(
            t.next(&n(2)),
            TableNext::Pair(key, value) if key == Val::num(3.0) && value == Val::boolean(true)
        ));
        assert!(matches!(t.next(&n(3)), TableNext::End));
        assert!(matches!(t.next(&n(4)), TableNext::InvalidKey));
        assert!(matches!(t.next(&Val::num(f64::NAN)), TableNext::InvalidKey));
    }

    #[test]
    fn next_distinguishes_end_from_invalid_key_map() {
        let mut t = Table::default();
        fill_hash(&mut t, 1..=5);

        assert!(matches!(
            t.next(&Val::NIL),
            TableNext::Pair(key, _) if key == Val::num(1.5)
        ));
        assert!(matches!(t.next(&h(3)), TableNext::Pair(key, _) if key == Val::num(4.5)));
        assert!(matches!(t.next(&h(5)), TableNext::End));
        assert!(matches!(t.next(&h(6)), TableNext::InvalidKey));
        assert!(matches!(t.next(&Val::num(f64::NAN)), TableNext::InvalidKey));
    }

    #[test]
    fn indexed_next_is_the_next_oracle_for_every_storage_variant() {
        // Array part plus an inline hash part, and plus a map hash part.
        for count in [4, 5] {
            let mut table = Table::default();
            fill(&mut table, 1..=count);
            fill_hash(&mut table, 1..=count);
            table.remove(&n(1));
            table.remove(&n(3));
            table.remove(&h(1));
            table.remove(&h(3));

            let mut control = Val::NIL;
            let mut expected = Vec::new();
            let mut indexed = Vec::new();
            loop {
                match table.next(&control) {
                    TableNext::Pair(key, value) => {
                        expected.push((key, value));
                        control = key;
                    }
                    TableNext::End => break,
                    TableNext::InvalidKey => panic!("control from next must stay valid"),
                }
            }
            let live_keys: Vec<_> = (1..=count)
                .filter(|key| *key != 1 && *key != 3)
                .map(n)
                .chain((1..=count).filter(|key| *key != 1 && *key != 3).map(h))
                .collect();
            assert_eq!(
                expected.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
                live_keys
            );
            control = Val::NIL;
            loop {
                match table.next_with_index(&control, None) {
                    TableNextWithIndex::Pair { index, key, value } => {
                        indexed.push((index, key, value));
                        assert_eq!(table.get_index(index), Some((key, value)));
                        if table.array_key(&key).is_none() {
                            assert!(table.hash_slot_holds(index, &key));
                        }
                        match table.next_with_index(&key, Some(index)) {
                            TableNextWithIndex::Pair {
                                key: next, value, ..
                            } => match table.next(&key) {
                                TableNext::Pair(actual_key, actual_value) => {
                                    assert_eq!((actual_key, actual_value), (next, value));
                                }
                                _ => panic!("indexed successor must match next"),
                            },
                            TableNextWithIndex::End => {
                                assert!(matches!(table.next(&key), TableNext::End));
                            }
                            TableNextWithIndex::InvalidKey => {
                                panic!("returned index must validate")
                            }
                        }
                        control = key;
                    }
                    TableNextWithIndex::End => break,
                    TableNextWithIndex::InvalidKey => panic!("nil control must be valid"),
                }
            }
            assert_eq!(
                expected,
                indexed
                    .into_iter()
                    .map(|(_, key, value)| (key, value))
                    .collect::<Vec<_>>()
            );
            assert!(matches!(
                table.next_with_index(&n(1), None),
                TableNextWithIndex::Pair { .. }
            ));
            assert!(matches!(
                table.next_with_index(&h(count + 1), None),
                TableNextWithIndex::InvalidKey
            ));
            assert!(matches!(
                table.next_with_index(&Val::num(f64::NAN), None),
                TableNextWithIndex::InvalidKey
            ));
        }
    }

    #[test]
    fn array_key_with_a_dead_hash_slot_ignores_a_hint_at_that_slot() {
        // Integer key 2 owns hash slot 0, then joins the array while its dead
        // slot stays. Both routes leave the overlap: migration, and removal
        // followed by a direct append. Extra string keys keep the tombstone
        // from compacting; `extra` 4 takes Map storage.
        let s = |i: usize| Val::boolean(i % 2 == 0);
        for extra in [0, 4] {
            for migrate in [true, false] {
                let mut t = Table::default();
                t.insert(n(2), Val::num(2.0)).unwrap();
                t.insert(s(0), Val::num(10.0)).unwrap();
                t.insert(s(1), Val::num(11.0)).unwrap();
                fill_hash(&mut t, 1..=extra);
                let (slot, _) = t.get_with_index(&n(2)).unwrap();
                if !migrate {
                    t.insert(n(2), Val::NIL).unwrap();
                }
                t.insert(n(1), Val::num(1.0)).unwrap();
                if !migrate {
                    t.insert(n(2), Val::num(2.0)).unwrap();
                }
                t.insert(n(3), Val::num(3.0)).unwrap();
                assert_eq!(t.array_len(), 3);
                assert!(t.hash_slot_holds(slot, &n(2)), "the dead slot must survive");
                assert!(matches!(
                    t.next_with_index(&n(2), Some(slot)),
                    TableNextWithIndex::Pair {
                        key,
                        ..
                    } if key == Val::num(3.0)
                ));
                assert!(matches!(t.next(&n(2)), TableNext::Pair(key, _) if key == Val::num(3.0)));
            }
        }
    }

    #[test]
    fn indexed_next_accepts_tombstoned_control_and_reports_tail_end() {
        // count 3 stays Inline; count 5 exercises Map storage.
        for count in [3, 5] {
            let mut table = Table::default();
            fill_hash(&mut table, 1..=count);
            table.remove(&h(2));
            let control_index = match table.next_with_index(&h(1), None) {
                TableNextWithIndex::Pair { index, key, .. } if key == Val::num(3.5) => index,
                _ => panic!("expected the live successor"),
            };
            // A tombstoned control (key 2.5, dead at index 1) must validate
            // and step to the live successor - filter-in-place iteration
            // depends on it.
            assert!(table.hash_slot_holds(1, &h(2)));
            assert!(matches!(
                table.next_with_index(&h(2), Some(1)),
                TableNextWithIndex::Pair {
                    key,
                    ..
                } if key == Val::num(3.5)
            ));
            match table.next_with_index(&h(3), Some(control_index)) {
                TableNextWithIndex::Pair { key, .. } if count == 5 => {
                    assert_eq!(key, Val::num(4.5));
                }
                TableNextWithIndex::End if count == 3 => {}
                other => panic!("unexpected successor of key 3.5 (count {count}): {other:?}"),
            }
            let last_index = match table.next_with_index(&h(count - 1), None) {
                TableNextWithIndex::Pair { index, .. } => index,
                _ => panic!("expected the last live entry"),
            };
            assert!(matches!(
                table.next_with_index(&h(count), Some(last_index)),
                TableNextWithIndex::End
            ));
        }
    }

    #[test]
    fn clearing_array_keys_during_traversal_keeps_cursors_valid() {
        for hash_count in [3, 5] {
            let mut t = Table::default();
            fill(&mut t, 1..=6);
            fill_hash(&mut t, 1..=hash_count);
            let mut next = t.next_with_index(&Val::NIL, None);
            let mut visited = Vec::new();
            loop {
                let (index, key) = match next {
                    TableNextWithIndex::Pair { index, key, .. } => (index, key),
                    TableNextWithIndex::End => break,
                    TableNextWithIndex::InvalidKey => panic!("cleared control must stay valid"),
                };
                t.insert(key, Val::NIL).unwrap();
                visited.push(key);
                // Follow the indexed successor itself, including the boundary
                // into each hash storage variant: every hash hint must hold.
                if t.array_key(&key).is_none() {
                    assert!(t.hash_slot_holds(index, &key));
                }
                next = t.next_with_index(&key, Some(index));
            }
            assert_eq!(
                visited,
                (1..=6)
                    .map(n)
                    .chain((1..=hash_count).map(h))
                    .collect::<Vec<_>>()
            );
            assert_eq!(t.array_len(), 0);
            assert!(matches!(t.next(&Val::NIL), TableNext::End));
        }
    }

    #[test]
    fn rust_fn_key_reassignment_updates_in_place() {
        // Proving "no duplicate entry" needs a storage-level assertion. From
        // Lua, a stale duplicate is invisible: a `pairs` scan filtering on the
        // updated value simply skips it, so the script-level test passes either
        // way. Cover both storage arms - inline scans linearly with PartialEq,
        // and Map probes with Hash, so only the second exercises Hash at all.
        for preset in [0, 5] {
            let mut t = Table::default();
            fill_hash(&mut t, 1..=preset);
            let before = (1..=preset).count();

            let key = Val::rust_fn(crate::vm::RustFnId::catalog(0));
            t.insert(key, Val::num(1.0)).expect("first insert succeeds");
            assert_eq!(t.get(&key), Val::num(1.0));

            t.insert(key, Val::num(2.0))
                .expect("second insert succeeds");
            assert_eq!(t.get(&key), Val::num(2.0));

            assert_eq!(
                keys(&t).len(),
                before + 1,
                "reassigning a RustFn key appended a duplicate (preset {preset})"
            );
        }
    }

    #[test]
    fn tombstones_advance_iteration_and_hide_indexed_access() {
        for count in [3, 6] {
            let mut t = Table::default();
            fill_hash(&mut t, 1..=count);
            assert_eq!(t.version(), 0);
            assert_eq!(t.remove(&h(2)), Some(Val::boolean(true)));
            assert_eq!(t.version(), 0);
            assert!(matches!(t.next(&h(1)), TableNext::Pair(key, _) if key == Val::num(3.5)));
            assert!(matches!(t.next(&h(2)), TableNext::Pair(key, _) if key == Val::num(3.5)));
            assert!(matches!(t.next(&h(count + 1)), TableNext::InvalidKey));
            assert_eq!(t.get_with_index(&h(2)), None);
            assert_eq!(t.get_index(1), None);
            assert!(!t.set_at_index(1, Val::boolean(false)));
        }
    }

    #[test]
    fn array_slots_are_cache_stable() {
        let mut t = Table::default();
        fill(&mut t, 1..=3);
        let (index, _) = t.get_with_index(&n(2)).unwrap();
        fill(&mut t, 4..=100);
        assert_eq!(t.get_index(index), Some((n(2), Val::boolean(true))));
        assert!(t.set_at_index(index, Val::boolean(false)));
        assert_eq!(t.get(&n(2)), Val::boolean(false));
        t.insert(n(2), Val::NIL).unwrap();
        assert_eq!(t.get_index(index), None);
        assert!(!t.set_at_index(index, Val::boolean(true)));
        assert_eq!(t.version(), 0);
    }

    #[test]
    fn reinserted_tombstone_moves_to_back_and_bumps_once() {
        for count in [3, 5] {
            let mut t = Table::default();
            fill_hash(&mut t, 1..=count);
            t.remove(&h(2));
            t.insert(h(2), Val::boolean(false)).unwrap();
            assert_eq!(t.version(), 1);
            assert_eq!(
                keys(&t),
                (1..=count)
                    .filter(|key| *key != 2)
                    .map(h)
                    .chain(std::iter::once(h(2)))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn zero_key_sign_follows_the_insertion_that_opened_the_slot() {
        for original in [-0.0_f64, 0.0] {
            let incoming = -original;
            // Inline shift, map relocation, then map compaction (three dead
            // slots against two live ones).
            for (others, cleared) in [(2, 0), (4, 0), (4, 2)] {
                let mut t = Table::default();
                t.insert(Val::num(original), n(1)).unwrap();
                fill_hash(&mut t, 1..=others);
                t.insert(Val::num(incoming), n(2)).unwrap();
                assert_eq!(keys(&t)[0].as_num().unwrap().to_bits(), original.to_bits());
                t.insert(Val::num(incoming), Val::NIL).unwrap();
                for key in 1..=cleared {
                    t.insert(h(key), Val::NIL).unwrap();
                }
                t.insert(Val::num(incoming), n(3)).unwrap();
                let check = |table: &Table| {
                    let last = *keys(table).last().unwrap();
                    assert_eq!(last.as_num().unwrap().to_bits(), incoming.to_bits());
                    assert_eq!(table.get(&Val::num(original)), n(3));
                };
                check(&t);
                #[cfg(feature = "snapshot")]
                {
                    let mut state = crate::State::new();
                    state.new_table().unwrap();
                    let ptr = state.stack[0].as_table_ptr().unwrap();
                    state.heap.edit_table(ptr).replace_for_test(t);
                    state.set_global("t").unwrap();
                    let save = state.save_state().unwrap();
                    let mut loaded = crate::State::load_state(
                        &save.bytes,
                        Box::new(crate::DefaultCallbacks),
                        |_| Ok::<(), std::convert::Infallible>(()),
                    )
                    .unwrap();
                    loaded.get_global("t").unwrap();
                    check(loaded.heap.table(loaded.stack[0].as_table_ptr().unwrap()));
                }
            }
        }
    }

    #[test]
    fn zero_key_revival_in_place_keeps_the_original_sign() {
        let mut t = Table::default();
        t.set_slot_policy_tracked(
            &mut ResidentBytes::default(),
            SlotPolicy {
                revive_in_place: true,
                retain_dead: true,
            },
        );
        t.insert(Val::num(-0.0), n(1)).unwrap();
        t.insert(n(0), Val::NIL).unwrap();
        t.insert(n(0), n(2)).unwrap();
        assert_eq!(
            keys(&t)[0].as_num().unwrap().to_bits(),
            (-0.0_f64).to_bits()
        );
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn rebuild_moves_version_past_the_old_value() {
        let mut t = Table::default();
        fill_hash(&mut t, 1..=3);
        assert_eq!(t.version(), 0);
        t.rebuild_from_snapshot(
            0,
            0,
            vec![
                (h(3), Val::boolean(true)),
                (h(1), Val::boolean(true)),
                (h(2), Val::boolean(true)),
            ],
        )
        .unwrap();
        assert_eq!(t.version(), 1);
        assert_eq!(t.get_index(0).map(|(key, _)| key), Some(h(3)));
        t.rebuild_from_snapshot(0, 0, vec![(h(1), Val::boolean(true))])
            .unwrap();
        assert_eq!(t.version(), 2);
        assert_eq!(t.get_index(0).map(|(key, _)| key), Some(h(1)));
    }

    #[test]
    fn array_capacity_overflow_returns_an_error_without_mutation() {
        let mut table = Table::default();
        table.insert(n(1), Val::boolean(true)).unwrap();
        assert!(matches!(
            table.reserve_array(usize::MAX),
            Err(TableError::GrowthFailed)
        ));
        assert_eq!(table.get(&n(1)), Val::boolean(true));
        assert_eq!(table.vlen, 1);
    }

    #[test]
    fn indexed_removal_matches_keyed_removal_for_all_storage_shapes() {
        for hash_count in [1, INLINE_CAPACITY + 2] {
            for remove in [n(1), h(0)] {
                let make = || {
                    let mut table = Table::default();
                    table.insert(n(1), Val::boolean(true)).unwrap();
                    for i in 0..hash_count {
                        table.insert(h(i), Val::boolean(true)).unwrap();
                    }
                    table
                };
                let mut indexed = make();
                let mut keyed = make();
                let (index, _) = indexed.get_with_index(&remove).unwrap();
                assert!(indexed.remove_at_index(index));
                assert!(!indexed.remove_at_index(index));
                keyed.insert(remove, Val::NIL).unwrap();
                assert_eq!(indexed.tally.dead(), keyed.tally.dead());
                assert_eq!(indexed.lead, keyed.lead);
                assert_eq!(indexed.version(), keyed.version());
                assert_eq!(keys(&indexed), keys(&keyed));
                indexed.insert(remove, Val::boolean(false)).unwrap();
                keyed.insert(remove, Val::boolean(false)).unwrap();
                assert_eq!(keys(&indexed), keys(&keyed));
            }
        }
    }

    #[test]
    fn gap_growth_refuses_append_and_both_window_extensions() {
        let len = MAX_ARRAY_LEN / 2;
        for (live_key, write_key) in [(1, len + 1), (1, len), (len, 1)] {
            let mut table = window_table(len, Some(live_key));
            let before = array_shape(&table);
            assert!(matches!(
                table.insert(n(write_key), Val::boolean(false)),
                Err(TableError::GrowthFailed)
            ));
            assert_eq!(array_shape(&table), before);
        }
    }

    #[test]
    fn length_limit_refuses_append_insert_and_migration() {
        let mut empty = window_table(MAX_ARRAY_LEN, None);
        assert!(matches!(
            empty.insert(n(MAX_ARRAY_LEN + 1), Val::boolean(true)),
            Err(TableError::GrowthFailed)
        ));
        assert_eq!(empty.vlen, MAX_ARRAY_LEN);

        let mut table = window_table(MAX_ARRAY_LEN, Some(MAX_ARRAY_LEN));
        assert!(matches!(
            table.array_insert(1, Val::boolean(false)),
            Err(TableError::GrowthFailed)
        ));
        assert!(matches!(
            table.set_list(MAX_ARRAY_LEN + 1, &[Val::NIL, Val::NIL]),
            Err(TableError::GrowthFailed)
        ));
        assert_eq!(table.get(&n(MAX_ARRAY_LEN)), Val::boolean(true));

        let mut migration = window_table(MAX_ARRAY_LEN - 1, None);
        migration
            .insert(n(MAX_ARRAY_LEN + 1), Val::boolean(true))
            .unwrap();
        assert!(matches!(
            migration.insert(n(MAX_ARRAY_LEN), Val::boolean(false)),
            Err(TableError::GrowthFailed)
        ));
        assert_eq!(migration.vlen, MAX_ARRAY_LEN - 1);
        assert_eq!(migration.get(&n(MAX_ARRAY_LEN + 1)), Val::boolean(true));
    }

    #[test]
    fn host_insert_growth_failure_preserves_operands() {
        use crate::State;
        use crate::error::ErrorKind;

        let mut state = State::new();
        state.new_table().unwrap();
        let ptr = state.stack[0].as_table_ptr().unwrap();
        state
            .heap
            .edit_table(ptr)
            .replace_for_test(window_table(MAX_ARRAY_LEN, Some(MAX_ARRAY_LEN)));
        state.push_boolean(false).unwrap();
        let before = state.stack.clone();
        let error = state.table_insert_at(1, 1).unwrap_err();
        assert!(matches!(error.kind(), ErrorKind::TableGrowthFailed));
        assert_eq!(state.stack, before);
        assert_eq!(
            state.heap.table(ptr).get(&n(MAX_ARRAY_LEN)),
            Val::boolean(true)
        );
    }

    #[test]
    fn growth_failure_reaches_the_callback_as_an_ordinary_error() {
        use crate::error::ErrorKind;
        use crate::{ArgCount, Program, RetCount, State};

        let len = MAX_ARRAY_LEN / 2;
        for source in [
            format!("t[{}] = false; reached = true", len + 1),
            format!("rawset(t, {len}, false); reached = true"),
            "table.insert(t, false); reached = true".to_owned(),
        ] {
            let mut state = State::new();
            let setup = Program::compile("t = {}", None).unwrap();
            state.load(&setup).unwrap();
            state.call(ArgCount::Fixed(0), RetCount::Fixed(0)).unwrap();
            state.get_global("t").unwrap();
            let ptr = state.pop_val().as_table_ptr().unwrap();
            let mut table = state.heap.edit_table(ptr);
            let (logical_len, live_key) = if source.starts_with("table.insert") {
                (MAX_ARRAY_LEN, MAX_ARRAY_LEN)
            } else {
                (len, 1)
            };
            table.replace_for_test(window_table(logical_len, Some(live_key)));
            let program = Program::compile(&source, None).unwrap();
            state.load(&program).unwrap();
            let error = state
                .call(ArgCount::Fixed(0), RetCount::Fixed(0))
                .unwrap_err();
            assert!(matches!(error.kind(), ErrorKind::TableGrowthFailed));
            assert!(error.to_string().contains("table growth failed"));
            state.get_global("reached").unwrap();
            assert!(state.pop_val().is_nil());
            assert_eq!(state.heap.table(ptr).get(&n(live_key)), Val::boolean(true));
        }
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_live_span_does_not_bound_structural_nil_tail() {
        let mut table = Table::default();
        table.set_list(1, &[Val::boolean(true)]).unwrap();
        for _ in 0..32 {
            table.set_list(table.vlen + 1, &[Val::NIL]).unwrap();
        }
        let (len, slots, entries) = table.snapshot_entries();
        assert_eq!((len, slots), (33, 1));
        let mut loaded = Table::default();
        loaded.rebuild_from_snapshot(len, slots, entries).unwrap();
        // Resetting the window at append would erase key 1 on the loaded side.
        table.insert(n(34), Val::boolean(true)).unwrap();
        loaded.insert(n(34), Val::boolean(true)).unwrap();
        assert_eq!(loaded.get(&n(1)), Val::boolean(true));
        assert_eq!(table.snapshot_entries(), loaded.snapshot_entries());
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_round_trip_preserves_array_holes() {
        let mut t = Table::default();
        fill(&mut t, 1..=4);
        t.insert(Val::boolean(true), Val::boolean(true)).unwrap();
        t.insert(n(2), Val::NIL).unwrap();
        t.insert(n(3), Val::NIL).unwrap();
        let (array_len, array_slots, entries) = t.snapshot_entries();
        assert_eq!((array_len, array_slots), (4, 4));
        let mut loaded = Table::default();
        loaded
            .rebuild_from_snapshot(array_len, array_slots, entries)
            .unwrap();
        // Writing a hole must land in the array on both sides.
        t.insert(n(3), Val::num(3.0)).unwrap();
        loaded.insert(n(3), Val::num(3.0)).unwrap();
        assert_eq!(keys(&t), keys(&loaded));
        assert_eq!(keys(&loaded), vec![n(1), n(3), n(4), Val::boolean(true)]);
        assert_eq!(t.array_len(), loaded.array_len());

        let mut bad = Table::default();
        assert!(
            bad.rebuild_from_snapshot(1, 1, vec![(n(1), Val::NIL), (n(2), Val::boolean(true))])
                .is_err()
        );
        assert!(
            bad.rebuild_from_snapshot(1, 1, vec![(n(2), Val::NIL)])
                .is_err()
        );
        assert!(
            bad.rebuild_from_snapshot(3, 0, vec![(n(2), Val::boolean(true))])
                .is_err()
        );
        assert!(
            bad.rebuild_from_snapshot(MAX_ARRAY_LEN + 1, 0, vec![])
                .is_err()
        );
    }

    /// Two tables with the same logical contents save the same entries
    /// whatever their window history, and the loaded copy keeps `#` and the
    /// placement of later writes.
    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_form_is_independent_of_the_window() {
        // A queue that has moved far: its window was dropped and re-anchored.
        let mut queue = Table::default();
        for i in 1..=1000 {
            queue.insert(n(i), Val::boolean(true)).unwrap();
            if i > 3 {
                queue.insert(n(i - 3), Val::NIL).unwrap();
            }
        }
        // The same logical state built without ever moving a window.
        let mut grown = Table::default();
        fill(&mut grown, 1..=1000);
        for i in 1..=997 {
            grown.insert(n(i), Val::NIL).unwrap();
        }
        assert!(queue.array.len() < 64, "the queue window must stay small");
        let saved = queue.snapshot_entries();
        assert_eq!(saved, grown.snapshot_entries());
        assert_eq!(saved.0, 1000);
        assert_eq!(saved.1, 3);
        let mut loaded = Table::default();
        loaded
            .rebuild_from_snapshot(saved.0, saved.1, saved.2.clone())
            .unwrap();
        for t in [&mut queue, &mut grown, &mut loaded] {
            assert_eq!(t.array_len(), 1000);
            t.insert(n(500), Val::num(5.0)).unwrap();
            t.insert(n(1001), Val::num(6.0)).unwrap();
        }
        assert_eq!(keys(&queue), keys(&loaded));
        assert_eq!(keys(&grown), keys(&loaded));
        assert_eq!(queue.snapshot_entries(), loaded.snapshot_entries());
        assert_eq!(grown.snapshot_entries(), loaded.snapshot_entries());
    }

    #[test]
    fn duplicate_template_keys_do_not_create_phantom_tombstones() {
        let literals = [h(7)];
        let mut t = Table::with_template_keys(&[0, 0], &literals);
        assert_eq!(t.tally.dead(), 1);
        t.insert(h(7), Val::boolean(true)).unwrap();
        assert_eq!(t.tally.dead(), 0);
        t.insert(h(8), Val::boolean(true)).unwrap();
        assert_eq!(t.get(&h(8)), Val::boolean(true));
    }

    /// A copied template table holds exactly the backing a key-by-key build
    /// reserves, the spare slot of a duplicate id included: the collector
    /// is charged that size, so a difference would move GC pacing.
    #[test]
    fn template_copies_keep_the_fresh_build_backing() {
        let literals = [h(7), h(8), h(9)];
        for key_ids in [&[0, 1, 2][..], &[0, 0], &[2, 0, 1, 1]] {
            let prototype = TemplatePrototype::build(key_ids, &literals);
            let copy = Table::from_template(&prototype);
            let TableStorage::Map(map, _) = &copy.storage else {
                panic!("a template table is map-backed");
            };
            assert_eq!(map.slots(), prototype.slots.slots());
            assert_eq!(map.resident_bytes(), prototype.slots.resident_bytes());
            assert_eq!(copy.resident_bytes(), prototype.slots.resident_bytes());
            assert_eq!(copy.tally.dead(), prototype.slots.len());
        }
    }

    /// Template copies share the prototype's index until a structural write.
    /// A re-add that relocates and a new key each detach one copy, charging
    /// exactly what the same writes charge a copy that owned its index from
    /// the start, and leave the sibling and the prototype answering from
    /// their own positions.
    #[test]
    fn shared_template_index_detaches_on_structural_writes_only() {
        let literals = [h(7), h(8), h(9)];
        let prototype = TemplatePrototype::build(&[0, 1, 2], &literals);
        let mut unshared = HashSlots::with_capacity(3);
        for key in literals {
            unshared.push_if_absent(key, Val::NIL);
        }
        let owned = TemplatePrototype {
            slots: unshared,
            reserved: 3,
        };
        let mut a = Table::from_template(&prototype);
        let mut b = Table::from_template(&prototype);
        let mut c = Table::from_template(&owned);
        assert_eq!(a.resident_bytes(), c.resident_bytes());
        let charged = b.resident_bytes();
        for (position, key) in literals.iter().enumerate() {
            let value = Val::num(position as f64);
            for t in [&mut a, &mut b, &mut c] {
                assert!(t.init_at_index(position, *key, value));
            }
        }
        for t in [&mut a, &mut c] {
            t.remove(&h(7));
            t.insert(h(7), Val::boolean(true)).unwrap();
        }
        assert_eq!(a.resident_bytes(), c.resident_bytes());
        for t in [&mut a, &mut c] {
            t.insert(h(10), Val::boolean(false)).unwrap();
        }
        assert_eq!(a.resident_bytes(), c.resident_bytes());
        assert_eq!(a.get(&h(7)), Val::boolean(true));
        assert_eq!(a.get(&h(10)), Val::boolean(false));
        for (position, key) in literals.iter().enumerate() {
            assert_eq!(b.get(key), Val::num(position as f64));
            assert_eq!(prototype.slots.find(*key), Some(position));
        }
        assert_eq!(b.resident_bytes(), charged);
    }

    #[test]
    fn repeated_template_init_keeps_dead_count_exact() {
        // Forged bytecode can initialize one pinned slot live -> nil -> live.
        let literals = [h(7)];
        let mut inline = Table::default();
        inline.insert(h(7), Val::boolean(true)).unwrap();
        inline.remove(&h(7));
        for mut t in [Table::with_template_keys(&[0], &literals), inline] {
            assert_eq!(t.tally.dead(), 1);
            assert!(t.init_at_index(0, h(7), Val::NIL));
            assert_eq!(t.tally.dead(), 1);
            assert!(t.init_at_index(0, h(7), Val::boolean(true)));
            assert_eq!(t.tally.dead(), 0);
            assert!(t.init_at_index(0, h(7), Val::NIL));
            assert_eq!(t.tally.dead(), 1);
            assert!(t.init_at_index(0, h(7), Val::boolean(true)));
            assert_eq!(t.tally.dead(), 0);
            assert!(t.init_at_index(0, h(7), Val::boolean(false)));
            assert_eq!(t.tally.dead(), 0);
            assert_eq!(t.get(&h(7)), Val::boolean(false));
            assert!(!t.init_at_index(0, h(8), Val::NIL));
            assert_eq!(t.tally.dead(), 0);
        }
    }

    fn map_slots(t: &Table) -> usize {
        match &t.storage {
            TableStorage::Map(map, _) => map.len(),
            TableStorage::Inline { .. } => panic!("expected map storage"),
        }
    }

    #[test]
    fn readding_tombstoned_keys_vacates_in_place_and_stays_bounded() {
        // Rotating delete/re-add over every key: each re-add used to
        // shift_remove the dead slot, O(table size) per write. Now the old
        // slot is renamed Vacant in place and the key appends, so the order is
        // still "moved to the back", indices before the vacated slot never
        // move, and compaction keeps the part within twice its live size.
        let count = 64;
        let mut t = Table::default();
        fill_hash(&mut t, 1..=count);
        let mut expected: Vec<Val> = (1..=count).map(h).collect();
        for round in 0..3 {
            for i in 1..=count {
                let (before, _) = t.get_with_index(&h(1)).unwrap();
                t.insert(h(i), Val::NIL).unwrap();
                t.insert(h(i), Val::num(round as f64)).unwrap();
                expected.retain(|key| *key != h(i));
                expected.push(h(i));
                assert!(map_slots(&t) <= 2 * count + 1);
                assert_eq!(t.hash_live_len(), count);
                if i != 1 {
                    // Key 1 keeps its appended index until compaction, even
                    // when an earlier slot is vacated.
                    let (after, _) = t.get_with_index(&h(1)).unwrap();
                    assert!(after == before || t.tally.dead() == 0);
                }
            }
            assert_eq!(keys(&t), expected);
        }
        for (pos, key) in expected.iter().enumerate() {
            assert_eq!(t.get(key), Val::num(2.0), "key at pairs position {pos}");
        }
    }

    #[test]
    fn readded_key_leaves_a_dead_old_index_and_a_valid_new_one() {
        let mut t = Table::default();
        fill_hash(&mut t, 1..=8);
        let (old, _) = t.get_with_index(&h(3)).unwrap();
        t.insert(h(3), Val::NIL).unwrap();
        t.insert(h(5), Val::NIL).unwrap();
        let version = t.version();
        // Two vacated slots at once must not collide.
        t.insert(h(3), Val::num(3.0)).unwrap();
        t.insert(h(5), Val::num(5.0)).unwrap();
        assert_eq!(t.version(), version + 2);
        assert_eq!(t.get_index(old), None);
        assert!(!t.set_at_index(old, Val::boolean(false)));
        assert!(!t.hash_slot_holds(old, &h(3)));
        let (new, value) = t.get_with_index(&h(3)).unwrap();
        assert_eq!(value, Val::num(3.0));
        assert_eq!(t.get_index(new), Some((h(3), Val::num(3.0))));
        // The cursor walk crosses both vacant slots.
        assert_eq!(
            keys(&t),
            [1, 2, 4, 6, 7, 8, 3, 5]
                .into_iter()
                .map(h)
                .collect::<Vec<_>>()
        );
        // Removing again tombstones the new slot; a third add reuses nothing
        // stale.
        t.insert(h(3), Val::NIL).unwrap();
        assert_eq!(t.get(&h(3)), Val::NIL);
        t.insert(h(3), Val::boolean(true)).unwrap();
        assert_eq!(keys(&t).last(), Some(&h(3)));
    }

    #[test]
    fn dense_tombstones_compact_once_before_append() {
        let mut t = Table::default();
        fill_hash(&mut t, 1..=4);
        t.remove(&h(2));
        t.remove(&h(3));
        assert!(matches!(t.next(&h(1)), TableNext::Pair(key, _) if key == Val::num(4.5)));
        t.insert(h(5), Val::boolean(true)).unwrap();
        assert_eq!(t.version(), 1);
        assert!(matches!(t.next(&h(4)), TableNext::Pair(key, _) if key == Val::num(5.5)));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "dead_count must equal the number of nil-valued hash slots")]
    fn invariant_check_detects_dead_count_mismatch() {
        let mut table = Table::default();
        table.tally.set_dead(1);
        table.debug_assert_invariants();
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "live hash key overlaps the array part or its append slot")]
    fn invariant_check_detects_live_append_key_in_hash_part() {
        let mut table = Table::default();
        table
            .insert(n(2), Val::boolean(true))
            .expect("numeric table key is valid");
        table.array.push(Val::NIL);
        table.vlen += 1;
        table.debug_assert_invariants();
    }

    /// A map with `count` live hash-only keys, its shape witnessed.
    #[cfg(debug_assertions)]
    fn witnessed_map(count: usize) -> Table {
        let mut table = Table::with_capacity(INLINE_CAPACITY + 1);
        for key in 0..count {
            table
                .insert(h(key), Val::boolean(true))
                .expect("hash key is valid");
        }
        assert!(matches!(table.storage, TableStorage::Map(..)));
        table.debug_assert_invariants();
        table
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "without a shape version change")]
    fn shape_witness_detects_a_reorder_without_a_version_move() {
        let mut table = witnessed_map(3);
        let TableStorage::Map(map, _) = &mut table.storage else {
            unreachable!("built as a map");
        };
        map.swap_slots_for_test(0, 1);
        table.debug_assert_invariants();
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "without a shape version change")]
    fn shape_witness_tells_a_vacant_slot_from_the_number_zero() {
        // The witness must see slot 0 renamed from the number 0 to vacant.
        let mut table = Table::with_capacity(INLINE_CAPACITY + 1);
        table
            .insert(n(0), Val::boolean(true))
            .expect("numeric table key is valid");
        table.debug_assert_invariants();
        let TableStorage::Map(map, _) = &mut table.storage else {
            unreachable!("built as a map");
        };
        map.vacate_for_test(0);
        table.tally.set_dead(1);
        table.debug_assert_invariants();
    }

    #[cfg(debug_assertions)]
    #[test]
    fn shape_witness_accepts_a_compaction_that_moves_the_version() {
        let mut table = witnessed_map(3);
        table.remove(&h(0));
        table.compact_dead();
        assert_eq!(table.hash_slot_count(), 2);
    }
}

#[cfg(test)]
mod key_rule_tests {
    use super::{array_index, integer_index, is_append_key};

    #[test]
    fn numeric_key_boundaries() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.5, 4.0] {
            assert_eq!(array_index(value, 3), None);
        }
        assert_eq!(integer_index(-0.0, 3), Some(0));
        assert_eq!(array_index(-0.0, 3), None);
        assert_eq!(array_index(1.0, 3), Some(0));
        assert_eq!(array_index(3.0, 3), Some(2));
        assert_eq!(array_index(1.0, 0), None);
        assert!(is_append_key(1.0, 0));
        assert!(is_append_key(4.0, 3));
        assert!(!is_append_key(3.5, 3));
    }
}
