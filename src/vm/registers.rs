//! Register forms of the instructions that do more than move values.
//!
//! Every handler works on the registers in place: operands are read from
//! their registers (or the literal pool) and the result is written straight
//! into the destination register. Nothing is copied above the frame. The
//! table and length instructions try an inline fast path, then an outlined
//! resolver that calls nothing (`State::resolve_index`,
//! `State::store_field`, `State::resolve_length`); only when that resolver
//! ends at a function handler, with the call window pushed, does a small
//! outlined call function (`index_call`, `newindex_call`, `len_call`) make
//! the call. The window is the only stack an instruction uses above its
//! frame, and admission reserves room for the largest one
//! (`State::admit_lua_call`), so none of these instructions can fail the
//! stack cap itself.

use std::sync::Arc;

use super::super::error::{ConstructorTableOperation, ErrorKind, InternalFault, TypeError};
use super::caches::TableKeySlot;
use super::frame::Frame;
use super::metamethod::{IndexOutcome, IndexStart};
use super::object::{Captures, Upvalue, UpvalueRef};
use super::{Error, Result, State, Val};
use crate::compiler::UpvalueDesc;
use crate::instr::{ArgCount, CompareOp, Instr, RetCount};
use crate::limits::MAX_TABLE_BATCH_SIZE;
use crate::vm::lua_val::ValKind;

impl State {
    /// The value of upvalue `index` of the running closure, whose capture
    /// list is `upvalues` (`Captures::as_slice` of its frame).
    ///
    /// No closed-cell fast path: the open or closed test has to live
    /// somewhere. Tagging it in the capture ref would make closing update
    /// every alias (sibling closures, inherited captures, running frames),
    /// and a shared descriptor brings back the dependent load it saves. A
    /// stack that can reallocate rules out a pointer cell. What remains is
    /// one well-predicted branch. Loops worth more go to typed regions,
    /// which read and write number captures in their mirror.
    #[inline(always)]
    pub(super) fn upvalue_value(&self, upvalues: &[UpvalueRef], index: u16) -> Val {
        let uv_ref = upvalues[usize::from(index)];
        match self.upvalue_pool.get(uv_ref) {
            Upvalue::Open(stack_idx) => self.stack[*stack_idx],
            Upvalue::Closed(v) => *v,
        }
    }

    /// Write upvalue `index` of the running closure, whose capture list is
    /// `upvalues`.
    #[inline(always)]
    pub(super) fn set_upvalue_value(&mut self, upvalues: &[UpvalueRef], index: u16, val: Val) {
        let uv_ref = upvalues[usize::from(index)];
        match self.upvalue_pool.get_mut(uv_ref) {
            Upvalue::Open(stack_idx) => self.stack[*stack_idx] = val,
            Upvalue::Closed(cell) => *cell = val,
        }
    }

    /// Read global `name` through its lookup cache.
    #[inline(always)]
    pub(super) fn read_global(&self, frame: &Frame, name: u16, cache_slot: Option<u8>) -> Val {
        let cache = frame.runtime.caches.global(cache_slot);
        if let Some(val) = cache.and_then(|cache| self.global_env.read_cached(&self.heap, cache)) {
            return val;
        }
        self.global_env.read(&self.heap, frame.literal(name), cache)
    }

    /// Write register `src` to global `name` through its lookup cache. The
    /// cached store reads the register in place (see
    /// `GlobalEnv::write_cached` for why it takes a reference).
    #[inline(always)]
    pub(super) fn write_global(
        &mut self,
        frame: &Frame,
        name: u16,
        cache_slot: Option<u8>,
        src: usize,
    ) {
        let cache = frame.runtime.caches.global(cache_slot);
        let val = &self.stack[src];
        if let Some(cache) = cache
            && self.global_env.write_cached(&mut self.heap, cache, val)
        {
            return;
        }
        self.global_env
            .write(&mut self.heap, frame.literal(name), *val, cache);
    }

    /// Take a handler's one result off the top into register `dst`.
    #[inline(always)]
    fn pop_into(&mut self, dst: usize) {
        let val = self.pop_val();
        self.stack[dst] = val;
    }

    /// `R[dst] = {...}` from a constructor template. The registers are roots
    /// while the allocator may collect, and the new table goes straight into
    /// its register, as `OP_NEW_TABLE`'s does. Outlined, so the template
    /// table's construction stays out of `Frame::run`.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    #[inline(never)]
    pub(super) fn reg_new_table_template(&mut self, frame: &Frame, dst: usize, template: u16) {
        let prototype = frame.runtime.template(usize::from(template));
        let obj = self.allocator().alloc_table_with_template(prototype);
        self.stack[dst] = Val::table(obj);
    }

    /// `R[dst] = receiver.name`. Only a current own-field cache hit runs in
    /// the dispatch loop; everything else is outlined, so the hit path does
    /// not carry the frame and spills of the lookup ladder. A hint rather
    /// than `inline(always)`: the dev profile ignores it, which keeps the
    /// probe's unshared debug locals out of `Frame::run`, a frame live across
    /// every native re-entry.
    ///
    /// Everything past the hit is one outlined resolver call, which reads
    /// each table once and returns before any handler runs; only a function
    /// handler continues into `index_call`.
    ///
    /// A string receiver (`s:upper()`) always takes that call: its warm hit
    /// is answered by the string-method cache inside the resolver. Answering
    /// it here instead was built at 0661bcb in two placements, the hit-only
    /// read (`get_cached_string_method` without its renew) inlined behind a
    /// string tag test, and the same read as an outlined leaf called before
    /// the resolver. Both grew `Frame::run` on every native level in
    /// release: `index_field` and `string_library_index` 640 to 688 bytes
    /// inlined, 640 to 672 outlined, most other shapes 16 more. No workload
    /// is dominated by string-method dispatch (typed loop regions decline
    /// string receivers, and `patterns` is dominated by matching), so a
    /// saved call does not buy that. A reopen must add no call site or live
    /// value to this arm, such as a hit-only prelude inside `resolve_index`.
    ///
    /// `call_site` is the dispatch cursor. The call function, the one path
    /// that can call out, records it first (`State::record_call_site`); the
    /// same holds for the other table and length handlers below. The record
    /// stays out of this function and out of `Frame::run`: here it tipped
    /// the release build into outlining this function, a call on the hit
    /// path, and inlined into the dispatch loop it grew that frame.
    #[inline]
    pub(super) fn reg_get_field(
        &mut self,
        frame: &Frame,
        inst: Instr,
        dst: usize,
        receiver: Val,
        call_site: usize,
    ) -> Result<()> {
        let cache_slot = inst.cache_slot();
        let key = frame.literal(inst.c());
        if let Some(val) = self.field_cache_hit(frame, receiver, key, cache_slot) {
            self.stack[dst] = val;
            return Ok(());
        }
        let cache = frame.runtime.caches.field(cache_slot);
        match self.resolve_index(receiver, IndexStart::Receiver, key, cache)? {
            IndexOutcome::Value(val) => self.stack[dst] = val,
            IndexOutcome::Call(units) => crate::native_call!(
                "reg_get_field->index_call",
                self.index_call(dst, units, call_site)
            )?,
        }
        Ok(())
    }

    /// Call the `__index` function handler whose window the resolver pushed
    /// and take its result into `dst`, returning the resolver's units
    /// whatever the outcome.
    ///
    /// The handler runs as a nested invocation through `call_unguarded`.
    /// Running it (and the `newindex_call`, `len_call` and generic-for Lua
    /// iterator handlers) as an activation of the calling loop instead, a
    /// continuation, was weighed and refused on 2026-12-01: no measurement
    /// shows the nested invocation costing more than a flat Lua call. The
    /// probe pair `handler_reentry` against `handler_plain` makes the same
    /// six calls per trip, through a function `__index` and a Lua generic-for
    /// iterator against plain Lua calls. An earlier reading of about 6 ns of
    /// 38 per call was the control's handler running as an activation-free
    /// numeric leaf, a path no handler takes; with the handler guarded out of
    /// the leaf plan in both files, bygg measured at 031e829 a warm run of
    /// 33.1 ms nested against 34.2 ms flat, at equal charged cost. The
    /// programs still differ in dispatch shape (the flat one stages operands
    /// and runs a `while` loop), so that is not a tight bound, but nothing
    /// is left to buy that a continuation's new frame kind in the return
    /// path, unwind across continuation boundaries and native-call inventory
    /// changes would pay for. A reopen needs a workload where the nested
    /// path measurably costs, and owes: a generic-for iterator that is a
    /// callable table reaches a Lua closure through `__call`, so selecting
    /// on the iterator's tag alone misses it; the logical native-depth
    /// refusal (replay-visible) must still come before callee resolution,
    /// and the failure boundary must still clear the temporary window and
    /// report at the caller, or error precedence changes. The shape weighed
    /// then: the driver returns to Rust at a per-invocation frame boundary
    /// instead of 1, and a continuation record holds the old boundary, the
    /// destination, the resolver units and the logical native depth.
    #[inline(never)]
    fn index_call(&mut self, dst: usize, units: u32, call_site: usize) -> Result<()> {
        self.record_call_site(call_site);
        let result = crate::native_call!(
            "index_call->call_unguarded",
            self.call_unguarded(ArgCount::Fixed(2), RetCount::Fixed(1))
        );
        self.in_flight.metamethod_depth -= units;
        result?;
        self.pop_into(dst);
        Ok(())
    }

    #[inline]
    fn field_cache_hit(
        &self,
        frame: &Frame,
        receiver: Val,
        key: Val,
        cache_slot: Option<u8>,
    ) -> Option<Val> {
        let cache = frame.runtime.caches.field(cache_slot)?;
        self.get_current_cached_field(receiver.as_table_ptr()?, key, cache)
    }

    /// `R[dst] = R[table][R[key]]`. A plain table, or a raw hit, answers
    /// inline; a raw miss on a table with a metatable continues past the
    /// receiver's lookup it already did, and any other receiver resolves
    /// from the start.
    ///
    /// A string key first tries the site's key-position hint: the position
    /// the key last sat at, checked against the live table and key, so a
    /// sweep over records of one constructor skips the hash probe. Check and
    /// lookup are one table call (`Table::string_get_hinted`): a hint miss
    /// is one string probe that both answers and refills the hint, with no
    /// second dispatch on the storage form and none of the generic key
    /// tests; its raw nil goes straight to the metatable decision. Other
    /// keys take the plain raw lookup and never fetch the slot. Measured on
    /// `column_key` before its hot loop became a typed region (one site, 64
    /// records of a constructor) at about 10 percent of wall, but only with
    /// a value-only read: the key/value pair form gave 2 percent. A site
    /// whose key moves every read (`rekey`) pays the failed check; with the
    /// check and probe as separate calls that was about 4 percent of its
    /// wall in a matched pair.
    ///
    /// It takes the instruction rather than its decoded operands, which
    /// keeps the hint lookup's locals out of `Frame::run` in the dev profile.
    pub(super) fn reg_get_table(
        &mut self,
        frame: &Frame,
        inst: Instr,
        dst: usize,
        base: usize,
        call_site: usize,
    ) -> Result<()> {
        let tbl_val = self.stack[base + inst.b() as usize];
        let key_val = self.stack[base + inst.c() as usize];
        let start = match self.heap.table_of(tbl_val) {
            Some(tbl) => {
                let hint: Option<&TableKeySlot> = if key_val.is_string() {
                    frame.runtime.caches.table_key(inst.cache_slot())
                } else {
                    None
                };
                let val = match hint {
                    Some(hint) => tbl.string_get_hinted(hint, key_val),
                    None => tbl.get(&key_val),
                };
                match tbl.get_metatable() {
                    Some(metatable) if val.is_nil() => IndexStart::AfterRawMiss(metatable),
                    _ => {
                        self.stack[dst] = val;
                        return Ok(());
                    }
                }
            }
            None => IndexStart::Receiver,
        };
        match self.resolve_index(tbl_val, start, key_val, None)? {
            IndexOutcome::Value(val) => self.stack[dst] = val,
            IndexOutcome::Call(units) => crate::native_call!(
                "reg_get_table->index_call",
                self.index_call(dst, units, call_site)
            )?,
        }
        Ok(())
    }

    /// `R[table].name = R[src]`. Only a set-cache hit runs in the dispatch
    /// loop; everything else is one outlined store (`State::store_field`),
    /// and only a `__newindex` function handler continues into
    /// `newindex_call`.
    pub(super) fn reg_set_field(
        &mut self,
        frame: &Frame,
        inst: Instr,
        table: usize,
        src: usize,
        call_site: usize,
    ) -> Result<()> {
        let (name, cache_slot) = (inst.b(), inst.cache_slot());
        let receiver = self.stack[table];
        let val = self.stack[src];
        let key = frame.literal(name);
        let cache = frame.runtime.caches.set_field(cache_slot);
        if !val.is_nil()
            && let Some(ptr) = receiver.as_table_ptr()
            && let Some(cache) = cache
            && self.try_set_field_cached(ptr, key, val, cache)
        {
            return Ok(());
        }
        if let Some(units) = self.store_field(receiver, key, val, cache)? {
            crate::native_call!(
                "reg_set_field->newindex_call",
                self.newindex_call(units, call_site)
            )?;
        }
        Ok(())
    }

    /// Call the `__newindex` function handler whose window the resolver
    /// pushed, returning the resolver's units whatever the outcome.
    #[inline(never)]
    fn newindex_call(&mut self, units: u32, call_site: usize) -> Result<()> {
        self.record_call_site(call_site);
        let result = crate::native_call!(
            "newindex_call->call_unguarded",
            self.call_unguarded(ArgCount::Fixed(3), RetCount::Fixed(0))
        );
        self.in_flight.metamethod_depth -= units;
        result
    }

    /// `R[table][R[key]] = R[src]`. A plain table, or an existing key, is
    /// stored inline; a key absent from a table with a metatable continues
    /// past the lookup that proved it absent.
    pub(super) fn reg_set_table(
        &mut self,
        table: usize,
        key: usize,
        src: usize,
        call_site: usize,
    ) -> Result<()> {
        let key_val = self.stack[key];
        let val = self.stack[src];
        if self.try_insert_table_direct(table, key_val, val)? {
            return Ok(());
        }
        let ptr = self.stack[table]
            .as_table_ptr()
            .expect("the direct store accepted only a table");
        if let Some(units) = self.store_absent_key(ptr, key_val, val)? {
            crate::native_call!(
                "reg_set_table->newindex_call",
                self.newindex_call(units, call_site)
            )?;
        }
        Ok(())
    }

    /// `State::store_new_key` outlined, for the store whose inline lookup
    /// already proved the key absent.
    #[inline(never)]
    fn store_absent_key(
        &mut self,
        ptr: super::object::TablePtr,
        key: Val,
        val: Val,
    ) -> Result<Option<u32>> {
        self.store_new_key(ptr, key, val)
    }

    /// The constructor table in register `table`. Verification proves
    /// register ranges, not value types, so the check stays fallible.
    fn constructor_table(
        &mut self,
        table: usize,
        operation: ConstructorTableOperation,
    ) -> Result<super::table::TableEditor<'_>> {
        let tbl_val = self.stack[table];
        let typ = tbl_val.typ();
        match tbl_val.as_table_ptr() {
            Some(ptr) => Ok(self.heap.edit_table(ptr)),
            _ => Err(Error::internal_fault(
                InternalFault::ConstructorTableMissing {
                    operation,
                    actual: typ,
                },
            )),
        }
    }

    /// A constructor's `name = R[src]`.
    pub(super) fn reg_init_field(
        &mut self,
        frame: &Frame,
        table: usize,
        name: u16,
        src: usize,
    ) -> Result<()> {
        let key = frame.literal(name);
        let val = self.stack[src];
        self.constructor_table(table, ConstructorTableOperation::InitField)?
            .insert(key, val)?;
        Ok(())
    }

    /// A template constructor's `name = R[src]` at its pinned entry.
    pub(super) fn reg_init_field_pinned(
        &mut self,
        frame: &Frame,
        table: usize,
        name: u16,
        src: usize,
        entry: u8,
    ) -> Result<()> {
        let key = frame.literal(name);
        let val = self.stack[src];
        let mut tbl = self.constructor_table(table, ConstructorTableOperation::InitFieldPinned)?;
        if !tbl.init_at_index(usize::from(entry), key, val) {
            tbl.insert(key, val)?;
        }
        Ok(())
    }

    /// A constructor's `[R[key]] = R[src]`.
    pub(super) fn reg_init_index(&mut self, table: usize, key: usize, src: usize) -> Result<()> {
        let key_val = self.stack[key];
        let val = self.stack[src];
        self.constructor_table(table, ConstructorTableOperation::InitIndex)?
            .insert(key_val, val)?;
        Ok(())
    }

    /// Store `count` positional values from `R[table + 1..]` as batch
    /// `batch` of the constructor in `R[table]`.
    pub(super) fn reg_set_list(&mut self, table: usize, count: usize, batch: u16) -> Result<()> {
        let first_key = usize::from(batch) * usize::from(MAX_TABLE_BATCH_SIZE) + 1;
        let tbl_val = self.stack[table];
        let typ = tbl_val.typ();
        let Some(ptr) = tbl_val.as_table_ptr() else {
            return Err(Error::internal_fault(
                InternalFault::ConstructorTableMissing {
                    operation: ConstructorTableOperation::SetList,
                    actual: typ,
                },
            ));
        };
        // Nothing in `set_list` can enter the collector or a callback, so
        // the values are read in place.
        let values = &self.stack[table + 1..table + 1 + count];
        let mut tbl = self.heap.edit_table(ptr);
        tbl.set_list(first_key, values)?;
        Ok(())
    }

    /// The error for a non-number arithmetic operand, the right one checked
    /// first.
    #[cold]
    #[inline(never)]
    pub(super) fn arithmetic_operands_error(&self, lhs: Val, rhs: Val) -> Error {
        let bad = if rhs.as_num().is_none() { rhs } else { lhs };
        self.type_error(TypeError::Arithmetic(bad.typ()))
    }

    /// `R[dst] = #R[src]`.
    pub(super) fn reg_len(&mut self, dst: usize, src: usize, call_site: usize) -> Result<()> {
        let val = self.stack[src];
        if let Some(s) = val.as_string(&self.heap) {
            self.stack[dst] = Val::num(s.len() as f64);
            return Ok(());
        }
        if let Some(tbl) = self.heap.table_of(val)
            && tbl.get_metatable().is_none()
        {
            self.stack[dst] = Val::num(tbl.array_len() as f64);
            return Ok(());
        }
        match self.resolve_length(val)? {
            Some(len) => self.stack[dst] = len,
            None => crate::native_call!("reg_len->len_call", self.len_call(dst, call_site))?,
        }
        Ok(())
    }

    /// Call the `__len` handler whose window `State::resolve_length` pushed
    /// and take its result into `dst`.
    #[inline(never)]
    fn len_call(&mut self, dst: usize, call_site: usize) -> Result<()> {
        self.record_call_site(call_site);
        crate::native_call!(
            "len_call->call_unguarded",
            self.call_unguarded(ArgCount::Fixed(2), RetCount::Fixed(1))
        )?;
        self.pop_into(dst);
        Ok(())
    }

    /// `R[dst] = R[first] .. ... .. R[first + count - 1]`, read from the
    /// registers in place, charged as the `CONCAT` opcode
    /// (`State::concat_values`); `ip` is its cursor.
    pub(super) fn reg_concat(
        &mut self,
        #[cfg(feature = "cost-fold-cap")] ip: usize,
        dst: usize,
        first: usize,
        count: usize,
    ) -> Result<()> {
        #[cfg(not(feature = "cost-fold-cap"))]
        let val = self.concat_values::<true>(first, count)?;
        #[cfg(feature = "cost-fold-cap")]
        let val = self.concat_values::<true>(ip, first, count)?;
        self.stack[dst] = val;
        Ok(())
    }

    /// Compare two values. Ordering forms take numbers or strings; an
    /// incomparable pair (NaN involved) compares false before negation.
    /// Equality forms compare raw.
    #[inline(always)]
    pub(super) fn compare_vals(&self, op: CompareOp, lhs: Val, rhs: Val) -> Result<bool> {
        let Some((target, negate)) = op.ordering() else {
            return Ok((lhs == rhs) == (op == CompareOp::Eq));
        };
        let result = match (lhs.kind(), rhs.kind()) {
            (ValKind::Num(n1), ValKind::Num(n2)) => n1.partial_cmp(&n2).map(|cmp| cmp == target),
            (ValKind::Str(s1), ValKind::Str(s2)) => {
                let cmp = self.heap.get_string(s1).cmp(self.heap.get_string(s2));
                Some(cmp == target)
            }
            _ => {
                return Err(self.error(ErrorKind::TypeError(TypeError::Comparison(
                    lhs.typ(),
                    rhs.typ(),
                ))));
            }
        };
        Ok(result.is_some_and(|result| if negate { !result } else { result }))
    }

    /// `R[dst] = closure of nested function `nested``, capturing its upvalues
    /// from the running frame. The nested function's runtime is resolved
    /// first, the one fallible step, so a refused closure has opened no
    /// upvalue; capturing and allocating cannot fail. Outlined, so the
    /// capture list and runtime handle stay out of `Frame::run`.
    ///
    /// The resolve is a hashed `bytecode_caches` lookup on every closure.
    /// Replacing it with a per-parent child hint was built and measured on
    /// 2026-11-18 (bygg, against a4a0c9a, A B B A): one `Cell<usize>` per
    /// nested chunk in the parent's `RuntimeCaches` holding the child entry's
    /// map position (from `get_full`, or `insert_full` after interning, since
    /// an intern can collect and the sweep compacts the map), trusted only
    /// when the entry there is keyed by the child's address, so the map stays
    /// the only owner and no hint keeps or names a dropped runtime. `closure`
    /// (one hot child, every hint a hit) was flat, 2330 and 2355 ms before
    /// against 2353 and 2342 ms after; `gc_churn` moved 1.3 to 2.0 percent,
    /// inside the layout band. The hashed hit is a negligible share of a
    /// closure creation, so the extra resolve path and per-runtime slice were
    /// not kept. Reopen only for a workload dominated by closure creation
    /// (captureless closures created and not called would be the case that
    /// gives the lookup its largest share), with a same-binary comparison.
    ///
    /// Not creating the closure at all, for a local closure only called
    /// directly (lowering its body into the caller), was weighed on
    /// 2026-11-30 and refused: the allocation here is a collection point
    /// and adds heap pressure, its value stays rooted by the registers it is
    /// written to, and resolving the runtime is a child's first-use effect
    /// (literal interning, saved runtime membership). Dropping any of them
    /// moves collection points, `object_count`, `%p` ids or save contents.
    /// The call's activation is what goes instead: a callee reading only
    /// numbers and number captures runs as a numeric leaf
    /// (`State::try_numeric_leaf`), and a never-written local is captured
    /// by value, so creating its closure opens and closes no shared cell.
    ///
    /// A value capture still takes a pool cell. Storing the value inline in
    /// the capture list was weighed on 2026-12-01 and refused unmeasured: a
    /// `Value` descriptor carries no immutability invariant (the verifier
    /// admits a `SET_UPVAL` on one from a snapshot), and a nested closure
    /// capturing it through `UpvalueDesc::Upvalue` shares the cell, so the
    /// inline form needs a read-only proof over the whole forwarding chain
    /// or promotion to a cell, plus a new `Captures` and save encoding. The
    /// instrumented `closure` probe put `UpvaluePool::alloc` at 2.6 percent,
    /// which bounds neither the saving nor a wall-clock gain; reopen with a
    /// workload whose closures capture by value in churn.
    ///
    /// Each closure takes its own count on its runtime here, and its sweep
    /// releases it. That is an atomic pair per closure lifetime, on top of
    /// each frame's count. A safe way to drop it: a stable slot arena owns
    /// one `Arc<BytecodeRuntime>` per runtime, the bytecode-identity map
    /// still resolves by bytecode, and closures and activation records
    /// carry the slot id. Calls would then make a checked indexed read
    /// instead of a field read, and frames would still clone the owner.
    /// An `IndexMap` position cannot be the id, because the sweep moves
    /// entries. The collector would have to resolve ids when tracing
    /// closures and keep active records, pending allocations,
    /// nested-prototype retention and literal rooting. Snapshots would have
    /// to stay keyed by graph identity. Declined on present evidence. Reopen
    /// if the pair shows up in closure churn (`factory_closure` exercises
    /// it), or if an admission redesign needs stable runtime ids anyway.
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    #[inline(never)]
    pub(super) fn reg_closure(&mut self, frame: &Frame, dst: usize, nested: u16) -> Result<()> {
        let runtime = self.resolve_bytecode_runtime(frame.nested_bytecode(nested))?;
        let identity = Arc::as_ptr(&runtime.bytecode) as usize;
        // The allocation's collection check runs before any capture is
        // built: a value capture's fresh closed cell is rooted by nothing
        // until the closure holds it, so no collection may fall between
        // creating it and publishing the closure. The pending identity keeps
        // the runtime cached across that check, as `alloc_closure` does.
        self.in_flight.pending_bytecode_caches.push(identity);
        self.maybe_collect();
        let pending = self
            .in_flight
            .pending_bytecode_caches
            .pop()
            .expect("pending bytecode cache missing after the collection check");
        debug_assert_eq!(pending, identity);
        let base = frame.stack_bottom;
        let mut self_capture = None;
        // Built straight into the closure's list, in descriptor order: none
        // or one capture allocates nothing, more allocate the shared slice
        // once with no staging buffer. Nothing from here to the store of
        // the closure collects.
        let upvalues = Captures::from_exact(runtime.bytecode.upvalues.iter().map(|desc| {
            match *desc {
                // A local of the running frame, shared while it is open.
                UpvalueDesc::Local(idx) => self.find_or_create_upvalue(base + usize::from(idx)),
                // A local nothing writes after its declaration: its value
                // now, in a cell of its own. The destination register is
                // the closure being created (`local function f` naming
                // itself), filled in once it exists.
                UpvalueDesc::Value(idx) => {
                    let slot = base + usize::from(idx);
                    let cell = self.upvalue_pool.alloc(Upvalue::Closed(self.stack[slot]));
                    if slot == dst {
                        self_capture = Some(*desc);
                    }
                    cell
                }
                // Shared with the running closure.
                UpvalueDesc::Upvalue(idx) => frame.upvalues.as_slice()[usize::from(idx)],
            }
        }));
        let obj = self.heap.no_gc_allocator().alloc_lua_fn(runtime, upvalues);
        let closure = Val::lua_fn(obj);
        if let Some(target) = self_capture {
            // Saved bytecode can repeat Value(dst). Each occurrence needs
            // the new closure, but SET_UPVAL can write each independently.
            let function = self.heap.closure(obj);
            let descriptors = &function.runtime.bytecode.upvalues;
            // bounded: admission caps the list at MAX_UPVALUES
            for (desc, &cell) in descriptors.iter().zip(function.upvalues.as_slice()) {
                if *desc == target {
                    *self.upvalue_pool.get_mut(cell) = Upvalue::Closed(closure);
                }
            }
        }
        self.stack[dst] = closure;
        Ok(())
    }

    /// Copy varargs to `R[dst..]`: exactly `n` padded with nil, or every one,
    /// leaving the top after the last for the consumer that follows.
    pub(super) fn reg_vararg(&mut self, dst: usize, count: RetCount) -> Result<()> {
        // While innermost, the activation owns the arena suffix.
        let start = self
            .in_flight
            .call_stack
            .last()
            .expect("an executing frame has an activation record")
            .vararg_start as usize;
        let available = self.in_flight.vararg_stack.len() - start;
        match count {
            RetCount::Fixed(n) => {
                let n = usize::from(n);
                let copied = n.min(available);
                if copied > 0 {
                    let varargs = &self.in_flight.vararg_stack[start..];
                    self.stack[dst..dst + copied].copy_from_slice(&varargs[..copied]);
                }
                self.stack[dst + copied..dst + n].fill(Val::NIL);
            }
            RetCount::All => {
                self.check_window(dst)?;
                // Replacing the rest of the frame may leave less room than
                // the current stack length suggests. Check the prospective
                // top before changing the live registers.
                let additional = available.saturating_sub(self.stack.len().saturating_sub(dst));
                self.check_stack_space(additional)?;
                self.stack.truncate(dst);
                if available > 0 {
                    let varargs = &self.in_flight.vararg_stack[start..];
                    self.stack.extend_from_slice(varargs);
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "fault-injection"))]
mod tests {
    use std::sync::Arc;

    use super::{RetCount, State, Val};
    use crate::compiler::Bytecode;
    use crate::error::ErrorKind;
    use crate::vm::CallInfo;

    #[test]
    fn refused_open_vararg_growth_preserves_the_live_register_window() {
        let mut state = State::new();
        let original = vec![
            Val::num(10.0),
            Val::num(20.0),
            Val::num(30.0),
            Val::num(40.0),
        ];
        state.stack.clone_from(&original);
        state.in_flight.vararg_stack.extend_from_slice(&[
            Val::num(50.0),
            Val::num(60.0),
            Val::num(70.0),
            Val::num(80.0),
        ]);
        // A real runtime-cache entry, so the record's key resolves.
        let bytecode = Arc::new(Bytecode::default());
        state.push_chunk(&bytecode).expect("push the chunk");
        state.pop_val();
        state.in_flight.call_stack.push(CallInfo {
            code: Arc::as_ptr(&bytecode) as usize,
            ip: 0,
            vararg_start: 0,
            chain: crate::vm::ChainUnits::NONE,
        });
        state.arm_fault_injection(Some(1));

        let error = state
            .reg_vararg(1, RetCount::All)
            .expect_err("the open vararg preflight is refused");

        assert!(matches!(error.kind(), ErrorKind::StackOverflow { .. }));
        assert_eq!(state.stack, original);
        assert_eq!(
            state.finish_fault_injection(),
            vec![crate::FaultEvent {
                site: crate::FaultSite::StackSpace,
                argument: 1,
                eligible: true,
                fired: true,
            }]
        );
    }
}
