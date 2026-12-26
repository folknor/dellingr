//! Runtime cost accounting independent of VM state.

use crate::cost_model::{Charge, CostModel, Costing};

/// Version of the cost model: what `cost_used` a given source produces.
///
/// The version covers everything that decides the cost of identical source
/// under any [`CostModel`]: the units each charge site measures, which charge
/// a piece of work is attributed to, how a charge is admitted against a budget
/// (atomic, or per unit), the default weights, and compiler emission (which
/// opcodes a source compiles to). Moving work from one charge to another
/// needs a bump even when the default costs do not change, because a
/// non-default model prices the two charges differently. A cost fingerprint
/// is this version plus the State's costing (`CostModel::iter` for a metered
/// one); hosts may key stored fingerprints on it. Snapshots require an exact
/// match. `tests/integration/cost/cost_golden.rs` checks a
/// versioned source and native-call fixture against an append-only
/// (version, fingerprint) history, so changing a pinned cost requires a bump.
///
/// Version 1 was the original implicit model. Version 2 charges native string
/// and pattern work in addition to bytecode instructions. Version 3 folds
/// literal arithmetic at compile time (folded operations no longer charge) and
/// charges `string.gmatch` pattern compilation once per iterator rather than
/// once per compilation-cache miss. Version 4 stops folding `^`, so literal
/// exponentiation charges like any other `^` (its result then came from the
/// host libm, which must not be baked into portable bytecode; `^` now uses the
/// deterministic `crmath::pow` and stays unfolded to keep this charge). Version 5 charges
/// opcode work still pending in the dispatch loop's batch when a runtime error
/// (other than budget exhaustion) ends a frame, so `cost_used` after a failed
/// callback counts every executed costed opcode. The table library also runs
/// sequence-library metamethods with their normal execution costs, and
/// output-byte charges change through unsigned NaN formatting and decimal
/// integral `%q` output. Version 6 compiles a `string.gmatch` pattern's
/// leading `^` as a literal byte instead of rewriting it to `%^`, so the
/// iterator's first-call compilation charge for such a pattern is one unit
/// lower. Version 7 is the register VM: a Lua call reserves its whole frame
/// when it is admitted, so a run that reaches `MAX_STACK_SIZE` fails at a
/// different point (and with a different charged prefix) than before. Runs
/// that never reach the stack cap charge exactly as under version 6. Version 8
/// charges one unit for each `rawset` call, like a `TableWrite` opcode, and
/// `string.gsub` rejects an invalid replacement argument before charging for
/// its subject and pattern. Version 9 adopts one rule: the same work costs
/// the same however it is spelled. The registry becomes a schedule of
/// primitive events (arithmetic results, table writes, new tables and array
/// elements, joins, number-to-text and text-to-number conversions, number to
/// byte, substrings, matcher steps, substring-scan comparisons) charged
/// identically by every spelling, plus a published unit for the library
/// functions with no primitive spelling. The numeric `for` step and the
/// `ipairs` advance are adds, global stores are table writes, `..` pays its
/// joins and number conversions, nothing is constant-folded, and the table
/// library pays per write; no byte read or produced is charged except the
/// per-byte unit of `string.upper`, `lower` and `reverse`, a match of the
/// empty pattern is one matcher step, and `string.gmatch`'s first-call
/// pattern charge is gone. Version 10 validates math, `rawset` and pattern
/// function arguments before charging, even at a spent budget. A supplied
/// invalid key still costs a write. Numeric elements of `table.concat` and
/// numeric replacement results and position captures of `string.gsub` pay
/// their rendering even when the append exceeds the string size cap.
/// `table.concat` validates indices before rendering a numeric separator.
/// Raw table shifts and moves pay through a failed store, excluding later
/// writes. Sort pays before reserving its copy, including on growth failure.
pub const COST_MODEL_VERSION: u16 = 10;

/// Debug-only fold cap and charged-site observations.
#[cfg(feature = "cost-fold-cap")]
pub(crate) mod fold_cap {
    use std::cell::{Cell, RefCell};

    // process-global: thread-local test controls isolate concurrent test runs.
    // Outside a `with_cost_fold_cap` scope no cap applies, so the feature
    // alone changes no test's behavior.
    thread_local! {
        static CAP: Cell<u64> = const { Cell::new(u64::MAX) };
        static SITES: RefCell<Option<Vec<(usize, u64)>>> = const { RefCell::new(None) };
    }

    pub(crate) fn cap() -> u64 {
        CAP.get()
    }

    pub(crate) fn record(ip: usize, cost: u64) {
        SITES.with_borrow_mut(|sites| {
            if let Some(sites) = sites {
                sites.push((ip, cost));
            }
        });
    }

    struct Restore {
        cap: u64,
        sites: Option<Vec<(usize, u64)>>,
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            CAP.set(self.cap);
            SITES.set(self.sites.take());
        }
    }

    /// Runs test work with sequence admission ([`super::Fuel::fits`]) seeing
    /// at most `cap` of the balance, returning its accepted opcode charge
    /// sites (instruction cursor and units) in execution order. A cap of 1
    /// refuses every positive-cost sequence, so typed regions, folded leaves,
    /// `..` and multi-event library leaves all take their one-event-at-a-time
    /// paths: the reference arm of the folding differential. Thread-local
    /// controls are restored on return or panic, including nesting.
    #[doc(hidden)]
    pub fn with_cost_fold_cap<T>(cap: u64, work: impl FnOnce() -> T) -> (T, Vec<(usize, u64)>) {
        assert!(cap > 0, "a fold cap must be positive");
        let _restore = Restore {
            cap: CAP.replace(cap),
            sites: SITES.replace(Some(Vec::new())),
        };
        let result = work();
        let sites = SITES.take().expect("the observation scope owns its sites");
        (result, sites)
    }
}

/// What a finite budget still admits: `limit - used`, clamped at 0. A
/// positive charge is admitted exactly when this is above 0.
#[inline(always)]
fn room(limit: i64, used: u64) -> u64 {
    u64::try_from(limit).map_or(0, |limit| limit.saturating_sub(used))
}

/// The live cost balance: one counter every charge site, dispatch and native
/// alike, reads and debits in place, so no charge is ever pending anywhere
/// else. Used cost saturates at `u64::MAX`. For a finite budget the reported
/// remainder subtracts that count from the limit, saturating at `i64::MIN`.
/// A saturated count exhausts any finite budget and still admits count-only
/// charges.
///
/// `fuel` counts down from `cap`, and `used = base + (cap - fuel)`. A rebase
/// (construction, a budget, a snapshot load, any charge that reaches the cold
/// path) sets `base` to the current `used` and `cap` to the balance: the room
/// left for a finite budget, `u64::MAX - used` without one (so fuel reaching 0
/// is exactly `used` saturating at `u64::MAX`), and `u64::MAX` when costing
/// is off. A charge of `w` below the fuel only subtracts; anything else (the
/// crossing charge, a charge at a spent budget, a saturating count) goes
/// through [`Fuel::charge_cold`].
#[derive(Clone, Debug)]
pub(crate) struct Fuel {
    /// Costing is off: raw charges are bypassed, and dispatch never debits
    /// because every effective weight is 0.
    off: bool,
    /// The finite budget's limit. Always `None` when costing is off.
    limit: Option<i64>,
    base: u64,
    cap: u64,
    fuel: u64,
}

impl PartialEq for Fuel {
    fn eq(&self, other: &Self) -> bool {
        (self.off, self.limit, self.used()) == (other.off, other.limit, other.used())
    }
}

impl Eq for Fuel {}

impl Fuel {
    fn at(off: bool, limit: Option<i64>, used: u64) -> Self {
        let cap = match (off, limit) {
            (true, _) => u64::MAX,
            (false, Some(limit)) => room(limit, used),
            (false, None) => u64::MAX - used,
        };
        Self {
            off,
            limit,
            base: used,
            cap,
            fuel: cap,
        }
    }

    /// A balance with nothing used and no budget.
    pub(crate) fn count_only() -> Self {
        Self::at(false, None, 0)
    }

    /// A balance with nothing used against a finite budget of `limit`.
    pub(crate) fn finite(limit: i64) -> Self {
        Self::at(false, Some(limit), 0)
    }

    fn off() -> Self {
        Self::at(true, None, 0)
    }

    /// Everything charged since the last budget reset, saturating.
    #[inline(always)]
    pub(crate) fn used(&self) -> u64 {
        self.base + (self.cap - self.fuel)
    }

    /// Admit one atomic charge of `w`: it completes when the budget has
    /// anything left (crossing it included), and a positive charge at a
    /// spent budget is refused, changing nothing. A zero weight is always
    /// admitted. Off is not bypassed here: dispatch reaches this only with
    /// effective weights, which are all 0 when costing is off.
    #[inline(always)]
    pub(crate) fn charge(&mut self, w: u64) -> bool {
        if w < self.fuel {
            self.fuel -= w;
            true
        } else {
            self.charge_cold(w)
        }
    }

    /// [`Fuel::charge`] when `w` reaches the fuel: the crossing charge, a
    /// refusal at a spent budget, or a count saturating at `u64::MAX`.
    #[cold]
    #[inline(never)]
    fn charge_cold(&mut self, w: u64) -> bool {
        if w == 0 || self.off {
            return true;
        }
        if self.limit.is_some() && self.fuel == 0 {
            return false;
        }
        *self = Self::at(self.off, self.limit, self.used().saturating_add(w));
        true
    }

    /// Whether an ordered sequence of charges summing to `total` all
    /// complete without any of them meeting a spent budget: a total strictly
    /// below the balance leaves something after every event. A zero total
    /// always fits. A site that folds several charges into one debit
    /// ([`Fuel::debit`]) tests this first and otherwise admits them one at a
    /// time, so folding never moves a refusal.
    ///
    /// Strict on purpose. Admitting a sequence whose last positive event
    /// crosses (`fuel > 0 && total - last_positive < fuel`) was considered
    /// and not taken. For an exact sequence (a `..`, a table leaf's events)
    /// the event-by-event fallback runs only when the sequence can spend the
    /// whole balance, so it is the budget's last positive work. The sites
    /// that test an upper bound (a control region's pass bound that counts
    /// arms a pass skips, a plain scan pricing a full needle compare that a
    /// mismatch cuts short) are not helped by a last-event predicate; they
    /// keep their bound, and each says why its repeated miss at the edge is
    /// bounded by the balance. A branching numeric leaf, whose miss was not,
    /// is admitted by the path it took. Every fold site would also have to
    /// carry its sequence's last positive weight, which a region's pass
    /// total does not keep. Under the debug `cost-fold-cap` feature the
    /// balance seen here is capped ([`fold_cap::with_cost_fold_cap`]).
    #[inline(always)]
    pub(crate) fn fits(&self, total: u64) -> bool {
        #[cfg(not(feature = "cost-fold-cap"))]
        let fuel = self.fuel;
        #[cfg(feature = "cost-fold-cap")]
        let fuel = self.fuel.min(fold_cap::cap());
        total == 0 || total < fuel
    }

    /// Debit a sequence total that [`Fuel::fits`] admitted (or any part of
    /// one: an exit's charged prefix).
    #[inline(always)]
    pub(crate) fn debit(&mut self, total: u64) {
        debug_assert!(total == 0 || total < self.fuel, "a folded debit fits");
        self.fuel -= total;
    }

    /// Charges `cost` from a raw source (host `consume_cost`), returning
    /// false when a positive charge is blocked. Admits everything when
    /// costing is off. Library and kernel events never come here: their
    /// weights are effective ones (all 0 when off) and go through
    /// [`Fuel::charge`] or [`Fuel::charge_run`].
    #[inline(always)]
    pub(crate) fn consume(&mut self, cost: u64) -> bool {
        self.off || self.charge(cost)
    }

    /// Admit a run of `n` events of weight `w` with the exact outcome of `n`
    /// consecutive [`Fuel::charge`]s of `w`: on a finite budget the run
    /// stops at the first event that starts with nothing left, the crossing
    /// one completing at its full weight. Returns how many were admitted.
    ///
    /// A run whose total fits ([`Fuel::fits`]) is one debit; only a run the
    /// balance does not cover (or a count saturating, or the debug fold cap)
    /// takes the clipping path, the one place a quotient is computed. `w`
    /// is an effective weight, 0 when costing is off.
    ///
    /// Kernels charge this balance directly, each event as `charge(w)` with
    /// weights they read once. A kernel-local lease (copy the room out,
    /// settle it back on every exit and before any re-entry) was considered
    /// and not taken: the matcher's state is behind a `&mut` across
    /// `match_at`'s native recursion, so the local would be a memory word
    /// too, and it would bring back the deferred settlement the one live
    /// balance removed, owed on every error path.
    #[inline(always)]
    pub(crate) fn charge_run(&mut self, n: u64, w: u64) -> u64 {
        debug_assert!(!self.off || w == 0, "costing off has only zero weights");
        if let Some(total) = n.checked_mul(w)
            && self.fits(total)
        {
            self.debit(total);
            return n;
        }
        self.charge_run_cold(n, w)
    }

    #[cold]
    #[inline(never)]
    fn charge_run_cold(&mut self, n: u64, w: u64) -> u64 {
        if self.off || n == 0 || w == 0 {
            return n;
        }
        // Use the same prefix calculation as kernels that must plan
        // before a fallible operation. Count-only totals can saturate.
        let allowed = n.min(self.admissible(w));
        self.charge(allowed.saturating_mul(w));
        allowed
    }

    /// How many further events of weight `w` ([`Fuel::charge`] each) would
    /// be admitted: `u64::MAX` when nothing can block (off, count-only, a
    /// zero weight), otherwise the events that start with budget left, the
    /// crossing one included. A kernel that batches per-event work reads
    /// this once at its scan boundary to stop exactly where the
    /// event-at-a-time loop would.
    #[inline]
    pub(crate) fn admissible(&self, w: u64) -> u64 {
        if self.off || self.limit.is_none() || w == 0 {
            return u64::MAX;
        }
        self.fuel.div_ceil(w)
    }

    fn remaining(&self) -> i64 {
        self.limit
            .map_or(i64::MAX, |limit| limit.saturating_sub_unsigned(self.used()))
    }
}

/// Owned runtime accounting: the State's fixed costing and its live balance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CostState {
    costing: Costing,
    /// The weights charge sites read: the metered model's, or every weight 0
    /// when costing is off, so a dispatch charge debits nothing either way.
    effective: CostModel,
    /// The one counter. Dispatch reaches it through `State.cost.fuel`.
    pub(crate) fuel: Fuel,
}

impl Default for CostState {
    fn default() -> Self {
        Self::new(Costing::default())
    }
}

impl CostState {
    /// Fresh counters with no budget, under `costing`.
    pub(crate) fn new(costing: Costing) -> Self {
        let (effective, fuel) = match &costing {
            Costing::Metered(model) => (model.clone(), Fuel::count_only()),
            Costing::Off => (CostModel::zero(), Fuel::off()),
        };
        Self {
            costing,
            effective,
            fuel,
        }
    }

    pub(crate) fn costing(&self) -> &Costing {
        &self.costing
    }

    /// The weight charge sites apply to one unit of `charge`: 0 when off.
    #[inline(always)]
    pub(crate) fn weight(&self, charge: Charge) -> u64 {
        u64::from(self.effective.weight(charge))
    }

    /// The cost of `units` units of `charge`, saturating: 0 when off.
    #[inline(always)]
    pub(crate) fn cost(&self, charge: Charge, units: u64) -> u64 {
        self.effective.cost(charge, units)
    }

    /// [`Fuel::fits`] on the live balance.
    #[inline(always)]
    pub(crate) fn fits(&self, total: u64) -> bool {
        self.fuel.fits(total)
    }

    /// Sets a finite budget and zeroes `used`. Refused, changing nothing,
    /// when costing is off.
    pub(crate) fn set_budget(&mut self, limit: i64) -> bool {
        if matches!(self.costing, Costing::Off) {
            return false;
        }
        self.fuel = Fuel::finite(limit);
        true
    }

    pub(crate) fn used(&self) -> u64 {
        self.fuel.used()
    }

    pub(crate) fn remaining(&self) -> i64 {
        self.fuel.remaining()
    }

    pub(crate) fn limit(&self) -> i64 {
        self.fuel.limit.unwrap_or(i64::MAX)
    }

    // Retain the existing snapshot layout, including canonical unbounded sentinels.
    #[cfg(feature = "snapshot")]
    pub(crate) fn snapshot_fields(&self) -> (i64, i64, bool, u64) {
        (
            self.remaining(),
            self.limit(),
            self.fuel.limit.is_some(),
            self.used(),
        )
    }

    /// Rebuild the accounting from snapshot fields, rejecting any combination
    /// the runtime cannot reach: an unconfigured meter must carry the
    /// unbounded sentinels, a configured one must satisfy
    /// `remaining == limit - used` (saturating) with no use against a budget
    /// that started exhausted, and costing that is off has neither a budget
    /// nor any use. The saved `remaining` is validated, then dropped: it is
    /// derived from `limit` and `used`.
    #[cfg(feature = "snapshot")]
    pub(crate) fn from_snapshot(
        costing: Costing,
        remaining: i64,
        limit: i64,
        configured: bool,
        used: u64,
    ) -> Option<Self> {
        let limit = if configured {
            if (limit <= 0 && used != 0) || remaining != limit.saturating_sub_unsigned(used) {
                return None;
            }
            Some(limit)
        } else {
            if remaining != i64::MAX || limit != i64::MAX {
                return None;
            }
            None
        };
        let off = matches!(costing, Costing::Off);
        if off && (limit.is_some() || used != 0) {
            return None;
        }
        let mut state = Self::new(costing);
        state.fuel = Fuel::at(off, limit, used);
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::{CostState, Fuel};
    use crate::cost_model::{Charge, CostModel, Costing};

    #[test]
    fn off_admits_everything_and_counts_nothing() {
        let mut cost = CostState::new(Costing::Off);
        assert!(!cost.set_budget(10));
        assert!(cost.fuel.consume(u64::MAX));
        let w = cost.weight(Charge::TableWrite);
        assert_eq!(cost.fuel.charge_run(9, w), 9);
        assert_eq!(cost.cost(Charge::Add, 5), 0);
        assert_eq!(cost.used(), 0);
        assert_eq!(cost.remaining(), i64::MAX);
    }

    #[test]
    fn metered_charge_meter_uses_the_model_weight() {
        let model = CostModel::default().with(Charge::StringFind, 3);
        let mut cost = CostState::new(Costing::Metered(model));
        assert!(cost.set_budget(7));
        let w = cost.weight(Charge::StringFind);
        assert_eq!(cost.fuel.charge_run(5, w), 3);
        assert_eq!(cost.used(), 9);
        assert_eq!(cost.remaining(), -2);
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_meter_rejects_unreachable_counters() {
        for fields in [
            (0, 0, false, 0),
            (i64::MAX, 0, false, 0),
            (11, 10, true, 0),
            (9, 10, true, 0),
            (10, 10, true, 1),
            (-2, -1, true, 0),
            (-2, -1, true, 1),
            (-1, 0, true, 1),
        ] {
            assert!(
                CostState::from_snapshot(
                    Costing::default(),
                    fields.0,
                    fields.1,
                    fields.2,
                    fields.3
                )
                .is_none()
            );
        }
        // Costing that is off has neither a budget nor any use.
        for fields in [(5, 5, true, 0), (i64::MAX, i64::MAX, false, 1)] {
            assert!(
                CostState::from_snapshot(Costing::Off, fields.0, fields.1, fields.2, fields.3)
                    .is_none()
            );
        }
        assert!(CostState::from_snapshot(Costing::Off, i64::MAX, i64::MAX, false, 0).is_some());
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_meter_roundtrips_crossing_reset_and_saturation() {
        for limit in [
            None,
            Some(i64::MIN),
            Some(-1),
            Some(0),
            Some(1),
            Some(i64::MAX),
        ] {
            let mut cost = CostState::default();
            if let Some(limit) = limit {
                assert!(cost.set_budget(limit));
            }
            for charge in [0, 3, 0, u64::MAX, 1] {
                let accepted = cost.fuel.consume(charge);
                let fields = cost.snapshot_fields();
                let mut restored = CostState::from_snapshot(
                    Costing::default(),
                    fields.0,
                    fields.1,
                    fields.2,
                    fields.3,
                )
                .expect("runtime counters must be restorable");
                assert_eq!(restored.snapshot_fields(), fields);
                assert_eq!(restored.fuel.consume(1), cost.fuel.consume(1));
                assert_eq!(restored.snapshot_fields(), cost.snapshot_fields());
                if !accepted {
                    assert!(cost.remaining() <= 0);
                }
            }
            assert!(cost.set_budget(7));
            assert_eq!(cost.snapshot_fields(), (7, 7, true, 0));
        }
    }

    /// Charge `n` events one at a time - the loop `charge_run` must match.
    fn naive_units(fuel: &mut Fuel, n: u64, unit: u64) -> u64 {
        for admitted in 0..n {
            if !fuel.charge(unit) {
                return admitted;
            }
        }
        n
    }

    #[test]
    fn charge_run_matches_the_event_at_a_time_loop_exactly() {
        for unit in [0u64, 1, 2, 3, 7] {
            for start in [-3i64, 0, 1, 4, 5, 6, 100] {
                for n in [0u64, 1, 4, 5, 6, 50] {
                    // `start` is what remains: `limit - used`.
                    let limit = start + 7;
                    let start_fuel = Fuel::at(false, Some(limit), 7);
                    let mut fuel_a = start_fuel.clone();
                    let mut fuel_b = start_fuel.clone();
                    let batched = fuel_a.charge_run(n, unit);
                    let looped = naive_units(&mut fuel_b, n, unit);
                    let at = format!("unit={unit} start={start} n={n}");
                    assert_eq!(batched, looped, "admitted mismatch at {at}");
                    assert_eq!(fuel_a.used(), fuel_b.used(), "used mismatch at {at}");
                    assert_eq!(fuel_a.fuel, fuel_b.fuel, "balance mismatch at {at}");
                    // `admissible` predicts the loop's stopping point.
                    let admissible = start_fuel.admissible(unit);
                    assert_eq!(looped, n.min(admissible), "admissible mismatch at {at}");
                }
            }
        }
    }

    #[test]
    fn count_only_charges_saturate_used_cost() {
        use crate::vm::State;
        let mut state = State::new();
        state
            .consume_cost(u64::MAX - 1)
            .expect("count-only charges are never blocked");
        state
            .consume_cost(2)
            .expect("count-only charges saturate instead of overflowing");
        assert_eq!(state.cost_used(), u64::MAX);
    }

    #[test]
    fn charge_run_counts_without_a_budget() {
        let mut fuel = Fuel::count_only();
        assert!(fuel.consume(3));
        assert_eq!(fuel.charge_run(9, 1), 9);
        assert_eq!(fuel.used(), 12);
        assert_eq!(fuel.charge_run(2, 3), 2);
        assert_eq!(fuel.used(), 18);
        // A count near saturation admits every event and saturates.
        let mut fuel = Fuel::at(false, None, u64::MAX - 1);
        assert_eq!(fuel.charge_run(2, 1), 2);
        assert_eq!(fuel.used(), u64::MAX);
        let mut fuel = Fuel::count_only();
        assert_eq!(fuel.charge_run(u64::MAX, 3), u64::MAX);
        assert_eq!(fuel.used(), u64::MAX);
    }
}
