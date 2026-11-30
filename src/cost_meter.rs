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
/// pattern charge is gone.
pub const COST_MODEL_VERSION: u16 = 9;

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
/// else and every reader sees an exact meter.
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
    /// time, so folding never moves a refusal. Under the debug
    /// `cost-fold-cap` feature the balance seen here is capped
    /// ([`fold_cap::with_cost_fold_cap`]).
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

    /// Charges `cost` from a raw source (host `consume_cost`, a library
    /// charge), returning false when a positive charge is blocked. Admits
    /// everything when costing is off.
    #[inline(always)]
    pub(crate) fn consume(&mut self, cost: u64) -> bool {
        self.off || self.charge(cost)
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

    /// A meter whose unit costs the weight of `charge`.
    pub(crate) fn charge_meter(&mut self, charge: Charge) -> CostMeter<'_> {
        let unit = self.weight(charge);
        self.meter().with_unit(unit)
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

    /// A meter charging raw cost (unit cost 1).
    pub(crate) fn meter(&mut self) -> CostMeter<'_> {
        CostMeter::new(&mut self.fuel)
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

/// Charges native work against the live balance, one unit costing `unit`
/// (the weight of the charge the meter was made for, see
/// [`crate::cost_model`]). [`CostMeter::consume`] charges raw cost and
/// ignores it.
///
/// The meter borrows only the balance, so data-dependent native work stays
/// independent of [`crate::State`].
pub(crate) struct CostMeter<'a> {
    fuel: &'a mut Fuel,
    unit: u64,
}

impl<'a> CostMeter<'a> {
    /// A meter over `fuel` with unit cost 1.
    pub(crate) fn new(fuel: &'a mut Fuel) -> Self {
        Self { fuel, unit: 1 }
    }

    /// This meter with `unit` as the cost of one unit of work.
    pub(crate) fn with_unit(mut self, unit: u64) -> Self {
        self.unit = unit;
        self
    }

    /// Charges `n` units with the exact outcome of `n` consecutive
    /// `consume(unit)` calls: on a finite budget the charge stops at the
    /// first unit that starts with nothing remaining and reports blocked,
    /// leaving `used` exactly where the unit-at-a-time loop would have left
    /// it. This lets scans that charge per comparison batch their accounting
    /// without becoming observably different from the loop they replaced.
    #[inline]
    pub(crate) fn consume_units(&mut self, n: u64) -> bool {
        self.consume_units_admitted(n) == n
    }

    /// [`CostMeter::consume_units`], returning how many of the `n` units
    /// were admitted (all `n` unless the budget blocked one).
    #[inline]
    pub(crate) fn consume_units_admitted(&mut self, n: u64) -> u64 {
        let fuel = &mut *self.fuel;
        if fuel.off || n == 0 || self.unit == 0 {
            return n;
        }
        if fuel.limit.is_none() {
            fuel.charge(n.saturating_mul(self.unit));
            return n;
        }
        if fuel.fuel == 0 {
            return 0;
        }
        // Units that start with budget left: ceil(fuel / unit).
        let allowed = n.min(fuel.fuel.div_ceil(self.unit));
        fuel.charge(allowed.saturating_mul(self.unit));
        allowed
    }

    /// How many further one-unit charges ([`CostMeter::consume_units`] of 1
    /// each) would be admitted: `u64::MAX` when nothing can block (off,
    /// count-only, a zero unit), otherwise the units that start with budget
    /// left, the crossing one included. A kernel that batches per-unit work
    /// reads this to stop exactly where the unit-at-a-time loop would.
    #[inline]
    pub(crate) fn admissible_units(&self) -> u64 {
        if self.fuel.off || self.fuel.limit.is_none() || self.unit == 0 {
            return u64::MAX;
        }
        self.fuel.fuel.div_ceil(self.unit)
    }

    /// Charges `cost`, returning false when a positive charge is blocked.
    ///
    /// Like [`crate::State::consume_cost`], a charge that begins with a
    /// positive remaining budget may cross zero and still succeeds.
    #[inline(always)]
    pub(crate) fn consume(&mut self, cost: u64) -> bool {
        self.fuel.consume(cost)
    }
}

#[cfg(test)]
mod tests {
    use super::{CostMeter, CostState, Fuel};
    use crate::cost_model::{Charge, CostModel, Costing};

    #[test]
    fn off_admits_everything_and_counts_nothing() {
        let mut cost = CostState::new(Costing::Off);
        assert!(!cost.set_budget(10));
        assert!(cost.meter().consume(u64::MAX));
        assert_eq!(
            cost.charge_meter(Charge::TableWrite)
                .consume_units_admitted(9),
            9
        );
        assert_eq!(cost.cost(Charge::Add, 5), 0);
        assert_eq!(cost.used(), 0);
        assert_eq!(cost.remaining(), i64::MAX);
    }

    #[test]
    fn metered_charge_meter_uses_the_model_weight() {
        let model = CostModel::default().with(Charge::StringFind, 3);
        let mut cost = CostState::new(Costing::Metered(model));
        assert!(cost.set_budget(7));
        assert_eq!(
            cost.charge_meter(Charge::StringFind)
                .consume_units_admitted(5),
            3
        );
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
                let accepted = cost.meter().consume(charge);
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
                assert_eq!(restored.meter().consume(1), cost.meter().consume(1));
                assert_eq!(restored.snapshot_fields(), cost.snapshot_fields());
                if !accepted {
                    assert!(cost.remaining() <= 0);
                }
            }
            assert!(cost.set_budget(7));
            assert_eq!(cost.snapshot_fields(), (7, 7, true, 0));
        }
    }

    /// Charge `n` units one at a time - the loop `consume_units` must match.
    fn naive_units(fuel: &mut Fuel, n: u64, unit: u64) -> u64 {
        for admitted in 0..n {
            if !CostMeter::new(fuel).consume(unit) {
                return admitted;
            }
        }
        n
    }

    #[test]
    fn consume_units_matches_the_unit_at_a_time_loop_exactly() {
        for unit in [0u64, 1, 2, 3, 7] {
            for start in [-3i64, 0, 1, 4, 5, 6, 100] {
                for n in [0u64, 1, 4, 5, 6, 50] {
                    // `start` is what remains: `limit - used`.
                    let limit = start + 7;
                    let start_fuel = Fuel::at(false, Some(limit), 7);
                    let mut fuel_a = start_fuel.clone();
                    let mut fuel_b = start_fuel.clone();
                    let batched = CostMeter::new(&mut fuel_a)
                        .with_unit(unit)
                        .consume_units_admitted(n);
                    let looped = naive_units(&mut fuel_b, n, unit);
                    let at = format!("unit={unit} start={start} n={n}");
                    assert_eq!(batched, looped, "admitted mismatch at {at}");
                    assert_eq!(fuel_a.used(), fuel_b.used(), "used mismatch at {at}");
                    assert_eq!(fuel_a.fuel, fuel_b.fuel, "balance mismatch at {at}");
                    // `admissible_units` predicts the loop's stopping point.
                    let mut fuel_c = start_fuel.clone();
                    let admissible = CostMeter::new(&mut fuel_c)
                        .with_unit(unit)
                        .admissible_units();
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
    fn consume_units_counts_without_a_budget() {
        let mut fuel = Fuel::count_only();
        assert!(CostMeter::new(&mut fuel).consume(3));
        assert!(CostMeter::new(&mut fuel).consume_units(9));
        assert_eq!(fuel.used(), 12);
        assert!(CostMeter::new(&mut fuel).with_unit(3).consume_units(2));
        assert_eq!(fuel.used(), 18);
    }
}
