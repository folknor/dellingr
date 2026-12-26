//! Host-triggered interruption of running Lua.
//!
//! The cost budget never stops a loop of free opcodes (`docs/budget.md`), so
//! a host that must be able to stop a script on demand (Ctrl-C in a bench
//! runner, a "stop" button in an editor) triggers the State's [`Interrupt`].
//! Running Lua polls it at safepoints and fails with
//! [`ErrorKind::Interrupted`](crate::error::ErrorKind::Interrupted), which unwinds
//! through the ordinary error boundaries.
//!
//! The safepoints, chosen so that no unbounded execution can avoid one:
//!
//! - every taken backward jump, before the cursor moves (and, for a `for`
//!   loop, before the loop counters or the generic-for control are
//!   written). `JMP`, the compare-and-branch and test opcodes, `FOR_LOOP`
//!   and `TFOR_LOOP` (the generic `for`'s back edge) poll, and so does the
//!   typed numeric loop region at each `FOR_LOOP` it runs, its own and
//!   those of the loops nested in it (`vm/numeric_loop.rs`); admission refuses
//!   a backward `FOR_PREP`, so bytecode of any provenance has no unpolled
//!   cycle;
//! - the admission of every Lua function call, from Lua or from Rust (a host
//!   call, a metamethod handler, an iterator, a library callback), after the
//!   call-depth check and before anything is pushed, so an interruption there
//!   is a refusal reported at the caller's call instruction. A numeric leaf
//!   run without an activation (`State::try_numeric_leaf`) reads the same
//!   poll flag at that point and declines to canonical admission when it is
//!   set, so the poll there is the one that reports. A typed loop region
//!   calling a numeric leaf, a method of a record included, reads it at
//!   each such call the same way and,
//!   when it is set, leaves the region at that `CALL` for canonical
//!   admission to report. Recursion needs
//!   no backward jump, and tail recursion, which runs at constant depth, is
//!   still a call admission each time; a return needs no poll, since every
//!   return pairs with a call that polled;
//! - entry to every Rust callback, before its bookkeeping is changed or its
//!   body runs, including library functions and Rust metamethod handlers.
//!   A library leaf the dispatch loop executes directly (`vm/leaf.rs`) takes
//!   the same poll once it commits, before its charge;
//! - a generic `for` step completed by the `next` or `ipairs` fast path
//!   skips callback entry. Only a continuing iteration polls at the back
//!   edge. On a raw nil with any metatable, even an empty one,
//!   `State::ipairs_step` declines and the iterator callback polls before
//!   charging the index advance. A typed `ipairs` region resumes at
//!   `TFOR_CALL` for that fallback (`vm/numeric_loop.rs`).
//! - native library work that can repeat a bounded pass without bound: each
//!   pattern-matcher step or batch of steps (a matcher kernel that scans a
//!   class run, a run of single atoms, skipped start positions, a balance or
//!   a backreference polls once before its scan, which is at most one pass
//!   over the subject), each first-byte scan window and each candidate
//!   prefix comparison in a plain substring search, each heap-sort step,
//!   each shared-prefix check after the first string in a default raw
//!   sort and each key built on its resolved-slice path,
//!   each iteration of the library loops whose trip count
//!   a script chooses by a number (`table.concat`, `table.move`, the
//!   metamethod paths of `table.insert`, `table.remove` and `table.sort`),
//!   each subject position of the empty-pattern `string.gsub`, each
//!   rejected draw of an integer `math.random` (`VmRng::random_range_i64`
//!   says why its retries are not counted as bounded), and each
//!   `string.format` directive and `%%` escape, before a directive is parsed
//!   and its argument rendered (the literal bytes between them are one pass
//!   over the format string, a string capped by `MAX_STRING_BYTES`).
//!
//! Raw insert and removal need no inner poll. Even a partially paid shift
//! visits only the stored window and its edge (`TableEditor::shift_prefix`),
//! since the meter admits the logical prefix arithmetically.
//!
//! Code length and call depth bound the instruction run between polls
//! (returns do not poll). VM limits bound the inputs to a step, which can
//! make multiple passes during setup, processing and writeback. Examples include
//! numeral conversion, case mapping, print assembly and raw sort. Pattern
//! compilation can do ordered class lookups throughout a whole pattern,
//! and one replacement can build and execute a whole template. Add any
//! collection over the heap and loaded code, and any host callback, which
//! must arrange its own interruption. This gives no wall-clock bound.
//! `docs/budget.md` ("Stopping a script from the host") states the same
//! contract. The `safepoint-loops` script check
//! (`scripts/safepoint_loops.py`) covers the standard library, pattern
//! matcher, dispatch leaves, numeric regions, table storage and operations,
//! and the `math.random` sampler. Each loop polls or records why it is
//! bounded or where it polls instead.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A shareable request to stop running Lua.
///
/// Cloning shares the request: every clone, and every State built with or
/// given one ([`crate::StateBuilder::interrupt`], [`crate::State::set_interrupt`]),
/// reads the same flag, so one trigger stops whichever of those States is
/// running. Triggering is a single relaxed atomic store, safe from any
/// thread and from a signal handler.
///
/// The request is sticky. The VM only reads it, never clears it: every
/// safepoint any State reaches while it is set fails with
/// [`ErrorKind::Interrupted`](crate::error::ErrorKind::Interrupted), including the
/// first one of a later call. A Rust callback that swallows the error lets
/// its Lua caller continue only until that caller's next safepoint. Call
/// [`Interrupt::reset`] to run Lua again; a reset while a script still runs
/// can withdraw a request before any safepoint observed it.
///
/// The flag is host state outside the deterministic contract: it is not
/// saved in snapshots, and an interrupted run ends at a point that depends
/// on timing.
#[derive(Clone, Debug, Default)]
pub struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    /// A new request, not triggered, shared with nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask every State reading this request to stop at its next safepoint.
    pub fn trigger(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Withdraw the request, so Lua runs again.
    pub fn reset(&self) {
        self.0.store(false, Ordering::Relaxed);
    }

    /// Whether the request is set.
    #[must_use]
    pub fn is_triggered(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Whether `self` and `other` are the same request (clones of one handle).
    #[must_use]
    pub fn same_as(&self, other: &Interrupt) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The flag safepoints read, for work that cannot hold the State.
    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

/// Whether `flag` is set: the poll a safepoint makes. Relaxed, since the flag
/// publishes no data.
#[inline(always)]
pub(crate) fn requested(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use crate::error::ErrorKind;
    use crate::vm::lua_val::ValKind;
    use crate::{ArgCount, Program, RetCount, State};

    /// Enter a real callback with the flag clear. Run the library body in
    /// its frame after triggering, so there is no second admission poll.
    /// The cases below use raw data and cannot call Lua or another callback.
    fn stop_inside(state: &mut State) -> crate::Result<u8> {
        let ValKind::RustFn(id) = state.at_index(1)?.kind() else {
            panic!("the first argument must be a library function");
        };
        let body = state.rust_fns.function(id);
        state.remove(1)?;
        state.interrupt().trigger();
        body(state)
    }

    #[test]
    fn native_work_polls_without_running_lua() {
        for args in [
            "string.find, s, 'ab', 1, true",
            "string.find, s, 'a+b'",
            "string.match, s, '(a*)b'",
            "string.gsub, s, '', 'x'",
            "string.gsub, s, 'a', 'b'",
            "string.gsub, s, 'a+', 'b'",
            "table.move, {1, 2, 3}, 1, 3, 2",
            "table.sort, {3, 1, 2}",
            "table.sort, {'c', 'a', 'b'}",
            // Seventeen equal names have the 16 repeats that select slices.
            "table.sort, {'a','a','a','a','a','a','a','a','a','a','a','a','a','a','a','a','a'}",
            "table.sort, {1, 'a'}",
            "table.concat, {'a', 'b'}",
        ] {
            let mut state = State::new();
            state
                .push_new_rust_fn(stop_inside)
                .expect("the wrapper fits");
            state.set_global("run").expect("run is a valid global");
            let source = format!("local s = 'aaaaab'\nrun({args})");
            let program = Program::compile(source, None).expect("the wrapper call compiles");
            state.load(&program).expect("the chunk fits");
            let error = state
                .call(ArgCount::Fixed(0), RetCount::Fixed(0))
                .expect_err("each native loop has a safepoint");
            assert!(
                matches!(error.kind(), ErrorKind::Interrupted),
                "{args}: {error}"
            );
        }
    }
}
