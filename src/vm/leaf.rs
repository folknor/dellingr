//! Library leaves: standard-library functions the dispatch loop executes
//! directly when Lua calls them, instead of entering them as Rust callbacks.
//!
//! A leaf is a catalog entry (`lua_std::leaf_of`) whose success path runs no
//! host code and no Lua: a computation on its arguments, or a raw table
//! write (`rawset`, raw `table.insert` and `table.remove`, `table.pack`), or
//! a cut of its own arguments (`select`). It needs
//! none of the callback ABI `invoke_rust_fn` provides (callee-slot removal,
//! frame-bottom and active-function bookkeeping, panic containment, the
//! floating-point environment check at return, result relocation). The
//! callee is recognised by its evaluated value, as generic `for` recognises
//! `next`, so aliases (`local floor = math.floor`), rebinding and replaced
//! library tables need no compile-time reasoning, and a host entry is never a
//! leaf whatever function it calls.
//!
//! Execution is semantically transparent: results, costs, errors and their
//! order, stack-cap refusal points, fault-injection events, collection timing
//! and the random stream are those of the callback. To keep that true:
//!
//! - Anything off a leaf's success path (a missing or ill-typed argument, an
//!   empty `math.random` interval, a `tonumber` base) declines before any side
//!   effect, and the callback runs and raises its own error.
//! - A raw shift uses the callback's admission and storage path, including
//!   on a clipped budget or growth error. A pack commits only when all
//!   its events fit together, otherwise the callback admits them in order.
//! - A committed leaf takes the callback's steps in the callback's order: the
//!   entry interrupt poll `invoke_rust_fn` takes, then its weighted charge
//!   (`State::charge_cost`, or `State::charge_run` for a raw shift's writes;
//!   the poison and environment checks `State::charge` adds cannot fail while
//!   dispatch runs library code), then the computation (except where the
//!   computation is the argument validation itself, `math.min` and
//!   `math.max`'s comparison fold, or a free lookup, `rawget`: both are
//!   pure, so computing first is not observable), then a stack-slot
//!   check at each length the callback pushed at (`check_stack_slot_at`),
//!   then the writes. Its results land where a callback's do, from the
//!   callee's slot, and never need more slots than the call window held.
//! - The arguments stay in place above the callee slot instead of moving
//!   down over it, so the stack is one value longer than the callback's
//!   until the callee slot is reused. Every check the callback makes runs
//!   at the callback's length (`check_stack_slot_at`,
//!   `check_stack_space_at`), and the physical stack never exceeds the
//!   longest the callback's reached, so the stack cap refuses at the same
//!   operation. A value a leaf allocates goes into the callee slot, where it
//!   is rooted beside the arguments, as the callback's push roots it.
//! - Argument guards before the commit may set floating-point status flags
//!   (a NaN key compare, an exact-integer conversion) that the callback,
//!   refused at its entry poll first, would not have; the VM ignores status
//!   flags (`fp_env`), so that is not a difference.
//! - The computations the callbacks and leaves share live once, in the
//!   library (`lua_std::math`).
//!
//! Dedicated guarded library opcodes (Luau's FASTCALL) were weighed against
//! this identity path and not pursued: over it they would skip only the
//! call-site record, the call window and one out-of-line call, and they
//! would change
//! persisted opcode encodings. A `table.insert` or `table.remove` on a table
//! with sequence metamethods stays a callback: it calls Lua.
//!
//! Under the debug-only `disable-inline-caches` feature every leaf declines
//! while cache hits are off, so the inline-cache differential compares leaf
//! execution with the callback path for the whole example corpus.

use super::{Result, State, Val};
use crate::cost_model::Charge;
use crate::lua_std::math;
use crate::numeral::{exact_i64, parse_lua_numeral};
use crate::vm::lua_val::ValKind;

/// A standard-library function the dispatch loop executes directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Leaf {
    Math(math::Operation),
    Type,
    RawEqual,
    RawLen,
    ToNumber,
    RawGet,
    RawSet,
    Select,
    TableInsert,
    TableRemove,
    TablePack,
}

impl State {
    /// If the callee at `idx` (with `num_args` arguments above it and
    /// nothing beyond) is a library leaf, execute it as its callback would.
    /// Returns the result count, with the results from `idx` and the stack
    /// ending after them, or `None`, having changed nothing, when the callee
    /// is not a leaf or its callback must run instead.
    ///
    /// Out of line, catalog recognition included: the callers' frames stay
    /// live across native re-entry when the callee is a callback, so none of
    /// this belongs in them. The callers test only that the callee is a Rust
    /// function first, so a Lua callee pays no call here.
    #[inline(never)]
    pub(super) fn call_leaf(&mut self, idx: usize, num_args: u8) -> Result<Option<u8>> {
        let ValKind::RustFn(function) = self.stack[idx].kind() else {
            return Ok(None);
        };
        let Some(leaf) = crate::lua_std::leaf_of(function) else {
            return Ok(None);
        };
        #[cfg(feature = "disable-inline-caches")]
        if super::caches::hits_disabled() {
            return Ok(None);
        }
        #[cfg(test)]
        if callback_forced() {
            return Ok(None);
        }
        let n = usize::from(num_args);
        debug_assert_eq!(self.stack.len(), idx + 1 + n);
        let arg = |state: &Self, i: usize| (i < n).then(|| state.stack[idx + 1 + i]);
        match leaf {
            Leaf::Math(op) => self.leaf_math(idx, n, op),
            Leaf::Type => self.leaf_type(idx, n),
            Leaf::RawEqual => {
                if n < 2 {
                    return Ok(None);
                }
                let equal = self.stack[idx + 1] == self.stack[idx + 2];
                self.leaf_free_result(idx, Val::boolean(equal))
            }
            Leaf::RawLen => {
                let Some(value) = arg(self, 0) else {
                    return Ok(None);
                };
                let len = if let Some(bytes) = value.as_string(&self.heap) {
                    bytes.len()
                } else if let Some(table) = self.heap.table_of(value) {
                    table.array_len()
                } else {
                    return Ok(None);
                };
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "rawlen reports a length as a Lua number, as its callback does."
                )]
                let len = len as f64;
                self.leaf_free_result(idx, Val::num(len))
            }
            Leaf::ToNumber => {
                let Some(value) = arg(self, 0) else {
                    return Ok(None);
                };
                if arg(self, 1).is_some_and(|value| !value.is_nil()) {
                    return Ok(None);
                }
                // A string is parsed (`TextToNumber`), after the commit; a
                // number or any other value converts for free.
                let string = value.as_string(&self.heap).is_some();
                self.enter_leaf(string.then_some(Charge::TextToNumber))?;
                let result = match value.kind() {
                    ValKind::Num(_) => value,
                    _ => value
                        .as_string(&self.heap)
                        .and_then(parse_lua_numeral)
                        .map_or(Val::NIL, Val::num),
                };
                self.leaf_result(idx, result)?;
                Ok(Some(1))
            }
            Leaf::RawGet => {
                if n < 2 {
                    return Ok(None);
                }
                let Some(table) = self.stack[idx + 1]
                    .as_table_ptr()
                    .map(|ptr| self.heap.table(ptr))
                else {
                    return Ok(None);
                };
                let value = table.get(&self.stack[idx + 2]);
                self.enter_leaf(None)?;
                // The callback replaces its key in place, with no push.
                self.stack[idx] = value;
                self.stack.truncate(idx + 1);
                Ok(Some(1))
            }
            Leaf::RawSet => self.leaf_rawset(idx, n),
            Leaf::Select => self.leaf_select(idx, n),
            Leaf::TableInsert => self.leaf_insert(idx, n),
            Leaf::TableRemove => self.leaf_remove(idx, n),
            Leaf::TablePack => self.leaf_pack(idx, n),
        }
    }

    #[inline(always)]
    fn leaf_math(&mut self, idx: usize, n: usize, op: math::Operation) -> Result<Option<u8>> {
        use math::Failure;

        let (first, second) = match op.evaluate_leaf(self, n, Self::enter_leaf) {
            Ok(numbers) => numbers,
            Err(Failure::Vm(error)) => return Err(error),
            Err(Failure::Number(_) | Failure::Integer(_) | Failure::Empty | Failure::Arity) => {
                return Ok(None);
            }
        };
        // In particular, a refused result push leaves a random draw consumed.
        self.leaf_result(idx, Val::num(first))?;
        if let Some(second) = second {
            self.check_stack_slot_at(idx + 1)?;
            self.push_unchecked(Val::num(second));
            Ok(Some(2))
        } else {
            Ok(Some(1))
        }
    }

    /// A committed leaf's entry: the callback entry's interrupt poll, then
    /// the leaf's one-unit charge, if it has one.
    #[inline(always)]
    fn enter_leaf(&mut self, charge: Option<Charge>) -> Result<()> {
        self.enter_leaf_cost(charge.map_or(0, |charge| self.cost.cost(charge, 1)))
    }

    /// A committed leaf's entry with a weighted `cost` summed over several
    /// one-unit events: the leaf commits only when the whole of it is
    /// admissible (`CostState::fits`), where admitting the sum
    /// at once is what admitting each event in turn would do. Otherwise it
    /// declines, before any side effect, and the callback charges event by
    /// event. `Ok(false)` is that decline. A decline means the events can
    /// spend the whole finite balance, so it happens at most once per
    /// budget (a count saturated at `u64::MAX` and the debug fold cap aside);
    /// committing the leaf when only its last positive event crosses would
    /// save that one callback run and is not done (the reasoning is at
    /// `Fuel::fits`).
    #[inline(always)]
    fn enter_leaf_events(&mut self, cost: u64) -> Result<bool> {
        if !self.cost.fits(cost) {
            return Ok(false);
        }
        self.enter_leaf_cost(cost)?;
        Ok(true)
    }

    #[inline(always)]
    fn enter_leaf_cost(&mut self, cost: u64) -> Result<()> {
        self.poll_interrupt()?;
        if cost != 0 {
            self.charge_cost(cost)?;
        }
        Ok(())
    }

    /// Replace the call window with one result, checking the slot the
    /// callback's push checked.
    #[inline(always)]
    fn leaf_result(&mut self, idx: usize, value: Val) -> Result<()> {
        self.stack.truncate(idx);
        self.check_stack_slot_at(idx)?;
        self.push_unchecked(value);
        Ok(())
    }

    /// Commit a free leaf with one already computed result.
    fn leaf_free_result(&mut self, idx: usize, value: Val) -> Result<Option<u8>> {
        self.enter_leaf(None)?;
        self.leaf_result(idx, value)?;
        Ok(Some(1))
    }

    /// `type`: the name is interned after the window is cut, as the callback
    /// interns it after clearing its frame, so a collection the allocation
    /// triggers sees the same roots.
    fn leaf_type(&mut self, idx: usize, n: usize) -> Result<Option<u8>> {
        if n == 0 {
            return Ok(None);
        }
        let name = self.stack[idx + 1].typ().as_str();
        self.enter_leaf(None)?;
        self.stack.truncate(idx);
        self.check_stack_slot_at(idx)?;
        let value = self.alloc_string(name)?;
        self.push_unchecked(value);
        Ok(Some(1))
    }

    /// `rawset(t, k, v)`: the key goes to the table as given (a first store
    /// under `-0.0` keeps that spelling for iteration), and the editor is
    /// taken after the charge even for a store that changes nothing or
    /// fails to grow, as the callback's `set_table_raw` takes it, so a store
    /// into `_G` moves the watched epoch on both paths.
    fn leaf_rawset(&mut self, idx: usize, n: usize) -> Result<Option<u8>> {
        if n < 3 {
            return Ok(None);
        }
        let table = self.stack[idx + 1];
        let Some(ptr) = table.as_table_ptr() else {
            return Ok(None);
        };
        let (key, value) = (self.stack[idx + 2], self.stack[idx + 3]);
        if key.table_key().is_err() {
            return Ok(None);
        }
        self.enter_leaf(Some(Charge::TableWrite))?;
        self.heap.edit_table(ptr).insert(key, value)?;
        self.stack[idx] = table;
        self.stack.truncate(idx + 1);
        Ok(Some(1))
    }

    /// `select`: the count form pushes one number, checked where the
    /// callback's push is; the index form keeps the suffix of its arguments,
    /// moved down once as the callback's results are, and checks nothing.
    fn leaf_select(&mut self, idx: usize, n: usize) -> Result<Option<u8>> {
        if n == 0 {
            return Ok(None);
        }
        let selector = self.stack[idx + 1];
        let varargs = n - 1;
        if selector
            .as_string(&self.heap)
            .is_some_and(|bytes| bytes.first() == Some(&b'#'))
        {
            self.enter_leaf(None)?;
            #[expect(
                clippy::cast_precision_loss,
                reason = "select reports a count as a Lua number, as its callback does."
            )]
            let count = Val::num(varargs as f64);
            self.leaf_result(idx, count)?;
            return Ok(Some(1));
        }
        let Some(raw) = (match selector.kind() {
            ValKind::Num(x) => exact_i64(x),
            _ => None,
        }) else {
            return Ok(None);
        };
        // At most 254 varargs: the call passed at most 255 arguments.
        let Ok(varargs_u8) = u8::try_from(varargs) else {
            return Ok(None);
        };
        let varargs_i64 = i64::from(varargs_u8);
        let resolved = if raw < 0 { varargs_i64 + raw + 1 } else { raw };
        if raw == 0 || (raw < 0 && resolved < 1) {
            return Ok(None);
        }
        if raw > varargs_i64 {
            self.enter_leaf(None)?;
            self.stack.truncate(idx);
            return Ok(Some(0));
        }
        // 1 <= resolved <= varargs here, so both conversions succeed.
        let (Ok(index), Ok(count)) = (
            usize::try_from(resolved),
            u8::try_from(varargs_i64 - resolved + 1),
        ) else {
            return Ok(None);
        };
        self.enter_leaf(None)?;
        self.stack.copy_within(idx + 1 + index..idx + 1 + n, idx);
        self.stack.truncate(idx + usize::from(count));
        Ok(Some(count))
    }

    /// A position argument as the callbacks' `arg_integer` reads it on
    /// success: a number holding an exact non-negative integer.
    fn exact_position(value: Val) -> Option<usize> {
        let ValKind::Num(x) = value.kind() else {
            return None;
        };
        // A negative integer is not a position: the caller declines.
        let Ok(pos) = usize::try_from(exact_i64(x)?) else {
            return None;
        };
        Some(pos)
    }

    /// The table argument of `table.insert` or `table.remove` when the raw
    /// storage path applies (a table whose metatable, if any, defines none
    /// of `__len`, `__index`, `__newindex`), with its border.
    fn plain_sequence(&self, value: Val) -> Option<(super::object::TablePtr, usize)> {
        let ptr = value.as_table_ptr()?;
        let table = self.heap.table(ptr);
        if self.has_sequence_metafields(table.get_metatable()) {
            return None;
        }
        Some((ptr, table.array_len()))
    }

    /// `table.insert` on the raw path: one storage shift, no pushes.
    fn leaf_insert(&mut self, idx: usize, n: usize) -> Result<Option<u8>> {
        if n != 2 && n != 3 {
            return Ok(None);
        }
        let Some((ptr, len)) = self.plain_sequence(self.stack[idx + 1]) else {
            return Ok(None);
        };
        let pos = if n == 2 {
            len + 1
        } else {
            match Self::exact_position(self.stack[idx + 2]) {
                Some(pos) if (1..=len + 1).contains(&pos) => pos,
                _ => return Ok(None),
            }
        };
        let value = self.stack[idx + n];
        self.enter_leaf((n == 2).then_some(Charge::Add))?;
        self.raw_shift(ptr, pos, len, Some(value))?;
        self.stack.truncate(idx);
        Ok(Some(0))
    }

    /// `table.remove` on the raw path. The callback reserves its result
    /// slot before the removal, with its stack cut to the table alone; the
    /// leaf runs that check at the same length, one below its own.
    fn leaf_remove(&mut self, idx: usize, n: usize) -> Result<Option<u8>> {
        if n == 0 {
            return Ok(None);
        }
        let Some((ptr, len)) = self.plain_sequence(self.stack[idx + 1]) else {
            return Ok(None);
        };
        let pos = match (n > 1).then(|| self.stack[idx + 2]) {
            None => len,
            Some(value) if value.is_nil() => len,
            Some(value) => match Self::exact_position(value) {
                Some(pos)
                    if (len == 0 && pos <= 1) || (len > 0 && (1..=len + 1).contains(&pos)) =>
                {
                    pos
                }
                _ => return Ok(None),
            },
        };
        self.enter_leaf(None)?;
        self.stack.truncate(idx + 2);
        self.check_stack_space_at(idx + 1, 1)?;
        let removed = self.raw_shift(ptr, pos, len, None)?;
        self.stack[idx] = removed;
        self.stack.truncate(idx + 1);
        Ok(Some(1))
    }

    /// `table.pack`: the arguments stay in place and the new table goes to
    /// the callee slot (`State::pack_values`), saving the callback's
    /// argument move.
    fn leaf_pack(&mut self, idx: usize, n: usize) -> Result<Option<u8>> {
        if !self.enter_leaf_events(self.pack_cost(n as u64))? {
            return Ok(None);
        }
        self.pack_values(idx + 1, n, Some(idx))?;
        self.stack.truncate(idx + 1);
        Ok(Some(1))
    }
}

#[cfg(test)]
std::thread_local! {
    /// Test switch: every leaf declines, so the callback runs instead.
    static FORCE_CALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn callback_forced() -> bool {
    FORCE_CALLBACK.get()
}

#[cfg(test)]
mod tests {
    use super::{FORCE_CALLBACK, Val, ValKind};
    use crate::State;
    use crate::instr::{ArgCount, RetCount};
    use crate::vm::table::TableNext;

    struct RestoreCallback(bool);

    impl Drop for RestoreCallback {
        fn drop(&mut self) {
            FORCE_CALLBACK.set(self.0);
        }
    }

    /// Lua that calls each leaf on its success path and off it: wrong and
    /// missing arguments, extra arguments, method calls, tail calls, open
    /// and fixed result counts, aliases and a rebound library table.
    const CASES: &[&str] = &[
        "return math.floor(2.5), math.ceil(-2.5), math.sqrt(2), math.abs(-0.0)",
        "return math.deg(1), math.rad(90), math.sin(1), math.cos(1), math.tan(1)",
        "return math.asin(0.5), math.acos(0.5), math.exp(1)",
        "return math.atan(1), math.atan(1, 2), math.atan(1, nil), math.log(8), math.log(8, 2), math.log(1000, 10), math.log(8, nil)",
        "return math.atan2(1, -1), math.fmod(-5, 3), math.fmod(5, -0.0)",
        "return math.min(3, 1, 2), math.max(3, 1, 2), math.min(0.0, -0.0), math.max(0/0, 1), math.min(1, 0/0)",
        "return math.modf(3.7), math.modf(-1/0), math.modf(-0.0)",
        "local a, b = math.modf(2.5) return a, b",
        "local a = math.modf(2.5) return a",
        "return math.random(), math.random(10), math.random(-3, 3), math.random(5, 5), math.random(2^53, 2^53 + 4)",
        "return type(nil), type(1), type('x'), type({}), type(type), type(print, 1)",
        "local t = {} return rawequal(t, t), rawequal(t, {}), rawequal(1, 1.0), rawequal(nil, nil), rawequal('a', 'a')",
        "return rawlen({1, 2, 3}), rawlen('abcd'), rawlen(setmetatable({1}, {__len = function() return 9 end}))",
        "return tonumber(5), tonumber('0x10'), tonumber(' 12 '), tonumber('z'), tonumber({}), tonumber(nil), tonumber('7', nil)",
        "local t = setmetatable({a = 1}, {__index = function() return 2 end}) return rawget(t, 'a'), rawget(t, 'b'), rawget(t, 'a', 'extra')",
        "local t = {} return rawget(t, t), rawget({[1] = t}, 1) == t",
        "local floor = math.floor local function f(x) return floor(x) end return f(1.5), f(-1.5)",
        "local function f(x) return type(x) end return f(1), f('s')",
        "local m = math math = {floor = function() return 'mine' end} local r = math.floor(1) math = m return r, math.floor(1.5)",
        "local o = {floor = math.floor} return o:floor()",
        "return math.floor()",
        "return math.floor('1')",
        "return math.min()",
        "return math.max(1, 'x')",
        "return math.random(0)",
        "return math.random(3, 1)",
        "return math.random(1.5)",
        "return math.random(1, 2, 3)",
        "return math.atan(1, 'x')",
        "return type()",
        "return rawequal(1)",
        "return rawlen(1)",
        "return tonumber()",
        "return tonumber('10', 2), tonumber('z', 36)",
        "return tonumber(10, 2)",
        "return rawget(1, 1)",
        "return rawget({})",
        "local o = {} o.t = type return o:t(), select('#', o:t())",
        "local t = {} local r = rawset(t, 'a', 1) rawset(t, 1, 2) rawset(t, -0.0, 3) rawset(t, 'a', nil) local k = next(t) return r == t, t.a, t[1], k, 1 / k, rawset(t, 2, 4, 5) == t",
        "local z = {} rawset(z, -0.0, 1) local k = next(z) return 1 / k",
        "rawset(_G, 'leaf_g', 7) local v = leaf_g rawset(_G, 'leaf_g', 8) return v, leaf_g",
        "local p = print local a = type(print) rawset(_G, 'print', false) local b = print rawset(_G, 'print', p) return a, b, print == p",
        "return table.remove(1)",
        "return table.remove({1, 2}, 1.5)",
        "local t = setmetatable({1}, {__newindex = rawset}) table.insert(t, 2) return table.remove(t), #t",
        "local o = {i = table.insert, r = table.remove, s = select} return o:i('bad', 1)",
        "local o = {r = table.remove} return o:r('x')",
        "local o = {s = select} return o.s(o, 1)",
        "local t = setmetatable({}, {__newindex = function() error('no') end}) rawset(t, 'x', 1) return t.x",
        "return rawset({}, nil, 1)",
        "return rawset({}, 0/0, 1)",
        "return rawset({}, 'k')",
        "return rawset(1, 'k', 2)",
        "return select('#'), select('#', 1, nil, 3), select('#x', nil), select(2, 'a', 'b', 'c'), select(-1, 'a', 'b'), select(5, 'a')",
        "local a, b = select(2, 'x', 'y', nil, 'z') local c = select(3, 1, 2) return a, b, c, select(1, nil, nil)",
        "local function f(...) return select('#', ...), select(-2, ...) end return f(1, 2, 3)",
        "local function f(...) return select(2, ...) end return f(1, 2, 3)",
        "return select()",
        "return select(0, 1)",
        "return select(-3, 1)",
        "return select(1.5, 1)",
        "return select('2', 'a', 'b')",
        "local t = {} table.insert(t, 'a') table.insert(t, 1, 'b') table.insert(t, 3, 'c') local r = table.insert(t, 'd') return r, #t, t[1], t[2], t[3], t[4], table.concat(t)",
        "local t = setmetatable({1}, {__tostring = tostring}) table.insert(t, 2) return #t, t[2]",
        "local t = setmetatable({}, {__len = false}) table.insert(t, 1) return rawlen(t)",
        "local t = {1, 2} table.insert(t, 5, 3) return #t",
        "local t = {1, 2} table.insert(t, 0, 3) return #t",
        "local t = {1, 2} table.insert(t, 1.5, 3) return #t",
        "local t = {1, 2} table.insert(t, '1', 3) return #t",
        "return table.insert({})",
        "return table.insert({}, 1, 2, 3)",
        "return table.insert(1, 2)",
        "local t = {1, 2, 3, 4} local a = table.remove(t) local b = table.remove(t, 1) local c = table.remove(t, #t + 1) local d = table.remove(t, nil) return a, b, c, d, #t, t[1]",
        "local t = {[0] = 'x'} return table.remove(t), t[0], table.remove({}), table.remove({}, 0), table.remove({}, 1), table.remove({1}, 1, 'extra')",
        "local function f(t) return table.remove(t) end return f({5, 6})",
        "local t = setmetatable({1, 2}, {__index = function() return 9 end}) return table.remove(t), #t",
        "return table.remove({1}, 3)",
        "return table.remove({}, 2)",
        "return table.remove({1}, 0)",
        "return table.remove({1}, 'x')",
        "return table.remove()",
        "local p = table.pack() local q = table.pack(1, nil, 3) local r = table.pack(nil) return p.n, q.n, q[1], q[2], q[3], #q, r.n, next(table.pack())",
        "local function f(...) return table.pack(...) end local p = f('a', 'b') return p.n, p[1], p[2]",
        "local o = {p = table.pack, s = select, i = table.insert, r = table.remove, w = rawset} local t = {} o:i(1) o.i(t, 2) return o:p(1).n, o.s(1, o), o.r(t), o:w(1, 2) == o",
        "local o = {s = select} return o:s(1)",
        "local o = {i = table.insert} return o:i(1, 2, 3)",
        "return select(1, 1, '1', 'a,b', '', '\\255', nil, 1 + 2^-52)",
        // Keep the target reachable even when a shift or a later call fails.
        "saved = {1, 2, 3} table.insert(saved, 1, 4) return table.remove(saved, 2)",
        "saved = {a = 1} rawset(saved, 'a', nil) return rawset(saved, -0.0, 3)",
        "saved = {} saved.p = table.pack(saved, nil, 'x') return saved.p, saved",
    ];

    // This observer is separate from the one in vm/cache_differential.rs on
    // purpose. That one needs a feature-gated build and compares what a host
    // sees over the corpus: prints, charge sites and save bytes. This one
    // runs in every library test build, under budget and refusal sweeps, and
    // reads table contents, heap counts and fault events directly. It does
    // not compare metatables: no leaf sets one.
    //
    // Assign identities in encounter order within one run. Record a table
    // before visiting its entries so aliases and cycles terminate.
    #[derive(Debug, PartialEq)]
    enum Value {
        Nil,
        Boolean(bool),
        Number(u64),
        String(Vec<u8>),
        RustFn(crate::vm::RustFnId),
        Object(crate::LuaType, usize),
        Table(usize, Vec<(Value, Value)>),
    }

    fn value(state: &State, seen: &mut Vec<Val>, v: Val) -> Value {
        match v.kind() {
            ValKind::Nil => Value::Nil,
            ValKind::Bool(b) => Value::Boolean(b),
            ValKind::Num(n) => Value::Number(n.to_bits()),
            ValKind::Str(ptr) => Value::String(state.heap.get_string(ptr).to_vec()),
            ValKind::RustFn(id) => Value::RustFn(id),
            ValKind::Obj(_) => {
                if let Some(index) = seen.iter().position(|&other| other == v) {
                    return Value::Object(v.typ(), index);
                }
                let index = seen.len();
                seen.push(v);
                let Some(ptr) = v.as_table_ptr() else {
                    return Value::Object(v.typ(), index);
                };
                let table = state.heap.table(ptr);
                let mut entries = Vec::new();
                let mut control = Val::NIL;
                loop {
                    match table.next(&control) {
                        TableNext::Pair(k, item) => {
                            entries.push((value(state, seen, k), value(state, seen, item)));
                            control = k;
                        }
                        TableNext::End => break,
                        TableNext::InvalidKey => panic!("a live key must resume iteration"),
                    }
                }
                Value::Table(table.array_len(), entries)
            }
        }
    }

    #[derive(Debug, PartialEq)]
    struct Observation {
        outcome: Result<Vec<Value>, String>,
        // The retained target and both globals the rawset cases modify.
        globals: [Option<Value>; 3],
        cost: u64,
        next: u64,
        objects: usize,
        strings: usize,
        #[cfg(feature = "fault-injection")]
        events: Vec<crate::FaultEvent>,
    }

    fn observe(
        case: &str,
        forced: bool,
        budget: Option<i64>,
        fault: Option<Option<u32>>,
    ) -> Observation {
        // Leaves decline while inline-cache hits are off; the comparison
        // needs them on.
        let _hits = crate::vm::caches::HitMode::required();
        let _restore = RestoreCallback(FORCE_CALLBACK.replace(forced));
        let mut state = State::new();
        state.set_rng_seed(7);
        let program = crate::Program::compile(case, None).expect("the case compiles");
        state.load(&program).expect("the case loads");
        if let Some(budget) = budget {
            state.set_cost_budget(budget).expect("the State is metered");
        }
        #[cfg(feature = "fault-injection")]
        if let Some(target) = fault {
            state.arm_fault_injection(target);
        }
        #[cfg(not(feature = "fault-injection"))]
        assert!(fault.is_none(), "fault injection is not built");
        let result = state.call(ArgCount::Fixed(0), RetCount::All);
        #[cfg(feature = "fault-injection")]
        let events = {
            let events = state.finish_fault_injection();
            if let Some(Some(target)) = fault {
                assert!(
                    events.iter().any(|event| event.fired),
                    "{case} missed refusal {target}"
                );
            }
            events
        };
        if result.is_err() {
            assert_eq!(state.get_top(), 0, "failed call leaked results: {case}");
        }

        // Keep returns and any surviving writes rooted across a full sweep.
        // Reading raw values adds no Lua work or structural checks.
        state.gc_collect();
        let mut seen = Vec::new();
        let outcome = result
            .map(|()| {
                state
                    .stack
                    .iter()
                    .map(|&v| value(&state, &mut seen, v))
                    .collect()
            })
            .map_err(|error| format!("error {:?}: {error}", error.kind()));
        let globals = ["saved", "leaf_g", "print"].map(|name| {
            state
                .global_env
                .get(&state.heap, name)
                .map(|v| value(&state, &mut seen, v))
        });
        Observation {
            outcome,
            globals,
            cost: state.cost_used(),
            next: state.rng.random_f64().to_bits(),
            objects: state.object_count(),
            strings: state.string_count(),
            #[cfg(feature = "fault-injection")]
            events,
        }
    }

    #[test]
    fn leaves_behave_as_their_callbacks() {
        for case in CASES {
            assert_eq!(
                observe(case, false, None, None),
                observe(case, true, None, None),
                "{case}"
            );
        }
    }

    /// Every budget that runs out somewhere inside a case fails it at the
    /// same operation, with the same cost and stream, on both paths.
    #[test]
    fn leaves_cross_the_budget_where_their_callbacks_do() {
        for case in CASES {
            let cost = i64::try_from(observe(case, true, None, None).cost)
                .expect("case cost fits a budget");
            for budget in 0..=cost {
                assert_eq!(
                    observe(case, false, Some(budget), None),
                    observe(case, true, Some(budget), None),
                    "{case} with budget {budget}"
                );
            }
        }
    }

    #[test]
    fn allocating_leaves_keep_the_callback_roots() {
        let _hits = crate::vm::caches::HitMode::required();
        for pack in [false, true] {
            for leaf in [false, true] {
                let mut state = State::new();
                if pack {
                    state.get_global("table").unwrap();
                    state.push_string("pack").unwrap();
                    state.get_table_raw(1).unwrap();
                    state.remove(1).unwrap();
                } else {
                    state.get_global("type").unwrap();
                }
                state.gc_collect();
                let baseline = state.object_count();
                state.gc_disable_auto();
                state.new_table().unwrap(); // Argument rooted only by the call window.
                state.new_table().unwrap();
                state.pop(1).unwrap(); // Garbage witnesses a collection even for pack.
                assert_eq!(state.object_count(), baseline + 2);

                // Collect before each allocation, including the intern of
                // "n" while the new pack table itself needs a root.
                state.gc_set_threshold(0);
                if leaf {
                    assert_eq!(state.call_leaf(0, 1).unwrap(), Some(1));
                } else {
                    state.call(ArgCount::Fixed(1), RetCount::All).unwrap();
                }
                assert_eq!(state.get_top(), 1);
                // Check before any further allocation or explicit sweep.
                if pack {
                    assert_eq!(state.object_count(), baseline + 2);
                    let packed = state.stack[0].as_table_ptr().unwrap();
                    let first = state.heap.table(packed).get(&Val::num(1.0));
                    let argument = first.as_table_ptr().expect("pack keeps its table argument");
                    assert_ne!(argument, packed);
                    assert_eq!(state.heap.table(argument).array_len(), 0);
                } else {
                    assert_eq!(state.object_count(), baseline);
                    assert_eq!(state.to_bytes(1).unwrap(), b"table");
                }
            }
        }
    }

    #[test]
    fn rawget_reuses_its_window_at_the_cap() {
        use crate::limits::MAX_STACK_SIZE;

        let _hits = crate::vm::caches::HitMode::required();
        let mut state = State::new();
        let base = MAX_STACK_SIZE - 3;
        for leaf in [false, true] {
            state.set_top(isize::try_from(base).unwrap()).unwrap();
            state.get_global("rawget").unwrap();
            state.get_global("_G").unwrap();
            state.push_string("_G").unwrap();
            assert_eq!(state.get_top(), MAX_STACK_SIZE);
            #[cfg(feature = "fault-injection")]
            state.arm_fault_injection(Some(1));
            if leaf {
                assert_eq!(state.call_leaf(base, 2).unwrap(), Some(1));
            } else {
                state.call(ArgCount::Fixed(2), RetCount::All).unwrap();
            }
            #[cfg(feature = "fault-injection")]
            assert!(state.finish_fault_injection().iter().all(|e| !e.eligible));
            assert_eq!(state.get_top(), base + 1);
            state.get_global("_G").unwrap();
            assert!(state.raw_equal(-1, -2));
        }
    }

    /// Every structural refusal (stack-slot checks included) fires at the
    /// same event on both paths and leaves the same error, cost and random
    /// stream: a leaf checks the slots its callback pushed at, in its
    /// order, after the same draws.
    #[cfg(feature = "fault-injection")]
    #[test]
    fn leaves_refuse_where_their_callbacks_do() {
        for case in CASES {
            let baseline = observe(case, true, None, Some(None));
            assert_eq!(observe(case, false, None, Some(None)), baseline, "{case}");
            let eligible = baseline
                .events
                .iter()
                .filter(|event| event.eligible)
                .count();
            for target in 1..=u32::try_from(eligible).expect("few events") {
                assert_eq!(
                    observe(case, false, None, Some(Some(target))),
                    observe(case, true, None, Some(Some(target))),
                    "{case} refused at event {target}"
                );
            }
        }
    }
}
