//! String-library byte arguments read where they lie.
//!
//! The pattern functions (`find`, `match`, `gsub`, and `gmatch` once its
//! iterator runs) read their subject and pattern without copying them: a
//! string argument is read in place in its stack slot, which roots it for the
//! whole call (a `gsub` replacement call runs above that slot and cannot
//! change it). A read borrows the State only for its own span, through a
//! split of the State's fields that leaves the cost meter and interrupt flag
//! usable while the bytes are borrowed, so the matcher and the plain search
//! charge per unit as they scan. Anything that must outlive a read (a capture
//! string, `gsub` output) is copied out of the range it needs, never the
//! whole argument.
//!
//! A number argument is rendered once into inline storage instead of being
//! interned: its bytes are needed only during the call, and interning them
//! would add a heap allocation (and with it a collection point) that the call
//! never had. Only `gmatch` interns a number argument, because its iterator
//! keeps the subject and pattern beyond the call.

use std::ops::Range;
use std::sync::atomic::AtomicBool;

use super::object::GcHeap;
use super::{Fuel, LentPattern, Result, State, Val};
use crate::cost_model::Charge;
use crate::error::InternalFault;
use crate::number_text::NumberText;
use crate::patterns::{AnchorMode, CompiledPattern, SharedPattern};

/// A string-library argument accepted as a string or a number.
pub(crate) enum StringArg {
    /// A string, read in place at this callback-relative stack index.
    Slot(isize),
    /// A number's rendering, held inline for the duration of the call.
    Rendered(NumberText),
}

impl StringArg {
    /// Whether this argument is a string in its stack slot (so a pattern
    /// read there has an interned key in the compiled-pattern cache).
    pub(crate) fn slot(&self) -> Option<isize> {
        match self {
            Self::Slot(idx) => Some(*idx),
            Self::Rendered(_) => None,
        }
    }
}

impl State {
    /// The argument at `idx`, which the caller has already type-gated as a
    /// string or a number. A string stays in its slot; a number is rendered.
    pub(crate) fn string_arg(&mut self, idx: isize) -> Result<StringArg> {
        if self.typ(idx) == super::LuaType::String {
            Ok(StringArg::Slot(idx))
        } else {
            Ok(StringArg::Rendered(crate::number_text::number_to_text(
                self.to_number(idx)?,
            )))
        }
    }

    /// The argument's bytes, borrowed for as long as the State is not
    /// mutated.
    pub(crate) fn string_arg_bytes<'a>(&'a self, arg: &'a StringArg) -> Result<&'a [u8]> {
        match arg {
            StringArg::Slot(idx) => self.to_bytes(*idx),
            StringArg::Rendered(text) => Ok(text.as_bytes()),
        }
    }

    /// Run `operation` over the bytes of two arguments (a subject and a
    /// plain needle) with the live balance, the weight of one `charge`
    /// event and the interrupt flag. The borrow ends when `operation`
    /// returns.
    pub(crate) fn with_string_args<T>(
        &mut self,
        first: &StringArg,
        second: &StringArg,
        charge: Charge,
        operation: impl FnOnce(&[u8], &[u8], &mut Fuel, u64, &AtomicBool) -> T,
    ) -> Result<T> {
        self.with_string_arg_slices([first, second], charge, |[first, second], fuel, w, flag| {
            operation(first, second, fuel, w, flag)
        })
    }

    /// `with_string_args` for one argument: the subject a matcher runs over.
    pub(crate) fn with_string_arg<T>(
        &mut self,
        arg: &StringArg,
        charge: Charge,
        operation: impl FnOnce(&[u8], &mut Fuel, u64, &AtomicBool) -> T,
    ) -> Result<T> {
        self.with_string_arg_slices([arg], charge, |[bytes], fuel, w, flag| {
            operation(bytes, fuel, w, flag)
        })
    }

    /// Run `operation` over the bytes of `N` arguments with the live balance,
    /// the weight of one `charge` event (read once here, so a kernel charges
    /// each event as `Fuel::charge(w)` on the balance it borrows) and the
    /// interrupt flag. Every slot is resolved and
    /// type-checked before any byte is borrowed; the borrow ends when
    /// `operation` returns, so a whole scan that never re-enters Lua (a
    /// string-replacement `gsub`) can run inside one borrow.
    pub(crate) fn with_string_arg_slices<const N: usize, T>(
        &mut self,
        args: [&StringArg; N],
        charge: Charge,
        operation: impl FnOnce([&[u8]; N], &mut Fuel, u64, &AtomicBool) -> T,
    ) -> Result<T> {
        let mut slots = [None; N];
        // bounded: one step per argument, at most three.
        for (slot, arg) in slots.iter_mut().zip(args) {
            *slot = arg
                .slot()
                .map(|idx| self.expect_string_at(idx))
                .transpose()?;
        }
        let State {
            stack, heap, cost, ..
        } = self;
        let stack: &[Val] = stack;
        let heap: &GcHeap = heap;
        let bytes = std::array::from_fn(|i| resolved_bytes(args[i], slots[i], stack, heap));
        let w = cost.weight(charge);
        Ok(operation(bytes, &mut cost.fuel, w, heap.interrupt().flag()))
    }

    /// `with_string_arg_slices` with the compiled program of `pattern`
    /// borrowed in place beside the arguments. The pattern is looked up
    /// (and on a miss compiled and cached) first, then the arguments are
    /// validated, so a non-string pattern reports before them. A cache hit
    /// is borrowed by its index into the pattern cache, so a scan that never
    /// runs Lua takes no reference on it; the index never leaves this body,
    /// and after the lookup the body holds `self` shared until the split
    /// borrow, so nothing can touch the FIFO while the index is live.
    pub(crate) fn with_lent_pattern<const N: usize, T>(
        &mut self,
        pattern: &StringArg,
        args: [&StringArg; N],
        charge: Charge,
        operation: impl FnOnce([&[u8]; N], &CompiledPattern, &mut Fuel, u64, &AtomicBool) -> T,
    ) -> Result<T> {
        let pattern = match pattern {
            StringArg::Slot(idx) => self.lend_cached_pattern(*idx)?,
            StringArg::Rendered(text) => {
                LentPattern::Owned(SharedPattern::compile(text.as_bytes(), AnchorMode::Honour))
            }
        };
        let pattern = &pattern;
        let shared: &State = self;
        let mut slots = [None; N];
        // bounded: one step per argument, at most three.
        for (slot, arg) in slots.iter_mut().zip(args) {
            *slot = arg
                .slot()
                .map(|idx| shared.expect_string_at(idx))
                .transpose()?;
        }
        let State {
            stack,
            heap,
            cost,
            patterns,
            ..
        } = self;
        let program = match pattern {
            LentPattern::Cached(index) => patterns[*index].pattern.program(),
            LentPattern::Owned(program) => program.program(),
        };
        let stack: &[Val] = stack;
        let heap: &GcHeap = heap;
        let bytes = std::array::from_fn(|i| resolved_bytes(args[i], slots[i], stack, heap));
        let w = cost.weight(charge);
        Ok(operation(
            bytes,
            program,
            &mut cost.fuel,
            w,
            heap.interrupt().flag(),
        ))
    }

    /// Push `range` of the argument as a new Lua string, copying only the
    /// range.
    pub(crate) fn push_string_arg_range(
        &mut self,
        arg: &StringArg,
        range: Range<usize>,
    ) -> Result<()> {
        match arg {
            StringArg::Slot(idx) => self.push_bytes_from_stack_range(*idx, range),
            StringArg::Rendered(text) => {
                let bytes = text.as_bytes().get(range).ok_or_else(|| {
                    super::Error::internal_fault(InternalFault::CaptureRangeOutsideString)
                })?;
                self.push_bytes(bytes)
            }
        }
    }

    /// Store the argument into the stack as a Lua string: a string slot's
    /// value as it is, a rendering interned.
    pub(crate) fn push_string_arg(&mut self, arg: &StringArg) -> Result<()> {
        match arg {
            StringArg::Slot(idx) => self.push_value(*idx),
            StringArg::Rendered(text) => self.push_bytes(text.as_bytes()),
        }
    }
}

/// The bytes of an argument whose slot (if it has one) `with_string_args`
/// resolved and type-checked.
fn resolved_bytes<'a>(
    arg: &'a StringArg,
    slot: Option<usize>,
    stack: &'a [Val],
    heap: &'a GcHeap,
) -> &'a [u8] {
    match (arg, slot) {
        (StringArg::Rendered(text), _) => text.as_bytes(),
        (StringArg::Slot(_), Some(slot)) => stack[slot]
            .as_string(heap)
            .expect("expect_string_at validated the slot's string type"),
        (StringArg::Slot(_), None) => {
            unreachable!("with_string_args resolves every slot argument to a stack index")
        }
    }
}
