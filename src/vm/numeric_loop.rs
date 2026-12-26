//! Straight-line number arithmetic runs in `f64` locals in two shapes:
//!
//! - **Typed loop regions.** A numeric `for` loop whose body is such
//!   arithmetic runs as one region: the registers the loop touches live in an
//!   `f64` mirror, and each iteration runs its body operations and the loop
//!   step without going back through the dispatch loop. A body may also
//!   branch forward on number comparisons, read elements of loop-invariant
//!   tables, read a record (a table element) per iteration whose number
//!   fields it reads (by name, or by a string key held in a register the
//!   body never writes, `us[i][key]`) and stores, branch on the truthiness
//!   of any of its fields (`if u.alive then`), test a value it never changes
//!   (`if mode == "wrap" then`, decided once per entry: `DecidedTest`), call a
//!   method of that record, and hold
//!   nested numeric loops (`State::run_control_region`). A generic `for`
//!   over the `ipairs` iterator with one or two variables runs as such a
//!   region too, its pass ending in the iterator's step instead of
//!   `FOR_LOOP` (`NumericLoop::recognize_ipairs`, `Head::Ipairs`).
//! - **Numeric leaves.** A Lua function whose code up to its first `RETURN`
//!   is such arithmetic, returning one value or none, runs inside call
//!   dispatch without an activation when its arguments are numbers. Its
//!   body may also read and store string-keyed fields of receiver tables (a
//!   parameter used only as a receiver, or an upvalue), the method shape
//!   `self.count = self.count + n`; such a field leaf runs when every field
//!   is raw present in its table. A leaf may branch forward, on number
//!   comparisons and on a field's truthiness (`if self.alive then`), as
//!   long as every edge reaches that first `RETURN`; it then charges the
//!   path it ran, bounded at admission by the sum over every path (a pure
//!   leaf called from dispatch whose sum does not fit is run and admitted
//!   by the path it took). A loop
//!   region may call either kind,
//!   through a global, an upvalue or a method of a loop-invariant receiver.
//!
//! Both are derived metadata built per State from admitted bytecode (fresh
//! compiles and snapshot loads alike), so nothing here is persisted or
//! admitted by the verifier. The canonical instructions stay in place and
//! remain the fallback: a loop or call the entry checks refuse, and any jump
//! into a body from elsewhere, runs them.
//!
//! Why a loop region is exact, observable boundary by observable boundary:
//!
//! - Types. A body holds only arithmetic, `UNM`, `MOVE`, `LOAD_NUM`,
//!   loop-invariant field reads and calls to numeric leaves, so numbers in
//!   give numbers out, and nothing else runs while the region does: no
//!   other call, allocation or handler, and no store but a number into a
//!   slot already live (a field leaf's, a record's, or a number upvalue's
//!   cell; see the upvalue item below). A record field's truth test and a
//!   decided test's fused upvalue load are the operations that leave a
//!   register holding something other than a number or a record: each
//!   writes the value to the stack as canonical dispatch does, and that
//!   register leaves the mirror's publication until a number write
//!   (`Layout::record_test`, `DecidedTest`). The
//!   only foreign code is the back-edge checkpoint
//!   (`State::poll_gc_checkpoint`), which polls the interrupt and may
//!   collect, and runs no Lua or host code. A guard at entry on every
//!   register read before it is written in one pass of the body and the loop
//!   step therefore proves every read of the whole loop is a number. The
//!   guard reads operands before the destination is marked written, so
//!   `R0 = R0 + k` guards `R0`. The recognizer keeps per-register facts
//!   (written on every path, not cleared by a call, holding a record) over
//!   forward edges, and meets each loop head's facts with those its back
//!   edges carry, scanning again until no head narrows
//!   (`NumericLoop::recognize`), so a read a later iteration makes is
//!   proven as the first's.
//! - Field reads. `GET_UPVAL r u; GET_FIELD r r k` (the scratch register
//!   reused as the destination) and `GET_FIELD d s k` with `s` a register
//!   the body never writes read a receiver that cannot change while the
//!   region runs: nothing in it writes the receiver's upvalue (a body
//!   writing an upvalue reads no receiver through it), a register outside the
//!   mirror or a table field under the read's key (a called field leaf's
//!   and a record's store keys are checked against it at entry, and a
//!   record never replaces a receiver register), a running closure's
//!   upvalues never alias its own
//!   frame's registers, and a collection frees dead objects without
//!   changing a live table's contents (the VM has no weak tables). So the
//!   field is read once at entry, through the site's own field cache as
//!   `GET_FIELD` reads it, and must be a raw present number; anything else
//!   (a miss that would consult a metatable, a non-table receiver, a
//!   non-number) declines the region. The pair's scratch register holds the
//!   table only between its two instructions, and every checkpoint and exit
//!   is at an instruction boundary after it, where it holds the number.
//! - Registers. The stack is brought level with the mirror before the first
//!   back-edge checkpoint and on every exit (loop end, refused charge,
//!   interrupt); the control runner publishes only before a checkpoint
//!   that services the poll flag (`State::run_control_region` says why). Only slots written since entry are published, so a slot
//!   whose first write has not happened yet keeps the value canonical
//!   execution would have left in it. After the first checkpoint every
//!   written slot holds a number on the stack; stale numbers root nothing, so
//!   later checkpoints see the roots canonical execution would, and `%p`
//!   identities and collection timing are unchanged. The stack's numbers
//!   are therefore not canonical execution's bits at a checkpoint, and the
//!   mirror keeps raw NaNs where dispatch canonicalizes each write; neither
//!   is observable (`eval` and `State::publish_captures` say why), and
//!   every published number goes through `Val::num`.
//! - Charges. Each iteration's fixed weights, body operations then
//!   `FOR_LOOP`, are debited in one step when their sum fits the live
//!   balance (`State::cost_fits`: strictly below it, so no charge of the
//!   sequence could meet a spent budget), which leaves `cost_used` exactly
//!   where per-operation charging would. Otherwise the iteration charges
//!   operation by operation, through dispatch's own `Frame::charge_at`, with the cursor naming each
//!   operation before its charge, so a refusal names the same instruction and leaves the same
//!   completed prefix. Zero weights are skipped as dispatch skips them. A
//!   fused field read's two instructions are both free, so no refusal falls
//!   between them.
//! - Calls. A body may call numeric leaves: `GET_GLOBAL r k`, `GET_UPVAL
//!   r u`, or a method lookup `SELF r s k` on a receiver the body never
//!   writes (an upvalue read by the `GET_UPVAL s u` before it, with `s` one
//!   of `SELF`'s destinations, or a register), then `CALL r` with fixed
//!   arguments and zero or one result, nothing else touching `r` (or a
//!   method's receiver copy in `r + 1`) in between. The callee, a method's
//!   receiver and route, and a field leaf's slots are resolved once at
//!   entry (`State::resolve_callees`, which says why each stays valid);
//!   the callee must be a Lua closure with a leaf plan, and the binding
//!   keeps it reachable. Each call runs the leaf on the mirror, a field
//!   leaf reloading and overwriting its slots, writes nil into every
//!   register the call clears up to the frame's top (above `r`, and `r`
//!   too for no result) as a fixed-result call leaves them, and records
//!   its call site. A register read before written must lie below every
//!   cleared one, or the second pass would read that nil. Each call reads
//!   the poll flag first, as its admission would poll, and when the flag
//!   is set, or in a per-operation pass when the leaf's charges might be
//!   refused, the region exits at the `CALL` with the callee back in `r`
//!   and a method's receiver in `r + 1` (installed after the mirror is
//!   published) and canonical dispatch makes the call, so no leaf effect
//!   happens before every one of its charges is admitted. A fast pass adds
//!   the charges of the operations before the exit only. A method of a
//!   record read this pass is looked up on every pass through a cache of
//!   the run, keyed by the record's metatable (`State::run_control_region`
//!   says why each entry stays exact).
//! - A `GET_UPVAL r u` whose register is next read as a number is a number
//!   read once at entry into upvalue `u`'s one mirror slot, and copied from
//!   it at the load's own position. A `SET_UPVAL r u` copies `r` into that
//!   slot, so later reads see the write and an earlier load keeps the old
//!   value. A body that writes an upvalue makes no call (a leaf reads its
//!   own captures, which may be the cell, once at its entry) and reads no
//!   receiver through a written upvalue. The entry requires every written
//!   upvalue to hold a number and to share its cell with no other upvalue
//!   slot of the body. The cell is written back only at the region's exit,
//!   every exit, `Err` included (`State::publish_captures`): it holds a
//!   number throughout, so a checkpoint's collection sees the same roots,
//!   and a running closure's open cells name enclosing frames' registers,
//!   below this frame, so register publication never touches them.
//! - The loop step reads the mirror's controls, which a body may have
//!   written, computes the next value into a temporary, polls on the taken
//!   back edge with the cursor past `FOR_LOOP`, and only then writes the
//!   hidden and visible counters, so an interrupted iteration writes no
//!   counter. A nested loop's `FOR_PREP` and `FOR_LOOP` run the same way
//!   inside the body, its taken back edge polling with the cursor past its
//!   own `FOR_LOOP`.
//! - An `ipairs` region is entered at its body after a taken back edge
//!   from key 1, the state canonical dispatch continues from, and checks
//!   the iterator at its own registers. Its step is `State::ipairs_step`,
//!   the canonical fast step's rule, reading the table live: a yield
//!   writes the key and value to the stack (the control still as the body
//!   left it), polls with the cursor past `TFOR_LOOP`, then moves the
//!   control, as `TFOR_CALL` and `TFOR_LOOP` do; an exhausted table nils
//!   the results and leaves the loop; a step the callback must make (a raw
//!   nil under a metatable, an invalid control) or a value the body reads
//!   as a number that is none resumes canonical dispatch at `TFOR_CALL`,
//!   which only read. The value holds a mirror slot only when the body
//!   names it; otherwise any value goes to the stack. `TFOR_LOOP` is free;
//!   the step's charge is `TFOR_CALL`'s index advance, one `Add` at its
//!   cursor, made once the step is known to complete in the region (a
//!   yield it can take, or exhaustion) and before any result is written, so
//!   a step handed back to `TFOR_CALL` is charged there once. A value the
//!   body uses as a record
//!   (`for _, u in ipairs(us) do u.x = u.x + u.vx end`) is bound afresh
//!   from its stack slot by the pass's first operation (`OpKind::Bind`),
//!   so the record is defined in its own pass like any other and no record
//!   fact crosses the back edge; a value that is no table exits there,
//!   before the pass has run anything.
//!
//! Why a numeric leaf is exact: see `State::try_numeric_leaf`.

use crate::vm::lua_val::ValKind;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::BytecodeRuntime;
use super::MetaName;
use super::Result;
use super::State;
use super::Val;
use super::caches::{FieldLookupCacheEntry, FieldLookupCacheSlot, SetFieldLookupCacheSlot};
use super::eval::FRAME_HEADROOM;
use super::eval_control::IpairsStep;
use super::frame::Frame;
use super::object::{TablePtr, Upvalue};
use super::table::SlotRef;
use crate::compiler::Bytecode;
use crate::cost_meter::CostState;
use crate::cost_model::Charge;
use crate::instr::{ArgCount, ArithOp, ArithOperands, CompareOp, Instr, RetCount};
use crate::limits::{MAX_CALL_DEPTH, MAX_METAMETHOD_DEPTH, MAX_STACK_SIZE};
use crate::numeral::{lua_add, lua_div, lua_modulo, lua_mul, lua_sub};

// Like the charge log, this belongs to one test invocation on one thread.
// Keep the plans installed so the oracle changes neither bytecode nor the
// layout of frames, closures, caches or saved state.
#[cfg(feature = "cost-fold-cap")]
mod paths {
    use std::cell::RefCell;

    use super::{Frame, State};

    type Events = Vec<(&'static str, usize, Option<u32>)>;

    struct Trace {
        regions: bool,
        leaves: bool,
        events: Events,
    }

    // process-global: isolated per thread and restored on unwind.
    thread_local! {
        static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
    }

    struct Restore(Option<Trace>);

    impl Drop for Restore {
        fn drop(&mut self) {
            TRACE.set(self.0.take());
        }
    }

    impl State {
        /// Record each event with its zero-based bytecode PC. Region events
        /// also carry the one-based source line, since PCs repeat across
        /// functions. A pass names its loop step, including a step inside
        /// an enclosing region. A region fallback names the next opcode to
        /// dispatch, a leaf fallback the CALL that needs an activation.
        #[doc(hidden)]
        pub fn with_numeric_paths<T>(
            regions: bool,
            leaves: bool,
            work: impl FnOnce() -> T,
        ) -> (T, Events) {
            let _restore = Restore(TRACE.replace(Some(Trace {
                regions,
                leaves,
                events: Vec::new(),
            })));
            let result = work();
            let trace = TRACE.take().expect("the observation scope owns its trace");
            (result, trace.events)
        }
    }

    pub(super) fn regions() -> bool {
        TRACE.with_borrow(|trace| trace.as_ref().is_none_or(|t| t.regions))
    }

    // Every early return from try_numeric_leaf hands the same CALL to
    // admission. Keep the reason for the capture guard separately visible.
    pub(super) struct Attempt {
        pc: usize,
        pub(super) outcome: &'static str,
    }

    fn call_pc(state: &State) -> usize {
        let caller = state
            .in_flight
            .call_stack
            .last()
            .expect("CALL recorded its Lua caller's next instruction");
        caller.ip - 1
    }

    impl Attempt {
        pub(super) fn begin(state: &State) -> Option<Self> {
            if !TRACE.with_borrow(|trace| trace.as_ref().is_none_or(|t| t.leaves)) {
                return None;
            }
            let pc = call_pc(state);
            record("leaf entry", pc, None);
            Some(Self {
                pc,
                outcome: "leaf fallback",
            })
        }
    }

    impl Drop for Attempt {
        fn drop(&mut self) {
            record(self.outcome, self.pc, None);
        }
    }

    pub(super) fn region_event(event: &'static str, frame: &Frame, pc: usize) {
        record(event, pc, frame.bytecode().line_info.get(pc).copied());
    }

    fn record(event: &'static str, pc: usize, line: Option<u32>) {
        TRACE.with_borrow_mut(|trace| {
            if let Some(trace) = trace {
                trace.events.push((event, pc, line));
            }
        });
    }
}

/// Mirror slots per region or leaf: registers first, then constants. Code
/// touching more is left to canonical dispatch.
const MIRROR_SLOTS: usize = 32;

/// The typed loop regions of one chunk: numeric `for` regions sorted by
/// their `FOR_PREP` pc, and `ipairs` regions sorted by their body's first pc.
#[derive(Debug, Default)]
pub(super) struct NumericLoops {
    loops: Box<[NumericLoop]>,
    ipairs: Box<[NumericLoop]>,
}

#[derive(Debug)]
pub(super) struct NumericLoop {
    /// The pc the region is found by: the `FOR_PREP` of a numeric loop, the
    /// `TFOR_CALL` of an `ipairs` loop, where a pass that leaves the step
    /// to canonical dispatch resumes.
    prep: usize,
    /// The first body instruction, where each pass starts.
    body_pc: usize,
    /// The back edge's pc: `FOR_LOOP`, or `TFOR_LOOP` after the
    /// `TFOR_CALL`. Fused field reads make the body shorter than its
    /// canonical instructions, so this is not `body_pc + ops.len()`.
    step_pc: usize,
    head: Head,
    body: Body,
    /// Entries left to decline after a run that met a method it could not
    /// call on its first pass (`State::run_control_region`): a loop whose
    /// record methods are no leaves would otherwise pay the entry and that
    /// first pass on every entry, for nothing. Declining runs the loop
    /// canonically, which is exact, so this only changes the time taken.
    /// Atomic only so the runtime stays `Sync`; one State's execution is the
    /// only reader and writer.
    backoff: AtomicU8,
}

/// The loop a region's pass ends in.
#[derive(Clone, Copy, Debug)]
enum Head {
    /// `FOR_LOOP` over mirror slots 0 to 3.
    Numeric,
    /// The `ipairs` step and its `TFOR_LOOP` over the generic for's
    /// registers from `base`: the iterator, the table (both on the stack
    /// only, never written by the body), then the control and the key in
    /// mirror slots 0 and 1, then the value when `vars` is 2. The value has
    /// mirror slot `value` when the body names it as a number, and must
    /// then be a number; otherwise it goes to the stack as any value, where
    /// a body using it as a record binds it (`OpKind::Bind`).
    Ipairs {
        base: u16,
        vars: u8,
        value: Option<u8>,
    },
}

/// Entries a region declines after its first pass met a method it could
/// not call.
const BACKOFF_ENTRIES: u8 = 16;

/// A straight-line body over an `f64` mirror.
#[derive(Debug)]
struct Body {
    /// Mirror slot -> frame register, for the register slots. In a loop,
    /// slots 0 to 3 are the controls (start/counter, limit, step, visible
    /// variable).
    registers: Box<[u16]>,
    /// Register slots loaded and checked at entry: read before written.
    guards: u32,
    /// Constant mirror slots and where their values come from, loaded at
    /// entry.
    constants: Box<[(u8, Constant)]>,
    ops: Box<[LoopOp]>,
    /// Each operation's fixed weight at this State's model, with the cursor
    /// (past its canonical instruction) dispatch charges it at.
    charges: Box<[(usize, u64)]>,
    /// The closing instruction's charge: `FOR_LOOP` for a loop, `RETURN`
    /// for a leaf.
    tail: (usize, u64),
    /// Sum of every charge of one pass, saturating; a loop's leaf calls add
    /// their callees' weights at entry.
    weight: u64,
    /// A loop's calls to numeric leaves, in body order. Empty for a leaf.
    calls: Box<[CallSite]>,
    /// A loop's indexed-read receivers, with the pc an exit at each read
    /// resumes canonical dispatch from. Empty for a leaf.
    indexed: Box<[(Receiver, usize)]>,
    /// A loop's record registers, by record id: the frame register and its
    /// mirror slot when the body also writes it as a number. Empty for a
    /// leaf.
    records: Box<[(u16, Option<u8>)]>,
    /// A loop's record field sites, read or stored per iteration on the
    /// table its record register holds. Empty for a leaf.
    record_sites: Box<[RecordSite]>,
    /// A loop's record truth tests, by `RecordTest` operand `c`: the
    /// register the test writes its value to, and that register's mirror
    /// slot when the body also writes it as a number. Empty for a leaf.
    tests: Box<[(u16, Option<u8>)]>,
    /// A loop's decided tests, by `Decided` operand `b`. Empty for a leaf.
    decided: Box<[DecidedTest]>,
    /// A loop's nested numeric loops, by `Prep` order. Empty for a leaf.
    inner: Box<[InnerLoop]>,
    /// A loop's written upvalues: each one's constant mirror slot and
    /// upvalue index, written back to the cell when the region exits
    /// (`State::publish_captures`). Empty for a leaf.
    captures: Box<[(u8, u16)]>,
    /// The body has forward branches, indexed reads, records, nested loops
    /// or method calls on a record, so it runs through
    /// `State::run_control_region` rather than as a straight line.
    control: bool,
    /// The value program a straight-line loop without calls runs on a pass
    /// whose charges were debited at once (`FastPass`). `None` when nothing
    /// in the body is computed from literals alone, or the computed values
    /// would not fit the mirror.
    fast: Option<FastPass>,
    /// Every slot one pass of a straight-line loop without calls writes,
    /// which `written` gains once per pass a fast arm runs. Only such a
    /// body has it: a call body's `Load` and a control body's branch name
    /// no mirror slot in `a`. Zero for any other body, which never reads it.
    writes: u32,
}

/// A straight-line, call-free loop body with every operation whose
/// operands are literals (directly or through registers written from
/// literals earlier in the same pass) evaluated once per region entry
/// instead of once per pass.
///
/// Only a pass whose whole weight was debited at once runs it, and such a
/// pass observes nothing between its start and the back edge: no exit, no
/// individual charge, no poll. So only the register and capture slots at
/// the pass's end must equal what `ops` leaves there, and they do:
/// - `prologue` writes computed mirror slots, numbered after the constant
///   slots, that nothing else writes. Each is one of the body's own
///   operations over literal slots or earlier computed slots, through the
///   same `eval`, so it holds the bits that operation produces on every
///   pass. It runs on the first such pass of an entry, so an entry that
///   only charges per operation computes nothing extra.
/// - `ops` holds every other operation in body order, each reading the
///   slot holding its operand's value at that point: a register written
///   from a literal earlier in the pass is read from that value's slot.
///   No operation is merged, reordered or reassociated, so accumulator
///   updates keep their rounding.
/// - `ops` ends with one copy per register whose last write was folded,
///   from its value's slot, so the back edge reads, publishes and keeps
///   what canonical execution left. Nothing is assumed about a register
///   at a pass's start: the previous pass, the back edge or the entry
///   wrote it.
///
/// The charges are the body's own (`Body::weight`, `Body::record_charges`)
/// and a pass that does not fit runs `Body::ops` with its per-operation
/// charges, so no charge, cursor or refusal moves.
///
/// Control and call bodies (`State::run_control_region`, call passes) and
/// numeric leaves have no value program, on purpose (weighed 2026-12-01):
/// no registered workload spends material time on literal work in such a
/// body (`constants` is the one workload with literal chains, and it is
/// straight-line), and control regions run record bodies near the speed of
/// canonical dispatch, so the literal ops are not where their time goes.
/// Were one built, it owes less than "every register materialized at every
/// segment boundary": a partial exit owes the completed prefix's registers
/// and charges, a collection the canonical root set (published numbers may
/// stay stale through a checkpoint, as they do now), and an admitted leaf
/// has no mid-body handoff. A leaf value program would also need
/// docs/budget.md's per-entry reuse sentence, which names loop regions only,
/// to cover it.
#[derive(Debug)]
struct FastPass {
    prologue: Box<[LoopOp]>,
    ops: Box<[LoopOp]>,
}

impl FastPass {
    fn build(body: &Body) -> Option<Self> {
        if body.control || !body.calls.is_empty() {
            return None;
        }
        let registers = body.registers.len();
        let mut next = registers + body.constants.len();
        // Constant slots holding literals, then computed slots: values fixed
        // for the whole entry.
        let mut fixed = [false; MIRROR_SLOTS];
        // bounded: at most MIRROR_SLOTS constants
        for &(slot, constant) in &body.constants {
            if let Constant::Number(_) = constant {
                fixed[at(slot)] = true;
            }
        }
        // Per register slot, the fixed slot holding its value at this point
        // of the pass, if its last write was folded.
        let mut known: [Option<u8>; MIRROR_SLOTS] = [None; MIRROR_SLOTS];
        let resolve = |known: &[Option<u8>; MIRROR_SLOTS], slot: u8| {
            if usize::from(slot) < registers {
                known[at(slot)].unwrap_or(slot)
            } else {
                slot
            }
        };
        let mut prologue: Vec<LoopOp> = Vec::new();
        let mut ops: Vec<LoopOp> = Vec::new();
        let mut folded = false;
        // bounded: one pass over the region body's operations
        for op in &body.ops {
            let b = resolve(&known, op.b);
            let c = resolve(&known, op.c);
            let unary = matches!(op.kind, OpKind::Copy | OpKind::Unm);
            let foldable = matches!(op.kind, OpKind::Arith(_) | OpKind::Unm | OpKind::Copy)
                && usize::from(op.a) < registers
                && fixed[at(b)]
                && (unary || fixed[at(c)]);
            if !foldable {
                ops.push(LoopOp { b, c, ..*op });
                if usize::from(op.a) < registers {
                    known[at(op.a)] = None;
                }
                continue;
            }
            folded = true;
            let value = if let OpKind::Copy = op.kind {
                b
            } else {
                let c = if unary { b } else { c };
                // The same operation over the same slots computes the same
                // bits, so one computed slot serves both.
                let same = |p: &LoopOp| {
                    let kind = match (p.kind, op.kind) {
                        (OpKind::Arith(x), OpKind::Arith(y)) => x == y,
                        (OpKind::Unm, OpKind::Unm) => true,
                        _ => false,
                    };
                    kind && p.b == b && p.c == c
                };
                match prologue.iter().find(|p| same(p)) {
                    Some(p) => p.a,
                    None => {
                        if next >= MIRROR_SLOTS {
                            return None;
                        }
                        let slot = mirror_slot(next);
                        next += 1;
                        fixed[at(slot)] = true;
                        prologue.push(LoopOp {
                            kind: op.kind,
                            a: slot,
                            b,
                            c,
                        });
                        slot
                    }
                }
            };
            known[at(op.a)] = Some(value);
        }
        if !folded {
            return None;
        }
        // bounded: at most MIRROR_SLOTS registers
        for (slot, value) in known.iter().enumerate().take(registers) {
            if let Some(value) = *value {
                ops.push(LoopOp {
                    kind: OpKind::Copy,
                    a: mirror_slot(slot),
                    b: value,
                    c: value,
                });
            }
        }
        Some(Self {
            prologue: prologue.into_boxed_slice(),
            ops: ops.into_boxed_slice(),
        })
    }
}

/// A numeric `for` nested in a loop body: its `FOR_PREP` and `FOR_LOOP`
/// run as the region's `Prep` and `Step` operations over the same mirror.
#[derive(Clone, Copy, Debug)]
struct InnerLoop {
    /// Mirror slots of its four controls (start/counter, limit, step,
    /// visible variable).
    controls: [u8; 4],
    /// The inner `FOR_LOOP` pc.
    step_pc: usize,
    /// The operation index of the first body operation.
    body: usize,
    /// The operation index of the instruction after the inner `FOR_LOOP`,
    /// where a `Prep` that does not enter goes.
    exit: usize,
}

/// Loops one region may nest inside its own.
const MAX_INNER: usize = 8;

/// Nesting depth of loops inside one region.
const MAX_DEPTH: usize = 4;

/// Scans of one region while its loop-head facts descend to a fixpoint.
const MAX_SCANS: usize = 8;

/// Classes one method-call site on a record may resolve per region run.
const MAX_METHOD_CLASSES: usize = 8;

/// Register facts at one program point, keyed by fact index (one per
/// register the region names, fixed before the solving scans).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Facts {
    /// Written on every path since the region's entry: a read outside it
    /// is guarded at entry.
    must: u64,
    /// Not cleared by a call on any path since its last write.
    safe: u64,
    /// Holds a record defined in this pass on every path.
    rmust: u64,
    /// May hold a record on some path.
    rmay: u64,
}

impl Facts {
    /// The identity of `meet`, for a point no edge has reached yet.
    const TOP: Self = Facts {
        must: u64::MAX,
        safe: u64::MAX,
        rmust: u64::MAX,
        rmay: 0,
    };
    /// The region's entry: nothing written, nothing cleared, no record.
    const ENTRY: Self = Facts {
        must: 0,
        safe: u64::MAX,
        rmust: 0,
        rmay: 0,
    };

    fn meet(self, other: Self) -> Self {
        // An intersection of facts, a union of possibilities.
        Facts {
            must: self.must & other.must,
            safe: self.safe & other.safe,
            rmust: self.rmust & other.rmust,
            rmay: self.rmay | other.rmay,
        }
    }

    /// After a number write of fact `fact`.
    fn wrote(self, fact: usize) -> Self {
        let bit = 1u64 << fact;
        Facts {
            must: self.must | bit,
            safe: self.safe | bit,
            rmust: self.rmust & !bit,
            rmay: self.rmay & !bit,
        }
    }
}

impl Default for Facts {
    fn default() -> Self {
        Facts::ENTRY
    }
}

/// A loop being scanned inside a region: where its back edge goes and the
/// facts its head assumed.
#[derive(Clone, Copy)]
struct OpenLoop {
    index: usize,
    base: u16,
    step_pc: usize,
    head: usize,
    entry: Facts,
}

/// Indexed reads one loop body may make.
const MAX_INDEXED: usize = 8;

/// Record registers one loop body may define.
const MAX_RECORDS: usize = 8;

/// Record field sites one loop body may touch.
const MAX_RECORD_SITES: usize = 16;

/// A field of a loop's record: the record id and the key, shared by every
/// `GET_FIELD`, `SET_FIELD` and `GET_TABLE` of the body naming both.
#[derive(Clone, Copy, Debug)]
struct RecordSite {
    record: u8,
    key: SiteKey,
    /// Some constituent stores to it. Only a literal-keyed site stores.
    store: bool,
}

/// Where a record site's key comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SiteKey {
    /// A key literal (`GET_FIELD`, `SET_FIELD`).
    Literal(u16),
    /// A register the body never writes, holding a string at entry: the
    /// key of a `GET_TABLE d r k` on record `r` (`us[i][key]`). Read only,
    /// never stored through, so it adds no key the region relies on: each
    /// read takes the live slot raw and exits on a miss.
    Register(u16),
}

impl SiteKey {
    /// The literal of a store site's key. A store site is literal-keyed.
    fn literal(self) -> Option<u16> {
        match self {
            SiteKey::Literal(key) => Some(key),
            SiteKey::Register(_) => None,
        }
    }
}

/// Decided tests one loop body may hold.
const MAX_DECIDED: usize = 8;

/// A free raw test of a value the region never changes, decided once per
/// entry (`OpKind::Decided`): `BR_EQ_RS`, `BR_NE_RS`, `BR_EQ_NIL`,
/// `BR_NE_NIL`, `TEST_FALSE` or `TEST_TRUE`, either on a register the body
/// never writes or fused after `GET_UPVAL r u` of an upvalue the body never
/// writes (the `closed_mode` shape, `if mode == "wrap" then`).
///
/// Exact because nothing a region runs can change the tested value: the
/// register goes through the receiver check (`Layout::finish`: never
/// written, cleared, a loop control or a method destination), and the
/// upvalue is no written capture index and, checked at entry, shares its
/// cell with none (`State::decide_tests`), since the mirror holds a written
/// cell's value until the exit. Leaves never write an upvalue, and the
/// back-edge checkpoint runs no Lua or host code. The tests are free and
/// raw (no metamethod, no error), so canonical dispatch would take the
/// same edge on every pass. The fused load's register is a definition: the
/// runner writes the value there on every pass, as `GET_UPVAL` leaves it,
/// and clears its mirror slot's written and published bits as a record
/// truth test does, so every checkpoint and exit sees canonical roots.
#[derive(Clone, Copy, Debug)]
struct DecidedTest {
    source: Receiver,
    test: RawTest,
    /// Form `GET_UPVAL r u; test r`: the register `r` and its mirror slot,
    /// if a number write gave it one.
    register: Option<(u16, Option<u8>)>,
}

/// The raw test a decided operation makes, as the dispatch loop makes it.
#[derive(Clone, Copy, Debug)]
enum RawTest {
    /// `BR_EQ_RS`: jumps unless the value is the string literal.
    EqStr(u16),
    /// `BR_NE_RS`: jumps when the value is the string literal.
    NeStr(u16),
    /// `BR_EQ_NIL`: jumps unless the value is nil.
    EqNil,
    /// `BR_NE_NIL`: jumps when the value is nil.
    NeNil,
    /// `TEST_FALSE`: jumps when the value is falsy.
    False,
    /// `TEST_TRUE`: jumps when the value is truthy.
    True,
}

impl RawTest {
    fn decode(inst: Instr) -> Option<Self> {
        Some(match inst.opcode() {
            Instr::OP_BR_EQ_RS => RawTest::EqStr(inst.b()),
            Instr::OP_BR_NE_RS => RawTest::NeStr(inst.b()),
            Instr::OP_BR_EQ_NIL => RawTest::EqNil,
            Instr::OP_BR_NE_NIL => RawTest::NeNil,
            Instr::OP_TEST_FALSE => RawTest::False,
            Instr::OP_TEST_TRUE => RawTest::True,
            _ => return None,
        })
    }

    /// Whether the test's branch is taken for `value`.
    fn taken(self, value: Val, frame: &Frame) -> bool {
        match self {
            RawTest::EqStr(k) => value != frame.literal(k),
            RawTest::NeStr(k) => value == frame.literal(k),
            RawTest::EqNil => !value.is_nil(),
            RawTest::NeNil => value.is_nil(),
            RawTest::False => !value.truthy(),
            RawTest::True => value.truthy(),
        }
    }
}

/// Calls one loop body may make to numeric leaves.
const MAX_CALLS: usize = 4;

/// A loop body's `GET_GLOBAL r k`, `GET_UPVAL r u` or method lookup into
/// `r`, then its `CALL r` with fixed arguments and zero or one result, made
/// to a numeric leaf read once at entry.
#[derive(Debug)]
struct CallSite {
    callee: Callee,
    /// The function register `r`.
    register: u16,
    /// `r`'s mirror slot, which holds the call's result when it has one.
    slot: u8,
    /// The argument registers' mirror slots, upwards from `r + 1`. A method
    /// call's first, the receiver in `r + 1`, is a placeholder 0.
    args: Box<[u8]>,
    /// Results the call keeps: 0 or 1.
    results: u8,
    /// Mirror slots of the registers the call leaves nil: above `r`, and
    /// `r` itself when it keeps no result.
    above: u32,
    /// The `CALL` pc.
    pc: usize,
    /// The callee load's pc: a method lookup on a record exits there.
    load_pc: usize,
    /// The `Call` operation's index in the body.
    op: usize,
}

impl CallSite {
    /// The first register the call leaves nil.
    fn cleared(&self) -> u16 {
        self.register + u16::from(self.results)
    }
}

#[derive(Clone, Copy, Debug)]
enum Callee {
    Global {
        name: u16,
        cache: Option<u8>,
    },
    Upvalue(u16),
    /// `SELF r s k` (after `GET_UPVAL s u` when the receiver is an upvalue):
    /// method `k` of a loop-invariant receiver table, with the receiver in
    /// `r + 1` as the call's first argument.
    Method {
        receiver: Receiver,
        key: u16,
    },
    /// `SELF r t k` on record register `t`: method `k` of the record this
    /// pass read, resolved per pass through a cache keyed by the record's
    /// metatable (`State::run_control_region`).
    Dynamic {
        record: u8,
        key: u16,
    },
}

impl Callee {
    fn method(self) -> bool {
        matches!(self, Callee::Method { .. } | Callee::Dynamic { .. })
    }

    fn dynamic(self) -> bool {
        matches!(self, Callee::Dynamic { .. })
    }
}

#[derive(Clone, Copy, Debug)]
enum Constant {
    Number(f64),
    /// A loop-invariant own field, read at entry.
    Field {
        receiver: Receiver,
        /// The key's literal index.
        key: u16,
        /// The `GET_FIELD` site's cache slot.
        cache: Option<u8>,
    },
    /// A number upvalue of the running closure, read at entry into one
    /// slot per upvalue. A region's own `SET_UPVAL` writes that slot and
    /// its exit writes the cell back (`State::publish_captures`); nothing
    /// else a region runs writes an upvalue, and a running closure's
    /// upvalues never alias its own frame's registers.
    Upvalue(u16),
}

#[derive(Clone, Copy, Debug)]
enum Receiver {
    Upvalue(u16),
    Register(u16),
}

/// Where a field leaf's receiver table comes from: a parameter register
/// used only as a receiver, or one of the running closure's upvalues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableSource {
    Param(u16),
    Upvalue(u16),
}

/// Most distinct field sites one leaf may touch.
const MAX_FIELD_SITES: usize = 16;

/// A field leaf's sites resolved to live slots, in site order.
type FieldSlots = [Option<(TablePtr, SlotRef)>; MAX_FIELD_SITES];

/// One field a leaf reads or stores: a receiver source and a key literal,
/// shared by every `GET_FIELD` and `SET_FIELD` of the body that names both.
#[derive(Clone, Copy, Debug)]
struct FieldSite {
    source: TableSource,
    /// The key's literal index.
    key: u16,
    /// A constituent `GET_FIELD`'s own-field cache slot, if any.
    read_cache: Option<u8>,
    /// A constituent `SET_FIELD`'s set cache slot, if any.
    set_cache: Option<u8>,
    /// Some constituent reads it as a number, so it must hold one at entry.
    /// A site only truth-tested may hold any value, but must be raw present
    /// as every site must.
    number: bool,
    /// Some constituent stores to it, so its key must not be `__index`.
    store: bool,
}

/// How a leaf constituent uses its field site.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SiteUse {
    /// `GET_FIELD` read as a number.
    Number,
    /// `GET_FIELD` read only for its truthiness.
    Truth,
    /// `SET_FIELD` of a number.
    Store,
}

/// Operations a leaf with forward branches may hold: its runners report
/// the operations a call ran as one bit each.
const MAX_CONTROL_LEAF_OPS: usize = 64;

#[derive(Clone, Copy, Debug)]
struct LoopOp {
    kind: OpKind,
    /// Destination mirror slot (always a register slot).
    a: u8,
    b: u8,
    c: u8,
}

#[derive(Clone, Copy, Debug)]
enum OpKind {
    Arith(ArithOp),
    Unm,
    /// `MOVE`, `LOAD_NUM` and invariant field reads (from a constant slot).
    Copy,
    /// The callee load of call site `b`: writes no mirror slot.
    Load,
    /// Call site `b`, its result into slot `a`.
    Call,
    /// A field leaf's read of field site `b` into slot `a`.
    Read,
    /// A field leaf's store of slot `c` into field site `b`: writes no
    /// mirror slot.
    Store,
    /// A field leaf's `GET_FIELD d s k; TEST_FALSE d` (`false`) or
    /// `TEST_TRUE d` (`true`): when the live value of field site `b` has
    /// the given truthiness, continue at operation index `a`. Writes no
    /// mirror slot; `d` is left unreadable (`Layout::truth_test`).
    Test(bool),
    /// A loop's forward compare-branch: when `b` compared with `c` is
    /// false, continue at operation index `a`. Writes no mirror slot.
    Branch(CompareOp),
    /// A loop's forward `JMP` to operation index `a`. Writes no mirror slot.
    Jump,
    /// A loop's raw read of indexed receiver `b` at the key in slot `c`
    /// into slot `a`, exiting to canonical dispatch unless it is a number.
    Index,
    /// A loop's raw read of indexed receiver `b` at the key in slot `c`
    /// into record `a`, exiting to canonical dispatch unless it is a table.
    /// Writes no mirror slot.
    Record,
    /// An `ipairs` body's first operation when the body uses the value as a
    /// record: binds record `a` to the table the step left in the value
    /// register on the stack, exiting to canonical dispatch at the body's
    /// first instruction unless it is a table. Free, and writes no mirror
    /// slot, so the record is defined in its own pass and no record fact
    /// rides the back edge.
    Bind,
    /// A loop's raw read of record site `b` into slot `a`, exiting to
    /// canonical dispatch unless it is a live number.
    RecordRead,
    /// A loop's `GET_FIELD d r k; TEST_FALSE d` (`false`) or `TEST_TRUE d`
    /// (`true`) on record site `b`: writes the live value, of any type, to
    /// register `d` on the stack (`Body::tests[c]`), and when it has the
    /// given truthiness continues at operation index `a`. A key not live in
    /// the record exits to canonical dispatch at the `GET_FIELD`, which
    /// answers the miss. Writes no mirror slot: `d`'s, if it has one, stops
    /// being the value to publish (`Layout::record_test`).
    RecordTest(bool),
    /// A loop's decided test `b` (`Body::decided`): writes the fused load's
    /// value to its register on the stack, if it has one, and continues at
    /// operation index `a` when the entry found the branch taken. Writes no
    /// mirror slot.
    Decided,
    /// A loop's store of slot `c` into the live slot of record site `b`,
    /// exiting to canonical dispatch before its charge when the key is not
    /// live there. Writes no mirror slot.
    RecordStore,
    /// A nested loop's `FOR_PREP`, of inner loop `b`.
    Prep,
    /// A nested loop's `FOR_LOOP`, of inner loop `b`: a taken back edge
    /// polls and continues at the inner body.
    Step,
}

/// What a scan admits besides arithmetic.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// A loop body: invariant field reads read at entry, and calls to
    /// numeric leaves.
    Region,
    /// A function body: field reads and stores on receiver tables, executed
    /// in place.
    Leaf,
}

impl NumericLoops {
    /// Find every numeric loop of `bytecode` that qualifies as a region,
    /// with fixed weights from `cost`, which a State fixes when it is built.
    pub(super) fn new(bytecode: &Bytecode, cost: &CostState) -> Self {
        let code = &bytecode.code;
        let mut loops = Vec::new();
        let mut ipairs = Vec::new();
        // bounded: one pass over the bytecode during region plan construction
        for (pc, inst) in code.iter().enumerate() {
            if inst.opcode() == Instr::OP_FOR_PREP
                && let Some(region) = NumericLoop::recognize(bytecode, pc, cost)
            {
                loops.push(region);
            } else if inst.opcode() == Instr::OP_TFOR_CALL
                && let Some(region) = NumericLoop::recognize_ipairs(bytecode, pc, cost)
            {
                ipairs.push(region);
            }
        }
        ipairs.sort_by_key(|region| region.body_pc);
        Self {
            loops: loops.into_boxed_slice(),
            ipairs: ipairs.into_boxed_slice(),
        }
    }

    /// The `ipairs` region whose body starts at `body`: the cursor a taken
    /// `TFOR_LOOP` leaves, and one loop's alone, since a body starts where
    /// its loop's back edge goes.
    #[inline]
    pub(super) fn get_ipairs(&self, body: usize) -> Option<&NumericLoop> {
        match self
            .ipairs
            .binary_search_by_key(&body, |region| region.body_pc)
        {
            Ok(index) => Some(&self.ipairs[index]),
            Err(_) => None,
        }
    }

    #[inline]
    pub(super) fn get(&self, prep: usize) -> Option<&NumericLoop> {
        if self.loops.is_empty() {
            return None;
        }
        match self.loops.binary_search_by_key(&prep, |region| region.prep) {
            Ok(index) => Some(&self.loops[index]),
            Err(_) => None,
        }
    }
}

/// Builds a body's mirror layout.
#[derive(Default)]
struct Layout {
    registers: Vec<u16>,
    constants: Vec<Constant>,
    /// The literal index of each `Number` constant, for sharing.
    number_ids: Vec<Option<u16>>,
    /// Slots some instruction of the body writes, on any path.
    written: u32,
    /// Registers the facts are kept for, by fact index. A region's are
    /// fixed by a first scan before the solving scans
    /// (`NumericLoop::recognize`), so a fact exists before the
    /// instruction that first names its register.
    facts: Vec<u16>,
    /// The layout was seeded by an earlier scan: no new register, fact or
    /// record may appear.
    frozen: bool,
    /// The facts at the instruction being scanned.
    cur: Facts,
    /// The instruction being scanned is reached only by a jump: the one
    /// before it does not fall through.
    dead: bool,
    /// Meet of incoming edges by target. A skipped fused half stays here
    /// until the end of the scan and refuses the plan.
    pending: BTreeMap<usize, Facts>,
    /// Loop heads (the pc after a `FOR_PREP`) with the facts their back
    /// edges were found to carry, kept across scans.
    heads: Vec<(usize, Facts)>,
    /// A back edge carried facts its head did not assume: scan again.
    restart: bool,
    /// The facts the region's own head assumed.
    outer_entry: Facts,
    /// Mirror slots, from 0, holding the region's own loop controls: four
    /// for a numeric `for`, two (control and key) for `ipairs`.
    head_slots: usize,
    /// The region's runner follows paths (`State::run_control_region`)
    /// whatever its body holds: an `ipairs` step can leave the loop.
    force_control: bool,
    /// Loops open at the instruction being scanned, innermost last.
    loops: Vec<OpenLoop>,
    /// Nested loops, by `Prep` order.
    inner: Vec<InnerLoop>,
    /// Registers any operation writes on any path: a number write, a record
    /// read, a method lookup's two destinations, a loop's controls.
    wrote: Vec<u16>,
    /// The lowest register any call clears.
    min_cleared: Option<u16>,
    /// Registers some record read of the body defines, by record id.
    records: Vec<u16>,
    record_sites: Vec<RecordSite>,
    /// The destination register of each record truth test, by test index.
    tests: Vec<u16>,
    /// Decided tests: the tested source, the test, and a fused load's
    /// register.
    decided: Vec<(Receiver, RawTest, Option<u16>)>,
    /// The operation index each scanned instruction starts, by pc.
    op_at: Vec<(usize, usize)>,
    /// Branch and jump operations with their target pcs, resolved to
    /// operation indices when the scan ends.
    jumps: Vec<(usize, usize)>,
    /// Indexed-read receivers and their exit pcs.
    indexed: Vec<(Receiver, usize)>,
    guards: u32,
    /// Registers read as field receivers; the body must never write them.
    receivers: Vec<u16>,
    ops: Vec<LoopOp>,
    charges: Vec<(usize, u64)>,
    calls: Vec<CallSite>,
    /// A callee loaded into its register and not yet called: no other
    /// operation may touch that register in between, and no edge may
    /// leave, enter or cross the interval.
    loading: Option<(u16, Callee)>,
    /// The loading operation's index and pc.
    loading_at: (usize, usize),
    /// Registers a method lookup writes (`SELF`'s function register and
    /// receiver copy): a field or indexed receiver must not be one.
    method_writes: Vec<u16>,
    /// A leaf's registers whose reaching definition is a table, with its
    /// source. A numeric read of one refuses the plan.
    tables: Vec<(u16, TableSource)>,
    /// A leaf's field sites.
    sites: Vec<FieldSite>,
    /// Upvalues a loop body writes (`SET_UPVAL`), each held in its
    /// `Constant::Upvalue` slot.
    capture_writes: Vec<u16>,
    /// None in the all-receiver scan. In a mixed leaf, one flag per pc.
    receiver_loads: Option<Vec<bool>>,
}

impl Layout {
    fn full(&self) -> bool {
        self.registers.len() + self.constants.len() >= MIRROR_SLOTS
    }

    /// A layout seeded with the registers, facts and records of an earlier
    /// scan of the same body, and the loop-head facts found so far.
    fn seeded(seed: Option<(Vec<u16>, Vec<u16>, Vec<u16>)>, heads: Vec<(usize, Facts)>) -> Self {
        let mut layout = Layout {
            heads,
            ..Layout::default()
        };
        if let Some((registers, facts, records)) = seed {
            layout.registers = registers;
            layout.facts = facts;
            layout.records = records;
            layout.frozen = true;
        }
        layout
    }

    fn register(&mut self, register: u16) -> Option<u8> {
        if let Some(slot) = self.registers.iter().position(|&r| r == register) {
            return Some(mirror_slot(slot));
        }
        if self.frozen || self.full() {
            return None;
        }
        self.registers.push(register);
        Some(mirror_slot(self.registers.len() - 1))
    }

    /// `register`'s fact index.
    fn fact(&mut self, register: u16) -> Option<usize> {
        if let Some(fact) = self.facts.iter().position(|&r| r == register) {
            return Some(fact);
        }
        if self.frozen || self.facts.len() >= 64 {
            return None;
        }
        self.facts.push(register);
        Some(self.facts.len() - 1)
    }

    /// `register` now holds something other than a record or a number: its
    /// record facts die, and it counts as written for the receiver check.
    fn overwritten(&mut self, register: u16) -> Option<()> {
        let bit = 1u64 << self.fact(register)?;
        self.cur.rmust &= !bit;
        self.cur.rmay &= !bit;
        self.note_write(register);
        Some(())
    }

    fn note_write(&mut self, register: u16) {
        if !self.wrote.contains(&register) {
            self.wrote.push(register);
        }
    }

    /// The stored facts of loop head `head`, met into `facts`.
    fn at_head(&self, head: usize, facts: Facts) -> Facts {
        self.heads
            .iter()
            .find(|&&(pc, _)| pc == head)
            .map_or(facts, |&(_, stored)| facts.meet(stored))
    }

    /// A back edge to loop head `head`, which assumed `entry`, carrying
    /// `taken`: when that narrows the head's facts, store them and mark the
    /// region for another scan.
    fn back_edge(&mut self, head: usize, entry: Facts, taken: Facts) {
        let met = entry.meet(taken);
        if met == entry {
            return;
        }
        self.restart = true;
        match self.heads.iter_mut().find(|(pc, _)| *pc == head) {
            Some((_, stored)) => *stored = stored.meet(met),
            None => self.heads.push((head, met)),
        }
    }

    /// The facts after number writes of `registers`, from `facts`.
    fn written_facts(&mut self, mut facts: Facts, registers: &[u16]) -> Option<Facts> {
        // bounded: at most two loop counters
        for &register in registers {
            facts = facts.wrote(self.fact(register)?);
        }
        Some(facts)
    }

    /// A register operand being read: guarded unless written earlier. A
    /// provisional upvalue load read as a number becomes a number read
    /// once at entry.
    fn read(&mut self, register: u16) -> Option<u8> {
        if let Some((loaded, Callee::Upvalue(index))) = self.loading
            && loaded == register
        {
            self.hoist_upvalue(register, index)?;
        }
        if self.untouchable(register) || self.tables.iter().any(|&(r, _)| r == register) {
            return None;
        }
        let bit = 1u64 << self.fact(register)?;
        if self.cur.safe & bit == 0 || self.cur.rmay & bit != 0 {
            return None;
        }
        let slot = self.register(register)?;
        if self.cur.must & bit == 0 {
            self.guards |= 1 << slot;
        }
        Some(slot)
    }

    /// Turn the open `GET_UPVAL register u` load into a copy of upvalue
    /// `u`, read once at entry, at the load's own operation. No edge
    /// entered or crossed the interval (`join` and `branch` refuse while a
    /// load is open) and nothing touched the register in it, so the write
    /// counts from the load.
    fn hoist_upvalue(&mut self, register: u16, index: u16) -> Option<()> {
        let b = self.constant(Constant::Upvalue(index), None)?;
        self.loading = None;
        let a = self.write(register)?;
        let (op, _) = self.loading_at;
        *self.ops.get_mut(op)? = LoopOp {
            kind: OpKind::Copy,
            a,
            b,
            c: 0,
        };
        Some(())
    }

    fn write(&mut self, register: u16) -> Option<u8> {
        if self.untouchable(register) {
            return None;
        }
        let slot = self.register(register)?;
        let fact = self.fact(register)?;
        self.written |= 1 << slot;
        self.cur = self.cur.wrote(fact);
        self.tables.retain(|&(r, _)| r != register);
        self.note_write(register);
        Some(slot)
    }

    fn record_id(&self, register: u16) -> Option<usize> {
        self.records.iter().position(|&r| r == register)
    }

    /// The record id `register` holds on every path here, as a field
    /// receiver; `None` when some path reaching here leaves it no record of
    /// this pass.
    fn record_receiver(&mut self, register: u16) -> Option<u8> {
        // A loaded callee, or a method's receiver copy, is no record.
        if self.untouchable(register) {
            return None;
        }
        let id = self.record_id(register)?;
        let bit = 1u64 << self.fact(register)?;
        (self.cur.rmust & bit != 0).then_some(id as u8)
    }

    /// The record site of record `record` and `key`, shared with earlier
    /// constituents naming both.
    fn record_site(&mut self, record: u8, key: SiteKey, store: bool) -> Option<u8> {
        debug_assert!(
            !store || key.literal().is_some(),
            "a store site is literal-keyed"
        );
        let index = match self
            .record_sites
            .iter()
            .position(|site| site.record == record && site.key == key)
        {
            Some(index) => index,
            None => {
                if self.record_sites.len() >= MAX_RECORD_SITES {
                    return None;
                }
                self.record_sites.push(RecordSite {
                    record,
                    key,
                    store: false,
                });
                self.record_sites.len() - 1
            }
        };
        self.record_sites[index].store |= store;
        Some(index as u8)
    }

    /// Whether the instruction at `next` uses register `register` as a field
    /// receiver, which makes a `GET_TABLE` into it a record read. The
    /// dataflow checks the use again, so this only selects the form.
    fn receiver_next(code: &[Instr], mut next: usize, end: Option<usize>, register: u16) -> bool {
        // A literal stored into the record is loaded first.
        // bounded: the scan stops at the body's end
        while end.is_some_and(|end| next < end)
            && code
                .get(next)
                .is_some_and(|load| load.opcode() == Instr::OP_LOAD_NUM && load.a() != register)
        {
            next += 1;
        }
        end.is_some_and(|end| next < end)
            && code.get(next).is_some_and(|use_| {
                ((use_.opcode() == Instr::OP_GET_FIELD || use_.opcode() == Instr::OP_SELF)
                    && use_.b() == register)
                    || (use_.opcode() == Instr::OP_SET_FIELD && use_.a() == register)
                    || (use_.opcode() == Instr::OP_GET_TABLE
                        && use_.b() == register
                        && use_.c() != register)
            })
    }

    /// A record read of `receiver` by `GET_TABLE` instruction `inst`, whose
    /// exit resumes canonical dispatch at `exit`. The key is read before the
    /// destination becomes a record, as dispatch reads it. A loop control
    /// register never holds a record.
    fn record(&mut self, receiver: Receiver, exit: usize, inst: Instr) -> Option<LoopOp> {
        if self.indexed.len() >= MAX_INDEXED {
            return None;
        }
        let c = self.read(inst.c())?;
        let register = inst.a();
        if self
            .registers
            .iter()
            .take(self.head_slots)
            .any(|&r| r == register)
            || self.untouchable(register)
        {
            return None;
        }
        let id = match self.record_id(register) {
            Some(id) => id,
            None => {
                if self.frozen || self.records.len() >= MAX_RECORDS {
                    return None;
                }
                self.records.push(register);
                self.records.len() - 1
            }
        };
        let fact = self.fact(register)?;
        let bit = 1u64 << fact;
        self.cur = self.cur.wrote(fact);
        self.cur.rmust |= bit;
        self.cur.rmay |= bit;
        self.note_write(register);
        self.indexed.push((receiver, exit));
        Some(LoopOp {
            kind: OpKind::Record,
            a: id as u8,
            b: (self.indexed.len() - 1) as u8,
            c,
        })
    }

    /// The register of a callee loaded and not yet called, and a method
    /// call's receiver copy above it.
    fn untouchable(&self, register: u16) -> bool {
        self.loading.is_some_and(|(loaded, callee)| {
            loaded == register || (callee.method() && loaded.checked_add(1) == Some(register))
        })
    }

    /// The table source `register` holds where a leaf uses it as a field
    /// receiver: its reaching definition's, or, for a register the body has
    /// not yet read or written as a number, the parameter itself (checked to
    /// be a parameter when the plan is finished). A parameter so used is a
    /// table from then on, so a later numeric read of it refuses.
    fn receiver(&mut self, register: u16) -> Option<TableSource> {
        if let Some(&(_, source)) = self.tables.iter().find(|&&(r, _)| r == register) {
            return Some(source);
        }
        if self.registers.contains(&register) {
            return None;
        }
        let source = TableSource::Param(register);
        self.tables.push((register, source));
        Some(source)
    }

    /// The field site of `source` and `key`, shared with earlier
    /// constituents naming both, used as `use_` says.
    fn site(
        &mut self,
        source: TableSource,
        key: u16,
        cache: Option<u8>,
        use_: SiteUse,
    ) -> Option<u8> {
        let index = match self
            .sites
            .iter()
            .position(|site| site.source == source && site.key == key)
        {
            Some(index) => index,
            None => {
                if self.sites.len() >= MAX_FIELD_SITES {
                    return None;
                }
                self.sites.push(FieldSite {
                    source,
                    key,
                    read_cache: None,
                    set_cache: None,
                    number: false,
                    store: false,
                });
                self.sites.len() - 1
            }
        };
        let site = &mut self.sites[index];
        match use_ {
            SiteUse::Store => {
                site.store = true;
                site.set_cache = site.set_cache.or(cache);
            }
            SiteUse::Number | SiteUse::Truth => {
                site.number |= use_ == SiteUse::Number;
                site.read_cache = site.read_cache.or(cache);
            }
        }
        Some(index as u8)
    }

    /// `GET_FIELD d s k` at `pc` fused with the `TEST_FALSE d` or
    /// `TEST_TRUE d` after it, in a leaf ending at `end`: a branch on the
    /// truthiness of field site `(s, k)`'s live value. The receiver is
    /// classified before `d` is clobbered (`d` may be `s`). `d` then holds
    /// a value the mirror does not represent: its `must` and `safe` facts
    /// are cleared, as a call clearing it would, so a number read of it on
    /// any path still reaching it from here refuses (`safe` meets as an
    /// intersection at joins) until a number write restores them; it is
    /// reserved in the layout so `Layout::receiver` never takes it for an
    /// entry parameter, and loses any table binding. The edge is decoded
    /// from the `TEST`, and no edge may enter the `TEST` half: an edge
    /// there would test `d` without the lookup, and stays pending, which
    /// refuses the plan.
    fn truth_test(
        &mut self,
        inst: Instr,
        test: Instr,
        pc: usize,
        end: Option<usize>,
    ) -> Option<LoopOp> {
        let source = self.receiver(inst.b())?;
        let b = self.site(source, inst.c(), inst.cache_slot(), SiteUse::Truth)?;
        let register = inst.a();
        self.register(register)?;
        let bit = 1u64 << self.fact(register)?;
        self.cur.must &= !bit;
        self.cur.safe &= !bit;
        self.tables.retain(|&(r, _)| r != register);
        self.note_write(register);
        self.branch(pc + 1, test.sj(), end)?;
        Some(LoopOp {
            kind: OpKind::Test(test.opcode() == Instr::OP_TEST_TRUE),
            a: 0,
            b,
            c: 0,
        })
    }

    /// `GET_FIELD d r k` at `pc` on a record `r`, fused with the
    /// `TEST_FALSE d` or `TEST_TRUE d` after it, in a loop body ending at
    /// `end`. The receiver is classified before `d` is clobbered (`d` may
    /// be `r`, whose record then dies). `d` then holds a value of any type
    /// on the stack, which the runner writes there as canonical dispatch
    /// would, so the roots at every later checkpoint and exit are
    /// canonical: its number facts are cleared, as a call clearing it
    /// would, so a number read of it on a path from here refuses until a
    /// number write, and its record facts die. No mirror slot is reserved
    /// for it: an `ipairs` value bound as a record must stay out of the
    /// mirror, and `finish` names `d`'s slot only if a number write gave it
    /// one. The runner clears that slot's written and published bits, so
    /// neither an exit nor a checkpoint publishes a stale number over the
    /// value, while a later number write sets written again and the next
    /// checkpoint republishes the slot. The edge is
    /// decoded from the `TEST`, and an edge into the `TEST` half stays
    /// pending, which refuses the plan.
    fn record_test(
        &mut self,
        inst: Instr,
        test: Instr,
        pc: usize,
        end: Option<usize>,
    ) -> Option<LoopOp> {
        let record = self.record_receiver(inst.b())?;
        let register = inst.a();
        if self.untouchable(register) || self.tests.len() >= MAX_RECORD_SITES {
            return None;
        }
        let b = self.record_site(record, SiteKey::Literal(inst.c()), false)?;
        let bit = 1u64 << self.fact(register)?;
        self.cur.must &= !bit;
        self.cur.safe &= !bit;
        self.overwritten(register)?;
        self.branch(pc + 1, test.sj(), end)?;
        self.tests.push(register);
        Some(LoopOp {
            kind: OpKind::RecordTest(test.opcode() == Instr::OP_TEST_TRUE),
            a: 0,
            b,
            c: (self.tests.len() - 1) as u8,
        })
    }

    /// A decided raw test (`DecidedTest`) at `pc` of `source`, in a loop
    /// body ending at `end`; with `register`, the fused `GET_UPVAL` before
    /// it defines that register. Its facts die before the edge is pushed,
    /// as `Layout::record_test` kills its destination's, so a number read
    /// of it on any path from here refuses until a number write; an edge
    /// into the test half of a fused pair stays pending, which refuses.
    fn decided_test(
        &mut self,
        source: Receiver,
        register: Option<u16>,
        test: Instr,
        pc: usize,
        end: Option<usize>,
    ) -> Option<LoopOp> {
        const {
            assert!(Instr::fixed_charge(Instr::OP_BR_EQ_RS).is_none());
            assert!(Instr::fixed_charge(Instr::OP_BR_NE_RS).is_none());
            assert!(Instr::fixed_charge(Instr::OP_BR_EQ_NIL).is_none());
            assert!(Instr::fixed_charge(Instr::OP_BR_NE_NIL).is_none());
            assert!(Instr::fixed_charge(Instr::OP_TEST_FALSE).is_none());
            assert!(Instr::fixed_charge(Instr::OP_TEST_TRUE).is_none());
        }
        let raw = RawTest::decode(test)?;
        if self.decided.len() >= MAX_DECIDED {
            return None;
        }
        if let Some(register) = register {
            if self.untouchable(register) {
                return None;
            }
            let bit = 1u64 << self.fact(register)?;
            self.cur.must &= !bit;
            self.cur.safe &= !bit;
            self.overwritten(register)?;
        }
        self.branch(pc, test.sj(), end)?;
        self.decided.push((source, raw, register));
        Some(LoopOp {
            kind: OpKind::Decided,
            a: 0,
            b: (self.decided.len() - 1) as u8,
            c: 0,
        })
    }

    /// `GET_GLOBAL r k`, `GET_UPVAL r u` or a method lookup loading a
    /// callee into `r` (and a method's receiver into `r + 1`). Off under
    /// fault injection, whose call-depth and stack-space sites count every
    /// admission.
    fn load(&mut self, register: u16, callee: Callee, pc: usize) -> Option<LoopOp> {
        // An upvalue load still open when another load starts is no callee
        // of a supported call: the call of that register would come after
        // the second load's own call, or with the second load as its
        // argument register, and `call_site` refuses both. So it is a number
        // read once at entry, as `Layout::read` would make it at its first
        // read; were it a callee after all, the `CALL` of its register finds
        // no open load and refuses the region. This takes the operands of
        // `up + (up - x)`, which codegen loads back to back.
        //
        // So `f(a)`, a captured leaf called on a captured number, declines.
        // Taking it was considered and refused for want of any program
        // that needs it (no registered workload has the shape). Were it
        // built, only the narrow form is exact: `call_site` turns the
        // argument's open load into a copy at its own position and leaves
        // exactly one unresolved callee. A general per-register map of
        // pending loads is not: in `f(g(a) + 1)` the inner `Load` replaces
        // the runners' single loaded callee, so an exit at, or after, the
        // inner `CALL` restores `g` alone and canonical dispatch reaches
        // the outer `CALL` without `f` in its register.
        if let Some((loaded, Callee::Upvalue(index))) = self.loading {
            self.hoist_upvalue(loaded, index)?;
        }
        if cfg!(feature = "fault-injection")
            || self.loading.is_some()
            || self.calls.len() >= MAX_CALLS
            || self.untouchable(register)
        {
            return None;
        }
        // The destinations now hold a callee (and a method's receiver), no
        // record of this pass. Their `must` and `safe` facts stand only
        // because nothing may read them before the `CALL` or the hoist that
        // ends the interval writes or clears them: a second load, any edge
        // into or out of the interval, a loop step and an open load at the
        // end are all refused.
        if callee.method() {
            let copy = register.checked_add(1)?;
            self.method_writes.extend([register, copy]);
            self.overwritten(copy)?;
        }
        self.overwritten(register)?;
        self.register(register)?;
        self.loading = Some((register, callee));
        self.loading_at = (self.ops.len(), pc);
        Some(LoopOp {
            kind: OpKind::Load,
            a: 0,
            b: self.calls.len() as u8,
            c: 0,
        })
    }

    /// `CALL r` of the loaded callee, with fixed arguments and zero or one
    /// result.
    fn call_site(&mut self, inst: Instr, pc: usize) -> Option<LoopOp> {
        // An exit at the call leaves canonical dispatch to charge `CALL`
        // again, which only a free `CALL` makes exact.
        const {
            assert!(Instr::fixed_charge(Instr::OP_CALL).is_none());
        }
        let (register, callee) = self.loading?;
        let ArgCount::Fixed(count) = inst.call_args() else {
            return None;
        };
        let results = match inst.call_results() {
            RetCount::Fixed(0) => 0,
            RetCount::Fixed(1) => 1,
            _ => return None,
        };
        let method = callee.method();
        if inst.a() != register || inst.call_is_method() != method || (method && count == 0) {
            return None;
        }
        // A method call's first argument is the receiver copy, which is a
        // table, not a mirror slot: its entry is a placeholder no leaf reads
        // (`State::resolve_callees` refuses a numeric read of parameter 0).
        let mut args = Vec::with_capacity(usize::from(count));
        // bounded: the fixed argument count encoded in the call instruction
        for offset in 1..=u16::from(count) {
            args.push(if method && offset == 1 {
                0
            } else {
                self.read(register.checked_add(offset)?)?
            });
        }
        self.loading = None;
        // Everything above `r`, and `r` too without a result, is nil after
        // the call: no longer safe to read, and no record.
        let cleared = register.checked_add(u16::from(results))?;
        self.min_cleared = Some(self.min_cleared.map_or(cleared, |m| m.min(cleared)));
        let killed = self
            .facts
            .iter()
            .enumerate()
            .filter(|&(_, &r)| r >= cleared)
            .fold(0u64, |mask, (fact, _)| mask | 1 << fact);
        self.cur.safe &= !killed;
        self.cur.rmust &= !killed;
        self.cur.rmay &= !killed;
        let a = if results == 1 {
            self.write(register)?
        } else {
            self.register(register)?
        };
        let index = self.calls.len() as u8;
        self.calls.push(CallSite {
            callee,
            register,
            slot: a,
            args: args.into_boxed_slice(),
            results,
            above: 0,
            pc,
            load_pc: self.loading_at.1,
            op: self.ops.len(),
        });
        Some(LoopOp {
            kind: OpKind::Call,
            a,
            b: index,
            c: 0,
        })
    }

    /// Constant slots are numbered after the register slots once the layout
    /// is complete; until then they carry a provisional index.
    fn constant(&mut self, constant: Constant, number_id: Option<u16>) -> Option<u8> {
        if number_id.is_some()
            && let Some(slot) = self.number_ids.iter().position(|&id| id == number_id)
        {
            return Some(CONSTANT_TAG | mirror_slot(slot));
        }
        // One slot per upvalue: a region may write it (`SET_UPVAL`), and
        // every later read of the cell must see that write.
        if let Constant::Upvalue(index) = constant
            && let Some(slot) = self
                .constants
                .iter()
                .position(|c| matches!(c, Constant::Upvalue(other) if *other == index))
        {
            return Some(CONSTANT_TAG | mirror_slot(slot));
        }
        if self.full() {
            return None;
        }
        self.constants.push(constant);
        self.number_ids.push(number_id);
        Some(CONSTANT_TAG | mirror_slot(self.constants.len() - 1))
    }

    fn number(&mut self, bytecode: &Bytecode, index: u16) -> Option<u8> {
        let value = *bytecode.number_literals.get(usize::from(index))?;
        self.constant(Constant::Number(value), Some(index))
    }

    /// Merge on insertion so a common exit costs one meet per edge.
    /// The control operation limit bounds the number of distinct targets.
    fn forward(&mut self, target: usize) {
        #[cfg(test)]
        tests::EDGES.set(tests::EDGES.get() + 1);
        let incoming = self.pending.entry(target).or_insert(Facts::TOP);
        *incoming = incoming.meet(self.cur);
    }

    /// Meet the incoming edges with fall-through, refusing unreachable code.
    fn join(&mut self, pc: usize) -> Option<()> {
        if let Some(incoming) = self.pending.remove(&pc) {
            // No edge may enter a callee load's interval.
            if self.loading.is_some() {
                return None;
            }
            self.cur = if self.dead {
                incoming
            } else {
                self.cur.meet(incoming)
            };
            self.dead = false;
        } else if self.dead {
            return None;
        }
        Some(())
    }

    /// A forward branch or jump at `pc` with offset `offset`, inside a body
    /// ending at `end`; its target joins the facts as they stand now. No
    /// edge may leave a callee load's interval.
    fn branch(&mut self, pc: usize, offset: i32, end: Option<usize>) -> Option<()> {
        let end = end?;
        let target = Frame::jumped(pc + 1, offset);
        if target <= pc || target > end || self.loading.is_some() {
            return None;
        }
        self.forward(target);
        self.jumps.push((self.ops.len(), target));
        Some(())
    }

    /// An indexed read of `receiver` by `GET_TABLE` instruction `inst`,
    /// whose exit resumes canonical dispatch at `exit`. The key is read
    /// before the destination is written, as dispatch reads it.
    fn index(&mut self, receiver: Receiver, exit: usize, inst: Instr) -> Option<LoopOp> {
        if self.indexed.len() >= MAX_INDEXED {
            return None;
        }
        let c = self.read(inst.c())?;
        let a = self.write(inst.a())?;
        self.indexed.push((receiver, exit));
        Some(LoopOp {
            kind: OpKind::Index,
            a,
            b: (self.indexed.len() - 1) as u8,
            c,
        })
    }

    /// `opcode`'s fixed weight at the cursor past `pc`.
    fn charge(cost: &CostState, opcode: u8, pc: usize) -> (usize, u64) {
        let weight = Instr::fixed_charge(opcode).map_or(0, |charge| cost.weight(charge));
        (pc + 1, weight)
    }

    fn numeric_load(&self, pc: usize) -> bool {
        #[cfg(test)]
        tests::PROBES.set(tests::PROBES.get() + 1);
        self.receiver_loads.as_ref().is_some_and(|loads| !loads[pc])
    }

    fn control(&self) -> bool {
        self.force_control
            || !self.jumps.is_empty()
            || !self.indexed.is_empty()
            || !self.inner.is_empty()
            || self.calls.iter().any(|site| site.callee.dynamic())
    }

    /// Scan the straight-line instructions of `code` from `pc` up to `end`
    /// (exclusive) or, when `end` is `None`, up to the first instruction
    /// that is not a body operation. Returns the pc where the scan stopped,
    /// or `None` on an instruction the body cannot hold when `end` is set.
    /// `mode` says which field and call forms the body admits.
    fn scan(
        &mut self,
        bytecode: &Bytecode,
        cost: &CostState,
        mut pc: usize,
        end: Option<usize>,
        mode: Mode,
    ) -> Option<usize> {
        let code = &bytecode.code;
        let fields = mode == Mode::Region;
        let leaf = mode == Mode::Leaf;
        let limit = if leaf {
            MAX_CONTROL_LEAF_OPS
        } else {
            usize::from(u8::MAX)
        };
        // bounded: pc advances until the region end or the end of the bytecode
        loop {
            // Check after every lowering, including fused operations and
            // the final instruction. A late first branch counts the whole
            // prefix. Straight-line bodies need no path bits or jump indices.
            if self.ops.len() > limit && self.control() {
                return None;
            }
            if end.is_some_and(|end| pc >= end) {
                break;
            }
            #[cfg(test)]
            tests::VISITS.set(tests::VISITS.get() + 1);
            let inst = *code.get(pc)?;
            let opcode = inst.opcode();
            self.join(pc)?;
            self.op_at.push((pc, self.ops.len()));
            if self.loops.last().is_some_and(|open| open.step_pc == pc) {
                self.step(cost, pc)?;
                pc += 1;
                continue;
            }
            let op = if let Some((op, operands)) = ArithOp::decode(opcode) {
                let (b, c) = match operands {
                    ArithOperands::RegReg => (self.read(inst.b())?, self.read(inst.c())?),
                    ArithOperands::RegConst => {
                        (self.read(inst.b())?, self.number(bytecode, inst.c())?)
                    }
                    ArithOperands::ConstReg => {
                        (self.number(bytecode, inst.b())?, self.read(inst.c())?)
                    }
                };
                LoopOp {
                    kind: OpKind::Arith(op),
                    a: self.write(inst.a())?,
                    b,
                    c,
                }
            } else {
                match opcode {
                    Instr::OP_UNM => {
                        let b = self.read(inst.b())?;
                        LoopOp {
                            kind: OpKind::Unm,
                            a: self.write(inst.a())?,
                            b,
                            c: 0,
                        }
                    }
                    Instr::OP_MOVE => {
                        let b = self.read(inst.b())?;
                        LoopOp {
                            kind: OpKind::Copy,
                            a: self.write(inst.a())?,
                            b,
                            c: 0,
                        }
                    }
                    Instr::OP_LOAD_NUM => {
                        let b = self.number(bytecode, inst.b())?;
                        LoopOp {
                            kind: OpKind::Copy,
                            a: self.write(inst.a())?,
                            b,
                            c: 0,
                        }
                    }
                    // `GET_UPVAL r u` then a raw test of `r`, both inside
                    // the body and both free: decided once per entry
                    // (`DecidedTest`).
                    Instr::OP_GET_UPVAL
                        if fields
                            && end.is_some_and(|end| pc + 1 < end)
                            && code.get(pc + 1).is_some_and(|test| {
                                RawTest::decode(*test).is_some() && test.a() == inst.a()
                            }) =>
                    {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_UPVAL).is_none());
                        }
                        let test = code[pc + 1];
                        let op = self.decided_test(
                            Receiver::Upvalue(inst.b()),
                            Some(inst.a()),
                            test,
                            pc + 1,
                            end,
                        )?;
                        self.ops.push(op);
                        self.charges.push((pc + 2, 0));
                        pc += 2;
                        continue;
                    }
                    // A raw test of a register the body never writes.
                    Instr::OP_BR_EQ_RS
                    | Instr::OP_BR_NE_RS
                    | Instr::OP_BR_EQ_NIL
                    | Instr::OP_BR_NE_NIL
                    | Instr::OP_TEST_FALSE
                    | Instr::OP_TEST_TRUE
                        if fields =>
                    {
                        if self.untouchable(inst.a()) {
                            return None;
                        }
                        self.receivers.push(inst.a());
                        self.decided_test(Receiver::Register(inst.a()), None, inst, pc, end)?
                    }
                    // `GET_UPVAL r u; GET_FIELD r r k`, both inside the body.
                    Instr::OP_GET_UPVAL
                        if fields
                            && end.is_some_and(|end| pc + 1 < end)
                            && code.get(pc + 1).is_some_and(|field| {
                                field.opcode() == Instr::OP_GET_FIELD
                                    && field.a() == inst.a()
                                    && field.b() == inst.a()
                            }) =>
                    {
                        let field = code[pc + 1];
                        let b = self.constant(
                            Constant::Field {
                                receiver: Receiver::Upvalue(inst.b()),
                                key: field.c(),
                                cache: field.cache_slot(),
                            },
                            None,
                        )?;
                        // Both reads are free, so the pair has no charge
                        // and no refusal can fall between its halves, where
                        // the scratch register would hold the table.
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_UPVAL).is_none());
                            assert!(Instr::fixed_charge(Instr::OP_GET_FIELD).is_none());
                        }
                        pc += 1;
                        self.charges.push((pc + 1, 0));
                        let a = self.write(field.a())?;
                        self.ops.push(LoopOp {
                            kind: OpKind::Copy,
                            a,
                            b,
                            c: 0,
                        });
                        pc += 1;
                        continue;
                    }
                    // `GET_UPVAL t u; GET_TABLE t t k`, both inside the body,
                    // with a key register other than `t`: canonical dispatch
                    // would read the key after the table replaced it.
                    Instr::OP_GET_UPVAL
                        if fields
                            && end.is_some_and(|end| pc + 1 < end)
                            && code.get(pc + 1).is_some_and(|index| {
                                index.opcode() == Instr::OP_GET_TABLE
                                    && index.a() == inst.a()
                                    && index.b() == inst.a()
                                    && index.c() != inst.a()
                            }) =>
                    {
                        let index = code[pc + 1];
                        // Both reads are free, so an exit before the pair
                        // owes no charge and none falls between its halves.
                        // An exit resumes at `GET_UPVAL`, which installs the
                        // table the region read without writing `t`.
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_UPVAL).is_none());
                            assert!(Instr::fixed_charge(Instr::OP_GET_TABLE).is_none());
                        }
                        let receiver = Receiver::Upvalue(inst.b());
                        let op = if Self::receiver_next(code, pc + 2, end, index.a()) {
                            self.record(receiver, pc, index)?
                        } else {
                            self.index(receiver, pc, index)?
                        };
                        self.ops.push(op);
                        self.charges.push((pc + 2, 0));
                        pc += 2;
                        continue;
                    }
                    // `GET_UPVAL t u; SELF r t k` with `t` one of `SELF`'s
                    // own destinations, so after the pair `t` holds nothing
                    // but what `SELF` wrote there.
                    Instr::OP_GET_UPVAL
                        if fields
                            && end.is_some_and(|end| pc + 1 < end)
                            && code.get(pc + 1).is_some_and(|lookup| {
                                lookup.opcode() == Instr::OP_SELF
                                    && lookup.b() == inst.a()
                                    && (lookup.a() == inst.a()
                                        || lookup.a().checked_add(1) == Some(inst.a()))
                            }) =>
                    {
                        let lookup = code[pc + 1];
                        // Both are free, so an exit before the pair owes no
                        // charge and none falls between its halves.
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_UPVAL).is_none());
                            assert!(Instr::fixed_charge(Instr::OP_SELF).is_none());
                        }
                        let op = self.load(
                            lookup.a(),
                            Callee::Method {
                                receiver: Receiver::Upvalue(inst.b()),
                                key: lookup.c(),
                            },
                            pc,
                        )?;
                        self.ops.push(op);
                        self.charges.push((pc + 2, 0));
                        pc += 2;
                        continue;
                    }
                    // `SELF r t k` on a record: the method is looked up on
                    // every pass.
                    Instr::OP_SELF if fields && self.record_id(inst.b()).is_some() => {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_SELF).is_none());
                        }
                        let record = self.record_receiver(inst.b())?;
                        self.load(
                            inst.a(),
                            Callee::Dynamic {
                                record,
                                key: inst.c(),
                            },
                            pc,
                        )?
                    }
                    // A nested numeric loop. A leaf (`Mode::Leaf`) declines
                    // one, so a short function wrapping a numeric `for` takes
                    // a full activation per call before its loop runs as a
                    // region. Admitting the loop here is not enough: a leaf
                    // runner's debit and execution are bounded on its
                    // current paths, and a back edge would break both. The
                    // shape, if a workload ever spends real time on that
                    // handoff, is to compose call admission with the
                    // existing region runner and keep a canonical
                    // continuation at the loop's pc, where it polls and
                    // publishes registers. `bench/constants.lua` takes the
                    // handoff once per thousand passes of five statements,
                    // too rare to justify it.
                    Instr::OP_FOR_PREP if fields && end.is_some() => self.prep(code, pc, end)?,
                    // `SELF r s k` on a register the body never writes.
                    Instr::OP_SELF if fields => {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_SELF).is_none());
                        }
                        if self.untouchable(inst.b()) {
                            return None;
                        }
                        self.receivers.push(inst.b());
                        self.load(
                            inst.a(),
                            Callee::Method {
                                receiver: Receiver::Register(inst.b()),
                                key: inst.c(),
                            },
                            pc,
                        )?
                    }
                    // `GET_TABLE d r k` on a record `r` with a string key in a
                    // register `k` the body never writes: a record field read
                    // by that key, read at entry. The key is no number
                    // operand, so it stays out of the mirror.
                    Instr::OP_GET_TABLE
                        if fields && inst.c() != inst.b() && self.record_id(inst.b()).is_some() =>
                    {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_TABLE).is_none());
                        }
                        let record = self.record_receiver(inst.b())?;
                        let key = inst.c();
                        if self.untouchable(key) {
                            return None;
                        }
                        self.receivers.push(key);
                        let b = self.record_site(record, SiteKey::Register(key), false)?;
                        LoopOp {
                            kind: OpKind::RecordRead,
                            a: self.write(inst.a())?,
                            b,
                            c: 0,
                        }
                    }
                    Instr::OP_GET_TABLE if fields => {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_TABLE).is_none());
                        }
                        self.receivers.push(inst.b());
                        let receiver = Receiver::Register(inst.b());
                        if Self::receiver_next(code, pc + 1, end, inst.a()) {
                            self.record(receiver, pc, inst)?
                        } else {
                            self.index(receiver, pc, inst)?
                        }
                    }
                    // A truth test of a record field, both instructions
                    // inside the body and both free, so no charge falls
                    // between them.
                    Instr::OP_GET_FIELD
                        if fields
                            && self.record_id(inst.b()).is_some()
                            && end.is_some_and(|end| pc + 1 < end)
                            && code.get(pc + 1).is_some_and(|test| {
                                matches!(test.opcode(), Instr::OP_TEST_FALSE | Instr::OP_TEST_TRUE)
                                    && test.a() == inst.a()
                            }) =>
                    {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_FIELD).is_none());
                            assert!(Instr::fixed_charge(Instr::OP_TEST_FALSE).is_none());
                            assert!(Instr::fixed_charge(Instr::OP_TEST_TRUE).is_none());
                        }
                        let op = self.record_test(inst, code[pc + 1], pc, end)?;
                        self.ops.push(op);
                        self.charges.push((pc + 2, 0));
                        pc += 2;
                        continue;
                    }
                    // A field of a record, read per iteration; the receiver
                    // is classified before the destination is written.
                    Instr::OP_GET_FIELD if fields && self.record_id(inst.b()).is_some() => {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_FIELD).is_none());
                        }
                        let record = self.record_receiver(inst.b())?;
                        let b = self.record_site(record, SiteKey::Literal(inst.c()), false)?;
                        LoopOp {
                            kind: OpKind::RecordRead,
                            a: self.write(inst.a())?,
                            b,
                            c: 0,
                        }
                    }
                    // A store of a number into a field of a record.
                    Instr::OP_SET_FIELD if fields => {
                        let record = self.record_receiver(inst.a())?;
                        let c = self.read(inst.c())?;
                        let b = self.record_site(record, SiteKey::Literal(inst.b()), true)?;
                        LoopOp {
                            kind: OpKind::RecordStore,
                            a: 0,
                            b,
                            c,
                        }
                    }
                    // Forward compare-branches and jumps, in a loop body or
                    // a leaf alike.
                    Instr::OP_BR_LT..=Instr::OP_BR_NE => {
                        let compare = CompareOp::from_branch_opcode(opcode)?;
                        let b = self.read(inst.a())?;
                        let c = self.read(inst.b())?;
                        self.branch(pc, inst.sj(), end)?;
                        LoopOp {
                            kind: OpKind::Branch(compare),
                            a: 0,
                            b,
                            c,
                        }
                    }
                    Instr::OP_BR_LT_RK..=Instr::OP_BR_NE_RK => {
                        let compare = CompareOp::from_branch_number_opcode(opcode)?;
                        let b = self.read(inst.a())?;
                        let c = self.number(bytecode, inst.b())?;
                        self.branch(pc, inst.sj(), end)?;
                        LoopOp {
                            kind: OpKind::Branch(compare),
                            a: 0,
                            b,
                            c,
                        }
                    }
                    Instr::OP_JMP => {
                        self.branch(pc, inst.sj(), end)?;
                        self.dead = true;
                        LoopOp {
                            kind: OpKind::Jump,
                            a: 0,
                            b: 0,
                            c: 0,
                        }
                    }
                    Instr::OP_GET_FIELD if fields => {
                        self.receivers.push(inst.b());
                        let b = self.constant(
                            Constant::Field {
                                receiver: Receiver::Register(inst.b()),
                                key: inst.c(),
                                cache: inst.cache_slot(),
                            },
                            None,
                        )?;
                        LoopOp {
                            kind: OpKind::Copy,
                            a: self.write(inst.a())?,
                            b,
                            c: 0,
                        }
                    }
                    Instr::OP_GET_GLOBAL if fields => self.load(
                        inst.a(),
                        Callee::Global {
                            name: inst.b(),
                            cache: inst.cache_slot(),
                        },
                        pc,
                    )?,
                    // A callee load, or, read next as a number, a number
                    // upvalue read once at entry (`Layout::read`).
                    Instr::OP_GET_UPVAL if fields => {
                        self.load(inst.a(), Callee::Upvalue(inst.b()), pc)?
                    }
                    // A number written to an upvalue: a copy into the
                    // upvalue's own constant slot, which every read of the
                    // cell shares and the region's exit writes back
                    // (`State::publish_captures`). It writes no register, so
                    // the layout's register facts are untouched.
                    Instr::OP_SET_UPVAL if fields => {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_SET_UPVAL).is_none());
                        }
                        let b = self.read(inst.a())?;
                        let index = inst.b();
                        let a = self.constant(Constant::Upvalue(index), None)?;
                        if !self.capture_writes.contains(&index) {
                            self.capture_writes.push(index);
                        }
                        LoopOp {
                            kind: OpKind::Copy,
                            a,
                            b,
                            c: 0,
                        }
                    }
                    Instr::OP_CALL if fields => self.call_site(inst, pc)?,
                    // A numeric load copies the capture at its own pc, so
                    // its definition participates in the normal fact meet.
                    Instr::OP_GET_UPVAL if leaf && self.numeric_load(pc) => {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_UPVAL).is_none());
                        }
                        let b = self.constant(Constant::Upvalue(inst.b()), None)?;
                        let a = self.write(inst.a())?;
                        LoopOp {
                            kind: OpKind::Copy,
                            a,
                            b,
                            c: 0,
                        }
                    }
                    // The register then holds a table the mirror does not
                    // represent: its slot is reserved and its `must` and
                    // `safe` facts are cleared, as `Layout::truth_test`
                    // does, so a path skipping a later number write cannot
                    // carry the entry's implicit `safe` bit to a numeric
                    // read past a join.
                    // Table bindings have no per-path representation.
                    // Only a load before the first branch dominates its uses.
                    Instr::OP_GET_UPVAL if leaf && self.jumps.is_empty() => {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_UPVAL).is_none());
                        }
                        let register = inst.a();
                        self.register(register)?;
                        let bit = 1u64 << self.fact(register)?;
                        self.cur.must &= !bit;
                        self.cur.safe &= !bit;
                        self.note_write(register);
                        self.tables.retain(|&(r, _)| r != register);
                        self.tables.push((register, TableSource::Upvalue(inst.b())));
                        pc += 1;
                        continue;
                    }
                    // `GET_FIELD d s k; TEST_FALSE d` or `TEST_TRUE d`, both
                    // inside the body: a truth test of the field. Both are
                    // free, so no charge falls between them.
                    Instr::OP_GET_FIELD
                        if leaf
                            && end.is_some_and(|end| pc + 1 < end)
                            && code.get(pc + 1).is_some_and(|test| {
                                matches!(test.opcode(), Instr::OP_TEST_FALSE | Instr::OP_TEST_TRUE)
                                    && test.a() == inst.a()
                            }) =>
                    {
                        const {
                            assert!(Instr::fixed_charge(Instr::OP_GET_FIELD).is_none());
                            assert!(Instr::fixed_charge(Instr::OP_TEST_FALSE).is_none());
                            assert!(Instr::fixed_charge(Instr::OP_TEST_TRUE).is_none());
                        }
                        let op = self.truth_test(inst, code[pc + 1], pc, end)?;
                        self.ops.push(op);
                        self.charges.push((pc + 2, 0));
                        pc += 2;
                        continue;
                    }
                    Instr::OP_GET_FIELD if leaf => {
                        let source = self.receiver(inst.b())?;
                        let b = self.site(source, inst.c(), inst.cache_slot(), SiteUse::Number)?;
                        LoopOp {
                            kind: OpKind::Read,
                            a: self.write(inst.a())?,
                            b,
                            c: 0,
                        }
                    }
                    Instr::OP_SET_FIELD if leaf => {
                        let source = self.receiver(inst.a())?;
                        let c = self.read(inst.c())?;
                        let b = self.site(source, inst.b(), inst.cache_slot(), SiteUse::Store)?;
                        LoopOp {
                            kind: OpKind::Store,
                            a: 0,
                            b,
                            c,
                        }
                    }
                    _ if end.is_none() => return Some(pc),
                    _ => return None,
                }
            };
            self.ops.push(op);
            self.charges.push(Self::charge(cost, opcode, pc));
            pc += 1;
        }
        if end.is_some() {
            // The loop step: reached by fall-through and by branches to it.
            self.join(pc)?;
            self.op_at.push((pc, self.ops.len()));
        }
        // A branch into the second half of a fused pair was never joined.
        if !self.pending.is_empty() || !self.loops.is_empty() {
            return None;
        }
        Some(pc)
    }

    /// A nested loop's `FOR_PREP` at `pc` inside a body ending at `end`.
    /// It reads its three controls; when it does not enter it goes past
    /// its `FOR_LOOP` with nothing written, as dispatch does, and when it
    /// does it writes all four. No edge from outside may enter the loop's
    /// body or reach its `FOR_LOOP`.
    fn prep(&mut self, code: &[Instr], pc: usize, end: Option<usize>) -> Option<LoopOp> {
        let end = end?;
        let inst = code[pc];
        let after = pc + 1;
        let exit = Frame::jumped(after, inst.sj());
        if exit <= after || exit > end {
            return None;
        }
        let step_pc = exit - 1;
        let step = *code.get(step_pc)?;
        if step.opcode() != Instr::OP_FOR_LOOP
            || step.a() != inst.a()
            || Frame::jumped(exit, step.sj()) != after
            || self.loops.len() >= MAX_DEPTH
            || self
                .loops
                .last()
                .is_some_and(|open| step_pc >= open.step_pc)
            || self.inner.len() >= MAX_INNER
            || self.pending.range(after..=step_pc).next().is_some()
        {
            return None;
        }
        let base = inst.a();
        let registers = [
            base,
            base.checked_add(1)?,
            base.checked_add(2)?,
            base.checked_add(3)?,
        ];
        self.read(registers[2])?;
        self.read(registers[1])?;
        self.read(registers[0])?;
        if self.loading.is_some() {
            return None;
        }
        // The edge past the loop when it does not enter.
        self.forward(exit);
        let mut controls = [0u8; 4];
        // bounded: the four numeric loop controls
        for (slot, &register) in controls.iter_mut().zip(&registers) {
            *slot = self.write(register)?;
        }
        self.cur = self.at_head(after, self.cur);
        let index = self.inner.len();
        self.inner.push(InnerLoop {
            controls,
            step_pc,
            body: self.ops.len() + 1,
            exit: 0,
        });
        self.loops.push(OpenLoop {
            index,
            base,
            step_pc,
            head: after,
            entry: self.cur,
        });
        Some(LoopOp {
            kind: OpKind::Prep,
            a: 0,
            b: index as u8,
            c: 0,
        })
    }

    /// The innermost open loop's `FOR_LOOP` at `pc`: it reads the three
    /// controls; its taken edge writes the counter and the visible
    /// variable and returns to the head, its fall-through writes nothing.
    fn step(&mut self, cost: &CostState, pc: usize) -> Option<()> {
        let open = self.loops.pop()?;
        let base = open.base;
        self.read(base.checked_add(2)?)?;
        self.read(base.checked_add(1)?)?;
        self.read(base)?;
        if self.loading.is_some() {
            return None;
        }
        let taken = self.written_facts(self.cur, &[base, base.checked_add(3)?])?;
        self.back_edge(open.head, open.entry, taken);
        self.ops.push(LoopOp {
            kind: OpKind::Step,
            a: 0,
            b: open.index as u8,
            c: 0,
        });
        self.charges
            .push(Self::charge(cost, Instr::OP_FOR_LOOP, pc));
        Some(())
    }

    /// The finished body. `None` if a field receiver register is written by
    /// the body or is one of the first `reserved` registers (loop controls).
    fn finish(mut self, reserved: usize, tail: (usize, u64)) -> Option<(Body, Vec<u16>)> {
        if self.loading.is_some() {
            return None;
        }
        // A body that writes an upvalue holds no call: a leaf reads its own
        // captures, which may be the written cell, once at its entry. Nor is
        // a written upvalue a receiver read once at entry. (The entry would
        // refuse that anyway, the cell being a number for its constant slot
        // and a table for the receiver, but the plan should not depend on
        // it.)
        //
        // The calls half is load-bearing: a called leaf's number captures
        // are read once at the region's entry (`State::capture_seed`), and
        // a number capture may share its cell with a written one, which the
        // mirror would hold dirty. Lifting it would need those reads to see
        // the mirror's value of a shared cell (an `UpvalueRef` proof per
        // pair) and a differential test against the canonical twin.
        if !self.capture_writes.is_empty() {
            let receiver_written = |receiver: &Receiver| matches!(receiver, Receiver::Upvalue(index) if self.capture_writes.contains(index));
            if !self.calls.is_empty()
                || self.indexed.iter().any(|(receiver, _)| receiver_written(receiver))
                || self.constants.iter().any(|constant| {
                    matches!(constant, Constant::Field { receiver, .. } if receiver_written(receiver))
                })
            {
                return None;
            }
        }
        // A decided test's upvalue is no written capture index; a shared
        // cell is checked at entry (`State::decide_tests`).
        if self.decided.iter().any(|&(source, _, _)| {
            matches!(source, Receiver::Upvalue(index) if self.capture_writes.contains(&index))
        }) {
            return None;
        }
        let decided = self
            .decided
            .iter()
            .map(|&(source, test, register)| DecidedTest {
                source,
                test,
                register: register.map(|register| {
                    let slot = self.registers.iter().position(|&r| r == register);
                    (register, slot.map(mirror_slot))
                }),
            })
            .collect::<Vec<_>>();
        let control = self.control();
        // Invariant receivers are read once, so no record may replace one.
        // What a pass leaves for the next (a record, a cleared register) is
        // the loop heads' business: their facts are met with the back
        // edges' (`Layout::back_edge`).
        // bounded: at most MAX_RECORDS record registers
        for &register in &self.records {
            if self.receivers.contains(&register) {
                return None;
            }
        }
        let records = self
            .records
            .iter()
            .map(|&register| {
                let slot = self.registers.iter().position(|&r| r == register);
                (register, slot.map(mirror_slot))
            })
            .collect::<Vec<_>>();
        let tests = self
            .tests
            .iter()
            .map(|&register| {
                let slot = self.registers.iter().position(|&r| r == register);
                (register, slot.map(mirror_slot))
            })
            .collect::<Vec<_>>();
        // bounded: at most one forward jump per bytecode instruction
        for &(op, target) in &self.jumps {
            let (_, index) = self.op_at.iter().find(|&&(pc, _)| pc == target)?;
            self.ops[op].a = *index as u8;
        }
        // bounded: at most MAX_INNER nested loops
        for inner in &mut self.inner {
            let exit = inner.step_pc + 1;
            let (_, index) = self.op_at.iter().find(|&&(pc, _)| pc == exit)?;
            inner.exit = *index;
        }
        // An entry-resolved receiver keeps its register's value for the whole
        // region: nothing writes it (a number, a record, a method lookup's
        // destinations, a loop's controls) and no call clears it.
        // bounded: the receivers recorded during the bytecode scan
        for &receiver in &self.receivers {
            if let Some(slot) = self.registers.iter().position(|&r| r == receiver)
                && (slot < reserved || self.written & (1 << slot) != 0)
            {
                return None;
            }
            if self.method_writes.contains(&receiver)
                || self.wrote.contains(&receiver)
                || self.min_cleared.is_some_and(|cleared| receiver >= cleared)
            {
                return None;
            }
        }
        // bounded: at most MAX_CALLS call sites
        for site in &mut self.calls {
            let cleared = site.cleared();
            site.above = self
                .registers
                .iter()
                .enumerate()
                .filter(|&(_, &r)| r >= cleared)
                .fold(0, |mask, (slot, _)| mask | 1 << slot);
        }
        // Number the constant slots after the registers. The layout never
        // holds more than `MIRROR_SLOTS` slots in all, so every final slot is
        // below it, while `first` alone may equal it when there are none.
        let first = self.registers.len() as u8;
        let fix = |slot: u8| {
            if slot & CONSTANT_TAG != 0 {
                first + (slot & !CONSTANT_TAG)
            } else {
                slot
            }
        };
        // bounded: the operations emitted by one bytecode scan
        for op in &mut self.ops {
            // A `Copy` into an upvalue's slot (`SET_UPVAL`) is the one
            // operation whose destination is a constant slot; every other
            // `a` is a register slot or an index.
            if let OpKind::Copy = op.kind {
                op.a = fix(op.a);
            }
            op.b = fix(op.b);
            op.c = fix(op.c);
        }
        let captures = self
            .capture_writes
            .iter()
            .map(|&index| {
                let slot = self
                    .constants
                    .iter()
                    .position(|c| matches!(c, Constant::Upvalue(other) if *other == index))
                    .expect("a written upvalue has its constant slot");
                (first + mirror_slot(slot), index)
            })
            .collect::<Vec<_>>();
        let constants = self
            .constants
            .iter()
            .enumerate()
            .map(|(index, &constant)| (first + mirror_slot(index), constant))
            .collect::<Vec<_>>();
        let weight = self
            .charges
            .iter()
            .fold(tail.1, |sum, &(_, weight)| sum.saturating_add(weight));
        let registers = self.registers.clone();
        // After the operand fixup: a `Copy` into an upvalue's constant slot
        // names its final slot.
        let writes = if control || !self.calls.is_empty() {
            0
        } else {
            self.ops.iter().fold(0u32, |mask, op| mask | 1 << op.a)
        };
        Some((
            Body {
                registers: self.registers.into_boxed_slice(),
                guards: self.guards,
                constants: constants.into_boxed_slice(),
                ops: self.ops.into_boxed_slice(),
                charges: self.charges.into_boxed_slice(),
                tail,
                weight,
                calls: self.calls.into_boxed_slice(),
                indexed: self.indexed.into_boxed_slice(),
                records: records.into_boxed_slice(),
                record_sites: self.record_sites.into_boxed_slice(),
                tests: tests.into_boxed_slice(),
                decided: decided.into_boxed_slice(),
                inner: self.inner.into_boxed_slice(),
                captures: captures.into_boxed_slice(),
                control,
                fast: None,
                writes,
            },
            registers,
        ))
    }
}

/// The operations one run of a leaf body made, one bit per operation
/// index: every bit for a straight-line body. A leaf with branches holds at
/// most `MAX_CONTROL_LEAF_OPS` operations, so each has a bit.
type LeafPath = u64;

/// Every operation of a straight-line leaf.
const FULL_PATH: LeafPath = u64::MAX;

impl Body {
    /// The charges a leaf run along `path` makes, in order: its operations'
    /// then `RETURN`'s. A leaf only branches forward, so path order is
    /// operation order.
    fn path_charges(&self, path: LeafPath) -> impl Iterator<Item = (usize, u64)> + '_ {
        self.charges
            .iter()
            .enumerate()
            .filter(move |&(index, _)| index >= 64 || path & (1 << index) != 0)
            .map(|(_, &charge)| charge)
            .chain(std::iter::once(self.tail))
    }

    /// The sum of a leaf run's charges along `path`. `weight`, the sum of
    /// every charge, bounds it.
    fn path_weight(&self, path: LeafPath) -> u64 {
        if path == FULL_PATH {
            return self.weight;
        }
        self.path_charges(path)
            .fold(0, |sum, (_, weight)| sum.saturating_add(weight))
    }

    /// Record every positive charge of one pass (of a leaf, along `path`)
    /// in the charge-site trace, as per-instruction dispatch would.
    #[cfg(feature = "cost-fold-cap")]
    fn record_charges(&self, path: LeafPath) {
        // bounded: one body's charge sites plus its tail charge
        for (cursor, weight) in self.path_charges(path) {
            if weight != 0 {
                crate::cost_meter::fold_cap::record(cursor, weight);
            }
        }
    }
}

/// Marks a provisional constant operand while the layout is being built.
const CONSTANT_TAG: u8 = 0x80;

/// A mirror slot index. The layout never grows past `MIRROR_SLOTS`, so it
/// fits a `u8` below `CONSTANT_TAG`.
fn mirror_slot(index: usize) -> u8 {
    debug_assert!(index < MIRROR_SLOTS);
    (index % MIRROR_SLOTS) as u8
}

impl NumericLoop {
    fn recognize(bytecode: &Bytecode, prep: usize, cost: &CostState) -> Option<Self> {
        let code = &bytecode.code;
        let prep_inst = code[prep];
        // Both edges must close this loop: FOR_PREP skips exactly past
        // FOR_LOOP, and FOR_LOOP jumps back to the instruction after
        // FOR_PREP with the same controls. The verifier checks each
        // instruction on its own, so other shapes are admitted; they run
        // canonically.
        // Admission keeps every jump target inside the code and FOR_PREP's
        // offset forward, so these are the targets dispatch would take.
        let after = prep + 1;
        let exit = Frame::jumped(after, prep_inst.sj());
        if exit <= after {
            return None;
        }
        let step_pc = exit - 1;
        let step_inst = *code.get(step_pc)?;
        if step_inst.opcode() != Instr::OP_FOR_LOOP
            || step_inst.a() != prep_inst.a()
            || Frame::jumped(exit, step_inst.sj()) != after
        {
            return None;
        }

        let base = prep_inst.a();
        let controls = [
            base,
            base.checked_add(1)?,
            base.checked_add(2)?,
            base.checked_add(3)?,
        ];
        // The first scan fixes the registers, facts and records; each later
        // scan solves the loop heads' facts from the back edges found so
        // far, until a scan finds every head's facts unchanged.
        let mut seed = None;
        let mut heads = Vec::new();
        // bounded: at most MAX_SCANS scans of one region
        for scan in 0..MAX_SCANS {
            let mut layout = Layout::seeded(seed.take(), std::mem::take(&mut heads));
            layout.head_slots = 4;
            // bounded: four numeric loop control registers
            for &register in &controls {
                layout.register(register)?;
                layout.fact(register)?;
            }
            layout.cur = layout.at_head(after, Facts::ENTRY);
            layout.outer_entry = layout.cur;
            layout.scan(bytecode, cost, after, Some(step_pc), Mode::Region)?;
            // The loop step reads the three hidden controls after the body,
            // guarded unless every path to it writes them; its taken edge
            // writes the counter and the visible variable.
            layout.read(controls[2])?;
            layout.read(controls[1])?;
            layout.read(controls[0])?;
            let taken = layout.written_facts(layout.cur, &[controls[0], controls[3]])?;
            let entry = layout.outer_entry;
            layout.back_edge(after, entry, taken);
            if scan == 0 || layout.restart {
                heads = std::mem::take(&mut layout.heads);
                seed = Some((
                    std::mem::take(&mut layout.registers),
                    std::mem::take(&mut layout.facts),
                    std::mem::take(&mut layout.records),
                ));
                continue;
            }
            let tail = Layout::charge(cost, Instr::OP_FOR_LOOP, step_pc);
            let (mut body, _) = layout.finish(4, tail)?;
            body.fast = FastPass::build(&body);
            return Some(Self {
                prep,
                body_pc: after,
                step_pc,
                body,
                head: Head::Numeric,
                backoff: AtomicU8::new(0),
            });
        }
        None
    }

    /// The `ipairs` region of the generic `for` whose `TFOR_CALL` is at
    /// `call`, entered after a canonical step continues the loop
    /// (`State::enter_ipairs_region`). The same body scan as a numeric
    /// loop's, with the `ipairs` step as the pass's end: it reads the
    /// control (guarded unless every path writes it, so a call that clears
    /// it refuses the plan), and its taken edge writes the control, the key
    /// and, with two variables, the value. Which iterator runs is only known
    /// at entry, so nothing here assumes it is `ipairs`.
    fn recognize_ipairs(bytecode: &Bytecode, call: usize, cost: &CostState) -> Option<Self> {
        let code = &bytecode.code;
        let call_inst = code[call];
        let vars = call_inst.b();
        // A third name and beyond are nil at every step: only a loop header
        // shared with iterators of other arities writes them, so they are
        // not taken. Taking them means nilling those slots on every step
        // before the poll, killing their facts and publication bits, and
        // nilling the whole window at exhaustion.
        if !(1..=2).contains(&vars) {
            return None;
        }
        // Compiled code: TFOR_CALL, then its TFOR_LOOP back to the body,
        // which lies wholly before the TFOR_CALL.
        let step_pc = call + 1;
        let step_inst = *code.get(step_pc)?;
        if step_inst.opcode() != Instr::OP_TFOR_LOOP || step_inst.a() != call_inst.a() {
            return None;
        }
        let body_pc = Frame::jumped(step_pc + 1, step_inst.sj());
        if body_pc >= call {
            return None;
        }
        let base = call_inst.a();
        let table = base.checked_add(1)?;
        let control = base.checked_add(2)?;
        let key = base.checked_add(3)?;
        let value = (vars == 2).then(|| base.checked_add(4)).flatten();
        if vars == 2 && value.is_none() {
            return None;
        }
        // A value some body instruction uses as a field receiver is bound as
        // a record at the body's first operation (`OpKind::Bind`). The
        // dataflow checks every use again; this only selects the form.
        let bind = value.filter(|&value| {
            code[body_pc..call].iter().any(|inst| match inst.opcode() {
                Instr::OP_GET_FIELD | Instr::OP_SELF => inst.b() == value,
                Instr::OP_SET_FIELD => inst.a() == value,
                Instr::OP_GET_TABLE => inst.b() == value && inst.c() != value,
                _ => false,
            })
        });
        let mut seed = None;
        let mut heads = Vec::new();
        // bounded: at most MAX_SCANS scans of one region
        for scan in 0..MAX_SCANS {
            let mut layout = Layout::seeded(seed.take(), std::mem::take(&mut heads));
            layout.head_slots = 2;
            layout.force_control = true;
            layout.register(control)?;
            layout.fact(control)?;
            layout.register(key)?;
            layout.fact(key)?;
            layout.cur = layout.at_head(body_pc, Facts::ENTRY);
            layout.outer_entry = layout.cur;
            if let Some(value) = bind {
                // Record 0, defined here on every pass: the taken edge
                // below kills the value's record facts, as for any record.
                if !layout.frozen {
                    layout.records.push(value);
                }
                let id = layout.record_id(value)?;
                let fact = layout.fact(value)?;
                let bit = 1u64 << fact;
                layout.cur = layout.cur.wrote(fact);
                layout.cur.rmust |= bit;
                layout.cur.rmay |= bit;
                layout.note_write(value);
                layout.ops.push(LoopOp {
                    kind: OpKind::Bind,
                    a: id as u8,
                    b: 0,
                    c: 0,
                });
                layout.charges.push((body_pc, 0));
            }
            layout.scan(bytecode, cost, body_pc, Some(call), Mode::Region)?;
            // A bound value is never a number: the step must store it to
            // the stack as any value.
            if bind.is_some_and(|value| layout.registers.contains(&value)) {
                return None;
            }
            layout.read(control)?;
            let mut taken = layout.written_facts(layout.cur, &[control, key])?;
            if let Some(value) = value {
                if layout.registers.contains(&value) {
                    taken = layout.written_facts(taken, &[value])?;
                } else if let Some(fact) = layout.facts.iter().position(|&r| r == value) {
                    // Any value, not a number: no record survives it.
                    let bit = 1u64 << fact;
                    taken.rmust &= !bit;
                    taken.rmay &= !bit;
                }
                // The step writes it: never an entry-read receiver or key.
                layout.note_write(value);
            }
            let entry = layout.outer_entry;
            layout.back_edge(body_pc, entry, taken);
            if scan == 0 || layout.restart {
                heads = std::mem::take(&mut layout.heads);
                seed = Some((
                    std::mem::take(&mut layout.registers),
                    std::mem::take(&mut layout.facts),
                    std::mem::take(&mut layout.records),
                ));
                continue;
            }
            // The step reads the iterator and the table from the stack: the
            // body must leave both as the entry found them.
            // bounded: the iterator and table registers
            for register in [base, table] {
                if layout.wrote.contains(&register)
                    || layout.method_writes.contains(&register)
                    || layout.records.contains(&register)
                    || layout
                        .min_cleared
                        .is_some_and(|cleared| register >= cleared)
                {
                    return None;
                }
            }
            // The step's charge is TFOR_CALL's index advance, one `Add` at
            // its cursor (`TFOR_LOOP` is free); `run_control_region`
            // charges it once the step is known to complete in the region.
            const _: () = assert!(Instr::fixed_charge(Instr::OP_TFOR_LOOP).is_none());
            let tail = (call + 1, cost.weight(Charge::Add));
            let (body, registers) = layout.finish(2, tail)?;
            let value = value
                .and_then(|value| registers.iter().position(|&r| r == value))
                .map(mirror_slot);
            return Some(Self {
                prep: call,
                body_pc,
                step_pc,
                body,
                head: Head::Ipairs {
                    base,
                    vars: vars as u8,
                    value,
                },
                backoff: AtomicU8::new(0),
            });
        }
        None
    }
}

/// A function whose code from pc 0 to its first `RETURN` is a numeric body,
/// possibly reading, truth-testing and storing fields of receiver tables
/// and branching forward to at most that `RETURN`, returning one
/// register or nothing, run by `State::try_numeric_leaf`.
#[derive(Debug)]
pub(super) struct NumericLeaf {
    body: Body,
    /// The returned register's mirror slot; `None` for `return` with no
    /// values.
    result: Option<u8>,
    /// The field sites the body reads and stores, in first-use order. A leaf
    /// with none and one result is pure: a typed loop region may call it.
    sites: Box<[FieldSite]>,
    /// The body reads number upvalues, from `Constant::Upvalue` slots filled
    /// from the called closure: by a direct call's entry
    /// (`State::try_numeric_leaf`), or once per loop region entry or method
    /// admission into a seed of the binding's own (`State::capture_seed`).
    pub(super) captures: bool,
    /// The callee's frame size, which admission would reserve.
    max_stack: usize,
    /// The constant slots' entry values, from the first constant slot
    /// (`Body::registers.len()`) on: each literal's value, and 0 for an
    /// upvalue or field slot. A region's leaf calls (`NumericLeaf::eval`,
    /// `run_leaf_fields`) start their mirror from this, or from the
    /// binding's copy with the captures filled (`State::capture_seed`),
    /// rather than walking the constants; a direct call
    /// (`State::try_numeric_leaf`) walks them for its captures and writes
    /// the literals there.
    seed: Box<[f64]>,
}

impl NumericLeaf {
    /// The leaf plan of `bytecode`, with fixed weights from `cost`. Every
    /// register the body reads before writing, as a number or as a field
    /// receiver, must be a parameter: any other is nil at admission, so
    /// canonical execution would fail or return nil, which the plan does not
    /// model.
    ///
    /// Try table bindings first so unused loads need no numeric guard or
    /// mirror copy. On failure, classify all receiver uses together before
    /// lowering a mixed body. Recognition runs inside closure creation on
    /// a runtime cache miss, so retrying once per load would rescan a
    /// quadratic amount of code between interrupt polls. Sharing the
    /// resulting Body across States would also share its fixed charges,
    /// which depend on the State's cost model.
    pub(super) fn recognize(bytecode: &Bytecode, cost: &CostState) -> Option<Self> {
        if bytecode.is_vararg {
            return None;
        }
        // The body runs to the first `RETURN`, which every forward edge of
        // the body must reach: one past it would run code the plan does not
        // model. An earlier `RETURN 0` (a void guard clause) could be taken
        // as an edge to the end, since a void return is free, settles
        // nothing and adds no safepoint; it is not, for want of a workload
        // whose hot method is excluded only by such a guard. Returning a
        // table (`return self`) also declines, as the result is read as a
        // number. A function that calls is not a leaf: a fallback at the
        // `CALL` after a committed store or a run callee would replay
        // effects.
        let end = bytecode
            .code
            .iter()
            .position(|inst| inst.opcode() == Instr::OP_RETURN)?;
        if let Some(leaf) = Self::recognize_with(bytecode, cost, end, None) {
            return Some(leaf);
        }
        if bytecode.upvalues.is_empty() {
            return None;
        }
        let receivers = Self::receiver_loads(bytecode, end);
        Self::recognize_with(bytecode, cost, end, Some(receivers)).filter(|leaf| leaf.captures)
    }

    /// Mark definitions, not capture indices. A field reads its receiver
    /// before overwriting the destination (often the same temporary).
    /// Track writes in scan order just like Layout::tables. This only
    /// selects a lowering: the scan still refuses a table load after a
    /// branch, a clobbered receiver or an unsafe numeric read at a join.
    fn receiver_loads(bytecode: &Bytecode, end: usize) -> Vec<bool> {
        let mut loads = vec![false; end];
        let mut definitions = vec![None; usize::from(bytecode.max_stack)];
        // bounded: one pass up to the first return
        for (pc, inst) in bytecode.code[..end].iter().enumerate() {
            #[cfg(test)]
            tests::VISITS.set(tests::VISITS.get() + 1);
            let opcode = inst.opcode();
            let receiver = match opcode {
                Instr::OP_GET_FIELD => Some(inst.b()),
                Instr::OP_SET_FIELD => Some(inst.a()),
                _ => None,
            };
            if let Some(register) = receiver
                && let Some(load) = definitions[usize::from(register)]
            {
                loads[load] = true;
            }
            if opcode == Instr::OP_GET_UPVAL {
                definitions[usize::from(inst.a())] = Some(pc);
            } else if matches!(
                opcode,
                Instr::OP_GET_FIELD | Instr::OP_LOAD_NUM | Instr::OP_MOVE | Instr::OP_UNM
            ) || ArithOp::decode(opcode).is_some()
            {
                definitions[usize::from(inst.a())] = None;
            }
        }
        loads
    }

    fn recognize_with(
        bytecode: &Bytecode,
        cost: &CostState,
        end: usize,
        receiver_loads: Option<Vec<bool>>,
    ) -> Option<Self> {
        let mut layout = Layout {
            receiver_loads,
            ..Layout::default()
        };
        let ret_pc = layout.scan(bytecode, cost, 0, Some(end), Mode::Leaf)?;
        if ret_pc != end {
            return None;
        }
        let ret = *bytecode.code.get(ret_pc)?;
        let result = match ret.return_count() {
            // The returned register is a read: `return x` must see a number.
            RetCount::Fixed(1) => Some(layout.read(ret.a())?),
            RetCount::Fixed(0) => None,
            _ => return None,
        };
        let params = u16::from(bytecode.num_params);
        let table_params_ok = layout.sites.iter().all(|site| match site.source {
            TableSource::Param(register) => register < params,
            TableSource::Upvalue(_) => true,
        });
        if !table_params_ok {
            return None;
        }
        let sites = std::mem::take(&mut layout.sites).into_boxed_slice();
        let captures = layout
            .constants
            .iter()
            .any(|constant| matches!(constant, Constant::Upvalue(_)));
        let tail = Layout::charge(cost, Instr::OP_RETURN, ret_pc);
        let (body, registers) = layout.finish(0, tail)?;
        // bounded: at most MIRROR_SLOTS registers
        for (slot, &register) in registers.iter().enumerate() {
            if body.guards & (1 << slot) != 0 && register >= params {
                return None;
            }
        }
        debug_assert!(
            body.constants
                .iter()
                .enumerate()
                .all(|(index, &(slot, _))| { usize::from(slot) == body.registers.len() + index })
        );
        let seed = body
            .constants
            .iter()
            .map(|&(_, constant)| match constant {
                Constant::Number(value) => value,
                Constant::Upvalue(_) | Constant::Field { .. } => 0.0,
            })
            .collect();
        Some(Self {
            body,
            result,
            sites,
            captures,
            max_stack: usize::from(bytecode.max_stack),
            seed,
        })
    }

    /// A fresh mirror holding the constants' entry values (`seed`, the
    /// leaf's own or a binding's with its captures filled), zero elsewhere.
    #[inline(always)]
    fn mirror(&self, seed: &[f64]) -> [f64; MIRROR_SLOTS] {
        debug_assert_eq!(seed.len(), self.seed.len());
        let mut y = [0.0f64; MIRROR_SLOTS];
        let first = self.body.registers.len();
        y[first..first + seed.len()].copy_from_slice(seed);
        y
    }
}

/// A loop region's call site resolved at entry: the callee, its runtime
/// (which holds the leaf plan), a method call's receiver and the leaf's
/// field sites resolved to live slots.
struct Resolved {
    callee: Val,
    runtime: Arc<BytecodeRuntime>,
    receiver: Val,
    /// A field leaf's sites; `None` for a leaf without any. Boxed so a
    /// region calling only leaves without fields keeps its resolved callees
    /// small.
    fields: Option<Box<FieldSlots>>,
    /// The leaf's seed with this callee's number captures filled
    /// (`State::capture_seed`); `None` for a leaf without captures, which
    /// starts from its own seed. Per binding, as two closures of one
    /// runtime may capture different numbers.
    captured: Option<Box<[f64]>>,
}

impl Resolved {
    fn leaf(&self) -> &NumericLeaf {
        self.runtime
            .numeric_leaf
            .as_ref()
            .expect("resolve_callees found a leaf plan for every call site")
    }

    /// The constants' entry values of this binding's calls.
    fn seed(&self) -> &[f64] {
        self.captured.as_deref().unwrap_or(&self.leaf().seed)
    }
}

/// One class's entry in a region-local method cache of a method call on a
/// record (`Callee::Dynamic`): the receiver metatable it was found through,
/// the method, its runtime (which holds the leaf plan) and its field sites.
struct RegionMethod {
    meta: TablePtr,
    method: Val,
    runtime: Arc<BytecodeRuntime>,
    /// The leaf's upvalue field sites, resolved at admission.
    fields: FieldSlots,
    /// Each field site's key.
    keys: [Val; MAX_FIELD_SITES],
    /// Each receiver site's last slot, a position hint as a record site's.
    hints: FieldSlots,
    has_fields: bool,
    /// As `Resolved::captured`, filled at admission.
    captured: Option<Box<[f64]>>,
}

impl RegionMethod {
    fn leaf(&self) -> &NumericLeaf {
        self.runtime
            .numeric_leaf
            .as_ref()
            .expect("admit_method found a leaf plan")
    }

    /// The constants' entry values of this method's calls.
    fn seed(&self) -> &[f64] {
        self.captured.as_deref().unwrap_or(&self.leaf().seed)
    }
}

/// Mask an operand into the mirror; every operand is below `MIRROR_SLOTS`
/// by construction, so this only spares the bounds check.
#[inline(always)]
fn at(slot: u8) -> usize {
    usize::from(slot) % MIRROR_SLOTS
}

impl State {
    /// Run the `ipairs` region whose body `ip` is at, a generic `for` back
    /// edge having just been taken there: the state the region's passes
    /// start from, as `FOR_PREP` leaves a numeric region's. The step that
    /// edge followed may be the dispatch loop's own or the iterator
    /// callback's; either leaves the stack, the call-site record and the
    /// meter as canonical dispatch continues from, and the region proves
    /// at entry what it relies on (the iterator at its own registers, the
    /// table, the guards). Returns with `ip` past `TFOR_LOOP` once the loop
    /// ends, at the `TFOR_CALL` for a step the callback must make, or
    /// unchanged when the entry checks refuse.
    ///
    /// The fused back edge calls this only when the step yielded key 1, the
    /// first step of `ipairs(t)`: a region that hands a step back then
    /// leaves the rest of that loop to canonical dispatch instead of being
    /// attempted again at every element. The entry would be exact at any
    /// step; the key only bounds the attempts.
    #[inline(never)]
    pub(super) fn enter_ipairs_region(&mut self, frame: &Frame, ip: &mut usize) -> Result<()> {
        let Some(region) = frame.runtime.numeric_loops.get_ipairs(*ip) else {
            return Ok(());
        };
        // The iterator the region will step, at its own registers: admitted
        // bytecode may reach this body from another loop's back edge.
        let Head::Ipairs { base: first, .. } = region.head else {
            return Ok(());
        };
        let iterator = self.stack[frame.stack_bottom + usize::from(first)];
        if !matches!(iterator.kind(), ValKind::RustFn(f) if f == crate::lua_std::IPAIRS_ITER) {
            return Ok(());
        }
        self.run_numeric_loop(region, frame, ip)
    }

    /// Run the numeric region `region` of `frame` after its `FOR_PREP`
    /// entered the loop, with the cursor `ip` just past `FOR_PREP`. Returns
    /// with `ip` past `FOR_LOOP` once the loop ends, or unchanged when the
    /// entry checks refuse (canonical dispatch then runs the loop).
    /// On an error `ip` names the instruction that failed, as canonical
    /// dispatch would.
    #[inline(never)]
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub(super) fn run_numeric_loop(
        &mut self,
        region: &NumericLoop,
        frame: &Frame,
        ip: &mut usize,
    ) -> Result<()> {
        #[cfg(feature = "cost-fold-cap")]
        {
            if !paths::regions() {
                return Ok(());
            }
            paths::region_event("region entry", frame, *ip);
        }
        let result = if region.body.control {
            match region.head {
                Head::Numeric => self.run_control_shape::<false>(region, frame, ip),
                Head::Ipairs { .. } => self.run_control_shape::<true>(region, frame, ip),
            }
        } else if region.body.calls.is_empty() {
            self.run_region::<false>(region, frame, ip)
        } else {
            self.run_region::<true>(region, frame, ip)
        };
        #[cfg(feature = "cost-fold-cap")]
        if result.is_ok() && *ip != region.step_pc + 1 {
            paths::region_event("region fallback", frame, *ip);
        }
        result
    }

    /// The control runner instantiated for `region`'s body shape, under the
    /// head `IPAIRS` names. The head is a parameter rather than a test in
    /// the runner so a numeric-for region compiles without the `ipairs`
    /// step's state. Sharing one copy changed the register allocation of the
    /// no-records, no-calls copy (its written-slot mask moved to the stack),
    /// a net of about seven retired instructions more per iteration of an
    /// indexed-read loop (bench/numeric_index, 3.5%).
    #[inline(always)]
    fn run_control_shape<const IPAIRS: bool>(
        &mut self,
        region: &NumericLoop,
        frame: &Frame,
        ip: &mut usize,
    ) -> Result<()> {
        let body = &region.body;
        match (
            body.records.is_empty(),
            body.calls.is_empty(),
            body.inner.is_empty(),
        ) {
            (true, true, true) => {
                self.run_control_region::<false, false, false, IPAIRS>(region, frame, ip)
            }
            (true, true, false) => {
                self.run_control_region::<false, false, true, IPAIRS>(region, frame, ip)
            }
            (false, true, true) => {
                self.run_control_region::<true, false, false, IPAIRS>(region, frame, ip)
            }
            (false, true, false) => {
                self.run_control_region::<true, false, true, IPAIRS>(region, frame, ip)
            }
            (true, false, true) => {
                self.run_control_region::<false, true, false, IPAIRS>(region, frame, ip)
            }
            (true, false, false) => {
                self.run_control_region::<false, true, true, IPAIRS>(region, frame, ip)
            }
            (false, false, true) => {
                self.run_control_region::<true, true, false, IPAIRS>(region, frame, ip)
            }
            (false, false, false) => {
                self.run_control_region::<true, true, true, IPAIRS>(region, frame, ip)
            }
        }
    }

    /// `run_numeric_loop` for a body with leaf calls (`CALLS`) or without,
    /// compiled apart so a body without calls keeps passes free of the call
    /// arms and the per-operation charge test.
    #[inline(always)]
    fn run_region<const CALLS: bool>(
        &mut self,
        region: &NumericLoop,
        frame: &Frame,
        ip: &mut usize,
    ) -> Result<()> {
        let base = frame.stack_bottom;
        let body = &region.body;
        let mut x = [0.0f64; MIRROR_SLOTS];
        if !self.load_mirror(body, frame, base, &mut x) {
            return Ok(());
        }
        let mut callees: [Option<Resolved>; MAX_CALLS] = Default::default();
        if CALLS && !self.resolve_callees(body, frame, &mut callees) {
            return Ok(());
        }
        // The straight-line runner charges each leaf's whole weight; a
        // leaf with branches charges its path, which the control runner
        // follows. Which leaf a site calls is known only here, so such a
        // loop is handed to the control runner, which makes its own
        // admission from the same state: nothing ran between the two and
        // only caches were refilled. A body that is not `control` has no
        // jumps, indexed reads, nested loops, dynamic callees or `ipairs`
        // head, so no records either, which names the instantiation.
        // Teaching this runner paths instead cost `method` and `global`
        // about 18% in a first build (reference/performance.md, "Field
        // leaves with forward branches"). The first resolution is dropped
        // before the second, so its boxes are not live twice.
        if CALLS
            && callees
                .iter()
                .flatten()
                .any(|resolved| resolved.leaf().body.control)
        {
            drop(callees);
            debug_assert!(matches!(region.head, Head::Numeric) && body.records.is_empty());
            return self.run_control_region::<false, true, false, false>(region, frame, ip);
        }
        if CALLS
            && callees
                .iter()
                .flatten()
                .any(|resolved| resolved.fields.is_some())
        {
            self.run_passes::<CALLS, true>(region, frame, ip, x, &callees)
        } else {
            self.run_passes::<CALLS, false>(region, frame, ip, x, &callees)
        }
    }

    /// `run_region`'s passes, with the mirror loaded and the callees
    /// resolved; compiled apart for bodies calling field leaves (`FIELDS`),
    /// so a body calling only leaves without fields keeps its calls free of
    /// the field-site test.
    #[inline(always)]
    fn run_passes<const CALLS: bool, const FIELDS: bool>(
        &mut self,
        region: &NumericLoop,
        frame: &Frame,
        ip: &mut usize,
        mut x: [f64; MIRROR_SLOTS],
        callees: &[Option<Resolved>; MAX_CALLS],
    ) -> Result<()> {
        let base = frame.stack_bottom;
        let body = &region.body;
        let leaf = |index: usize| {
            callees[index]
                .as_ref()
                .expect("resolve_callees resolved every call site")
                .leaf()
        };
        let weight = body
            .calls
            .iter()
            .enumerate()
            .fold(body.weight, |sum, (index, _)| {
                sum.saturating_add(leaf(index).body.weight)
            });

        let step_pc = region.step_pc;
        let mut written: u32 = 0;
        let mut published = false;
        // The fast value program's computed slots hold their values.
        let mut primed = false;
        // The call site whose callee is loaded and not yet called, which an
        // exit puts back in its register.
        let mut loaded: Option<usize> = None;
        let result = 'pass: loop {
            // When the pass's sum fits the balance no charge of it can be
            // refused, so its sum, or the prefix before an exit, is debited
            // at once.
            // Every leaf here is straight-line (`run_region`), so its whole
            // weight is what it charges.
            let fast = self.cost_fits(weight);
            if !CALLS && fast {
                if weight != 0 {
                    self.debit_folded(weight);
                    #[cfg(feature = "cost-fold-cap")]
                    body.record_charges(FULL_PATH);
                }
                if let Some(fast) = &body.fast {
                    if !primed {
                        // bounded: one pass over the computed slots
                        for op in &fast.prologue {
                            x[at(op.a)] = eval(op, &x);
                        }
                        primed = true;
                    }
                    // bounded: one pass over the value program's operations
                    for op in &fast.ops {
                        x[at(op.a)] = eval(op, &x);
                    }
                } else {
                    // bounded: one pass over the region body's operations
                    for op in &body.ops {
                        x[at(op.a)] = eval(op, &x);
                    }
                }
                // Nothing exits mid-pass here, so the whole pass's writes
                // are published at once.
                written |= body.writes;
            } else if !CALLS {
                // bounded: one pass over the region body's operations and charges
                for (op, &(cursor, charge)) in body.ops.iter().zip(&body.charges) {
                    if charge != 0 {
                        *ip = cursor;
                        if let Err(error) = self.charge_dispatch(cursor, charge) {
                            break 'pass Err(error);
                        }
                    }
                    x[at(op.a)] = eval(op, &x);
                    written |= 1 << op.a;
                }
                let (cursor, charge) = body.tail;
                if charge != 0 {
                    *ip = cursor;
                    if let Err(error) = self.charge_dispatch(cursor, charge) {
                        break Err(error);
                    }
                }
            } else {
                // bounded: one pass over the region body's operations and charges
                for (index, (op, &(cursor, charge))) in
                    body.ops.iter().zip(&body.charges).enumerate()
                {
                    if !fast && charge != 0 {
                        *ip = cursor;
                        if let Err(error) = self.charge_dispatch(cursor, charge) {
                            break 'pass Err(error);
                        }
                    }
                    match op.kind {
                        OpKind::Load => {
                            // The register holds the callee, not a number, until
                            // the call writes it.
                            let site = usize::from(op.b);
                            written &= !(1 << body.calls[site].slot);
                            loaded = Some(site);
                        }
                        OpKind::Call => {
                            let site = &body.calls[usize::from(op.b)];
                            let callee = leaf(usize::from(op.b));
                            // The call's admission safepoint, and in the
                            // per-operation path a callee charge that could be
                            // refused, hand the call to canonical dispatch.
                            if self.heap.gc_poll_requested()
                                || (!fast && !self.cost_fits(callee.body.weight))
                            {
                                if fast {
                                    self.debit_folded(prefix_weight(body, &leaf, index));
                                    #[cfg(feature = "cost-fold-cap")]
                                    record_pass(body, &leaf, index, false);
                                }
                                *ip = site.pc;
                                break 'pass Ok(());
                            }
                            // Leaf parameter `p` is argument `p`;
                            // `resolve_callees` checked every guarded one is
                            // a number passed.
                            let argument = |register: u16| x[at(site.args[usize::from(register)])];
                            let fields = if FIELDS {
                                callees[usize::from(op.b)]
                                    .as_ref()
                                    .and_then(|resolved| resolved.fields.as_deref())
                            } else {
                                None
                            };
                            let seed = callees[usize::from(op.b)]
                                .as_ref()
                                .expect("resolve_callees resolved every call site")
                                .seed();
                            let (result, _) = match fields {
                                None => callee.eval::<false>(seed, argument),
                                Some(fields) => {
                                    self.run_leaf_fields(callee, seed, fields, argument)
                                }
                            };
                            #[cfg(feature = "cost-fold-cap")]
                            paths::region_event("region call", frame, site.pc);
                            if !fast {
                                // bounded: one leaf body's charge sites plus its tail charge
                                for &(cursor, charge) in callee
                                    .body
                                    .charges
                                    .iter()
                                    .chain(std::iter::once(&callee.body.tail))
                                {
                                    if charge != 0
                                        && let Err(error) = self.charge_dispatch(cursor, charge)
                                    {
                                        break 'pass Err(error);
                                    }
                                }
                            }
                            // Without a result `above` holds `r`'s own slot,
                            // so the write is dropped again.
                            x[at(op.a)] = result;
                            written = (written | 1 << op.a) & !site.above;
                            let cleared = base + usize::from(site.cleared());
                            self.stack[cleared..frame.top].fill(Val::NIL);
                            self.record_call_site(site.pc + 1);
                            loaded = None;
                        }
                        _ => {
                            x[at(op.a)] = eval(op, &x);
                            written |= 1 << op.a;
                        }
                    }
                }
                if fast {
                    if weight != 0 {
                        self.debit_folded(weight);
                        #[cfg(feature = "cost-fold-cap")]
                        record_pass(body, &leaf, body.ops.len(), true);
                    }
                } else {
                    let (cursor, charge) = body.tail;
                    if charge != 0 {
                        *ip = cursor;
                        if let Err(error) = self.charge_dispatch(cursor, charge) {
                            break Err(error);
                        }
                    }
                }
            }

            #[cfg(feature = "cost-fold-cap")]
            paths::region_event("region pass", frame, step_pc);
            // FOR_LOOP, from the mirror's controls.
            *ip = step_pc + 1;
            let step = x[2];
            let next = x[0] + step;
            if !super::eval_control::check_numeric_for_condition(next, x[1], step) {
                break Ok(());
            }
            if !published {
                // Replace every value the first iteration overwrote before
                // the checkpoint can collect: from here on the written slots
                // hold numbers on the stack too.
                self.publish_mirror(body, base, &x, written);
                published = true;
            }
            if let Err(error) = self.poll_gc_checkpoint() {
                break Err(error);
            }
            x[0] = next;
            x[3] = next;
            written |= 0b1001;
            *ip = region.body_pc;
        };
        self.publish_mirror(body, base, &x, written);
        self.publish_captures(body, frame, &x, written);
        // Last, so no published number overwrites it.
        if CALLS
            && let Some(site) = loaded
            && let Some(resolved) = &callees[site]
        {
            let function = base + usize::from(body.calls[site].register);
            self.stack[function] = resolved.callee;
            if body.calls[site].callee.method() {
                self.stack[function + 1] = resolved.receiver;
            }
        }
        result
    }

    /// `run_numeric_loop` for a body with forward branches, indexed reads,
    /// records, nested loops or method calls on a record, and for every
    /// `ipairs` region, whose step can leave the loop. The operations
    /// run by index, a branch or jump moving the index forward to its
    /// target, a nested loop's taken back edge moving it back.
    ///
    /// Beyond the straight-line runner's argument:
    /// - Each indexed read's receiver is read once at entry and must be a
    ///   table: it is an upvalue or a register the body never writes, so the
    ///   binding stays fixed. The region's only table stores (records' and
    ///   field leaves') overwrite live slots under string keys, so they
    ///   change no numeric element. Each read is a raw get with the number
    ///   key, as `GET_TABLE` makes first; a number result is the canonical
    ///   result even under a metatable, which only a raw nil consults.
    ///   Anything else publishes
    ///   the mirror and exits with the cursor on the read's first
    ///   instruction, both of whose instructions are free, so canonical
    ///   dispatch makes the read with its full semantics.
    /// - A slot whose stack value may not be a number canonical execution
    ///   would root alike (`written & !published`: never published, or
    ///   overwritten on the stack by a record or test since) is published before a back-edge checkpoint that services the poll
    ///   flag, so every collection and interrupt sees numbers where
    ///   canonical execution would have overwritten the old values. A back
    ///   edge whose flag is clear publishes nothing: until the flag is set
    ///   nothing reads the frame's registers (no Lua, host or allocation
    ///   runs in a pass, a leaf reads the mirror, a method's captures lie
    ///   below the frame), and every exit publishes `written`. Publishing at
    ///   every back edge cost `column_key`, whose record and value share a
    ///   register and so republish every pass, about 7 percent of its wall.
    /// - The pass bound is the sum of every operation's weight, which
    ///   bounds any path, so when it fits the balance each executed
    ///   operation's weight is debited with no admission test.
    ///
    /// Records (`RECORDS`, compiled apart so other bodies keep passes free
    /// of their arms): a `GET_TABLE` whose next use of its destination is
    /// a field receiver (`GET_FIELD`, `SELF`, `SET_FIELD`, or a `GET_TABLE`
    /// by another register's key) reads a record, a raw element that must be a table,
    /// else the region exits at the read's first instruction as above. The
    /// recognizer proves every field access of a record is reached only
    /// through a record read of the same pass on every path, that a record
    /// is never read as a number or stored, that no register read before
    /// written in a pass may still hold one, and that no record register is
    /// a loop control or an invariant receiver. The record goes onto the
    /// stack at once, as canonical dispatch leaves it, and clears its
    /// register's mirror bits, so no exit publishes an older number over it
    /// and the next checkpoint republishes a number written after it.
    /// - A record field read takes the key's live slot raw (no `__index`
    ///   consulted, as for any raw hit) and must hold a number; otherwise
    ///   the region exits at the free `GET_FIELD`. A `GET_TABLE d r k` on a
    ///   record reads it the same way by the string in key register `k`,
    ///   which the body never writes and the entry reads once
    ///   (`SiteKey::Register`); it exits at that `GET_TABLE`, with the record
    ///   already on the stack in `r`, so canonical dispatch reads the key
    ///   with its full semantics.
    /// - A record store resolves the key's live slot before its
    ///   `TableWrite` charge; a key not live there exits at the `SET_FIELD`
    ///   with nothing charged for it, and canonical dispatch charges and
    ///   stores with full semantics (`__newindex`, a new key). Otherwise the
    ///   charge, which may refuse with no store made, then
    ///   `GcHeap::overwrite_live_slot`, the overwrite a cached `SET_FIELD`
    ///   makes. Stores write numbers into live slots under string keys, so
    ///   no key is created or removed and no table version moves: number
    ///   keyed element reads of the tables resolved at entry are unchanged,
    ///   entry-read fields are guarded by the key check at entry
    ///   (`State::resolve_record_keys`, which also declines `__index`), and
    ///   record reads re-read the live slot, so aliased records (two records
    ///   one table, a record its own source) are exact.
    /// - A site's last slot is reused while the table and version are the
    ///   same, else as a key-checked position (`Table::renew_slot`), which
    ///   records of one layout share, else looked up. Inline caches are
    ///   neither consulted nor refilled; they only accelerate.
    ///
    /// Nested loops: an inner `FOR_PREP` (`Prep`) reads its controls from
    /// the mirror, numbers by the entry guards, and either writes all four
    /// or goes past its `FOR_LOOP` with nothing written; an inner
    /// `FOR_LOOP` (`Step`) computes the next counter, and on the taken edge
    /// publishes the slots that need it (as above) if the poll will be
    /// serviced, polls
    /// with the cursor past it, and only then writes the counters, as the
    /// region's own step does. Every back edge ends a charge segment: the
    /// fast test is made again there, and between two of them each
    /// operation runs at most once, so the sum of every weight still bounds
    /// a segment. The recognizer solves the facts at each loop head to a
    /// fixpoint over its back edges, so a read the second iteration makes
    /// is proven as the first's.
    ///
    /// Calls (`CALLS`): as in the straight-line runner, a call runs its
    /// leaf on the mirror after reading the poll flag and, in a
    /// per-operation segment, after `State::cost_fits` admits the
    /// whole leaf, else exits at the `CALL` with the callee and receiver
    /// put back last. The recognizer tracks per path which registers a
    /// call left nil, so a branch beside a call is exact. A method call on
    /// a record (`Callee::Dynamic`) looks its method up on every pass: an
    /// own raw value of the key exits at the free `SELF`; otherwise the
    /// receiver's metatable selects an entry of the site's region-local
    /// cache, filled by `State::region_method` and `State::admit_method`
    /// on a miss. An entry stays exact for the whole run: no store of the
    /// region or of any admitted leaf is under `__index` or under a key the
    /// region relies on (method keys, callee names, entry-read fields), and
    /// nothing creates or removes a key or sets a metatable, so every link
    /// of the route answers the same. The leaf's receiver fields are found
    /// per pass on the record, as record sites are, and every read one
    /// must hold a number before the leaf runs, else the region exits at
    /// the `CALL`. In a fast segment a method's leaf weight joins the bound
    /// (`weight` still bounds what remains), else the segment turns
    /// per-operation. A cached entry is used only when its metatable handle
    /// is the live metatable of this pass's receiver, and nothing in the
    /// region allocates, so no handle is recycled during a run: an entry
    /// whose metatable died can match no later receiver, and a matched one
    /// reaches its method through the same protected route. (A receiver
    /// need not stay reachable: an `ipairs` record bound from key 1 may
    /// have come from the iterator callback through `__index`, owned by no
    /// table, and dies once the step replaces it.)
    ///
    /// The `ipairs` head (`IPAIRS`): each pass ends in `State::ipairs_step`
    /// on the table resolved at entry instead of `FOR_LOOP`, as the module
    /// comment says. A body using the value as a record starts with
    /// `OpKind::Bind`, which binds the record from the value the step left
    /// on the stack, or exits at the body's first instruction, before
    /// anything of the pass ran or was charged. Record stores overwrite
    /// live string-keyed slots, so they never change an element the step
    /// reads.
    #[inline(never)]
    fn run_control_region<
        const RECORDS: bool,
        const CALLS: bool,
        const NESTED: bool,
        const IPAIRS: bool,
    >(
        &mut self,
        region: &NumericLoop,
        frame: &Frame,
        ip: &mut usize,
    ) -> Result<()> {
        let base = frame.stack_bottom;
        let body = &region.body;
        if CALLS {
            let backoff = region.backoff.load(Ordering::Relaxed);
            if backoff != 0 {
                region.backoff.store(backoff - 1, Ordering::Relaxed);
                return Ok(());
            }
        }
        let mut x = [0.0f64; MIRROR_SLOTS];
        if !self.load_mirror(body, frame, base, &mut x) {
            return Ok(());
        }
        // An `ipairs` region's table: the body never writes its register,
        // so it is read once; its contents are read live at every step.
        // `IPAIRS` is the head's own test (`run_control_shape`).
        let ipairs_table = match region.head {
            Head::Ipairs { base: first, .. } if IPAIRS => {
                let Some(ptr) = self.stack[base + usize::from(first) + 1].as_table_ptr() else {
                    return Ok(());
                };
                Some(ptr)
            }
            _ => None,
        };
        let mut exhausted: Option<(usize, u8)> = None;
        let mut tables = [None::<TablePtr>; MAX_INDEXED];
        // bounded: at most MAX_INDEXED indexed reads
        for (table, &(receiver, _)) in tables.iter_mut().zip(&body.indexed) {
            let value = match receiver {
                Receiver::Upvalue(index) => self.upvalue_value(frame.upvalues.as_slice(), index),
                Receiver::Register(register) => self.stack[base + usize::from(register)],
            };
            let Some(ptr) = value.as_table_ptr() else {
                return Ok(());
            };
            *table = Some(ptr);
        }
        let mut decided = [(Val::NIL, false); MAX_DECIDED];
        if !self.decide_tests(body, frame, &mut decided) {
            return Ok(());
        }
        let mut keys = [Val::NIL; MAX_RECORD_SITES];
        if RECORDS && !self.resolve_record_keys(body, frame, &mut keys) {
            return Ok(());
        }
        // Each record's table this pass, and each record site's last slot:
        // a position hint, compared by handle and never dereferenced on
        // another table without its key check.
        let mut callees: [Option<Resolved>; MAX_CALLS] = Default::default();
        // Empty at every entry on purpose. An entry's method binding and
        // upvalue-field proofs hold for one run only: between runs, code can
        // overwrite the method under the same key (same metatable, same
        // slot, so neither handle nor shape version notices), rebind an
        // upvalue to another table, or put a non-number in a proved slot,
        // and admission also depends on this entry's stack base. Keeping
        // entries across runs needs validation of all of that.
        let mut methods: [Vec<RegionMethod>; MAX_CALLS] = Default::default();
        // Per call site: the method and receiver a method lookup on a record
        // found this pass, and the cache entry.
        let mut current = [(Val::NIL, None::<TablePtr>, 0usize); MAX_CALLS];
        let mut method_keys = [Val::NIL; MAX_CALLS];
        // A method's field sites this pass, resolved before its leaf runs.
        let mut method_slots: FieldSlots = [None; MAX_FIELD_SITES];
        let mut relied = Vec::new();
        let mut weight = body.weight;
        if CALLS {
            if !self.resolve_callees(body, frame, &mut callees) {
                return Ok(());
            }
            if body.calls.iter().any(|site| site.callee.dynamic()) {
                #[cfg(feature = "disable-inline-caches")]
                if super::caches::hits_disabled() {
                    return Ok(());
                }
                relied = self.relied_keys(body, frame);
            }
            // bounded: at most MAX_CALLS call sites
            for ((site, resolved), key) in body.calls.iter().zip(&callees).zip(&mut method_keys) {
                if let Callee::Dynamic { key: literal, .. } = site.callee {
                    *key = frame.literal(literal);
                }
                if let Some(resolved) = resolved {
                    weight = weight.saturating_add(resolved.leaf().body.weight);
                }
            }
        }
        let mut records = [None::<TablePtr>; MAX_RECORDS];
        let mut found = [None::<(TablePtr, SlotRef)>; MAX_RECORD_SITES];
        let step_pc = region.step_pc;
        let mut written: u32 = 0;
        let mut published: u32 = 0;
        // The call site whose callee is loaded and not yet called, which an
        // exit puts back in its register.
        let mut loaded: Option<usize> = None;
        // A segment, from a pass's start or a back edge to the next back edge
        // or the pass's end, tests once whether it runs fast: kept apart, the
        // test stays out of the operation loop. A method call whose leaf
        // does not fit turns the rest of its segment per-operation.
        let mut slow;
        let mut first_pass = true;
        let result = 'pass: loop {
            let mut k = 0;
            slow = false;
            // bounded: each segment ends at a back edge, which polls, or at
            // the pass's end
            'segment: loop {
                // `weight` counts arms a pass may skip, so near the budget
                // edge this test fails on every segment, kept so on purpose:
                // the two arms differ only on a positive charge (a zero
                // charge does the same nothing in both), and a positive
                // charge on the per-operation arm spends the balance this
                // test found no larger than `weight`. A per-path test would
                // save nothing but that bounded run of `charge_dispatch`.
                let fast = !slow && (self.cost_fits(weight));
                // bounded: branches only advance the operation index within this pass
                while let Some(op) = body.ops.get(k) {
                    let (cursor, charge) = body.charges[k];
                    // A store resolves its slot before its charge: a key not
                    // live there exits with nothing charged for it.
                    let mut store = None;
                    if RECORDS && let OpKind::RecordStore = op.kind {
                        let site = usize::from(op.b) % MAX_RECORD_SITES;
                        let table = records
                            [usize::from(body.record_sites[site].record) % MAX_RECORDS]
                            .expect("a record is defined on every path to its use");
                        match self.record_slot(table, keys[site], &mut found[site]) {
                            Some((slot, _)) => store = Some((table, slot)),
                            None => {
                                *ip = cursor - 1;
                                break 'pass Ok(());
                            }
                        }
                    }
                    if charge != 0 {
                        if fast {
                            self.debit_folded(charge);
                            #[cfg(feature = "cost-fold-cap")]
                            crate::cost_meter::fold_cap::record(cursor, charge);
                        } else {
                            *ip = cursor;
                            if let Err(error) = self.charge_dispatch(cursor, charge) {
                                break 'pass Err(error);
                            }
                        }
                    }
                    k += 1;
                    match op.kind {
                        OpKind::Branch(compare) => {
                            if !holds(compare, x[at(op.b)], x[at(op.c)]) {
                                k = usize::from(op.a);
                            }
                        }
                        OpKind::Jump => k = usize::from(op.a),
                        OpKind::Index => {
                            let (_, exit) = body.indexed[usize::from(op.b)];
                            let table = tables[usize::from(op.b) % MAX_INDEXED]
                                .expect("every indexed receiver was resolved at entry");
                            let value = self.heap.table(table).get_number(x[at(op.c)]);
                            let Some(n) = value.as_num() else {
                                *ip = exit;
                                break 'pass Ok(());
                            };
                            x[at(op.a)] = n;
                            written |= 1 << op.a;
                        }
                        // Only a body with records holds the record arms.
                        OpKind::Record if RECORDS => {
                            let (_, exit) = body.indexed[usize::from(op.b)];
                            let table = tables[usize::from(op.b) % MAX_INDEXED]
                                .expect("every indexed receiver was resolved at entry");
                            let value = self.heap.table(table).get_number(x[at(op.c)]);
                            let Some(record) = value.as_table_ptr() else {
                                *ip = exit;
                                break 'pass Ok(());
                            };
                            let id = usize::from(op.a) % MAX_RECORDS;
                            records[id] = Some(record);
                            let (register, slot) = body.records[id];
                            // The stack holds the record as canonical dispatch
                            // leaves it: no exit publishes an older number over
                            // it, and the next checkpoint republishes a number
                            // written after it.
                            self.stack[base + usize::from(register)] = Val::table(record);
                            if let Some(slot) = slot {
                                written &= !(1 << slot);
                                published &= !(1 << slot);
                            }
                        }
                        // The step's value, already on the stack and rooted
                        // there. A pass that cannot bind it has run and
                        // charged nothing, so canonical dispatch runs the
                        // whole pass from its first instruction.
                        //
                        // Eager on purpose: a value no table hands the rest
                        // of the loop back (the key-1 entry rule allows no
                        // retry) even when the pass's path never uses it as
                        // a record. A lazy bind at each consumer was weighed
                        // on 2026-12-01 and left unbuilt, no registered
                        // workload iterating records mixed with non-tables.
                        // It owes more than `Facts.rmust`: proof that the
                        // register still holds this step's value (no write,
                        // method destination or call clear since), a bind on
                        // every edge into a consumer where the binding is not
                        // definite, and an exit at the consumer's first
                        // canonical instruction (the `GET_FIELD` of a fused
                        // truth test, the `SELF` of a method) before its
                        // charge, since `body_pc` would replay the prefix.
                        // The tombstone guard `if e then ... e.x end` also
                        // needs a fresh truth test of the yielded register
                        // every pass, which `DecidedTest` cannot give: the
                        // step writes that register.
                        OpKind::Bind if RECORDS && IPAIRS => {
                            let id = usize::from(op.a) % MAX_RECORDS;
                            let (register, _) = body.records[id];
                            let value = self.stack[base + usize::from(register)];
                            let Some(record) = value.as_table_ptr() else {
                                *ip = region.body_pc;
                                break 'pass Ok(());
                            };
                            records[id] = Some(record);
                        }
                        OpKind::RecordRead if RECORDS => {
                            let site = usize::from(op.b) % MAX_RECORD_SITES;
                            let table = records
                                [usize::from(body.record_sites[site].record) % MAX_RECORDS]
                                .expect("a record is defined on every path to its use");
                            let Some(n) = self
                                .record_slot(table, keys[site], &mut found[site])
                                .and_then(|(_, value)| value.as_num())
                            else {
                                *ip = cursor - 1;
                                break 'pass Ok(());
                            };
                            x[at(op.a)] = n;
                            written |= 1 << op.a;
                        }
                        OpKind::RecordTest(truthy) if RECORDS => {
                            let site = usize::from(op.b) % MAX_RECORD_SITES;
                            let table = records
                                [usize::from(body.record_sites[site].record) % MAX_RECORDS]
                                .expect("a record is defined on every path to its use");
                            let Some((_, value)) =
                                self.record_slot(table, keys[site], &mut found[site])
                            else {
                                // The fused pair's cursor is past its `TEST`;
                                // the miss resumes at the `GET_FIELD`.
                                *ip = cursor - 2;
                                break 'pass Ok(());
                            };
                            let (register, slot) = body.tests[usize::from(op.c)];
                            // The stack holds the value as canonical dispatch
                            // leaves it, and no number publishes over it.
                            self.stack[base + usize::from(register)] = value;
                            if let Some(slot) = slot {
                                written &= !(1 << slot);
                                published &= !(1 << slot);
                            }
                            if value.truthy() == truthy {
                                k = usize::from(op.a);
                            }
                        }
                        OpKind::Decided => {
                            let index = usize::from(op.b) % MAX_DECIDED;
                            let (value, taken) = decided[index];
                            if let Some((register, slot)) = body.decided[index].register {
                                // The fused load's value, as `GET_UPVAL`
                                // leaves it, and no number publishes over it.
                                self.stack[base + usize::from(register)] = value;
                                if let Some(slot) = slot {
                                    written &= !(1 << slot);
                                    published &= !(1 << slot);
                                }
                            }
                            if taken {
                                k = usize::from(op.a);
                            }
                        }
                        OpKind::RecordStore if RECORDS => {
                            let (table, slot) = store.expect("the store resolved its slot");
                            // A live overwrite under a key proven not `__index`
                            // at entry, so inherited routes stay standing.
                            let stored =
                                self.heap
                                    .overwrite_live_slot(table, slot, Val::num(x[at(op.c)]));
                            debug_assert!(stored, "a slot resolved just before stays live");
                        }
                        OpKind::Prep if NESTED => {
                            let inner = &body.inner[usize::from(op.b)];
                            let [start, limit, step, visible] = inner.controls;
                            let first = x[at(start)];
                            if super::eval_control::check_numeric_for_condition(
                                first,
                                x[at(limit)],
                                x[at(step)],
                            ) {
                                x[at(visible)] = first;
                                written |= 1 << start | 1 << limit | 1 << step | 1 << visible;
                            } else {
                                k = inner.exit;
                            }
                        }
                        OpKind::Step if NESTED => {
                            let inner = &body.inner[usize::from(op.b)];
                            #[cfg(feature = "cost-fold-cap")]
                            paths::region_event("region pass", frame, inner.step_pc);
                            let [counter, limit, step, visible] = inner.controls;
                            let by = x[at(step)];
                            let next = x[at(counter)] + by;
                            if super::eval_control::check_numeric_for_condition(
                                next,
                                x[at(limit)],
                                by,
                            ) {
                                *ip = inner.step_pc + 1;
                                if self.heap.gc_poll_requested() {
                                    let fresh = written & !published;
                                    if fresh != 0 {
                                        self.publish_mirror(body, base, &x, fresh);
                                        published |= fresh;
                                    }
                                    if let Err(error) = self.poll_gc_checkpoint() {
                                        break 'pass Err(error);
                                    }
                                }
                                x[at(counter)] = next;
                                x[at(visible)] = next;
                                written |= 1 << counter | 1 << visible;
                                slow = false;
                                k = inner.body;
                                continue 'segment;
                            }
                        }
                        OpKind::Load if CALLS => {
                            // The register holds the callee, not a number, until
                            // the call writes it.
                            let index = usize::from(op.b);
                            let site = &body.calls[index];
                            if let Callee::Dynamic { record, .. } = site.callee {
                                let table = records[usize::from(record) % MAX_RECORDS]
                                    .expect("a record is defined on every path to its use");
                                let Some(entry) = self.region_method_entry(
                                    table,
                                    method_keys[index],
                                    &mut methods[index],
                                    site,
                                    base,
                                    &relied,
                                ) else {
                                    if first_pass {
                                        region.backoff.store(BACKOFF_ENTRIES, Ordering::Relaxed);
                                    }
                                    *ip = site.load_pc;
                                    break 'pass Ok(());
                                };
                                current[index] = (methods[index][entry].method, Some(table), entry);
                            }
                            written &= !(1 << site.slot);
                            loaded = Some(index);
                        }
                        OpKind::Call if CALLS => {
                            let index = usize::from(op.b);
                            let site = &body.calls[index];
                            let (leaf, seed, fields) = match &callees[index] {
                                Some(resolved) => {
                                    (resolved.leaf(), resolved.seed(), resolved.fields.as_deref())
                                }
                                None => {
                                    let (_, receiver, entry) = current[index];
                                    let receiver =
                                        receiver.expect("a method lookup preceded its call");
                                    if !self.method_fields(
                                        &mut methods[index][entry],
                                        receiver,
                                        &mut method_slots,
                                    ) {
                                        *ip = site.pc;
                                        break 'pass Ok(());
                                    }
                                    let entry = &methods[index][entry];
                                    (
                                        entry.leaf(),
                                        entry.seed(),
                                        entry.has_fields.then_some(&method_slots),
                                    )
                                }
                            };
                            let leaf_weight = leaf.body.weight;
                            // A method's leaf weight is not in the bound: in a
                            // fast segment it must fit beside what remains.
                            if fast
                                && site.callee.dynamic()
                                && leaf_weight != 0
                                && !self.cost_fits(leaf_weight.saturating_add(weight))
                            {
                                // Nothing of the call is done yet, and `CALL` is
                                // free: make it again, per-operation.
                                slow = true;
                                k -= 1;
                                continue 'segment;
                            }
                            // The call's admission safepoint, and in a
                            // per-operation segment a leaf charge that could be
                            // refused, hand the call to canonical dispatch.
                            if self.heap.gc_poll_requested()
                                || (!fast && !self.cost_fits(leaf_weight))
                            {
                                *ip = site.pc;
                                break 'pass Ok(());
                            }
                            // Leaf parameter `p` is argument `p`; the entry or
                            // the admission checked every guarded one is a
                            // number passed.
                            let argument = |register: u16| x[at(site.args[usize::from(register)])];
                            let (result, path) = match fields {
                                None if leaf.body.control => leaf.eval::<true>(seed, argument),
                                None => leaf.eval::<false>(seed, argument),
                                Some(fields) => self.run_leaf_fields(leaf, seed, fields, argument),
                            };
                            #[cfg(feature = "cost-fold-cap")]
                            paths::region_event("region call", frame, site.pc);
                            // The leaf's whole weight bounded the segment or
                            // was admitted; the charges made are the path's.
                            if fast {
                                self.debit_folded(leaf.body.path_weight(path));
                                #[cfg(feature = "cost-fold-cap")]
                                if leaf_weight != 0 {
                                    leaf.body.record_charges(path);
                                }
                            } else {
                                // bounded: one leaf body's charge sites plus its tail charge
                                for (cursor, charge) in leaf.body.path_charges(path) {
                                    if charge != 0
                                        && let Err(error) = self.charge_dispatch(cursor, charge)
                                    {
                                        break 'pass Err(error);
                                    }
                                }
                            }
                            // Without a result `above` holds `r`'s own slot, so
                            // the write is dropped again.
                            x[at(op.a)] = result;
                            written = (written | 1 << op.a) & !site.above;
                            published &= !site.above;
                            let cleared = base + usize::from(site.cleared());
                            self.stack[cleared..frame.top].fill(Val::NIL);
                            self.record_call_site(site.pc + 1);
                            loaded = None;
                        }
                        _ => {
                            x[at(op.a)] = eval(op, &x);
                            written |= 1 << op.a;
                        }
                    }
                }
                break;
            }
            #[cfg(feature = "cost-fold-cap")]
            if IPAIRS {
                paths::region_event("ipairs pass", frame, step_pc);
            }
            // Tested again rather than carried from the last segment, though
            // the segment's bound includes the tail and carrying it is exact:
            // carried in a variable live across the pass loop, it measured
            // `numeric_index` slower in every code-alignment recipe (up to 3
            // percent) for about 1 percent on `column_key` (bygg,
            // 2026-12-01).
            let fast = !slow && (self.cost_fits(weight));
            let (cursor, charge) = body.tail;
            // The tail charge: one unit of what the pass's step charges. A
            // numeric step's `FOR_LOOP` is charged here, before its add; an
            // `ipairs` step's index advance (`Add`, at `TFOR_CALL`) only
            // once the step is known to complete here, below.
            let charge_tail = |state: &mut Self, ip: &mut usize| -> Result<()> {
                if charge != 0 {
                    if fast {
                        state.debit_folded(charge);
                        #[cfg(feature = "cost-fold-cap")]
                        crate::cost_meter::fold_cap::record(cursor, charge);
                    } else {
                        *ip = cursor;
                        state.charge_dispatch(cursor, charge)?;
                    }
                }
                Ok(())
            };
            if !IPAIRS && let Err(error) = charge_tail(self, ip) {
                break Err(error);
            }

            if IPAIRS
                && let Head::Ipairs {
                    base: first,
                    vars,
                    value: value_slot,
                } = region.head
            {
                // TFOR_CALL's step from the mirror's control, then its
                // TFOR_LOOP. A step the callback must make, or whose value
                // the body cannot take, resumes canonical dispatch at
                // TFOR_CALL, which only read so far and charged nothing: the
                // canonical step makes and charges it.
                let table = ipairs_table.expect("an ipairs region resolved its table at entry");
                let results = base + usize::from(first) + 3;
                let (key, value) = match self.ipairs_step(table, x[0]) {
                    IpairsStep::Yield(key, value) => (key, value),
                    IpairsStep::Exhausted => {
                        if let Err(error) = charge_tail(self, ip) {
                            break Err(error);
                        }
                        *ip = step_pc + 1;
                        exhausted = Some((results, vars));
                        break Ok(());
                    }
                    IpairsStep::Fallback => {
                        *ip = region.prep;
                        break Ok(());
                    }
                };
                let number = match value_slot {
                    Some(_) => {
                        let ValKind::Num(n) = value.kind() else {
                            *ip = region.prep;
                            break Ok(());
                        };
                        Some(n)
                    }
                    None => None,
                };
                if let Err(error) = charge_tail(self, ip) {
                    break Err(error);
                }
                if let (Some(slot), Some(n)) = (value_slot, number) {
                    x[at(slot)] = n;
                    written |= 1 << slot;
                }
                x[1] = key;
                written |= 0b10;
                *ip = step_pc + 1;
                let fresh = written & !published;
                if fresh != 0 {
                    self.publish_mirror(body, base, &x, fresh);
                    published |= fresh;
                }
                // The stack as canonical dispatch has it at the poll: the
                // step's results written, the control as the body left it.
                self.stack[results - 1] = Val::num(x[0]);
                self.stack[results] = Val::num(key);
                if vars == 2 {
                    self.stack[results + 1] = value;
                }
                if let Err(error) = self.poll_gc_checkpoint() {
                    break Err(error);
                }
                x[0] = key;
                written |= 0b01;
                *ip = region.body_pc;
                first_pass = false;
                continue;
            }

            #[cfg(feature = "cost-fold-cap")]
            paths::region_event("region pass", frame, step_pc);
            // FOR_LOOP, from the mirror's controls.
            *ip = step_pc + 1;
            let step = x[2];
            let next = x[0] + step;
            if !super::eval_control::check_numeric_for_condition(next, x[1], step) {
                break Ok(());
            }
            if self.heap.gc_poll_requested() {
                let fresh = written & !published;
                if fresh != 0 {
                    self.publish_mirror(body, base, &x, fresh);
                    published |= fresh;
                }
                if let Err(error) = self.poll_gc_checkpoint() {
                    break Err(error);
                }
            }
            x[0] = next;
            x[3] = next;
            written |= 0b1001;
            *ip = region.body_pc;
            first_pass = false;
        };
        self.publish_mirror(body, base, &x, written);
        self.publish_captures(body, frame, &x, written);
        // An exhausted `ipairs` step leaves nil in its results, over the
        // published key, as canonical TFOR_CALL does.
        if IPAIRS && let Some((results, vars)) = exhausted {
            self.stack[results..results + usize::from(vars)].fill(Val::NIL);
        }
        // Last, so no published number overwrites it.
        if CALLS && let Some(index) = loaded {
            let function = base + usize::from(body.calls[index].register);
            let (callee, receiver) = match &callees[index] {
                Some(resolved) => (resolved.callee, resolved.receiver),
                None => {
                    let (method, receiver, _) = current[index];
                    (method, receiver.map_or(Val::NIL, Val::table))
                }
            };
            self.stack[function] = callee;
            if body.calls[index].callee.method() {
                self.stack[function + 1] = receiver;
            }
        }
        result
    }

    /// Read each record site's key into `keys`. `false` declines the region:
    /// a stored key is `__index` (a live overwrite of it would need route
    /// retirement), or a stored key is the key of a field the region reads
    /// once at entry, which the store could change. Off in the forced-miss
    /// arm of the inline-cache differential, as field leaves are, so that
    /// arm runs canonical dispatch.
    fn resolve_record_keys(
        &self,
        body: &Body,
        frame: &Frame,
        keys: &mut [Val; MAX_RECORD_SITES],
    ) -> bool {
        if body.record_sites.is_empty() {
            return true;
        }
        #[cfg(feature = "disable-inline-caches")]
        if super::caches::hits_disabled() {
            return false;
        }
        let index_key = self.meta_names.get(MetaName::Index);
        // bounded: at most MAX_RECORD_SITES store sites
        for (site, key) in body.record_sites.iter().zip(keys.iter_mut()) {
            match site.key {
                SiteKey::Literal(literal) => *key = frame.literal(literal),
                // A key read from a register is a string or declines: any
                // other key is left to canonical dispatch.
                SiteKey::Register(register) => {
                    *key = self.stack[frame.stack_bottom + usize::from(register)];
                    if !key.is_string() {
                        return false;
                    }
                }
            }
            if !site.store {
                continue;
            }
            if *key == index_key {
                return false;
            }
            // bounded: at most MIRROR_SLOTS constants per store site
            let hoisted = body.constants.iter().any(|&(_, constant)| {
                matches!(constant, Constant::Field { key: read, .. } if frame.literal(read) == *key)
            });
            if hoisted {
                return false;
            }
        }
        true
    }

    /// The live slot of `key` in record `table` and its value, through the
    /// site's last slot `found`: the same slot while the table and its
    /// version are unchanged, else the same position if it holds `key` live
    /// (in this table or one of the same layout), else a lookup. `None` when
    /// the key is not live in `table`.
    ///
    /// `found` starts empty at every entry, unlike the persistent
    /// `GET_TABLE` key hint, so each entry's first read per site looks the
    /// key up. Keeping it across entries was weighed on 2026-12-01 and
    /// refused: `column_key` makes 60 such lookups against 3840 reads per
    /// kernel, so it cannot account for the region trailing canonical
    /// dispatch there (that gap was the per-pass mirror publication).
    #[inline(always)]
    fn record_slot(
        &self,
        table: TablePtr,
        key: Val,
        found: &mut Option<(TablePtr, SlotRef)>,
    ) -> Option<(SlotRef, Val)> {
        let tbl = self.heap.table(table);
        if let Some((last, slot)) = *found {
            if last == table
                && let Some(value) = tbl.read_slot(slot)
            {
                return Some((slot, value));
            }
            if let Some((slot, value)) = tbl.renew_slot(slot, key) {
                *found = Some((table, slot));
                return Some((slot, value));
            }
        }
        let (slot, value) = tbl.find_slot(&key)?;
        *found = Some((table, slot));
        Some((slot, value))
    }

    /// Read every call site's callee into `callees` and check what the
    /// canonical admission of each of its calls would check that the region
    /// cannot change: the callee is a Lua closure with a leaf plan whose
    /// parameter reads are all number arguments, the call depth, the frame
    /// reservation under the stack cap, and no open upvalue in a call window.
    /// The stack must also end at the frame's top, where a fixed-result call
    /// leaves it. A call keeping a result needs a leaf that returns one.
    /// `false` declines the region.
    ///
    /// A method call's receiver must be a table and its method is found
    /// through `__index` tables only (`State::region_method`). A field
    /// leaf's sites are resolved here, once (`State::resolve_sites`): its
    /// receiver sources are the method receiver and the callee's upvalues.
    /// An upvalue open on this frame's registers, which the region writes,
    /// declines; one open on an enclosing frame's names a slot nothing in
    /// the region writes.
    ///
    /// Read once: the region and its leaves store only numbers, only into
    /// slots already live, under keys that are not `__index` (checked by
    /// `resolve_sites`) and, checked here, that are neither a method key, a
    /// callee's global name nor the key of a field the region reads at entry.
    /// No key is created or removed and no table version moves, so every
    /// lookup made here (a global, an upvalue, a receiver, each raw miss,
    /// `__index` and metatable link of a method route, each field slot and
    /// each read-once field) answers the same on every pass, and a
    /// collection changes no live table. The bindings keep the callees and
    /// receivers reachable.
    fn resolve_callees(
        &self,
        body: &Body,
        frame: &Frame,
        callees: &mut [Option<Resolved>; MAX_CALLS],
    ) -> bool {
        let base = frame.stack_bottom;
        if self.stack.len() != frame.top || self.in_flight.call_depth >= MAX_CALL_DEPTH {
            return false;
        }
        // bounded: at most MAX_CALLS call sites
        for (index, site) in body.calls.iter().enumerate() {
            let function = base + usize::from(site.register);
            if self
                .in_flight
                .open_upvalues
                .last()
                .is_some_and(|&(open, _)| open >= function)
            {
                return false;
            }
            let (value, receiver) = match site.callee {
                Callee::Global { name, cache } => (self.read_global(frame, name, cache), Val::NIL),
                Callee::Upvalue(index) => (
                    self.upvalue_value(frame.upvalues.as_slice(), index),
                    Val::NIL,
                ),
                Callee::Method { receiver, key } => {
                    let receiver = match receiver {
                        Receiver::Upvalue(index) => {
                            self.upvalue_value(frame.upvalues.as_slice(), index)
                        }
                        Receiver::Register(register) => self.stack[base + usize::from(register)],
                    };
                    let Some(method) = self.region_method(receiver, frame.literal(key)) else {
                        return false;
                    };
                    (method, receiver)
                }
                // Looked up per pass (`State::region_method_entry`); the
                // checks above hold for the whole run, since nothing the
                // region runs captures a register or changes the depth.
                Callee::Dynamic { .. } => continue,
            };
            let Some(closure) = self.heap.closure_of(value) else {
                return false;
            };
            let Some(leaf) = closure.runtime.numeric_leaf.as_ref() else {
                return false;
            };
            if site.results == 1 && leaf.result.is_none() {
                return false;
            }
            let Some(captured) = self.capture_seed(closure, leaf, base) else {
                return false;
            };
            // Parameter 0 of a method call is the receiver, a table.
            let skip = usize::from(site.callee.method());
            let arguments = site.args.len();
            let parameters_are_arguments =
                leaf.body
                    .registers
                    .iter()
                    .enumerate()
                    .all(|(slot, &register)| {
                        let register = usize::from(register);
                        leaf.body.guards & (1 << slot) == 0
                            || (register >= skip && register < arguments)
                    });
            if !parameters_are_arguments
                || function + 1 + leaf.max_stack + FRAME_HEADROOM > MAX_STACK_SIZE
            {
                return false;
            }
            let fields = if leaf.sites.is_empty() {
                None
            } else {
                // One allocation per field-bearing static call site reached
                // at entry, at most MAX_CALLS; the passes reuse the slots.
                // Inlining FieldSlots into Resolved, or keeping a reusable
                // buffer on State, was weighed and passed over: entry
                // already does a method walk, slot validation, an Arc clone
                // and a relied-key collection per site, so the allocation is
                // a small share even of a short entry (a loop of two to four
                // substeps entered once per outer item), and inlining would
                // reserve MAX_FIELD_SITES slots for field-free callees too.
                // Revisit if repeated short static entries make allocation a
                // material part of admission.
                let mut fields = Box::new([None; MAX_FIELD_SITES]);
                let param = |register: u16| (skip == 1 && register == 0).then_some(receiver);
                if !self.resolve_sites(closure, leaf, param, base, &mut fields) {
                    return false;
                }
                Some(fields)
            };
            callees[index] = Some(Resolved {
                callee: value,
                runtime: Arc::clone(&closure.runtime),
                receiver,
                fields,
                captured,
            });
        }
        self.region_keys_disjoint(body, frame, callees)
    }

    /// `leaf`'s seed with each number capture of `closure` filled in, read
    /// once for a loop region's calls of it: `Some(None)` for a leaf without
    /// captures, `None` (decline) when a capture is not a number or is open
    /// on a stack slot at or above `open_below`, the region frame's base.
    ///
    /// Why one read serves every call of the run: a body with calls writes
    /// no upvalue (`Layout::finish`), a leaf writes only table slots, and the
    /// region writes only its own frame's registers, at or above the base.
    /// So no cell, closed or open below the base, changes while the region
    /// runs, even one shared with other closures or capture indices, and
    /// the callee itself is fixed for the run.
    fn capture_seed(
        &self,
        closure: &super::object::Closure,
        leaf: &NumericLeaf,
        open_below: usize,
    ) -> Option<Option<Box<[f64]>>> {
        if !leaf.captures {
            return Some(None);
        }
        let mut seed = leaf.seed.clone();
        // bounded: at most MIRROR_SLOTS constants
        for (value, &(_, constant)) in seed.iter_mut().zip(leaf.body.constants.iter()) {
            if let Constant::Upvalue(index) = constant {
                let &uv_ref = closure.upvalues.as_slice().get(usize::from(index))?;
                let cell = match self.upvalue_pool.get(uv_ref) {
                    Upvalue::Open(stack_idx) if *stack_idx < open_below => self.stack[*stack_idx],
                    Upvalue::Open(_) => return None,
                    Upvalue::Closed(value) => *value,
                };
                *value = cell.as_num()?;
            }
        }
        Some(Some(seed))
    }

    /// The keys some resolution of the region relies on: every method key
    /// (of an invariant receiver or of a record), every callee's global
    /// name and every field the region reads at entry. Keys are interned,
    /// so equal keys are equal values.
    ///
    /// The keys are the frame's literals, which are immutable and rooted
    /// for the run, so collecting them is optional for correctness: one
    /// collection could serve the whole entry, or a predicate could ask
    /// per store. A predicate version that dropped both per-entry
    /// collections measured slower on `object_fields` (3069 to 3147 ms,
    /// 7 of 8 matched pairs, bygg, 2026-11-24): the collections cost below
    /// that workload's layout noise, so neither change has earned its place.
    fn relied_keys(&self, body: &Body, frame: &Frame) -> Vec<Val> {
        body.calls
            .iter()
            .filter_map(|site| match site.callee {
                Callee::Global { name, .. } => Some(name),
                Callee::Method { key, .. } | Callee::Dynamic { key, .. } => Some(key),
                Callee::Upvalue(_) => None,
            })
            .chain(
                body.constants
                    .iter()
                    .filter_map(|&(_, constant)| match constant {
                        Constant::Field { key, .. } => Some(key),
                        Constant::Number(_) | Constant::Upvalue(_) => None,
                    }),
            )
            .map(|key| frame.literal(key))
            .collect()
    }

    /// Whether no store of the region (a leaf of `callees`, a record
    /// store) is under a key some resolution of the region relies on
    /// (`State::relied_keys`). A method leaf admitted mid-run is checked
    /// when it is admitted (`State::admit_method`).
    fn region_keys_disjoint(
        &self,
        body: &Body,
        frame: &Frame,
        callees: &[Option<Resolved>; MAX_CALLS],
    ) -> bool {
        let relied = self.relied_keys(body, frame);
        // bounded: at most MAX_CALLS sites of MAX_FIELD_SITES each, and
        // MAX_RECORD_SITES record sites, against the relied keys
        let mut leaves = callees.iter().flatten().flat_map(|resolved| {
            let runtime = &resolved.runtime;
            resolved
                .leaf()
                .sites
                .iter()
                .filter(|site| site.store)
                .map(|site| runtime.literals[usize::from(site.key)])
        });
        let mut records = body
            .record_sites
            .iter()
            .filter(|site| site.store)
            .filter_map(|site| site.key.literal())
            .map(|key| frame.literal(key));
        leaves.all(|key| !relied.contains(&key)) && records.all(|key| !relied.contains(&key))
    }

    /// The cache entry of the method `key` of record `table` at `site`,
    /// filled on a miss. `None` exits at the lookup: the record holds the
    /// key itself, has no metatable, the site's cache is full, the route
    /// would run a handler (`State::region_method`), or the method cannot
    /// run here (`State::admit_method`).
    fn region_method_entry(
        &self,
        table: TablePtr,
        key: Val,
        entries: &mut Vec<RegionMethod>,
        site: &CallSite,
        base: usize,
        relied: &[Val],
    ) -> Option<usize> {
        let tbl = self.heap.table(table);
        if !tbl.get(&key).is_nil() {
            return None;
        }
        let meta = tbl.get_metatable()?;
        if let Some(index) = entries.iter().position(|entry| entry.meta == meta) {
            return Some(index);
        }
        if entries.len() >= MAX_METHOD_CLASSES {
            return None;
        }
        let method = self.region_method(Val::table(table), key)?;
        entries.push(self.admit_method(meta, method, site, base, relied)?);
        Some(entries.len() - 1)
    }

    /// Admit `method`, found through metatable `meta`, for method calls at
    /// `site` for the rest of the run: what `State::resolve_callees` checks
    /// of a static method (a Lua closure with a leaf plan, a result when the
    /// call keeps one, parameter reads that are number arguments, the frame
    /// reservation), its stores under neither `__index` nor a key in
    /// `relied`, and its upvalue field sites resolved to live slots once (an
    /// upvalue open on this frame, which the region writes, refuses). Its
    /// receiver sites are found per pass (`State::method_fields`).
    fn admit_method(
        &self,
        meta: TablePtr,
        method: Val,
        site: &CallSite,
        base: usize,
        relied: &[Val],
    ) -> Option<RegionMethod> {
        let closure = self.heap.closure_of(method)?;
        let runtime = &closure.runtime;
        let leaf = runtime.numeric_leaf.as_ref()?;
        if site.results == 1 && leaf.result.is_none() {
            return None;
        }
        let captured = self.capture_seed(closure, leaf, base)?;
        let arguments = site.args.len();
        let parameters_are_arguments =
            leaf.body
                .registers
                .iter()
                .enumerate()
                .all(|(slot, &register)| {
                    let register = usize::from(register);
                    leaf.body.guards & (1 << slot) == 0 || (register >= 1 && register < arguments)
                });
        let function = base + usize::from(site.register);
        if !parameters_are_arguments
            || function + 1 + leaf.max_stack + FRAME_HEADROOM > MAX_STACK_SIZE
        {
            return None;
        }
        let index_key = self.meta_names.get(MetaName::Index);
        let mut fields: FieldSlots = [None; MAX_FIELD_SITES];
        let mut keys = [Val::NIL; MAX_FIELD_SITES];
        // bounded: at most MAX_FIELD_SITES field sites
        for ((field, slot_key), site) in fields.iter_mut().zip(&mut keys).zip(leaf.sites.iter()) {
            let key = runtime.literals[usize::from(site.key)];
            *slot_key = key;
            if site.store && (key == index_key || relied.contains(&key)) {
                return None;
            }
            match site.source {
                TableSource::Param(0) => {}
                TableSource::Param(_) => return None,
                TableSource::Upvalue(index) => {
                    let &uv_ref = closure.upvalues.as_slice().get(usize::from(index))?;
                    let value = match self.upvalue_pool.get(uv_ref) {
                        Upvalue::Open(stack_idx) if *stack_idx < base => self.stack[*stack_idx],
                        Upvalue::Open(_) => return None,
                        Upvalue::Closed(value) => *value,
                    };
                    let table = value.as_table_ptr()?;
                    let (slot, value) = self.heap.table(table).find_slot(&key)?;
                    if site.number && value.as_num().is_none() {
                        return None;
                    }
                    *field = Some((table, slot));
                }
            }
        }
        Some(RegionMethod {
            meta,
            method,
            runtime: Arc::clone(runtime),
            fields,
            keys,
            hints: [None; MAX_FIELD_SITES],
            has_fields: !leaf.sites.is_empty(),
            captured,
        })
    }

    /// Resolve the field sites of `entry`'s leaf for a call on record
    /// `receiver` into `out`: its upvalue sites as admitted, its receiver
    /// sites as record sites are (`State::record_slot`). `false` when a
    /// receiver key is not live in the record or a read one does not hold a
    /// number: the call then runs canonically, with nothing done.
    fn method_fields(
        &self,
        entry: &mut RegionMethod,
        receiver: TablePtr,
        out: &mut FieldSlots,
    ) -> bool {
        let RegionMethod {
            runtime,
            fields,
            keys,
            hints,
            ..
        } = entry;
        let leaf = runtime
            .numeric_leaf
            .as_ref()
            .expect("admitted with a leaf plan");
        // bounded: at most MAX_FIELD_SITES field sites
        for (index, site) in leaf.sites.iter().enumerate() {
            out[index] = match site.source {
                TableSource::Param(_) => {
                    let Some((slot, value)) =
                        self.record_slot(receiver, keys[index], &mut hints[index])
                    else {
                        return false;
                    };
                    if site.number && value.as_num().is_none() {
                        return false;
                    }
                    Some((receiver, slot))
                }
                TableSource::Upvalue(_) => fields[index],
            };
        }
        true
    }

    /// The method `key` of `receiver` as `SELF` would find it, when that
    /// lookup runs nothing and cannot fail: `receiver` is a table, and each
    /// raw miss continues through a metatable whose `__index` is a table,
    /// until a raw hit. Every continuing step past the receiver's own lookup
    /// takes a metamethod depth unit (`State::resolve_index`), so the walk
    /// must fit under the limit from the depth in flight. `None` declines:
    /// any other handler, a nil answer, or too deep a walk.
    fn region_method(&self, receiver: Val, key: Val) -> Option<Val> {
        let index_key = self.meta_names.get(MetaName::Index);
        let mut table = receiver.as_table_ptr()?;
        let mut depth = self.in_flight.metamethod_depth;
        let mut first = true;
        // bounded: each continuing step past the first takes a depth unit,
        // and the walk stops at MAX_METAMETHOD_DEPTH
        loop {
            let tbl = self.heap.table(table);
            let value = tbl.get(&key);
            if !value.is_nil() {
                return Some(value);
            }
            let metatable = self.heap.table(tbl.get_metatable()?);
            let next = metatable.get(&index_key).as_table_ptr()?;
            if !first {
                if depth >= MAX_METAMETHOD_DEPTH {
                    return None;
                }
                depth += 1;
            }
            first = false;
            table = next;
        }
    }

    /// Load `body`'s guarded registers of the frame at `base` and its
    /// constants into `x`. `false` if a guard or a field read refuses.
    fn load_mirror(
        &self,
        body: &Body,
        frame: &Frame,
        base: usize,
        x: &mut [f64; MIRROR_SLOTS],
    ) -> bool {
        // bounded: at most MIRROR_SLOTS registers
        for (slot, &register) in body.registers.iter().enumerate() {
            if body.guards & (1 << slot) != 0 {
                match self.stack[base + usize::from(register)].kind() {
                    ValKind::Num(n) => x[slot] = n,
                    _ => return false,
                }
            }
        }
        // bounded: at most MIRROR_SLOTS constants
        for &(slot, constant) in &body.constants {
            x[at(slot)] = match constant {
                Constant::Number(value) => value,
                Constant::Upvalue(index) => {
                    match self.upvalue_value(frame.upvalues.as_slice(), index).kind() {
                        ValKind::Num(n) => n,
                        _ => return false,
                    }
                }
                Constant::Field {
                    receiver,
                    key,
                    cache,
                } => {
                    let receiver = match receiver {
                        Receiver::Upvalue(index) => {
                            self.upvalue_value(frame.upvalues.as_slice(), index)
                        }
                        Receiver::Register(register) => self.stack[base + usize::from(register)],
                    };
                    let Some(ptr) = receiver.as_table_ptr() else {
                        return false;
                    };
                    let cache = frame.runtime.caches.field(cache);
                    let Some(n) = self
                        .get_table_field_direct(ptr, frame.literal(key), cache)
                        .0
                        .and_then(|value| value.as_num())
                    else {
                        return false;
                    };
                    n
                }
            };
        }
        // A written upvalue's slot stands for its cell, so no other upvalue
        // slot may name the same cell: two indices of one closure can share
        // one, and the second slot would miss the first's writes.
        let upvalues = frame.upvalues.as_slice();
        // bounded: at most MIRROR_SLOTS written upvalues, each against at
        // most MIRROR_SLOTS constants
        for &(_, written) in &body.captures {
            let cell = upvalues[usize::from(written)];
            if body.constants.iter().any(|&(_, constant)| {
                matches!(constant, Constant::Upvalue(index)
                    if index != written && upvalues[usize::from(index)] == cell)
            }) {
                return false;
            }
        }
        true
    }

    /// Read each decided test's value and decide its branch into `decided`
    /// (`DecidedTest`). `false` declines the region: a tested upvalue
    /// shares its cell with an upvalue the body writes, whose value the
    /// mirror holds until the exit, so the cell would not stay the value
    /// canonical dispatch reads on each pass.
    fn decide_tests(
        &self,
        body: &Body,
        frame: &Frame,
        decided: &mut [(Val, bool); MAX_DECIDED],
    ) -> bool {
        let upvalues = frame.upvalues.as_slice();
        let base = frame.stack_bottom;
        // bounded: at most MAX_DECIDED tests
        for (out, test) in decided.iter_mut().zip(&body.decided) {
            let value = match test.source {
                Receiver::Upvalue(index) => {
                    let cell = upvalues[usize::from(index)];
                    // bounded: at most MIRROR_SLOTS written upvalues
                    if body
                        .captures
                        .iter()
                        .any(|&(_, written)| upvalues[usize::from(written)] == cell)
                    {
                        return false;
                    }
                    self.upvalue_value(upvalues, index)
                }
                Receiver::Register(register) => self.stack[base + usize::from(register)],
            };
            *out = (value, test.test.taken(value, frame));
        }
        true
    }

    /// Write each upvalue `body` wrote back to its cell, at the region's
    /// exit. Only the exit publishes them: the cell held a number at entry
    /// and the region writes only numbers, so a checkpoint's collection
    /// sees the same roots whichever number it holds, and the checkpoint
    /// runs no Lua or host code that could read it. An open cell names a
    /// register of an enclosing frame, below this frame's base, so no
    /// register publication overwrites it, and until the exit that register
    /// holds the entry's number: the same kind of stale number this frame's
    /// registers hold after the first checkpoint. Nothing observes it:
    /// the checkpoint polls the interrupt and may collect, numbers root
    /// nothing, an interrupt or budget error reads no register, and every
    /// exit (`Err` included, and every hand-back to dispatch) writes the
    /// cell before anything else runs. Publishing at every checkpoint would
    /// match canonical register bits there and change nothing observable.
    fn publish_captures(&mut self, body: &Body, frame: &Frame, x: &[f64], written: u32) {
        let upvalues = frame.upvalues.as_slice();
        // bounded: at most MIRROR_SLOTS written upvalues
        for &(slot, index) in &body.captures {
            if written & (1 << slot) != 0 {
                self.set_upvalue_value(upvalues, index, Val::num(x[at(slot)]));
            }
        }
    }

    /// One fixed charge of `weight` (nonzero) at cursor `ip`, through the
    /// dispatch loop's own rule (`Frame::charge_at`).
    fn charge_dispatch(&mut self, ip: usize, weight: u64) -> Result<()> {
        #[cfg(not(feature = "cost-fold-cap"))]
        {
            let _ = ip;
            Frame::charge_at(self, weight)
        }
        #[cfg(feature = "cost-fold-cap")]
        Frame::charge_at(self, ip, weight)
    }

    fn publish_mirror(&mut self, body: &Body, base: usize, x: &[f64], written: u32) {
        // bounded: at most MIRROR_SLOTS registers
        for (slot, &register) in body.registers.iter().enumerate() {
            if written & (1 << slot) != 0 {
                self.stack[base + usize::from(register)] = Val::num(x[slot]);
            }
        }
    }

    /// Run the call `OP_CALL` is making at function slot `idx` with
    /// `num_args` arguments as a numeric leaf, without admitting an
    /// activation, if its callee has a leaf plan and the call would succeed
    /// canonically with nothing observable in between. `false`, with nothing
    /// changed, otherwise; canonical admission then runs the call.
    ///
    /// Exact because every check canonical admission and the callee would
    /// make is made first, and declines rather than fails:
    /// - the call depth is below `MAX_CALL_DEPTH`;
    /// - the poll flag is clear, so admission's checkpoint would neither
    ///   interrupt nor collect (this read is the leaf's admission safepoint);
    /// - the frame reservation, the callee's registers plus
    ///   `FRAME_HEADROOM`, fits under the stack cap;
    /// - every register the body reads before writing is an argument holding
    ///   a number, so no instruction can fail;
    /// - every field site resolves to a live slot of a table, holding a
    ///   number where the body reads it (`State::resolve_sites`), so no read
    ///   or store consults a metamethod or fails;
    /// - the callee's charges, body then `RETURN`, sum strictly below the
    ///   live balance (`State::cost_fits`), so debiting them at once leaves
    ///   `cost_used` where per-instruction charging would. A body with
    ///   forward branches is bounded by the sum over all its operations and
    ///   adds the charges of the operations it ran (`Body::path_weight`);
    ///   when that sum does not fit, a body with no field sites is run and
    ///   admitted by the charges of its path alone.
    ///
    /// Every field site is resolved on every path, so a call whose skipped
    /// path names a field the receiver lacks declines although canonical
    /// execution would not read it. Resolving per path in general would need
    /// a leaf that already stored to abort, which it cannot: it runs whole
    /// or not at all. Two ways out were weighed on 2026-12-01 and left
    /// unbuilt, since no registered workload holds such a leaf; the decline
    /// is exact, only slower. Resolving a site lazily is sound where no
    /// path reaching its touch has stored yet (the executed prefix decides,
    /// not whether every path reaches the site): mark it unavailable and
    /// fail the leaf there, result, path and charges discarded. In general,
    /// a transactional retry after this eager miss (sites resolved on first
    /// touch into an overlay keyed by table and slot, so two receivers of
    /// one table see each other's stores at the actual read, committed at
    /// `RETURN` only if the path's charges fit) costs the passing calls
    /// nothing. Neither helps the common optional-field guard
    /// (`if self.target then`, a key the constructor never created): there
    /// the missing site is the one the run touches, and taking it needs a
    /// proof that the canonical lookup answers nil without running code (no
    /// `__index`, or a chain of table `__index` values all raw missing the
    /// key), carried as a nil with no slot. A truth test reads the site's live
    /// value, so a store before it, through any receiver, is seen; its
    /// register holds no number afterwards and nothing reads it as one
    /// (`Layout::truth_test`).
    ///
    /// Receivers are tracked by the reaching definition at each use, so a
    /// register that held a table and then a number is never taken as the
    /// table. The body runs no call, allocation, capture or upvalue write,
    /// and stores only numbers into slots already live, so nothing can
    /// observe the missing activation: no traceback, call-site record,
    /// collection or handler runs while it would exist, and the next
    /// checkpoint sees the roots canonical execution would leave. The result
    /// lands in the function slot and the stack is cut above it, as the
    /// return slides it; a return with no values cuts it at the function
    /// slot. The `OP_CALL` arm's resize then supplies a fixed count's
    /// missing results, as after a return.
    ///
    /// Out of line: `call_from_lua`, its caller, stays live across a Rust
    /// callee's re-entry, so its frame must not hold this one's mirror.
    #[inline(never)]
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub(super) fn try_numeric_leaf(
        &mut self,
        idx: usize,
        num_args: u8,
        expected: RetCount,
    ) -> bool {
        // Off under fault injection, whose call-depth and stack-space sites
        // count every admission.
        if cfg!(feature = "fault-injection") {
            return false;
        }
        let Some(closure) = self.heap.closure_of(self.stack[idx]) else {
            return false;
        };
        let Some(leaf) = closure.runtime.numeric_leaf.as_ref() else {
            return false;
        };
        #[cfg(feature = "cost-fold-cap")]
        let Some(mut attempt) = paths::Attempt::begin(self) else {
            return false;
        };
        let body = &leaf.body;
        if self.in_flight.call_depth >= MAX_CALL_DEPTH
            || self.heap.gc_poll_requested()
            || idx + 1 + leaf.max_stack + FRAME_HEADROOM > MAX_STACK_SIZE
        {
            return false;
        }
        // The whole weight bounds every path. When it does not fit, a pure
        // branching leaf (it writes nothing but its mirror) is run anyway and
        // admitted by the path it took: a leaf whose skipped arm carries the
        // weight would otherwise decline on every call near the budget edge,
        // and a free taken path called from a loop that spends nothing runs
        // through canonical calls for as long as that loop runs. A path that
        // does not fit either declines with nothing recorded, debited or
        // written, and canonical dispatch re-runs the call, crossing or
        // refusing as per-instruction charging does; so a discarded run
        // happens at most twice per invocation (one that spends the balance,
        // one that is refused). A field leaf stores while it runs, so it
        // keeps the whole-weight test.
        let by_path = !self.cost_fits(body.weight);
        if by_path && !(body.control && leaf.sites.is_empty()) {
            return false;
        }
        let mut x = [0.0f64; MIRROR_SLOTS];
        // bounded: at most MIRROR_SLOTS registers
        for (slot, &register) in body.registers.iter().enumerate() {
            if body.guards & (1 << slot) != 0 {
                if register >= u16::from(num_args) {
                    return false;
                }
                match self.stack[idx + 1 + usize::from(register)].kind() {
                    ValKind::Num(n) => x[slot] = n,
                    _ => return false,
                }
            }
        }
        // A zeroed mirror with the literals written here, not the leaf's
        // seed (`NumericLeaf::mirror`): this loop walks the constants for the
        // captures anyway, and the seed's runtime-length copy on this path
        // measured slower on `bench/closure`.
        // bounded: at most MIRROR_SLOTS constants
        for &(slot, constant) in &body.constants {
            x[at(slot)] = match constant {
                Constant::Number(value) => value,
                // A number upvalue of the called closure, read once: the
                // body writes no cell and no register a cell may name, so
                // every load in the body would read this value. An open
                // cell names a caller register below the call window.
                Constant::Upvalue(index) => {
                    let Some(&uv_ref) = closure.upvalues.as_slice().get(usize::from(index)) else {
                        return false;
                    };
                    let value = match self.upvalue_pool.get(uv_ref) {
                        Upvalue::Open(stack_idx) => self.stack[*stack_idx],
                        Upvalue::Closed(value) => *value,
                    };
                    match value.kind() {
                        ValKind::Num(n) => n,
                        _ => {
                            #[cfg(feature = "cost-fold-cap")]
                            {
                                attempt.outcome = "capture fallback";
                            }
                            return false;
                        }
                    }
                }
                Constant::Field { .. } => return false,
            };
        }
        // The admission test above bounds every path by `body.weight`, or
        // admits the path run (`by_path`); the charges added are those of
        // the path run, which per-instruction dispatch would make with none
        // of them refused.
        let (result, weight) = if leaf.sites.is_empty() {
            let path = if body.control {
                run_pure::<true>(body, &mut x)
            } else {
                run_pure::<false>(body, &mut x)
            };
            if by_path && !self.cost_fits(body.path_weight(path)) {
                return false;
            }
            #[cfg(feature = "cost-fold-cap")]
            if body.weight != 0 {
                body.record_charges(path);
            }
            (
                leaf.result.map(|result| x[at(result)]),
                body.path_weight(path),
            )
        } else {
            let mut fields = [None; MAX_FIELD_SITES];
            let param = |register: u16| {
                (register < u16::from(num_args))
                    .then(|| self.stack[idx + 1 + usize::from(register)])
            };
            if !self.resolve_sites(closure, leaf, param, usize::MAX, &mut fields) {
                return false;
            }
            // The stores need the heap mutably, so hold the plan through its
            // runtime rather than through the closure.
            let runtime = Arc::clone(&closure.runtime);
            let leaf = runtime
                .numeric_leaf
                .as_ref()
                .expect("the closure's runtime holds the plan just read");
            let path = self.run_fields(&leaf.body, &fields, &mut x);
            #[cfg(feature = "cost-fold-cap")]
            if leaf.body.weight != 0 {
                leaf.body.record_charges(path);
            }
            (
                leaf.result.map(|result| x[at(result)]),
                leaf.body.path_weight(path),
            )
        };
        #[cfg(feature = "cost-fold-cap")]
        {
            attempt.outcome = if by_path {
                "path commit"
            } else {
                "leaf commit"
            };
        }
        self.debit_folded(weight);
        match result {
            Some(result) if expected != RetCount::Fixed(0) => {
                self.stack[idx] = Val::num(result);
                self.stack.truncate(idx + 1);
            }
            _ => self.stack.truncate(idx),
        }
        true
    }

    /// Resolve every field site of field leaf `leaf`, called through
    /// `closure` with `param(p)` the value passed as parameter `p` (`None`
    /// when not passed), to the live slot of its receiver table, into
    /// `fields`. `false`, changing nothing a later lookup could answer
    /// differently, when the call must run canonically: a receiver is not a
    /// table, a key is not raw present in it, a read field does not hold a
    /// number, a stored key is `__index`, or an upvalue source is open on a
    /// stack slot at or above `open_below`.
    ///
    /// Why that makes the body exact: a store writes a number into a slot
    /// already live, which creates or removes no key, moves no slot and no
    /// table version, so every site checked here stays present, and every
    /// read site keeps holding a number, through the whole body, even when
    /// two sources name one table. Raw presence means canonical execution
    /// consults no `__index` or `__newindex` either. The cache entries this
    /// consults or refills only accelerate the lookup, as dispatch's do.
    fn resolve_sites(
        &self,
        closure: &super::object::Closure,
        leaf: &NumericLeaf,
        param: impl Fn(u16) -> Option<Val>,
        open_below: usize,
        fields: &mut [Option<(TablePtr, SlotRef)>; MAX_FIELD_SITES],
    ) -> bool {
        // The inline-cache differential compares leaves with the canonical
        // path, as library leaves do (`vm/leaf.rs`).
        #[cfg(feature = "disable-inline-caches")]
        if super::caches::hits_disabled() {
            return false;
        }
        let runtime = &closure.runtime;
        let index_key = self.meta_names.get(MetaName::Index);
        // bounded: at most MAX_FIELD_SITES field sites
        for (site, field) in leaf.sites.iter().zip(fields.iter_mut()) {
            let receiver = match site.source {
                TableSource::Param(register) => {
                    let Some(value) = param(register) else {
                        return false;
                    };
                    value
                }
                TableSource::Upvalue(index) => {
                    let Some(&uv_ref) = closure.upvalues.as_slice().get(usize::from(index)) else {
                        return false;
                    };
                    match self.upvalue_pool.get(uv_ref) {
                        Upvalue::Open(stack_idx) if *stack_idx < open_below => {
                            self.stack[*stack_idx]
                        }
                        Upvalue::Open(_) => return false,
                        Upvalue::Closed(value) => *value,
                    }
                }
            };
            let Some(table) = receiver.as_table_ptr() else {
                return false;
            };
            let tbl = self.heap.table(table);
            let key = runtime.literals[usize::from(site.key)];
            if site.store && key == index_key {
                return false;
            }
            let cached = site
                .read_cache
                .and_then(|slot| runtime.caches.field(Some(slot)))
                .and_then(FieldLookupCacheSlot::get_field)
                .or_else(|| {
                    site.set_cache
                        .and_then(|slot| runtime.caches.set_field(Some(slot)))
                        .and_then(SetFieldLookupCacheSlot::get)
                })
                .filter(|entry| entry.table == table)
                .and_then(|entry| Some((entry.slot, tbl.read_slot(entry.slot)?)));
            let (slot, value) = match cached {
                Some(hit) => hit,
                None => {
                    let Some((slot, value)) = tbl.find_slot(&key) else {
                        return false;
                    };
                    let entry = FieldLookupCacheEntry { table, slot };
                    if let Some(cache) = site.read_cache.and_then(|s| runtime.caches.field(Some(s)))
                    {
                        cache.set_field(entry);
                    }
                    if let Some(cache) = site
                        .set_cache
                        .and_then(|s| runtime.caches.set_field(Some(s)))
                    {
                        cache.set(entry);
                    }
                    (slot, value)
                }
            };
            if site.number && value.as_num().is_none() {
                return false;
            }
            *field = Some((table, slot));
        }
        true
    }

    /// A loop region's call of field leaf `leaf` with its sites resolved to
    /// `fields` and `argument(p)` as each number parameter it reads; its
    /// result, or 0 when it returns nothing (a call keeping a result
    /// declines such a leaf at entry), and the operations it ran.
    #[inline(never)]
    fn run_leaf_fields(
        &mut self,
        leaf: &NumericLeaf,
        seed: &[f64],
        fields: &[Option<(TablePtr, SlotRef)>; MAX_FIELD_SITES],
        argument: impl Fn(u16) -> f64,
    ) -> (f64, LeafPath) {
        let body = &leaf.body;
        let mut y = leaf.mirror(seed);
        // bounded: at most MIRROR_SLOTS registers
        for (slot, &register) in body.registers.iter().enumerate() {
            if body.guards & (1 << slot) != 0 {
                y[slot] = argument(register);
            }
        }
        let path = self.run_fields(body, fields, &mut y);
        (leaf.result.map_or(0.0, |result| y[at(result)]), path)
    }

    /// Run a field leaf's body over `x` with its sites resolved to
    /// `fields`, in program order (by index when it branches, forward
    /// only): each read reloads its slot, each store overwrites it with a
    /// number, each truth test reads the live value. Returns the operations
    /// run.
    #[inline(always)]
    fn run_fields(
        &mut self,
        body: &Body,
        fields: &[Option<(TablePtr, SlotRef)>; MAX_FIELD_SITES],
        x: &mut [f64; MIRROR_SLOTS],
    ) -> LeafPath {
        if body.control {
            self.run_field_ops::<true>(body, fields, x)
        } else {
            self.run_field_ops::<false>(body, fields, x)
        }
    }

    /// `run_fields`, compiled apart for bodies with branches (`CONTROL`),
    /// so a straight-line body keeps its loop free of the path bits and
    /// the branch arms.
    fn run_field_ops<const CONTROL: bool>(
        &mut self,
        body: &Body,
        fields: &[Option<(TablePtr, SlotRef)>; MAX_FIELD_SITES],
        x: &mut [f64; MIRROR_SLOTS],
    ) -> LeafPath {
        let mut path = if CONTROL { 0 } else { FULL_PATH };
        let mut k = 0;
        // bounded: branches, jumps and tests only move the index forward
        while let Some(op) = body.ops.get(k) {
            if CONTROL {
                path |= 1 << (k % MAX_CONTROL_LEAF_OPS);
            }
            k += 1;
            match op.kind {
                OpKind::Test(truthy) if CONTROL => {
                    let (table, slot) =
                        fields[usize::from(op.b)].expect("resolve_sites resolved every site");
                    // A store writes a number, so a tested slot stays live,
                    // and a store before the test (through any receiver)
                    // is seen, as canonical execution would see it.
                    let value = self
                        .heap
                        .table(table)
                        .read_slot(slot)
                        .expect("a resolved site stays live");
                    if value.truthy() == truthy {
                        k = usize::from(op.a);
                    }
                }
                OpKind::Branch(compare) if CONTROL => {
                    if !holds(compare, x[at(op.b)], x[at(op.c)]) {
                        k = usize::from(op.a);
                    }
                }
                OpKind::Jump if CONTROL => k = usize::from(op.a),
                OpKind::Read => {
                    let (table, slot) =
                        fields[usize::from(op.b)].expect("resolve_sites resolved every site");
                    let value = self.heap.table(table).read_slot(slot);
                    let Some(n) = value.and_then(|value| value.as_num()) else {
                        panic!(
                            "a read site resolved to a number stays one: stores write numbers into live slots"
                        );
                    };
                    x[at(op.a)] = n;
                }
                OpKind::Store => {
                    let (table, slot) =
                        fields[usize::from(op.b)].expect("resolve_sites resolved every site");
                    // A live overwrite under a key proven not `__index`, so
                    // inherited routes stay standing (`GcHeap::overwrite_live_slot`).
                    let stored = self
                        .heap
                        .overwrite_live_slot(table, slot, Val::num(x[at(op.c)]));
                    debug_assert!(stored, "a resolved site stays live");
                }
                _ => x[at(op.a)] = eval(op, x),
            }
        }
        path
    }
}

/// A compare-branch's comparison of two numbers, as dispatch makes it:
/// IEEE, so every ordering and `==` are false on NaN and `~=` true.
#[inline(always)]
#[expect(
    clippy::float_cmp,
    reason = "Lua `==` on numbers is exact IEEE equality"
)]
fn holds(compare: CompareOp, x: f64, y: f64) -> bool {
    match compare {
        CompareOp::Lt => x < y,
        CompareOp::Le => x <= y,
        CompareOp::Gt => x > y,
        CompareOp::Ge => x >= y,
        CompareOp::Eq => x == y,
        CompareOp::Ne => x != y,
    }
}

/// One mirror operation, on raw `f64`s. Unlike dispatch, which writes each
/// result through `Val::num`, this stores whatever NaN the hardware
/// produced (`-x` of a NaN flips its sign), and that is deliberate: nothing a region does
/// with a mirror value depends on which NaN it is. Arithmetic and `%` keep
/// a NaN a NaN (`lua_modulo`'s sign fix compares false either way); `pow`
/// leaves NaN only as `NaN ^ 0` and `1 ^ NaN`, both 1 for every NaN;
/// compares and the loop test are IEEE, the same for every NaN; an indexed
/// read of a NaN key misses the array window and canonicalizes through
/// `Val::num` before the lookup rejects it; pure leaves run this same
/// function. Every mirror value that leaves (registers, captures, record
/// stores, iterator values, leaf results) goes through `Val::num`, and no
/// snapshot can be taken mid-region. Canonicalizing per operation would
/// add an integer test to every op and change no result
/// (`nan_region_matches_canonical_dispatch_bits_at_every_budget` pins it).
#[inline(always)]
fn eval(op: &LoopOp, x: &[f64; MIRROR_SLOTS]) -> f64 {
    let lhs = x[at(op.b)];
    match op.kind {
        // Only arithmetic reads operand `c`.
        OpKind::Arith(kind) => {
            let rhs = x[at(op.c)];
            match kind {
                ArithOp::Add => lua_add(lhs, rhs),
                ArithOp::Sub => lua_sub(lhs, rhs),
                ArithOp::Mul => lua_mul(lhs, rhs),
                ArithOp::Div => lua_div(lhs, rhs),
                ArithOp::Mod => lua_modulo(lhs, rhs),
                ArithOp::Pow => crate::crmath::pow(lhs, rhs),
            }
        }
        OpKind::Unm => -lhs,
        // Calls and loads are run by the region loop, and field reads and
        // stores by a field leaf, never through here.
        // Branches and jumps by `run_control_region` and the leaf
        // runners, truth tests by a field leaf, indexed reads, records and
        // decided tests only by `run_control_region`.
        OpKind::Copy
        | OpKind::Load
        | OpKind::Call
        | OpKind::Read
        | OpKind::Store
        | OpKind::Test(_)
        | OpKind::Branch(_)
        | OpKind::Jump
        | OpKind::Index
        | OpKind::Record
        | OpKind::Bind
        | OpKind::RecordRead
        | OpKind::RecordTest(_)
        | OpKind::Decided
        | OpKind::RecordStore
        | OpKind::Prep
        | OpKind::Step => lhs,
    }
}

impl NumericLeaf {
    /// The leaf's result with `argument(register)` as each parameter it
    /// reads, which the caller has checked is a number it passes, and the
    /// operations it ran.
    /// `CONTROL` must be the body's `control`: compiled apart, so a
    /// straight-line body keeps its loop free of the branch arms.
    #[inline(always)]
    fn eval<const CONTROL: bool>(
        &self,
        seed: &[f64],
        argument: impl Fn(u16) -> f64,
    ) -> (f64, LeafPath) {
        debug_assert_eq!(CONTROL, self.body.control);
        let body = &self.body;
        let mut y = self.mirror(seed);
        // bounded: at most MIRROR_SLOTS registers
        for (slot, &register) in body.registers.iter().enumerate() {
            if body.guards & (1 << slot) != 0 {
                y[slot] = argument(register);
            }
        }
        let path = run_pure::<CONTROL>(body, &mut y);
        // A call keeping a result declines a leaf that returns nothing.
        (self.result.map_or(0.0, |result| y[at(result)]), path)
    }
}

/// Run the operations of a leaf without field sites over `x`: in order
/// for a straight-line body, else by index, a branch or jump moving the
/// index forward. Returns the operations run. `CONTROL` must be the body's
/// `control`.
#[inline(always)]
fn run_pure<const CONTROL: bool>(body: &Body, x: &mut [f64; MIRROR_SLOTS]) -> LeafPath {
    if !CONTROL {
        // bounded: one pass over the leaf body's straight-line operations
        for op in &body.ops {
            x[at(op.a)] = eval(op, x);
        }
        return FULL_PATH;
    }
    let mut path = 0;
    let mut k = 0;
    // bounded: branches and jumps only move the index forward
    while let Some(op) = body.ops.get(k) {
        path |= 1 << (k % MAX_CONTROL_LEAF_OPS);
        k += 1;
        match op.kind {
            OpKind::Branch(compare) => {
                if !holds(compare, x[at(op.b)], x[at(op.c)]) {
                    k = usize::from(op.a);
                }
            }
            OpKind::Jump => k = usize::from(op.a),
            _ => x[at(op.a)] = eval(op, x),
        }
    }
    path
}

/// The charges of a straight-line pass's operations before operation
/// `end`, the leaves of the calls among them included; every such leaf is
/// straight-line (`State::run_region`), so its whole weight is its charge.
fn prefix_weight<'a>(body: &Body, leaf: &impl Fn(usize) -> &'a NumericLeaf, end: usize) -> u64 {
    let ops = body.charges[..end].iter().map(|&(_, weight)| weight);
    let leaves = body
        .calls
        .iter()
        .enumerate()
        .filter(|(_, site)| site.op < end)
        .map(|(index, _)| leaf(index).body.weight);
    ops.chain(leaves).fold(0, u64::saturating_add)
}

/// Record the positive charges of a straight-line pass's operations before
/// `end`, each call's leaf charges after the call's own, then `FOR_LOOP`'s
/// if `tail`, in the charge-site trace, as per-instruction dispatch would.
#[cfg(feature = "cost-fold-cap")]
fn record_pass<'a>(body: &Body, leaf: &impl Fn(usize) -> &'a NumericLeaf, end: usize, tail: bool) {
    // bounded: at most one pass over the body's operation and charge lists
    for (op, &(cursor, weight)) in body.ops.iter().zip(&body.charges).take(end) {
        if weight != 0 {
            crate::cost_meter::fold_cap::record(cursor, weight);
        }
        if let OpKind::Call = op.kind {
            leaf(usize::from(op.b)).body.record_charges(FULL_PATH);
        }
    }
    if tail && body.tail.1 != 0 {
        crate::cost_meter::fold_cap::record(body.tail.0, body.tail.1);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::{Facts, Layout, MAX_CONTROL_LEAF_OPS, NumericLeaf, NumericLoops};
    use crate::cost_meter::CostState;
    use crate::{CostModel, Costing};

    // Per test thread, including every attempt made by the recognizer.
    std::thread_local! {
        pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
        pub(super) static PROBES: Cell<usize> = const { Cell::new(0) };
        pub(super) static EDGES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn mixed_leaf_classifies_repeated_loads_in_linear_work() {
        for n in [32, 512] {
            for statement in ["x = x + t.v ", "t.v = k "] {
                let body = statement.repeat(n);
                let source = format!(
                    "local k, t = 1, {{v = 2}}
                     local function f(x) x = x + k {body} return x end
                     return 0"
                );
                let chunk = crate::compiler::compile(&source, None).expect("valid uncalled leaf");
                let child = &chunk.nested[0];
                VISITS.set(0);
                PROBES.set(0);
                let plan = NumericLeaf::recognize(child, &cost()).expect("mixed numeric leaf");
                assert!(plan.captures);
                assert_eq!(plan.sites.len(), 1);
                assert!(VISITS.get() <= 3 * child.code.len());
                assert!((n..=2 * child.code.len()).contains(&PROBES.get()));
            }
        }
    }

    #[test]
    fn incoming_facts_merge_only_at_their_target() {
        let mut layout = Layout {
            cur: Facts::ENTRY.wrote(0).wrote(1),
            ..Layout::default()
        };
        layout.forward(9);
        layout.forward(7);
        layout.cur = Facts::ENTRY.wrote(1).wrote(2);
        layout.forward(9);
        assert_eq!(layout.pending.len(), 2);
        layout.dead = true;
        layout.join(7).expect("the first edge reaches this pc");
        assert_eq!(layout.cur, Facts::ENTRY.wrote(0).wrote(1));
        layout.dead = true;
        layout.join(9).expect("both later edges reach this pc");
        assert_eq!(layout.cur, Facts::ENTRY.wrote(1));
        assert!(layout.pending.is_empty());
    }

    #[test]
    fn control_scans_stop_at_the_first_excess_operation() {
        for n in [512, 1024] {
            let chain = "x < 1 and ".repeat(n);
            let condition = format!("if {chain}x < 1 then x = 2 end");
            VISITS.set(0);
            EDGES.set(0);
            assert!(!leaf(&format!(
                "local function f(x) {condition} return x end"
            )));
            assert_eq!(VISITS.get(), MAX_CONTROL_LEAF_OPS + 1);
            assert_eq!(EDGES.get(), VISITS.get());

            let source = format!("local x = 0 for i = 1, 3 do {condition} end return x");
            let chunk = crate::compiler::compile(&source, None).expect("valid numeric loop");
            VISITS.set(0);
            EDGES.set(0);
            assert!(NumericLoops::new(&chunk, &cost()).loops.is_empty());
            assert_eq!(VISITS.get(), usize::from(u8::MAX) + 1);
            assert_eq!(EDGES.get(), VISITS.get());
        }
    }

    #[test]
    fn first_branch_counts_the_prefix_and_fused_test_once() {
        let prefix = "x = x + 1 ".repeat(MAX_CONTROL_LEAF_OPS - 2);
        for (extra, accepted) in [("", true), ("x = x + 1", false)] {
            assert_eq!(
                leaf(&format!(
                    "local function f(x, t) {prefix} {extra} if t.v then x = x + 1 end return x end"
                )),
                accepted
            );
        }
        let prefix = "x = x + 1 ".repeat(MAX_CONTROL_LEAF_OPS + 1);
        assert!(leaf(&format!("local function f(x) {prefix} return x end")));
        assert!(!leaf(&format!(
            "local function f(x) {prefix} if x < 1 then x = 2 end return x end"
        )));
    }

    fn cost() -> CostState {
        CostState::new(Costing::Metered(CostModel::default()))
    }

    /// The loops of the first nested function of `source` that run as
    /// regions, by `FOR_PREP` pc.
    fn regions(source: &str) -> usize {
        let chunk = crate::compiler::compile(source, None).expect("compiles");
        NumericLoops::new(&chunk.nested[0], &cost()).loops.len()
    }

    /// The generic `for` loops of the first nested function of `source`
    /// planned as `ipairs` regions.
    fn ipairs_regions(source: &str) -> usize {
        let chunk = crate::compiler::compile(source, None).expect("compiles");
        NumericLoops::new(&chunk.nested[0], &cost()).ipairs.len()
    }

    #[test]
    fn regions_decide_raw_tests_of_values_they_never_change() {
        // An upvalue string mode beside written number captures. Fault
        // injection refuses every upvalue load that could be a callee, the
        // number captures' included, so there the loop stays canonical.
        let upvalue_mode = "local s, m = 0, 'w' local function f() for i = 1, 9 do s = s + i if m == 'w' and s > 5 then s = s - 5 end end end";
        assert_eq!(
            regions(upvalue_mode),
            usize::from(!cfg!(feature = "fault-injection")),
            "{upvalue_mode}"
        );
        // A register mode, a nil test and a truth test.
        let register_mode = "local function f(m, t) local s = 0 for i = 1, 9 do if m ~= 'x' then s = s + 1 end if t == nil then s = s - 1 end if m then s = s * 2 end end end";
        assert_eq!(regions(register_mode), 1, "{register_mode}");
        for source in [
            // A tested register the body writes.
            "local function f(m) local s = 0 for i = 1, 9 do if m == 'x' then s = 1 end m = i end end",
            // A tested upvalue the body writes.
            "local m = 0 local function f() local s = 0 for i = 1, 9 do if m == nil then s = 1 end m = i end end",
        ] {
            assert_eq!(regions(source), 0, "{source}");
        }
    }

    #[test]
    fn ipairs_regions_take_number_bodies_over_one_or_two_variables() {
        for source in [
            "local function f(t) local s = 0 for _, v in ipairs(t) do s = s + v end return s end",
            "local function f(t) local n = 0 for i in ipairs(t) do n = n + i end return n end",
            // The value unread: any value goes to the stack.
            "local function f(t) local n = 0 for i, v in ipairs(t) do n = n + 1 end return n end",
            "local function f(t, u) local s = 0 for _, v in ipairs(t) do if v > 2 then s = s + u[v] end end return s end",
            "local function f(t) local s = 0 for _, v in ipairs(t) do for j = 1, 3 do s = s + v * j end end return s end",
            // The value as a record, bound afresh every pass.
            "local function f(t) local s = 0 for _, v in ipairs(t) do s = s + v.x end return s end",
            "local function f(us) for _, u in ipairs(us) do u.x = u.x + u.vx end end",
            "local function f(us, k) local s = 0 for i, u in ipairs(us) do if i > 1 then u.x = u[k] + i end s = s + u.x end return s end",
        ] {
            assert_eq!(ipairs_regions(source), 1, "{source}");
        }
        for source in [
            // Three variables.
            "local function f(t) local s = 0 for a, b, c in ipairs(t) do s = s + b end return s end",
            // A value used both as a record and as a number.
            "local function f(t) local s = 0 for _, v in ipairs(t) do s = s + v.x + v end return s end",
            "local function f(t) local s = 0 for _, v in ipairs(t) do s = s + v.x v = 1 end return s end",
            // A break leaves the body.
            "local function f(t) local s = 0 for _, v in ipairs(t) do if v > 3 then break end s = s + v end return s end",
        ] {
            assert_eq!(ipairs_regions(source), 0, "{source}");
        }
    }

    fn leaf(source: &str) -> bool {
        let chunk = crate::compiler::compile(source, None).expect("compiles");
        NumericLeaf::recognize(&chunk.nested[0], &cost()).is_some()
    }

    /// The fast value program of the only region of the first nested
    /// function of `source`: (prologue operations, pass operations).
    fn fast_pass(source: &str) -> Option<(usize, usize)> {
        let chunk = crate::compiler::compile(source, None).expect("compiles");
        let loops = NumericLoops::new(&chunk.nested[0], &cost()).loops;
        assert_eq!(loops.len(), 1, "one region");
        let fast = loops[0].body.fast.as_ref()?;
        Some((fast.prologue.len(), fast.ops.len()))
    }

    #[test]
    fn literal_operations_leave_the_pass_for_the_prologue() {
        // constants.lua's body: sixteen operations, of which the five
        // accumulator updates stay, and the scratch register's last literal
        // value is copied back at the pass's end.
        let constants = "local function f() local sum = 0 for i = 1, 9 do
                sum = sum + 60 * 1000
                sum = sum - 24 * 60
                sum = sum + -5
                sum = sum + 2 * 3 * 7
                sum = sum + 1024 / 4
            end return sum end";
        assert_eq!(fast_pass(constants), Some((6, 6)));
        // The integration differential's body (`literal_region_program`)
        // takes the value program too.
        let mixed = "local function f() local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k end
            for i = 1, 30 do
                sum = sum + 60 * 1000
                k = 2 * 3 * 7
                sum = sum - k + -5
                k = i + 1
                sum = sum + k
                k = 7 % 3 ^ 2
                last = (0 / 0) * 0 + 1
                last = -(0 * -1) * 1
                i = 2 ^ 0.5
                sum = sum * 0.5 + i
            end return sum end";
        assert!(fast_pass(mixed).is_some());
        // Nothing computed from literals alone: no value program.
        assert_eq!(
            fast_pass("local function f() local s = 0 for i = 1, 9 do s = s + i * 2 end end"),
            None
        );
    }

    #[test]
    fn regions_take_arithmetic_and_invariant_field_reads() {
        assert_eq!(
            regions(
                "local function f() local s = 0 for i = 1, 9 do s = s + i * 2.5 - i / 3 end end"
            ),
            1
        );
        let fields = "local e = {x = 1}
            local function f(o)
                local s = 0
                for i = 1, 9 do s = s + e.x + o.y end
                return s
            end";
        assert_eq!(regions(fields), 1);
        // A receiver the body writes is not invariant.
        assert_eq!(
            regions("local function f(o) local s = 0 for i = 1, 9 do s = s + o.y; o = i end end"),
            0
        );
    }

    #[test]
    fn regions_take_calls_with_one_result_and_no_nil_reads() {
        // A global or upvalue callee, or a method of a receiver the body
        // never writes, called with fixed arguments for zero or one result.
        // Calls are off under fault injection.
        let taken = usize::from(!cfg!(feature = "fault-injection"));
        for source in [
            "local function f() local s = 0 for i = 1, 9 do s = g(s, i) end end",
            "local h local function f() local s = 0 for i = 1, 9 do s = h(s) + 1 end end",
            "local function f() local s = 0 for i = 1, 9 do g(s) end end",
            "local function f(o) local s = 0 for i = 1, 9 do s = o:m(s) end end",
            "local o local function f() for i = 1, 9 do o:m(i) end end",
            "local o local function f() local s = 0 for i = 1, 9 do s = s + o:m(i, 2) end end",
        ] {
            assert_eq!(regions(source), taken, "{source}");
        }
        // A nested call has two callees loaded at once; open arguments are
        // refused; a method receiver must not change.
        for source in [
            "local function f() local s = 0 for i = 1, 9 do s = g(h(s)) end end",
            "local function f(...) local s = 0 for i = 1, 9 do s = g(...) end end",
            "local function f(o) local s = 0 for i = 1, 9 do s = o:m(s); o = i end end",
            // A callee loaded and never called holds a non-number.
            "local function f() local s = 0 for i = 1, 9 do s = s + 1 local _ = g end end",
        ] {
            assert_eq!(regions(source), 0, "{source}");
        }
    }

    #[test]
    fn regions_take_upvalue_writes_without_calls_or_receivers() {
        // An upvalue read is a provisional callee load, and loads are off
        // under fault injection.
        let calls = usize::from(!cfg!(feature = "fault-injection"));
        for source in [
            "local n local function f() for i = 1, 9 do n = n + i end end",
            "local s, w, k local function f() for i = 1, 9 do s = s + i if s > k then s = s - k w = w + 1 end end end",
            // An old value read before the write.
            "local n local function f() local d = 0 for i = 1, 9 do local old = n n = i d = d + old end return d end",
        ] {
            assert_eq!(regions(source), calls, "{source}");
        }
        // A write-only capture.
        assert_eq!(
            regions("local n local function f() for i = 1, 9 do n = i end end"),
            1
        );
        // Both loops of a nest are planned.
        assert_eq!(
            regions(
                "local n local function f() for i = 1, 9 do for j = 1, 3 do n = n + j end end end"
            ),
            2 * calls
        );
        assert_eq!(
            regions("local n local function f() for i = 1, 9 do n = g(i) end end"),
            0,
            "a body writing an upvalue makes no call"
        );
        assert_eq!(
            regions("local n local function f() local s = 0 for i = 1, 9 do s = g(i) end end"),
            calls
        );
        for source in [
            // A written upvalue read as a field or index receiver.
            "local t local function f() local s = 0 for i = 1, 9 do s = s + t.x t = i end end",
            "local t local function f() local s = 0 for i = 1, 9 do s = s + t[i] t = i end end",
        ] {
            assert_eq!(regions(source), 0, "{source}");
        }
    }

    #[test]
    fn regions_take_forward_branches_and_indexed_reads() {
        for source in [
            "local t = {} local function f() local s = 0 for i = 1, 9 do if t[i] < 3 or t[i] == 2 then s = s + 1 end end end",
            "local function f(t) local s = 0 for i = 1, 9 do local v = t[i] if v > s then s = v else s = s - 1 end end end",
            "local function f() local s = 0 for i = 1, 9 do if s > 4 then s = 0 end s = s + i end end",
        ] {
            assert_eq!(regions(source), 1, "{source}");
        }
        for source in [
            // A receiver the body writes.
            "local function f(t) local s = 0 for i = 1, 9 do s = s + t[i]; t = i end end",
            // A string comparison and a truth test are not number branches.
            "local function f(t) local s = 0 for i = 1, 9 do if s == 'x' then s = 1 end end end",
            "local function f(t) local s = 0 for i = 1, 9 do if s then s = 1 end end end",
        ] {
            assert_eq!(regions(source), 0, "{source}");
        }
    }

    #[test]
    fn regions_take_records_read_from_invariant_tables() {
        for source in [
            "local function f(us) for i = 1, 9 do local u = us[i] u.x = u.x + u.speed end end",
            "local function f(us) local s = 0 for i = 1, 9 do s = s + us[i].x end return s end",
            "local us = {} local function f() for i = 1, 9 do local u = us[i] if u.x > 2 then u.x = 0 end end end",
            "local function f(us) for i = 1, 9 do local u = us[i] u.hp = 1 end end",
            // A record read by a key register the body never writes.
            "local function f(us, k) local s = 0 for i = 1, 9 do s = s + us[i][k] end return s end",
            "local function f(us, k) for i = 1, 9 do local u = us[i] u.x = u[k] + u.x end end",
            // Truth tests of record fields, the tested register reused, or
            // the tested field overwritten by a number.
            "local function f(us) local k = 0 for i = 1, 9 do local u = us[i] if u.alive then u.alive = i end k = i end end",
            "local function f(us) for i = 1, 9 do local u = us[i] if u.alive then u.x = u.x + 1 end end end",
            "local function f(us) local s = 0 for i = 1, 9 do if not us[i].dead then s = s + i end end return s end",
        ] {
            assert_eq!(regions(source), 1, "{source}");
        }
        // A tested value read as a number.
        let source = "local function f(us) local s = 0 for i = 1, 9 do local u = us[i] local a = u.a if a then s = s + a end end return s end";
        assert_eq!(regions(source), 0, "{source}");
        for source in [
            // A record on one path only; a record used as a number; a
            // record carried into the next pass; a store of a record.
            "local function f(us, v) for i = 1, 9 do if i > 3 then v = us[i] end v.x = 1 end end",
            "local function f(us) local s = 0 for i = 1, 9 do local u = us[i] u.x = 1 s = s + u end end",
            "local function f(us, u) local s = 0 for i = 1, 9 do s = s + u u = us[i] u.x = 1 end end",
            "local function f(us) for i = 1, 9 do local u = us[i] u.x = u end end",
            // A record replacing an invariant receiver.
            "local function f(us, o) local s = 0 for i = 1, 9 do s = s + o.y o = us[i] o.x = 1 end end",
            // A key register the body writes.
            "local function f(us, k) local s = 0 for i = 1, 9 do k = i s = s + us[i][k] end end",
        ] {
            assert_eq!(regions(source), 0, "{source}");
        }
    }

    #[test]
    fn regions_take_nested_loops_and_method_calls_on_records() {
        // A nested loop runs inside its enclosing region, and is a region of
        // its own too; a number upvalue read inside a body is read at entry.
        // Under fault injection every load refuses, so the outer loop, which
        // loads `n`, is no region there.
        let taken = usize::from(!cfg!(feature = "fault-injection"));
        for (source, expected) in [
            (
                "local function f() local s = 0 for i = 1, 9 do for j = 1, i do s = s + j end end end",
                2,
            ),
            (
                "local n = 5 local function f() local s = 0 for i = 1, 9 do for j = i, n do if j > 2 then s = s + j end end s = s - i end end",
                1 + taken,
            ),
        ] {
            assert_eq!(regions(source), expected, "{source}");
        }
        // A method call on a record read per pass, beside a branch and
        // record stores; a branch beside a call.
        for source in [
            "local function f(us) local s = 0 for i = 1, 9 do s = s + us[i]:m() end return s end",
            "local function f(us) for i = 1, 9 do local u = us[i] u:m(i % 5) u.x = u.x + u.speed end end",
            "local function f() local s = 0 for i = 1, 9 do if s > 1 then s = g(s) end end end",
        ] {
            assert_eq!(regions(source), taken, "{source}");
        }
        // Number upvalues loaded back to back, as both operands of one
        // expression and beside a call; a captured callee whose call comes
        // after another load's still refuses.
        for (source, expected) in [
            (
                "local a, b = 1, 2 local function f() local s = 0 for i = 1, 9 do s = a + (b - s) end return s end",
                taken,
            ),
            (
                "local a, b = 1, 2 local function f() local s = 0 for i = 1, 9 do s = a - (b - g(s)) end return s end",
                taken,
            ),
            (
                "local g, h = 1, 2 local function f() local s = 0 for i = 1, 9 do s = g(h(s)) end return s end",
                0,
            ),
        ] {
            assert_eq!(regions(source), expected, "{source}");
        }
        // A record copied as a number, and a record carried into the
        // next pass through a nested loop's head.
        for source in [
            "local function f(us) for i = 1, 9 do local u = us[i] local v = u u:m() end end",
            "local function f(us, u) local s = 0 for i = 1, 9 do for j = 1, 2 do s = s + u u = us[j] u.x = 1 end end end",
        ] {
            assert_eq!(regions(source), 0, "{source}");
        }
    }

    #[test]
    fn leaves_are_numeric_bodies_over_parameters() {
        assert!(leaf("local function f(x) return x + 1 end"));
        assert!(leaf(
            "local function f(x, y) local t = x * 2 - y return -t end"
        ));
        assert!(leaf("local function f(x) return x end"));
        assert!(!leaf("local function f(...) return 1 end"));
        assert!(!leaf(
            "local function f(x) if x then return 1 end return 2 end"
        ));
        assert!(!leaf("local function f(x) return x, x end"));
        // Field reads and stores on parameter and upvalue receivers, and a
        // return with no values.
        assert!(leaf(
            "local function f(self, n) self.count = self.count + n return self.count end"
        ));
        assert!(leaf("local function f(self, n) self.hp = self.hp - n end"));
        assert!(leaf(
            "local s = {} local function f(o) s.c = s.c + 1 return o.w * o.h end"
        ));
        assert!(leaf("local function f() end"));
        // Number upvalue reads, on any path; the upvalue is filled at entry.
        assert!(leaf("local x = 1 local function f(y) return x + y end"));
        assert!(leaf(
            "local x, z = 1, 2 local function f(y) local a = y if y < 0 then a = x end return a + z end"
        ));
        // A capture used as a number beside a receiver, captured or a
        // parameter, is a leaf: each load gets its own binding.
        assert!(leaf(
            "local x, s = 1, {} local function f(y) s.c = x + y end"
        ));
        assert!(leaf("local k = 2 local function f(t) return t.x * k end"));
        assert!(leaf(
            "local k, s = 2, {} local function f(y) s.c = k * y return s.c end"
        ));
        // Each load is classified apart: a second load of a receiver read
        // as a number plans a number capture, which the call's entry
        // declines on a table. A capture stored through is no leaf.
        assert!(leaf("local s = {} local function f(y) return s.c + s end"));
        assert!(!leaf("local x = 1 local function f(y) x = y return y end"));
        // A receiver load's register reaching a numeric read past a join
        // on a path that skips the number write.
        // (Both scans: a captured number, then a literal.)
        assert!(!leaf(
            "local s, k = {}, 2 local function f(a, b) a = s a.c = k if b > 0 then a = 7 end return a end"
        ));
        assert!(!leaf(
            "local s = {} local function f(a, b) a = s a.c = 2 if b > 0 then a = 7 end return a end"
        ));
        for source in [
            // A receiver used as a number, stored, or returned.
            "local function f(t) t.x = t.x + t end",
            "local function f(t) t.x = t end",
            "local function f(t) t.x = 1 return t end",
            // A receiver register later holding a number is no receiver.
            "local s = {} local function f() local a = s; a = 1; a.x = 2 end",
            // A receiver that is not a parameter.
            "local function f() local t; t.x = 1 end",
        ] {
            assert!(!leaf(source), "{source}");
        }
        // Forward branches: on a field's truthiness, on number comparisons,
        // with joins reaching the first `RETURN`.
        assert!(leaf(
            "local function f(self, dt) if self.alive then self.x = self.x + self.vx * dt self.age = self.age + 1 end end"
        ));
        assert!(leaf(
            "local function f(self) if not self.on then self.n = self.n + 1 end end"
        ));
        assert!(leaf(
            "local function f(x) local y = 0 if x > 1 then y = x else y = -x end return y end"
        ));
        for source in [
            // The tested register holds no number past the test.
            "local function f(self) local a = self.on if a then end return a end",
            // A table defined on one path only.
            "local u = {} local function f(x) if x > 1 then u.n = 2 end end",
            // A return past the first.
            "local function f(x) if x > 1 then return 1 end return 2 end",
        ] {
            assert!(!leaf(source), "{source}");
        }
        // 31 parameters and one temporary fill the mirror with no constants.
        let params = (0..31).map(|i| format!("p{i}")).collect::<Vec<_>>();
        let sum = params.join(" + ");
        assert!(leaf(&format!(
            "local function f({}) return {sum} end",
            params.join(", ")
        )));
    }
}
