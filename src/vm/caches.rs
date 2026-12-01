//! Per-State runtime caches for immutable bytecode.

use std::cell::{Cell, OnceCell};

use crate::compiler::Bytecode;

use super::lua_val::Val;
use super::object::{GcHeap, TablePtr};
use super::table::{HashProbe, KeyedIndex, SlotRef, Table, TemplatePrototype};

// Under `disable-inline-caches` every cache read misses (the builtin mirror
// included), and every library leaf declines to its callback (`vm/leaf.rs`).
// Only this crate's unit tests can turn hits back on, per thread, through
// `HitMode`.
#[cfg(all(feature = "disable-inline-caches", test))]
std::thread_local! {
    static ENABLE_HITS: Cell<bool> = const { Cell::new(false) };
}

/// Inline-cache hit mode for the current thread while the guard is held.
///
/// The `inline-cache-differential` check shape runs the whole library test
/// suite under `disable-inline-caches`, so a test runs on the forced-miss
/// path unless it holds `HitMode::required()`. A test whose subject is an
/// inline-cache hit or the builtin mirror (it reads a cache slot, asserts a
/// warmed entry, or exists to prove a hit does not go stale) holds it from
/// its first line; without it a positive hit assertion fails that shape and a
/// negative one passes there without testing anything. Every other test
/// passing on the forced-miss path is coverage of the miss path, and the
/// corpus differential compares the two modes directly. Without the feature
/// hits cannot be turned off, so `required()` does nothing.
///
/// The mode is thread-local and the guard is neither `Send` nor `Sync`: a
/// test that checks hits on a worker thread takes the guard in that worker.
#[cfg(test)]
#[must_use = "the hit mode holds only while the guard is alive"]
pub(super) struct HitMode {
    #[cfg(feature = "disable-inline-caches")]
    previous: bool,
    _thread: std::marker::PhantomData<*const ()>,
}

#[cfg(test)]
impl HitMode {
    /// Hits on for this thread while the guard lives.
    pub(super) fn required() -> Self {
        #[cfg(feature = "disable-inline-caches")]
        {
            Self::new(true)
        }
        #[cfg(not(feature = "disable-inline-caches"))]
        {
            Self {
                _thread: std::marker::PhantomData,
            }
        }
    }

    #[cfg(feature = "disable-inline-caches")]
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            previous: ENABLE_HITS.replace(enabled),
            _thread: std::marker::PhantomData,
        }
    }
}

#[cfg(all(feature = "disable-inline-caches", test))]
impl Drop for HitMode {
    fn drop(&mut self) {
        ENABLE_HITS.set(self.previous);
    }
}

#[cfg(feature = "disable-inline-caches")]
#[inline(always)]
pub(super) fn hits_disabled() -> bool {
    #[cfg(test)]
    {
        !ENABLE_HITS.get()
    }
    #[cfg(not(test))]
    {
        true
    }
}

// No entry records its key. A hit that skips the key comparison (a
// current-version read) trusts that its slot serves one key, and that is a
// property of the bytecode, which `compiler/verify.rs` proves for every
// cached operand, a loaded save's included (saves are user-editable input):
// field, method and set-field slots are allocated one per site in
// instruction order, and every such site names a literal key; a global slot
// is one per name (a cached GET_GLOBAL reuses its name's slot, each cached
// SET_GLOBAL takes a fresh one). A TFOR_CALL cursor slot is one per site too,
// but its key is the loop's dynamic control, which the cursor re-checks
// itself, and a GET_TABLE key hint (`TableKeySlot`) re-checks its key on
// every use. Whatever the slot rule becomes, it must keep one key per field,
// method, set-field and global slot.
//
// What an entry's slot token proves, and the table rule it rests on, is in
// `table.rs` (`SlotRef`, `KeyedIndex`, `HashProbe`).

/// A lookup in the global table: the key's hash slot, whose value is read
/// live (a tombstone there is the answer nil), or its absence. Global keys
/// are strings, which never live in the array part, so no hash slot means
/// absent from the table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct GlobalLookupCacheEntry {
    pub(super) probe: HashProbe,
    /// The key is a builtin name, so a store through this entry must move
    /// the global table's mutation epoch (see `GlobalEnv::builtin_mirror`).
    pub(super) builtin: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TforCursorEntry {
    pub(super) table: TablePtr,
    pub(super) index: usize,
}

#[derive(Debug, Default)]
pub(super) struct TforCursorSlot {
    entry: Cell<Option<TforCursorEntry>>,
}

impl TforCursorSlot {
    pub(super) fn get(&self) -> Option<TforCursorEntry> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        self.entry.get()
    }

    pub(super) fn set(&self, entry: TforCursorEntry) {
        self.entry.set(Some(entry));
    }
}

/// A `GET_TABLE` site's guess at where its string key sits in the receiver:
/// the position its last raw lookup found the key at, in whatever table that
/// was. Only a guess, re-checked against the live table and key on every use
/// (`Table::string_get_hinted`), so it needs no key, no table handle and no
/// version: a sweep over records of one constructor finds the key at the same
/// position in each, and anything else misses into the ordinary lookup.
#[derive(Debug, Default)]
pub(super) struct TableKeySlot {
    position: Cell<KeyedIndex>,
}

impl TableKeySlot {
    #[inline(always)]
    pub(super) fn get(&self) -> Option<KeyedIndex> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        Some(self.position.get())
    }

    #[inline(always)]
    pub(super) fn set(&self, position: KeyedIndex) {
        self.position.set(position);
    }
}

#[derive(Debug, Default)]
pub(super) struct GlobalLookupCacheSlot {
    entry: Cell<Option<GlobalLookupCacheEntry>>,
}

impl GlobalLookupCacheSlot {
    pub(super) fn get(&self) -> Option<GlobalLookupCacheEntry> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        self.entry.get()
    }

    pub(super) fn set(&self, entry: GlobalLookupCacheEntry) {
        self.entry.set(Some(entry));
    }
}

/// The site's key's live slot in `table`, for own-field reads (GET_FIELD,
/// SELF) and for SET_FIELD's value updates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FieldLookupCacheEntry {
    pub(super) table: TablePtr,
    pub(super) slot: SlotRef,
}

/// A proven hit one `__index` table up: the receiver's metatable names
/// `method_table` as its `__index`, and that table holds the key at
/// `method_slot`.
///
/// Only hits are cached. A valid hit returns exactly what the uncached lookup
/// returns, so the cache never decides which route a lookup takes, and with
/// it whether the lookup needs stack. A miss would have to prove absence
/// exactly to keep that, and the shape version does not move when a key is
/// added. An exact proof is possible (no hash slot for the key, and an
/// unchanged version and slot count), but validating it walks the same
/// tables as the uncached miss, so measured on a two-level inheritance site
/// it saved nothing; the miss is simply looked up again.
///
/// Routes through more than one handler table are cached by
/// `RouteLookupCacheEntry`, under a writer-side epoch, not here. A
/// validate-on-hit form was built first and measured against 8f6a6bb on
/// bygg: a per-site entry recording,
/// for each intermediate table, a `HashProbe` absence proof, its metatable
/// and that metatable's `__index` slot, validated in full before taking the
/// route's depth units. It hit, but each hit still resolves every table on
/// the path to compare its live links, which is most of what the cold walk
/// does; it only skipped the keyed scans. `bench/method_chain` (two-key
/// classes) went 2749 to about 3110 ms and `bench/method_chain_wide`
/// (map-storage classes) stayed at about 3110. Skipping those table reads
/// needed a witness outside the route that every writer to a prototype
/// moves, which a validate-on-hit entry cannot provide; the route epoch is
/// that witness. The one-level entry stays validate-on-hit so that writes
/// to a class table (a static counter) do not retire it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MethodLookupCacheEntry {
    pub(super) receiver_metatable: TablePtr,
    /// Slot of `__index` in `receiver_metatable`, re-checked on every use
    /// against the State's interned `MetaName::Index`, so it holds across
    /// the metatable's shape changes.
    pub(super) index_field: KeyedIndex,
    pub(super) method_table: TablePtr,
    pub(super) method_slot: SlotRef,
}

/// A proven hit through more than one `__index` table: a receiver whose
/// metatable is `receiver_metatable`, and whose raw lookup has proved the
/// key absent, finds it in `terminal` at `terminal_slot` after `units`
/// continuing table steps.
///
/// Unlike the one-level entry it does not re-read the route. Every table
/// the filling walk read for a link or a miss (the receiver's metatable, each
/// handler table it continued past and each such table's metatable) was
/// marked `on_route` before `route_epoch` was recorded, and the epoch moves
/// on any write to a marked table except a live overwrite under a key other
/// than `__index`, which can change no link or miss (`TableEditor` classifies
/// each mutation; `GcHeap::overwrite_live_slot` is the caller-proven
/// overwrite; a raw `GcHeap::as_table` handout always retires). An unchanged epoch therefore
/// proves every link and every intermediate miss unchanged, and the tables
/// on the route stay reachable from the guarded metatable. `terminal` is not
/// marked: it is named here and `terminal_slot` carries its version, so the
/// hit reads its value live and a moved version or dead slot only misses.
/// The receiver's own contents and
/// its metatable pointer are not on the route: the receiver is probed live
/// and its metatable compared by identity on every use. A hit takes the
/// route's `units` one at a time, as the cold walk does, so the depth limit
/// and fault injection fall where they would without the cache.
///
/// One per site, apart from the two one-level entries, so a site serving a
/// deep class besides two shallow ones keeps the shallow pair. A
/// route-changing write to any marked table (a new or revived key, a
/// removal, an `__index` store, a metatable change, a bulk or array-shifting
/// edit) retires every route; an overwrite of an existing key (a static
/// counter), through any store path, does not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RouteLookupCacheEntry {
    pub(super) receiver_metatable: TablePtr,
    pub(super) route_epoch: u64,
    pub(super) terminal: TablePtr,
    pub(super) terminal_slot: SlotRef,
    pub(super) units: u8,
}

/// Cache for `s:method()` style calls where the receiver is a string and
/// the method is resolved through the shared string metatable's `__index`
/// table. Stores that table's identity and the method's slot. The fast path
/// also validates the live metatable handler.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct StringMethodCacheEntry {
    pub(super) string_lib: TablePtr,
    pub(super) slot: SlotRef,
}

/// How many method entries a field slot holds: one site serving receivers of
/// two classes (`shape:area()` over circles and squares) keeps both instead
/// of refilling one entry on every alternation.
pub(super) const METHOD_ENTRIES: usize = 2;

/// How many displaced field positions a field slot keeps beside its entry:
/// a site serving four layouts (`calls/entity_tick`) covers them all.
pub(super) const FIELD_ALTERNATES: usize = 3;
// The victim cell names "the other position", which only two entries have.
const _: () = assert!(METHOD_ENTRIES == 2);

/// One per allocated GET_FIELD or SELF site. Every such slot carries the
/// method entries, and that is deliberate: both opcodes go through the shared
/// resolver, so a GET_FIELD site reading an inherited value (a class default)
/// can fill them, and a SELF site calling a function stored on the receiver
/// uses `field_entry`. Opcode does not predict which cells a site uses, so a
/// compiler split giving method entries only to SELF sites would drop
/// inherited-read coverage from GET_FIELD; it was weighed and refused.
///
/// More method entries were measured and refused on 2026-12-01: four
/// identity entries with FIFO replacement made `calls/entity_tick` (one
/// canonical `e:step()` cycling four classes, so every call missed two
/// entries) about 1 percent faster in 2 of 3 matched pairs, while
/// `method_step` and `object_fields` were slower in 3 of 3 (the variant
/// widened every field slot and changed the replacement policy, and the run
/// does not separate the two). Every call hit there, so that is the hit-rate
/// ceiling on such a site; a missed one-level method costs two keyed probes
/// past the receiver's own miss, little beside the call.
///
/// The alternate positions were sized against the slot as well: as three
/// full-width `KeyedIndex` cells (24 bytes) they made `wide_sweep`, which
/// never reads them, about 8 percent slower under every code-alignment
/// recipe; the narrow 12-byte form is flat there.
#[derive(Debug, Default)]
pub(super) struct FieldLookupCacheSlot {
    field_entry: Cell<Option<FieldLookupCacheEntry>>,
    /// Positions the field entry held before a refill from another table
    /// displaced it, newest first: a site whose receivers come from
    /// constructors that place the key differently (one tick over a mixed
    /// entity list) keeps a guess per layout. Bare positions, key-checked
    /// on use like the dispatch hint, so they hold no handle and need no
    /// version. Consulted only inside the resolver, after the dispatch hint
    /// missed and before the keyed lookup (`State::get_table_field_direct`).
    field_alternates: AlternatePositions,
    /// Each entry is validated on its own, so each is a proven hit by itself.
    /// No two name the same receiver metatable (`fill_method`).
    method_entries: [Cell<Option<MethodLookupCacheEntry>>; METHOD_ENTRIES],
    /// The position a fill replaces when both are full: the one not used
    /// last, a two-way LRU that never moves an entry. Which entry survives
    /// depends on history, but every entry is a proven hit, so it decides
    /// only which lookups are skipped, never an answer or its route.
    method_victim: Cell<u8>,
    route_entry: Cell<Option<RouteLookupCacheEntry>>,
    string_method_entry: Cell<Option<StringMethodCacheEntry>>,
}

impl FieldLookupCacheSlot {
    pub(super) fn get_field(&self) -> Option<FieldLookupCacheEntry> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        self.field_entry.get()
    }

    /// Fill the field entry. A refill from another table at another
    /// position keeps the displaced position as the newest alternate,
    /// dropping the oldest; a position already held is not duplicated.
    /// Alternate hits write nothing back, so a site whose receivers cycle
    /// layouts keeps its primary on one of them instead of trading it on
    /// every step.
    pub(super) fn set_field(&self, entry: FieldLookupCacheEntry) {
        self.field_alternates
            .remember_displaced(self.field_entry.get(), entry);
        self.field_entry.set(Some(entry));
    }

    #[inline(always)]
    pub(super) fn field_alternates(&self) -> &AlternatePositions {
        &self.field_alternates
    }

    /// The method entry at `position` (below [`METHOD_ENTRIES`]).
    pub(super) fn get_method(&self, position: usize) -> Option<MethodLookupCacheEntry> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        self.method_entries[position].get()
    }

    /// The entry at `position` answered a lookup, so the other one is the
    /// next to be replaced.
    pub(super) fn method_used(&self, position: usize) {
        // A site that keeps hitting one entry only reads the victim.
        let victim = u8::from(position == 0);
        if self.method_victim.get() != victim {
            self.method_victim.set(victim);
        }
    }

    /// Rewrite the entry at `position` in place (a version refresh).
    pub(super) fn refresh_method(&self, position: usize, entry: MethodLookupCacheEntry) {
        self.method_entries[position].set(Some(entry));
    }

    /// Store a newly proven hit: over the entry for the same receiver
    /// metatable if there is one (it no longer validates, or the probe would
    /// have answered), else in an empty position, else over the victim.
    pub(super) fn fill_method(&self, entry: MethodLookupCacheEntry) {
        let same = self.method_entries.iter().position(|cell| {
            cell.get()
                .is_some_and(|old| old.receiver_metatable == entry.receiver_metatable)
        });
        let position = same
            .or_else(|| {
                self.method_entries
                    .iter()
                    .position(|cell| cell.get().is_none())
            })
            .unwrap_or(usize::from(self.method_victim.get()));
        self.method_entries[position].set(Some(entry));
        self.method_used(position);
    }

    pub(super) fn get_route(&self) -> Option<RouteLookupCacheEntry> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        self.route_entry.get()
    }

    pub(super) fn set_route(&self, entry: RouteLookupCacheEntry) {
        self.route_entry.set(Some(entry));
    }

    pub(super) fn get_string_method(&self) -> Option<StringMethodCacheEntry> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        self.string_method_entry.get()
    }

    pub(super) fn set_string_method(&self, entry: StringMethodCacheEntry) {
        self.string_method_entry.set(Some(entry));
    }
}

/// A field site's alternate positions: where the site's key sat
/// in receivers of other layouts, newest first. Bare positions, key-checked
/// on every use, so they hold no handle, need no version and are never
/// pruned. Stored narrow, with an empty marker, so the three cost twelve
/// bytes of the slot.
#[derive(Debug)]
pub(super) struct AlternatePositions {
    cells: [Cell<u32>; FIELD_ALTERNATES],
}

impl Default for AlternatePositions {
    fn default() -> Self {
        Self {
            cells: std::array::from_fn(|_| Cell::new(Self::EMPTY)),
        }
    }
}

impl AlternatePositions {
    const EMPTY: u32 = u32::MAX;

    /// The alternate at `position` (below [`FIELD_ALTERNATES`]), if one was
    /// learned.
    #[inline(always)]
    pub(super) fn get(&self, position: usize) -> Option<KeyedIndex> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        let narrow = self.cells[position].get();
        (narrow != Self::EMPTY).then(|| KeyedIndex::widen(narrow))
    }

    /// Keep the position a refill from another table displaces, newest
    /// first, dropping the oldest. A refill from the same table, a position
    /// the new entry names or one already held adds nothing.
    fn remember_displaced(&self, old: Option<FieldLookupCacheEntry>, new: FieldLookupCacheEntry) {
        let Some(old) = old else {
            return;
        };
        if old.table == new.table {
            return;
        }
        let old_at = Table::keyed_position(old.slot);
        let narrow = old_at.narrow();
        if narrow == Self::EMPTY {
            return;
        }
        if old_at == Table::keyed_position(new.slot)
            || self.cells.iter().any(|cell| cell.get() == narrow)
        {
            return;
        }
        // bounded: FIELD_ALTERNATES cells
        for position in (1..FIELD_ALTERNATES).rev() {
            self.cells[position].set(self.cells[position - 1].get());
        }
        self.cells[0].set(narrow);
    }
}

#[derive(Debug, Default)]
pub(super) struct SetFieldLookupCacheSlot {
    entry: Cell<Option<FieldLookupCacheEntry>>,
}

impl SetFieldLookupCacheSlot {
    pub(super) fn get(&self) -> Option<FieldLookupCacheEntry> {
        #[cfg(feature = "disable-inline-caches")]
        if hits_disabled() {
            return None;
        }
        self.entry.get()
    }

    pub(super) fn set(&self, entry: FieldLookupCacheEntry) {
        self.entry.set(Some(entry));
    }
}

/// Per-(State, Bytecode) lookup caches owned by the State runtime bundle.
///
/// These are never shared across `State`s: cached `TablePtr` keys are only
/// valid inside the heap of the State that wrote them, and slot tokens are
/// keyed to that State's table versions (the global table's included). They are never
/// serialized and are rebuilt cold when a snapshot is loaded, which is sound
/// only because warmth is unobservable: an entry answers only what the
/// uncached lookup would answer the same way, by the same route, so whether an
/// instruction needs stack, takes a metamethod-depth unit or succeeds never
/// depends on which values a site saw before. A negative entry has to prove
/// absence exactly to keep that (absent globals do, by hash slot count); field
/// and method entries cache hits only. Their handles
/// are weak: an entry naming a freed object never answers as that object,
/// because every hit that trusts a cached slot without checking its key
/// compares the cached handle with a live one first, and the prune below
/// keeps generations from wrapping. (The
/// field site's cross-receiver hint, `get_current_cached_field`, still uses
/// a dead entry's position as a key-checked guess in another table, and
/// writes nothing back.) Collection clears
/// such entries (`drop_dead_entries`) often enough that no slot can come
/// round to a cached generation (`object::CACHE_PRUNE_INTERVAL`).
///
/// The interior `Cell`s give cache writes a `&self`-only borrow shape, which
/// matches the dispatch loop's invariants: simultaneous frames executing the
/// same State-local runtime bundle all see each other's writes.
#[derive(Debug, Default)]
pub(super) struct RuntimeCaches {
    pub(super) global_lookup: Vec<GlobalLookupCacheSlot>,
    pub(super) field_lookup: Vec<FieldLookupCacheSlot>,
    pub(super) set_field_lookup: Vec<SetFieldLookupCacheSlot>,
    pub(super) tfor_cursor: Vec<TforCursorSlot>,
    pub(super) table_key: Vec<TableKeySlot>,
    /// One prototype per `table_templates` entry, filled on the template's
    /// first execution (`BytecodeRuntime::template`), so an unexecuted
    /// template costs only its empty cell at load. Its keys are the runtime's literals,
    /// which the runtime roots. Plain data outside the paced heap, like
    /// `numeric_loops`; each table copied from one is charged as usual.
    pub(super) table_templates: Box<[OnceCell<TemplatePrototype>]>,
    /// Set when the mark phase traces a closure running this bundle, and
    /// consumed by `State::sweep_bytecode_caches` for every entry in the
    /// same collection, so it is false between collections. Not a cache;
    /// it lives here for the confined-`Cell` argument below.
    pub(super) reached: Cell<bool>,
}

// SAFETY: Every access to a cache cell must be confined to the exclusive
// execution of the one State that owns its BytecodeRuntime graph. Its
// `Arc<BytecodeRuntime>` clones live in the State's heap closures and runtime
// map, and in the frames of its running invocations, which sit on the native
// stack outside the State allocation but are private to the invocation and
// never exposed. `State` is Send but not Sync, so moving its owning box
// transfers exclusive ownership; safe code cannot run two executions of that
// State concurrently. While frames are suspended under a host callback, the
// callback holds only `&mut State`, and State is unsized, so it cannot move the
// State away from those frames (`mem::take` or `mem::swap` and sending the
// original to another thread would hand the frames' runtimes to a second
// thread). A scoped thread borrowing that `&mut State` finishes before the
// callback returns and the suspended frames resume. This implementation would
// become unsound if a runtime/cache handle escaped the State, if host code
// could obtain a sized, movable value of a running State, or if separate
// threads could access the same cache cell at once. It is
// required for `Arc<BytecodeRuntime>` to remain Send and preserve State's Send
// guarantee.
unsafe impl Sync for RuntimeCaches {}

impl RuntimeCaches {
    /// Size every cache from the counts the Bytecode declares. Verification
    /// proves each decoded cache operand is below its family's count.
    pub(super) fn new(bc: &Bytecode) -> Self {
        fn slots<T: Default>(count: u8) -> Vec<T> {
            (0..count).map(|_| T::default()).collect()
        }
        Self {
            global_lookup: slots(bc.global_cache_slots),
            field_lookup: slots(bc.field_cache_slots),
            set_field_lookup: slots(bc.set_field_cache_slots),
            tfor_cursor: slots(bc.tfor_cursor_slots),
            table_key: slots(bc.table_key_slots),
            table_templates: bc.table_templates.iter().map(|_| OnceCell::new()).collect(),
            reached: Cell::new(false),
        }
    }

    /// The mark phase traced a closure running this bundle.
    #[inline(always)]
    pub(super) fn mark_reached(&self) {
        self.reached.set(true);
    }

    /// Whether a closure running this bundle was traced since the flag was
    /// last taken, leaving it set.
    #[inline(always)]
    pub(super) fn reached(&self) -> bool {
        self.reached.get()
    }

    /// Whether a closure running this bundle was traced since the last
    /// call, clearing the flag.
    pub(super) fn take_reached(&self) -> bool {
        self.reached.replace(false)
    }

    // Lookups by a decoded cache operand (`None` is uncached). They stay
    // checked: a hand-built chunk that skipped verification falls back to the
    // uncached path instead of panicking.

    #[inline(always)]
    pub(super) fn global(&self, slot: Option<u8>) -> Option<&GlobalLookupCacheSlot> {
        self.global_lookup.get(usize::from(slot?))
    }

    #[inline(always)]
    pub(super) fn field(&self, slot: Option<u8>) -> Option<&FieldLookupCacheSlot> {
        self.field_lookup.get(usize::from(slot?))
    }

    #[inline(always)]
    pub(super) fn set_field(&self, slot: Option<u8>) -> Option<&SetFieldLookupCacheSlot> {
        self.set_field_lookup.get(usize::from(slot?))
    }

    #[inline(always)]
    pub(super) fn tfor_cursor(&self, slot: Option<u8>) -> Option<&TforCursorSlot> {
        self.tfor_cursor.get(usize::from(slot?))
    }

    #[inline(always)]
    pub(super) fn table_key(&self, slot: Option<u8>) -> Option<&TableKeySlot> {
        self.table_key.get(usize::from(slot?))
    }

    /// Weak-reference processing for one runtime: clear every entry that
    /// names an object or string the collector just freed.
    ///
    /// Cache handles are weak: they are never GC roots, and a hit trusts a
    /// matching handle without re-reading the key. A generational handle
    /// alone cannot keep a dead entry from matching a later object in the
    /// same arena slot forever, because generations wrap. Clearing here
    /// keeps every entry from living long enough for that: entries start
    /// cold, are filled only with live handles, collection is the only
    /// thing that frees, and this runs within `object::CACHE_PRUNE_INTERVAL`
    /// collections of any referent's death, long before its slot can be
    /// reused 2^15 times, so `val_is_live` is exact for every handle here.
    ///
    /// Every struct is destructured without `..`, so a new cache family,
    /// cell or handle field fails to compile until its verdict is decided.
    pub(super) fn drop_dead_entries(&self, heap: &GcHeap) {
        let Self {
            global_lookup,
            field_lookup,
            set_field_lookup,
            tfor_cursor,
            // A position, no handle: nothing for a collection to clear.
            table_key: _,
            // Keys are this runtime's own literals, live as long as it is.
            table_templates: _,
            reached: _, // The collector's own flag, not a cache cell.
        } = self;
        for slot in global_lookup {
            let GlobalLookupCacheSlot { entry } = slot;
            clear_dead(entry, heap);
        }
        for slot in field_lookup {
            // Method entries clear independently and stay in place. The
            // victim is left alone: a fill takes an empty position before
            // the victim, so a stale victim never evicts the survivor.
            // Until this runs, a dead entry holds its position like a live
            // one, so a fill can evict the survivor instead; that costs the
            // survivor one miss, never an answer.
            let FieldLookupCacheSlot {
                field_entry,
                field_alternates: _,
                method_entries: [method_first, method_second],
                method_victim: _,
                route_entry,
                string_method_entry,
            } = slot;
            clear_dead(field_entry, heap);
            clear_dead(method_first, heap);
            clear_dead(method_second, heap);
            clear_dead(route_entry, heap);
            clear_dead(string_method_entry, heap);
        }
        for slot in set_field_lookup {
            let SetFieldLookupCacheSlot { entry } = slot;
            clear_dead(entry, heap);
        }
        for slot in tfor_cursor {
            let TforCursorSlot { entry } = slot;
            clear_dead(entry, heap);
        }
    }

    /// Every handle any entry of this runtime names, for tests that check
    /// the weak-processing invariant.
    #[cfg(test)]
    pub(super) fn named_handles(&self) -> Vec<Val> {
        fn push<E: CacheEntry + Copy>(cell: &Cell<Option<E>>, out: &mut Vec<Val>) {
            if let Some(entry) = cell.get() {
                entry.for_each_handle(&mut |val| out.push(val));
            }
        }
        let Self {
            global_lookup,
            field_lookup,
            set_field_lookup,
            tfor_cursor,
            table_key: _,
            table_templates: _,
            reached: _,
        } = self;
        let mut out = Vec::new();
        // Global entries name no handle today; walking them anyway keeps
        // their `CacheEntry` destructuring the one place that decides that.
        for slot in global_lookup {
            let GlobalLookupCacheSlot { entry } = slot;
            push(entry, &mut out);
        }
        for slot in field_lookup {
            let FieldLookupCacheSlot {
                field_entry,
                field_alternates: _,
                method_entries,
                method_victim: _,
                route_entry,
                string_method_entry,
            } = slot;
            push(field_entry, &mut out);
            for cell in method_entries {
                push(cell, &mut out);
            }
            push(route_entry, &mut out);
            push(string_method_entry, &mut out);
        }
        for slot in set_field_lookup {
            let SetFieldLookupCacheSlot { entry } = slot;
            push(entry, &mut out);
        }
        for slot in tfor_cursor {
            let TforCursorSlot { entry } = slot;
            push(entry, &mut out);
        }
        out
    }
}

/// A cache entry's GC handles, enumerated by exhaustive destructuring.
trait CacheEntry {
    fn for_each_handle(&self, f: &mut dyn FnMut(Val));
}

impl CacheEntry for GlobalLookupCacheEntry {
    fn for_each_handle(&self, _: &mut dyn FnMut(Val)) {
        // Indexes the global table, which lives as long as the State and is
        // a GC root, so the entry names no handle that can die; no two
        // contents the table holds share a version (`RESTRICTED_STAMPS` in
        // `global_env.rs`), and a version never resets.
        let Self {
            probe: _,
            builtin: _,
        } = self;
    }
}

impl CacheEntry for FieldLookupCacheEntry {
    fn for_each_handle(&self, f: &mut dyn FnMut(Val)) {
        let Self { table, slot: _ } = self;
        f(Val::table(*table));
    }
}

impl CacheEntry for MethodLookupCacheEntry {
    fn for_each_handle(&self, f: &mut dyn FnMut(Val)) {
        let Self {
            receiver_metatable,
            index_field: _,
            method_table,
            method_slot: _,
        } = self;
        f(Val::table(*receiver_metatable));
        f(Val::table(*method_table));
    }
}

impl CacheEntry for RouteLookupCacheEntry {
    fn for_each_handle(&self, f: &mut dyn FnMut(Val)) {
        // The tables between the two are not named: while the epoch holds
        // they are reachable from `receiver_metatable`.
        let Self {
            receiver_metatable,
            route_epoch: _,
            terminal,
            terminal_slot: _,
            units: _,
        } = self;
        f(Val::table(*receiver_metatable));
        f(Val::table(*terminal));
    }
}

impl CacheEntry for StringMethodCacheEntry {
    fn for_each_handle(&self, f: &mut dyn FnMut(Val)) {
        let Self {
            string_lib,
            slot: _,
        } = self;
        f(Val::table(*string_lib));
    }
}

impl CacheEntry for TforCursorEntry {
    fn for_each_handle(&self, f: &mut dyn FnMut(Val)) {
        // The cursor is re-validated against the control key before use, so
        // a stale one cannot give a wrong result; it is cleared anyway so the
        // invariant holds for every family without a per-family argument.
        let Self { table, index: _ } = self;
        f(Val::table(*table));
    }
}

fn clear_dead<E: CacheEntry + Copy>(cell: &Cell<Option<E>>, heap: &GcHeap) {
    if let Some(entry) = cell.get() {
        let mut live = true;
        entry.for_each_handle(&mut |val| live &= heap.val_is_live(&val));
        if !live {
            cell.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RuntimeCaches;
    use crate::compiler::compile;
    use crate::instr::Instr;

    #[test]
    fn tfor_cursor_slots_are_sequential_and_cap_at_255() {
        let source = (0..256)
            .map(|_| "for _ in pairs(t) do end")
            .collect::<Vec<_>>()
            .join("; ");
        let source = format!("local t = {{}}; {source}");
        let bc = compile(source, None).expect("source compiles");
        let calls: Vec<_> = bc
            .code
            .iter()
            .filter(|inst| inst.opcode() == Instr::OP_TFOR_CALL)
            .collect();

        assert_eq!(calls.len(), 256);
        for (index, inst) in calls.iter().take(255).enumerate() {
            assert_eq!(inst.cache_slot(), Some(index as u8));
        }
        assert_eq!(calls[255].cache_slot(), None);
        assert_eq!(bc.tfor_cursor_slots, 255);
        assert_eq!(RuntimeCaches::new(&bc).tfor_cursor.len(), 255);
    }
}
