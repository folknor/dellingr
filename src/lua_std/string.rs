//! Lua's String Library

use std::sync::atomic::AtomicBool;

use super::{BytesCopy, STRING_LIBRARY_CAPACITY, arg_integer, opt_integer};
use crate::cost_meter::Fuel;
use crate::cost_model::Charge;
use crate::error::{Error, ErrorKind, LibraryError, PatternErrorDetail, StringPatternFunction};
use crate::instr::{ArgCount, RetCount};
use crate::patterns::{
    AnchorMode, CompiledPattern, Cursor, LuaCapture, MatchError, Matched, PatternError, Scanner,
    SharedPattern,
};
use crate::saturate::saturating_cast;
use crate::vm::{GmatchIter, StringArg};
use crate::{LuaType, Result, State};

// Library charges are registered in `crate::cost_model`: the code here
// measures events and the registry supplies each `Charge`'s weight. The rule
// (docs/budget.md, "String costs"): each function charges the primitive
// events it performs as every other spelling of them does (a `Substring`, a
// `NumberToText` per number argument it renders, a `MatchStep` per matcher
// step, a `ScanCompare` per substring-scan comparison) and a published unit
// per call where it has no primitive spelling (per input byte for the
// transforms `upper`, `lower` and `reverse`, `charge_per_byte`). Bytes read
// and produced are otherwise free, as `..`'s are, so no site here charges
// for subject, pattern, template, capture or output bytes; do not add one
// back. Changing what a function charges under the default model changes
// `cost_used` for existing scripts and replays, so it needs a
// COST_MODEL_VERSION bump and invalidates saves. Native calls are opaque to
// the `analyze_cost` static walk, so it cannot see these charges.
fn charge_call(state: &mut State, charge: Charge) -> Result<()> {
    state.charge(charge, 1)
}

/// Plain substring search: a first-byte skip loop over candidate windows,
/// over `haystack` from byte `from`. Returns the match offset relative to
/// `from`.
///
/// The cost charged is byte-for-byte identical to the naive nested scan this
/// replaced (1 per start position whose first byte mismatches, common prefix
/// plus the mismatching comparison per candidate, `needle.len()` for the
/// match), including where in the scan a finite budget runs out - the
/// algorithm change is invisible through `cost_used`, only wall time moves.
/// Both arguments are read in place (`StringArg`); the scan charges through
/// the borrowed balance, each run of comparisons as `Fuel::charge_run`.
fn find_subslice(
    state: &mut State,
    haystack: &StringArg,
    from: usize,
    needle: &StringArg,
) -> Result<Option<usize>> {
    state
        .with_string_args(
            haystack,
            needle,
            Charge::ScanCompare,
            |haystack, needle, fuel, compare, interrupt| {
                scan_subslice(fuel, compare, interrupt, &haystack[from..], needle)
            },
        )?
        .map_err(|err| match_error(state, StringPatternFunction::Find, err))
}

/// The bill is the naive scan's comparison count: per candidate, its shared
/// prefix with the needle plus one, or the needle's length on a match. When
/// the balance does not cover a whole needle's comparisons, a candidate
/// compares only as many bytes as the budget admits (`Fuel::admissible`):
/// if they all match and the needle goes on, the next comparison is the
/// refused one whatever its outcome, so a nearly spent budget never pays
/// host work for comparisons it refuses.
///
/// A needle sharing a long prefix with many candidates still recompares
/// that prefix per candidate. A linear-time kernel (an extended Z-function
/// yields every candidate's prefix length) could keep this bill, in
/// candidate order, and cut that host work; it was considered and not
/// taken. With a positive weight every recompared byte is a billed
/// comparison, so the host work is in proportion to the charge, and both
/// the skip and the prefix read only what the balance admits. With a zero
/// weight the search is unpriced by the model's choice and still polls per
/// candidate, each candidate one pass of at most the needle. A needle table
/// built per call would tax the common short or early-matching needle to
/// serve a shape no workload has; build it when one does.
fn scan_subslice(
    fuel: &mut Fuel,
    compare: u64,
    interrupt: &AtomicBool,
    haystack: &[u8],
    needle: &[u8],
) -> std::result::Result<Option<usize>, MatchError> {
    let charge = |fuel: &mut Fuel, units: usize| {
        let units = units as u64;
        if fuel.charge_run(units, compare) == units {
            Ok(())
        } else {
            Err(MatchError::BudgetExceeded)
        }
    };
    // The library never passes an empty needle (`find` charges the empty
    // pattern itself and `gsub` takes its empty-pattern path); this answer
    // serves the scan's own tests.
    if needle.is_empty() {
        return Ok(Some(0));
    }
    if needle.len() > haystack.len() {
        return Ok(None);
    }
    let first = needle[0];
    let last_start = haystack.len() - needle.len();
    let mut start = 0usize;
    // safepoint: polls the interrupt flag once per candidate, below.
    while start <= last_start {
        // The skip reads only the starts the budget can bill: `admissible`
        // misses complete (the crossing one included), so a hit at offset
        // `admissible` still polls before its candidate charge is refused,
        // and a miss across the whole window is refused at the same event,
        // with the same balance, as a farther hit or a full miss would be.
        // A nearly spent budget therefore never pays a subject-length
        // memchr. The quotient is taken only when the span does not fit.
        let span = last_start - start;
        let window_end = if fuel.fits(((span as u64) + 1).saturating_mul(compare)) {
            last_start
        } else {
            start + saturating_cast::<usize, u64>(fuel.admissible(compare)).min(span)
        };
        let Some(offset) = memchr::memchr(first, &haystack[start..=window_end]) else {
            charge(fuel, window_end - start + 1)?;
            // A clipped window's miss is refused above; resuming past it
            // stays correct should the balance ever admit it.
            debug_assert_eq!(window_end, last_start, "a clipped miss is refused");
            start = window_end + 1;
            continue;
        };
        charge(fuel, offset)?;
        // A safepoint per candidate: each prefix comparison is one bounded
        // pass, but a needle sharing a long prefix with every candidate
        // repeats it once per subject byte.
        if crate::vm::interrupt_requested(interrupt) {
            return Err(MatchError::Interrupted);
        }
        let cand = start + offset;
        // The comparisons the budget admits, at most the needle's. The full
        // needle price is an upper bound a mismatch cuts short, so once the
        // balance is below it every candidate takes the `admissible`
        // quotient; that is kept: each candidate then charges at least one
        // comparison, so at most a needle's length of candidates pay one
        // division each before the refusal, beside a memchr and a compare
        // of the same candidates.
        let limit = if fuel.fits((needle.len() as u64).saturating_mul(compare)) {
            needle.len()
        } else {
            saturating_cast::<usize, u64>(fuel.admissible(compare)).min(needle.len())
        };
        let window = &haystack[cand..cand + limit];
        let prefix = window
            .iter()
            .zip(needle)
            .take_while(|(hay, need)| hay == need)
            .count();
        if prefix == needle.len() {
            charge(fuel, needle.len())?;
            return Ok(Some(cand));
        }
        // A mismatch inside the limit bills its prefix and the failed
        // comparison; a prefix filling the limit bills one comparison past
        // it, which the budget refuses.
        charge(fuel, prefix + 1)?;
        start = cand + 1;
    }
    Ok(None)
}

fn match_error(state: &State, function: StringPatternFunction, error: MatchError) -> Error {
    match error {
        MatchError::Pattern(error) => pattern_runtime_error(state, function, error),
        MatchError::BudgetExceeded => state.budget_exceeded_error(),
        MatchError::Interrupted => state.interrupted_error(),
    }
}

fn pattern_runtime_error(
    state: &State,
    function: StringPatternFunction,
    error: PatternError,
) -> Error {
    // Keep PatternError's detail-only kind for hosts that match its existing
    // variants; the boxed Error context carries the string function separately.
    state
        .error(ErrorKind::PatternError(PatternErrorDetail::from(error)))
        .with_pattern_function(function)
}

/// Index normalisation here and in `lua_end_index` charges no arithmetic
/// event, by decision: a relative index picks a coordinate convention and
/// the call prices what it does with it (docs/budget.md, "The event
/// schedule"). Arithmetic a script writes to compute an index pays its own.
fn lua_start_index(len: usize, idx: i64) -> usize {
    let len = i64::try_from(len).expect("string length fits in i64");
    if idx >= 0 {
        // Index 0 maps to -1, which clamps to 0; past `usize::MAX` behaves
        // exactly like `usize::MAX`.
        saturating_cast(idx - 1)
    } else {
        usize::try_from((len + idx).max(0)).expect("nonnegative string index fits in usize")
    }
}

fn lua_end_index(len: usize, idx: i64) -> usize {
    let len_i64 = i64::try_from(len).expect("string length fits in i64");
    if idx >= 0 {
        usize::try_from(idx.min(len_i64)).expect("string length fits in usize")
    } else {
        usize::try_from((len_i64 + idx + 1).max(0)).expect("nonnegative string index fits in usize")
    }
}

/// The byte range `string.sub(s, i, j)` returns from a subject of `len`
/// bytes, always a valid range of the subject: every empty result is `0..0`.
fn lua_sub_range(len: usize, start_idx: i64, end_idx: i64) -> std::ops::Range<usize> {
    let start = lua_start_index(len, start_idx);
    let end = lua_end_index(len, end_idx);
    if start >= end || start >= len {
        0..0
    } else {
        start..end
    }
}

/// `upper`, `lower` and `reverse` are each one transform event per byte of
/// their input (its rendering, for a number), admitted one unit at a time:
/// the price scales with the string as a per-byte spelling's does, and an
/// empty string costs nothing. It is their own event, not a claim to equal
/// any one Lua spelling under every weighting.
fn charge_per_byte(state: &mut State, charge: Charge, bytes: usize) -> Result<()> {
    state.charge_units(charge, bytes as u64)
}

/// `string.upper` and `string.lower`: a string with no byte the mapping
/// changes is returned as the argument value itself, with no copy and no
/// intern (so no collection point); any other string, and every number's
/// rendering, is copied, mapped and interned.
fn map_ascii_case(
    state: &mut State,
    function_name: &str,
    charge: Charge,
    changes: fn(&u8) -> bool,
    map: fn(&mut [u8]),
) -> Result<u8> {
    check_string_or_number(state, 1, function_name)?;
    // A string is read once: the first byte the mapping changes, if any,
    // decides between returning it and copying it, and the copy is mapped
    // from there (the bytes before it map to themselves).
    let (mut s, first) = if state.typ(1) == LuaType::String {
        let bytes = state.to_bytes(1)?;
        let Some(first) = bytes.iter().position(changes) else {
            let len = bytes.len();
            charge_per_byte(state, charge, len)?;
            state.set_top(1)?;
            return Ok(1);
        };
        (BytesCopy::new(bytes), first)
    } else {
        let s = BytesCopy::of_string_or_number(state, 1)?;
        charge_call(state, Charge::NumberToText)?;
        (s, 0)
    };
    charge_per_byte(state, charge, s.as_mut_slice().len())?;
    map(&mut s.as_mut_slice()[first..]);
    state.set_top(0)?;
    s.push(state)?;
    Ok(1)
}

/// A pattern function's subject or pattern: type-gated by
/// `check_string_or_number` (strings and numbers only, narrower than
/// `bytes_with_default_string_coercion` on purpose), then a string read in place in its slot and a
/// number rendered once. Reading in place needs no shared ownership of heap
/// string bytes: each read borrows the State only for its own span (the slot
/// roots the string for the whole call, `gsub` replacement calls included),
/// and the matcher and plain search charge the live balance split off the
/// State while the bytes are borrowed.
fn string_or_number_arg(state: &mut State, idx: isize, function_name: &str) -> Result<StringArg> {
    check_string_or_number(state, idx, function_name)?;
    rendered_string_arg(state, idx)
}

/// `State::string_arg` for an argument already type-gated, charging the
/// `NumberToText` its rendering of a number is.
fn rendered_string_arg(state: &mut State, idx: isize) -> Result<StringArg> {
    let arg = state.string_arg(idx)?;
    if matches!(arg, StringArg::Rendered(_)) {
        charge_call(state, Charge::NumberToText)?;
    }
    Ok(arg)
}

/// The byte length of a pattern-function argument.
fn string_arg_len(state: &State, arg: &StringArg) -> Result<usize> {
    Ok(state.string_arg_bytes(arg)?.len())
}

/// The type gate of `string_or_number_bytes`, without the copy. Used where an
/// argument must be validated before later arguments are read, so errors name
/// the arguments in the reference's order.
fn check_string_or_number(state: &mut State, idx: isize, function_name: &str) -> Result<()> {
    state.check_type_in(idx, &[LuaType::String, LuaType::Number], function_name)
}

/// The stack top to keep below a pattern function's results while they are
/// copied out of its subject: up to the subject's slot when it is read there
/// (slot 1, so nothing else stays), nothing for a number's owned rendering.
fn subject_floor(subject: &StringArg) -> isize {
    subject.slot().unwrap_or(0)
}

/// Reference Lua raises "unfinished capture" only when a library function
/// reads a capture whose `(` the match never closed (`get_onecapture`), so
/// every consumer of a capture value routes `LuaCapture::Unfinished` here.
fn unfinished_capture_error(state: &State, function: StringPatternFunction) -> Error {
    pattern_runtime_error(state, function, PatternError::UnfinishedCapture)
}

fn push_capture_value(
    state: &mut State,
    subject: &StringArg,
    capture: LuaCapture,
    function: StringPatternFunction,
) -> Result<()> {
    match capture {
        LuaCapture::Bytes { start, end } => state.push_string_arg_range(subject, start..end)?,
        LuaCapture::Position(offset) => state.push_number((offset + 1) as f64)?,
        LuaCapture::Unfinished => return Err(unfinished_capture_error(state, function)),
    }
    Ok(())
}

fn push_captures(
    state: &mut State,
    subject: &StringArg,
    pattern: &Matched,
    function: StringPatternFunction,
) -> Result<u8> {
    let n = pattern.num_matches();
    if n > 1 {
        check_captures_finished(state, (1..n).map(|i| pattern.capture(i)), function)?;
    } else {
        check_captures_finished(state, [pattern.capture(0)], function)?;
    }
    if n > 1 {
        // bounded: one step per capture, at most LUA_MAXCAPTURES.
        for i in 1..n {
            push_capture_value(state, subject, pattern.capture(i), function)?;
        }
        crate::error::results_count(n - 1).map_err(|kind| state.error(kind))
    } else {
        push_capture_value(state, subject, pattern.capture(0), function)?;
        Ok(1)
    }
}

/// Capture bytes are produced strings and charge nothing; this only rejects
/// an unclosed capture before any capture value reaches the stack.
fn check_captures_finished(
    state: &State,
    captures: impl IntoIterator<Item = LuaCapture>,
    function: StringPatternFunction,
) -> Result<()> {
    // Every caller pushes exactly the captures it checks, so reject an
    // unclosed one before copying any capture bytes to the stack.
    // bounded: one step per capture, at most LUA_MAXCAPTURES.
    for capture in captures {
        if capture == LuaCapture::Unfinished {
            return Err(unfinished_capture_error(state, function));
        }
    }
    Ok(())
}

/// `append_bytes` for a range of the subject, read in place.
fn append_subject_range(
    state: &State,
    out: &mut Vec<u8>,
    subject: &StringArg,
    range: std::ops::Range<usize>,
) -> Result<()> {
    let next = crate::limits::checked_string_growth(out.len(), range.len())?;
    out.reserve(next - out.len());
    out.extend_from_slice(&state.string_arg_bytes(subject)?[range]);
    Ok(())
}

/// Append `bytes` to a library result after checking the string size cap for
/// the whole append. Produced bytes are free (docs/budget.md, "String
/// costs"), so nothing is charged.
///
/// The growing producers (`gsub`, `string.format`, `table.concat`) append
/// into a plain `Vec` on purpose: a small-buffer builder that tests inline
/// or heap storage on every append was measured 3 to 15 percent slower on
/// long-result workloads to save one allocation on a short result. Their
/// storage is decided once, at the push (`State::push_result_buffer`), and
/// the `Vec` is the State's reusable result buffer, so a short result
/// allocates nothing in steady state.
pub(super) fn append_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let next = crate::limits::checked_string_growth(out.len(), bytes.len())?;
    out.reserve(next - out.len());
    out.extend_from_slice(bytes);
    Ok(())
}

fn invalid_gsub_capture_error(state: &State, index: usize) -> Error {
    // Replacement-template errors stay runtime errors: PatternError describes
    // errors in the pattern, while this index refers to a replacement template.
    // The index is the replacement's `%N` digit, and the message renders it as
    // `%N`, the same spelling the pattern-side capture-index error uses.
    state.library_error(LibraryError::InvalidGsubCaptureIndex { index })
}

fn gsub_replacement_keeps_original(state: &State, index: isize) -> bool {
    state.typ(index) == LuaType::Nil
        || (state.typ(index) == LuaType::Boolean && !state.to_boolean(index))
}

fn invalid_gsub_escape_error(state: &State) -> Error {
    state.library_error(LibraryError::InvalidGsubEscape)
}

/// Why a string-replacement `gsub` scan stopped. The scan runs inside a
/// borrow of the State's arguments, so it carries the cause out and
/// `gsub_stop_error` builds the error once the borrow has ended. The scan
/// stops at its first failure, so the failure that wins is the one the
/// ordered scan reaches first.
enum GsubStop {
    Match(MatchError),
    Error(Error),
    InvalidCapture(usize),
    InvalidEscape,
    Unfinished,
}

impl From<Error> for GsubStop {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

impl From<MatchError> for GsubStop {
    fn from(error: MatchError) -> Self {
        Self::Match(error)
    }
}

fn gsub_stop_error(state: &State, stop: GsubStop) -> Error {
    match stop {
        GsubStop::Match(error) => match_error(state, StringPatternFunction::Gsub, error),
        GsubStop::Error(error) => error,
        GsubStop::InvalidCapture(index) => invalid_gsub_capture_error(state, index),
        GsubStop::InvalidEscape => invalid_gsub_escape_error(state),
        GsubStop::Unfinished => unfinished_capture_error(state, StringPatternFunction::Gsub),
    }
}

/// A string replacement as one call applies it, match after match: read
/// straight from the replacement's bytes as reference Lua's `add_s` does
/// (literal runs, each `%%` one `%`; `%0` the whole match; `%1`-`%9` a
/// capture, `%1` the whole match when the pattern has no captures; anything
/// else after `%` an invalid escape) on the first application, and from a
/// plan compiled from those bytes on every later one.
///
/// Nothing is validated ahead of use: a capture or escape fails only when an
/// application reaches it, after the output before it is appended, so a call
/// with no match never looks at the replacement. The first application
/// interprets, so a call with one match compiles nothing; any error it meets
/// ends the call, so once it has succeeded every escape is valid and every
/// `%N` names a capture of this call's program, and the plan (compiled at
/// the second application) has no failure points to keep. A plan keeps each
/// maximal literal run as one piece with one size check naming its decoded
/// length, its bytes copied from the replacement in fragments around each
/// `%%`; an unfinished capture is still found per application, when a `%N`
/// reads it.
///
/// The application's own events are admitted on the scan's balance as they
/// happen: a position capture's `NumberToText` once its digits are written
/// (as a replacement function returning it pays after its result is
/// appended), then one `Join` per boundary between the template's pieces
/// (each maximal literal run, `%%` inside it, and each `%N`), once the
/// application is built, as `string.format` counts its template, followed
/// directly by the replacement's own join as an output piece. Nothing runs
/// between those joins, so they are one `Fuel::charge_run`, which admits
/// exactly what the joins one by one would.
struct Template<'r> {
    repl: &'r [u8],
    /// Captures a match reports, the whole match included.
    n_captures: usize,
    applied: bool,
    plan: Option<TemplatePlan>,
}

/// A replacement compiled for applications after the first (`Template`).
struct TemplatePlan {
    ops: Vec<TemplateOp>,
    /// The replacement ranges literal runs copy, in order.
    fragments: Vec<std::ops::Range<usize>>,
    pieces: u64,
}

enum TemplateOp {
    /// A literal run of `len` output bytes, copied from `fragments`.
    Run {
        len: usize,
        fragments: std::ops::Range<usize>,
    },
    /// The capture this call's `%N` names, resolved.
    Capture(usize),
}

impl<'r> Template<'r> {
    fn new(repl: &'r [u8], n_captures: usize) -> Self {
        Template {
            repl,
            n_captures,
            applied: false,
            plan: None,
        }
    }

    /// Which capture `%N` reads, or `None` past the call's captures.
    fn resolve(&self, idx: usize) -> Option<usize> {
        if idx == 0 || (self.n_captures == 1 && idx == 1) {
            Some(0)
        } else {
            (idx < self.n_captures).then_some(idx)
        }
    }

    /// Apply the replacement for one match, then admit its joins with the
    /// replacement's own outer join when `joined` (`GsubPieces`).
    fn apply(
        &mut self,
        out: &mut Vec<u8>,
        subject: &[u8],
        capture: impl Fn(usize) -> LuaCapture,
        fuel: &mut Fuel,
        weights: GsubWeights,
        joined: bool,
    ) -> std::result::Result<(), GsubStop> {
        if self.applied && self.plan.is_none() {
            self.plan = self.compile();
        }
        let pieces = match &self.plan {
            Some(plan) => {
                // bounded: one pass over the plan, at most the replacement's
                // length.
                for op in &plan.ops {
                    match op {
                        TemplateOp::Run { len, fragments } => {
                            let next = crate::limits::checked_string_growth(out.len(), *len)?;
                            out.reserve(next - out.len());
                            // bounded: the run's fragments.
                            for fragment in &plan.fragments[fragments.clone()] {
                                out.extend_from_slice(&self.repl[fragment.clone()]);
                            }
                        }
                        TemplateOp::Capture(index) => {
                            append_template_capture(out, subject, capture(*index), fuel, weights)?;
                        }
                    }
                }
                plan.pieces
            }
            None => self.interpret(out, subject, &capture, fuel, weights)?,
        };
        self.applied = true;
        let joins = pieces.saturating_sub(1) + u64::from(joined);
        if fuel.charge_run(joins, weights.join) == joins {
            Ok(())
        } else {
            Err(GsubStop::Match(MatchError::BudgetExceeded))
        }
    }

    /// One application read from the replacement's bytes; returns its
    /// piece count.
    fn interpret(
        &self,
        out: &mut Vec<u8>,
        subject: &[u8],
        capture: &impl Fn(usize) -> LuaCapture,
        fuel: &mut Fuel,
        weights: GsubWeights,
    ) -> std::result::Result<u64, GsubStop> {
        let repl = self.repl;
        let mut i = 0usize;
        let mut pieces = 0u64;
        // bounded: one pass over the replacement's bytes. The scans that apply
        // it repeatedly poll once per application (the empty-pattern position
        // loop, the matcher, `scan_subslice`).
        while i < repl.len() {
            pieces += 1;
            if repl[i] != b'%' || repl.get(i + 1) == Some(&b'%') {
                i = append_literal_run(out, repl, i)?;
                continue;
            }
            let Some(digit) = repl.get(i + 1).filter(|b| b.is_ascii_digit()) else {
                return Err(GsubStop::InvalidEscape);
            };
            let idx = usize::from(digit - b'0');
            let Some(index) = self.resolve(idx) else {
                return Err(GsubStop::InvalidCapture(idx));
            };
            append_template_capture(out, subject, capture(index), fuel, weights)?;
            i += 2;
        }
        Ok(pieces)
    }

    /// The plan of a replacement an application has already read without
    /// error; `None` (keep interpreting) if it somehow has a failure point.
    fn compile(&self) -> Option<TemplatePlan> {
        let repl = self.repl;
        let mut ops = Vec::new();
        let mut fragments = Vec::new();
        let mut pieces = 0u64;
        let mut i = 0usize;
        // bounded: one pass over the replacement's bytes.
        while i < repl.len() {
            pieces += 1;
            if repl[i] != b'%' || repl.get(i + 1) == Some(&b'%') {
                let first = fragments.len();
                let mut start = i;
                let mut len = 0usize;
                // bounded: one pass over the run.
                while i < repl.len() {
                    if repl[i] != b'%' {
                        i += 1;
                    } else if repl.get(i + 1) == Some(&b'%') {
                        // The fragment keeps the first `%` of the pair.
                        fragments.push(start..i + 1);
                        i += 2;
                        start = i;
                    } else {
                        break;
                    }
                    len += 1;
                }
                if start < i {
                    fragments.push(start..i);
                }
                ops.push(TemplateOp::Run {
                    len,
                    fragments: first..fragments.len(),
                });
                continue;
            }
            let digit = repl.get(i + 1).filter(|b| b.is_ascii_digit())?;
            ops.push(TemplateOp::Capture(
                self.resolve(usize::from(digit - b'0'))?,
            ));
            i += 2;
        }
        Some(TemplatePlan {
            ops,
            fragments,
            pieces,
        })
    }
}

/// Append the capture a `%N` reads and, for a position, admit its
/// rendering: a position written as decimal digits is a number rendered as
/// text, as a replacement function returning it would be.
fn append_template_capture(
    out: &mut Vec<u8>,
    subject: &[u8],
    selected: LuaCapture,
    fuel: &mut Fuel,
    weights: GsubWeights,
) -> std::result::Result<(), GsubStop> {
    append_replacement_capture(out, subject, selected)?;
    if matches!(selected, LuaCapture::Position(_)) {
        admit(fuel, weights.render)?;
    }
    Ok(())
}

/// Admit one event of weight `weight` on a scan's balance.
fn admit(fuel: &mut Fuel, weight: u64) -> std::result::Result<(), GsubStop> {
    if fuel.charge(weight) {
        Ok(())
    } else {
        Err(GsubStop::Match(MatchError::BudgetExceeded))
    }
}

/// The weights of the events a string-replacement scan admits on the
/// balance it borrows, each read once per call: the scan's own step (a
/// `MatchStep`, or a `ScanCompare` on the plain path), and the output's
/// joins and position renderings.
#[derive(Clone, Copy)]
struct GsubWeights {
    step: u64,
    join: u64,
    render: u64,
}

/// What a string-replacement scan is given besides its strings, balance and
/// interrupt flag.
#[derive(Clone, Copy)]
struct GsubScanTerms {
    weights: GsubWeights,
    max_replacements: Option<usize>,
}

/// The output pieces `gsub` has built, for its joins (docs/budget.md,
/// "Native charges"): each nonempty run of unreplaced subject bytes and each
/// accepted replacement (an empty one, or the whole match a nil result
/// keeps, included) is a piece, and every piece but the first pays one
/// `Join` once it is built. A call with no replacement returns its subject
/// and pays none.
#[derive(Default)]
struct GsubPieces {
    started: bool,
}

impl GsubPieces {
    /// Record a piece just built: whether it pays a join.
    fn joined(&mut self) -> bool {
        std::mem::replace(&mut self.started, true)
    }
}

/// Append the replacement's literal run from `start`: its bytes up to the
/// next escape other than `%%`, each `%%` as one `%`. The string size cap
/// is checked once for the whole run, so a run that crosses it is refused
/// naming the size the whole run would reach. Returns the index past it.
fn append_literal_run(
    out: &mut Vec<u8>,
    repl: &[u8],
    start: usize,
) -> std::result::Result<usize, GsubStop> {
    let mut len = 0usize;
    let mut end = start;
    // bounded: one pass over the rest of the replacement.
    while end < repl.len() {
        if repl[end] != b'%' {
            end += 1;
        } else if repl.get(end + 1) == Some(&b'%') {
            end += 2;
        } else {
            break;
        }
        len += 1;
    }
    let next = crate::limits::checked_string_growth(out.len(), len)?;
    out.reserve(next - out.len());
    let mut i = start;
    // bounded: one pass over the run just measured.
    while i < end {
        let stop = memchr::memchr(b'%', &repl[i..end]).map_or(end, |offset| i + offset);
        out.extend_from_slice(&repl[i..stop]);
        if stop == end {
            break;
        }
        // A `%` inside the run is always the first of a `%%` pair.
        out.push(b'%');
        i = stop + 2;
    }
    Ok(end)
}

/// Append one capture a string replacement names: a subject range, or a
/// position as its decimal integer.
fn append_replacement_capture(
    out: &mut Vec<u8>,
    subject: &[u8],
    capture: LuaCapture,
) -> std::result::Result<(), GsubStop> {
    match capture {
        LuaCapture::Bytes { start, end } => append_bytes(out, &subject[start..end])?,
        LuaCapture::Position(offset) => {
            let mut digits = [0u8; 20];
            let mut at = digits.len();
            let mut value = offset + 1;
            // bounded: one step per decimal digit of a usize, at most 20.
            loop {
                at -= 1;
                digits[at] = b'0' + saturating_cast::<u8, usize>(value % 10);
                value /= 10;
                if value == 0 {
                    break;
                }
            }
            append_bytes(out, &digits[at..])?;
        }
        LuaCapture::Unfinished => return Err(GsubStop::Unfinished),
    }
    Ok(())
}

/// What a string-replacement scan built: the output up to `copied` (the
/// rest of the subject is appended by `finish_gsub`) and the count.
struct GsubScan {
    result: Vec<u8>,
    copied: usize,
    count: usize,
}

/// `string.gsub` with a string or number replacement. No Lua runs during
/// the scan, so the whole scan runs in one borrow of the subject, the
/// replacement (a number's rendering, made up front: it allocates no heap
/// object) and the pattern's needle on the plain path, with the balance and
/// the interrupt flag. The charges, safepoints, size-cap checks and failure
/// order are the per-match ones of the callback paths. The replacement is
/// compiled per call from its second application on (`Template`); a plan
/// is not cached across calls.
#[inline(never)]
fn gsub_with_string(
    state: &mut State,
    s: &StringArg,
    pattern: &StringArg,
    max_replacements: Option<usize>,
) -> Result<u8> {
    let repl = rendered_string_arg(state, 3)?;
    let join = state.charge_weight(Charge::Join);
    let render = state.charge_weight(Charge::NumberToText);
    let terms = |step| GsubScanTerms {
        weights: GsubWeights { step, join, render },
        max_replacements,
    };
    let result = state.take_result_buffer();
    let scanned = if string_arg_len(state, pattern)? == 0 {
        state.with_string_arg_slices(
            [s, &repl],
            Charge::MatchStep,
            |[subject, repl], fuel, step, interrupt| {
                gsub_empty_with_string(result, subject, repl, fuel, interrupt, terms(step))
            },
        )?
    } else if crate::patterns::is_plain(state.string_arg_bytes(pattern)?) {
        state.with_string_arg_slices(
            [s, pattern, &repl],
            Charge::ScanCompare,
            |[subject, needle, repl], fuel, step, interrupt| {
                gsub_plain_with_string(result, subject, needle, repl, fuel, interrupt, terms(step))
            },
        )?
    } else {
        state.with_lent_pattern(
            pattern,
            [s, &repl],
            Charge::MatchStep,
            |[subject, repl], program, fuel, step, interrupt| {
                gsub_lua_with_string(result, program, subject, repl, fuel, interrupt, terms(step))
            },
        )?
    };
    let scan = scanned.map_err(|stop| gsub_stop_error(state, stop))?;
    finish_gsub(state, s, scan.result, scan.copied, scan.count)
}

/// Matching the empty pattern at a position is one `MatchStep`
/// (docs/budget.md, "Native charges"), polled first as a matcher step is.
/// An empty program matches once per boundary: the next search starts at
/// the next boundary, since it could only rediscover the previous match
/// there, so `n + 1` matches on an `n`-byte subject pay `n + 1` steps.
fn charge_empty_match(state: &mut State) -> Result<()> {
    state.poll_interrupt()?;
    state.charge(Charge::MatchStep, 1)
}

/// The empty pattern: a replacement at every position up to the limit, each
/// one empty match paying its `MatchStep` (`charge_empty_match`), under the
/// position's one poll.
///
/// The subject after the replacement limit is still appended a byte per
/// position. Copying that tail at once was weighed and not taken: to stay
/// exact it must keep a poll per position and, on an oversized result,
/// report the size a byte append reports (`MAX_STRING_BYTES + 1`) after
/// the polls through the offending byte, so it saves only the append work
/// of a call with an explicit limit, which no workload makes.
fn gsub_empty_with_string(
    mut result: Vec<u8>,
    subject: &[u8],
    repl: &[u8],
    fuel: &mut Fuel,
    interrupt: &AtomicBool,
    terms: GsubScanTerms,
) -> std::result::Result<GsubScan, GsubStop> {
    let GsubScanTerms {
        weights,
        max_replacements,
    } = terms;
    result.reserve(subject.len());
    let mut template = Template::new(repl, 1);
    let mut count = 0usize;
    let mut pieces = GsubPieces::default();
    // Whether the last subject byte appended extends a run already counted
    // as a piece (no replacement since).
    let mut run_open = false;
    for i in 0..=subject.len() {
        // A safepoint per position: a long replacement of empty captures
        // applies once per subject byte, and positions past the limit run
        // no match.
        if crate::vm::interrupt_requested(interrupt) {
            return Err(GsubStop::Match(MatchError::Interrupted));
        }
        if max_replacements.is_none_or(|max| count < max) {
            // The poll above is this match step's: one per position.
            if !fuel.charge(weights.step) {
                return Err(GsubStop::Match(MatchError::BudgetExceeded));
            }
            template.apply(
                &mut result,
                subject,
                |_| LuaCapture::Bytes { start: i, end: i },
                fuel,
                weights,
                pieces.joined(),
            )?;
            run_open = false;
            count += 1;
        }
        if i < subject.len() {
            append_bytes(&mut result, &subject[i..=i])?;
            if !run_open {
                run_open = true;
                if pieces.joined() {
                    admit(fuel, weights.join)?;
                }
            }
        }
    }
    Ok(GsubScan {
        result,
        copied: subject.len(),
        count,
    })
}

/// A plain pattern: `scan_subslice` per match, charged and polled per
/// candidate exactly as `find_subslice` does.
///
/// Streaming a one-byte separator's hits from a scan window ahead of the
/// replacements was considered and not taken: the window could only be
/// lookahead (billing or polling through future hits would move charges
/// ahead of the current replacement's joins and errors, and a poll at a
/// window boundary would move the interrupt), so it saves only the restart
/// of a `memchr` per match, a small share of this path.
fn gsub_plain_with_string(
    mut result: Vec<u8>,
    subject: &[u8],
    needle: &[u8],
    repl: &[u8],
    fuel: &mut Fuel,
    interrupt: &AtomicBool,
    terms: GsubScanTerms,
) -> std::result::Result<GsubScan, GsubStop> {
    let GsubScanTerms {
        weights,
        max_replacements,
    } = terms;
    let mut pos = 0usize;
    let mut count = 0usize;
    let mut pieces = GsubPieces::default();
    let mut template = Template::new(repl, 1);
    // safepoint: every iteration searches with `scan_subslice`, which polls
    // once per candidate, and a match advances past a non-empty needle.
    while pos < subject.len() {
        if max_replacements.is_some_and(|max| count >= max) {
            break;
        }
        let Some(offset) = scan_subslice(fuel, weights.step, interrupt, &subject[pos..], needle)
            .map_err(GsubStop::Match)?
        else {
            break;
        };
        let start = pos + offset;
        let end = start + needle.len();
        if count == 0 {
            // Sized at the first match: a call with no match returns the
            // subject.
            result.reserve(subject.len());
        }
        append_bytes(&mut result, &subject[pos..start])?;
        if start > pos && pieces.joined() {
            admit(fuel, weights.join)?;
        }
        template.apply(
            &mut result,
            subject,
            |_| LuaCapture::Bytes { start, end },
            fuel,
            weights,
            pieces.joined(),
        )?;
        pos = end;
        count += 1;
    }
    Ok(GsubScan {
        result,
        copied: pos,
        count,
    })
}

/// A Lua pattern: one `Scanner` for the whole call (its empty-match rule
/// and anchoring are `gsub_lua_pattern`'s too), with its pending-copy
/// cursor; captures are read off the scanner in place as the replacement
/// names them.
fn gsub_lua_with_string(
    mut result: Vec<u8>,
    program: &CompiledPattern,
    subject: &[u8],
    repl: &[u8],
    fuel: &mut Fuel,
    interrupt: &AtomicBool,
    terms: GsubScanTerms,
) -> std::result::Result<GsubScan, GsubStop> {
    let GsubScanTerms {
        weights,
        max_replacements,
    } = terms;
    let s_len = subject.len();
    let mut copied = 0usize;
    let mut count = 0usize;
    let mut pieces = GsubPieces::default();
    let mut scanner = Scanner::new(
        subject,
        program,
        Cursor::at(0, None),
        fuel,
        weights.step,
        interrupt,
    );
    let mut template = Template::new(repl, scanner.num_matches());
    // safepoint: every iteration runs the matcher, whose first step polls
    // (`MatchState::charge`).
    loop {
        if max_replacements.is_some_and(|max| count >= max) {
            break;
        }
        // A rejected empty match leaves its skipped byte pending behind
        // `copied`, but the size cap is checked as if it were appended, so
        // a refusal still comes before the next matcher run.
        let len = result.len();
        let found = scanner.next(|pos| {
            crate::limits::checked_string_growth(len, pos + 1 - copied)
                .map(drop)
                .map_err(GsubStop::from)
        })?;
        let Some(range) = found else {
            break;
        };
        if count == 0 {
            result.reserve(s_len);
        }
        append_bytes(&mut result, &subject[copied..range.start])?;
        let run_joined = range.start > copied && pieces.joined();
        let (fuel, captures) = scanner.split();
        if run_joined {
            admit(fuel, weights.join)?;
        }
        template.apply(
            &mut result,
            subject,
            |i| captures.capture(i),
            fuel,
            weights,
            pieces.joined(),
        )?;
        count += 1;
        copied = range.end;
    }
    Ok(GsubScan {
        result,
        copied,
        count,
    })
}

/// The function-replacement arm of `append_gsub_replacement`, out of line
/// so its temporaries are not live while the replacement function runs.
#[inline(never)]
fn append_function_replacement(
    state: &mut State,
    out: &mut Vec<u8>,
    subject: &StringArg,
    whole: std::ops::Range<usize>,
    captures: &[LuaCapture],
) -> Result<()> {
    let args = if captures.len() > 1 {
        &captures[1..]
    } else {
        &captures[..1]
    };
    check_captures_finished(state, args.iter().copied(), StringPatternFunction::Gsub)?;
    state.push_value(3)?;
    if captures.len() > 1 {
        // bounded: one step per capture, at most LUA_MAXCAPTURES.
        for cap in &captures[1..] {
            push_capture_value(state, subject, *cap, StringPatternFunction::Gsub)?;
        }
        let argument_count =
            crate::error::results_count(captures.len() - 1).map_err(|kind| state.error(kind))?;
        crate::native_call!(
            "append_function_replacement->call_unguarded:captures",
            state.call_unguarded(ArgCount::Fixed(argument_count), RetCount::Fixed(1))
        )?;
    } else {
        push_capture_value(state, subject, captures[0], StringPatternFunction::Gsub)?;
        crate::native_call!(
            "append_function_replacement->call_unguarded:whole",
            state.call_unguarded(ArgCount::Fixed(1), RetCount::Fixed(1))
        )?;
    }
    let keep_original = gsub_replacement_keeps_original(state, -1);
    if keep_original {
        state.pop(1)?;
        append_subject_range(state, out, subject, whole)?;
    } else {
        append_gsub_result(state, out, 1)?;
    }
    Ok(())
}

/// Append the replacement value on top of the stack, read in place while it
/// is still rooted there, then pop `pop` slots. A value that is neither a
/// string nor a number raises before the size cap is checked.
fn append_gsub_result(state: &mut State, out: &mut Vec<u8>, pop: isize) -> Result<()> {
    match state.append_gsub_result_top(out)? {
        Ok(true) => state.charge(Charge::NumberToText, 1)?,
        Ok(false) => {}
        Err(value_type) => {
            return Err(
                state.library_error(LibraryError::InvalidGsubReplacementValue { value_type })
            );
        }
    }
    state.pop(pop)
}

fn append_gsub_replacement(
    state: &mut State,
    out: &mut Vec<u8>,
    repl_type: &LuaType,
    subject: &StringArg,
    whole: std::ops::Range<usize>,
    captures: &[LuaCapture],
) -> Result<()> {
    // String and number replacements take `gsub_with_string`; only a table
    // or a function reaches here.
    match repl_type {
        LuaType::Table => {
            let key = if captures.len() > 1 {
                captures[1]
            } else {
                captures[0]
            };
            check_captures_finished(state, [key], StringPatternFunction::Gsub)?;
            state.push_value(3)?;
            push_capture_value(state, subject, key, StringPatternFunction::Gsub)?;
            crate::native_call!(
                "append_gsub_replacement->get_table_unguarded",
                state.get_table_unguarded(-2)
            )?;
            let keep_original = gsub_replacement_keeps_original(state, -1);
            if keep_original {
                state.pop(2)?;
                append_subject_range(state, out, subject, whole)?;
            } else {
                append_gsub_result(state, out, 2)?;
            }
        }
        _ => {
            crate::native_call!(
                "append_gsub_replacement->append_function_replacement",
                append_function_replacement(state, out, subject, whole, captures)
            )?;
        }
    }
    Ok(())
}

// Keep this order stable: it is the installation order, which determines table
// iteration order and snapshot baselines, and the catalog positions. Each entry
// is named by its full catalog id; the `string` table key is the part after
// `string.` (`lua_std::CatalogSegment`).
pub(super) const STRING_FUNCTIONS: &[(&str, crate::RustFunc)] = &[
    // string.sub(s, i [, j])
    ("string.sub", |state| {
        // Argument #1 is validated first, as in the reference.
        check_string_or_number(state, 1, "sub")?;
        let i = arg_integer(state, 2, "sub")?;
        let j = opt_integer(state, 3, "sub")?.unwrap_or(-1);
        if state.typ(1) == LuaType::String {
            // Interned straight from the source, which stays rooted in slot
            // 1 across the intern's collection point. Dropping `i` and `j`
            // first frees the slot the push needs (`i` is required).
            let range = lua_sub_range(state.to_bytes(1)?.len(), i, j);
            charge_call(state, Charge::Substring)?;
            state.set_top(1)?;
            state.push_bytes_from_stack_range(1, range)?;
            state.replace(1)?;
        } else {
            // A number's spelling is inline: intern the range straight from
            // it, with no copy of its own.
            let text = crate::number_text::number_to_text(state.to_number(1)?);
            let range = lua_sub_range(text.as_bytes().len(), i, j);
            charge_call(state, Charge::NumberToText)?;
            charge_call(state, Charge::Substring)?;
            state.set_top(0)?;
            state.push_bytes(&text.as_bytes()[range])?;
        }
        Ok(1)
    }),
    // string.find(s, pattern [, init [, plain]])
    ("string.find", |state| {
        let subject = string_or_number_arg(state, 1, "find")?;
        let pattern = string_or_number_arg(state, 2, "find")?;
        let subject_len = string_arg_len(state, &subject)?;
        let pattern_len = string_arg_len(state, &pattern)?;
        charge_call(state, Charge::StringFind)?;
        let num_args = state.get_top();

        let init =
            opt_integer(state, 3, "find")?.map_or(0, |init| lua_start_index(subject_len, init));
        let plain = num_args >= 4 && state.to_boolean(4);

        let pattern_is_plain =
            plain || crate::patterns::is_plain_for_find(state.string_arg_bytes(&pattern)?);

        if pattern_is_plain {
            // An empty needle is the empty pattern, plain flag or not: it is
            // found at `init` itself, up to and including the end of the
            // subject, for the one `MatchStep` an empty match is (no
            // comparison is made), so `start - 1` is its inclusive end.
            let result = if init > subject_len {
                None
            } else if pattern_len == 0 {
                charge_empty_match(state)?;
                Some((init + 1, init))
            } else {
                find_subslice(state, &subject, init, &pattern)?.map(|pos| {
                    let start = init + pos + 1;
                    (start, start + pattern_len - 1)
                })
            };

            state.set_top(0)?;
            if let Some((start, end)) = result {
                state.push_number(start as f64)?;
                state.push_number(end as f64)?;
                Ok(2)
            } else {
                state.push_nil()?;
                Ok(1)
            }
        } else {
            if init > subject_len {
                state.set_top(0)?;
                state.push_nil()?;
                return Ok(1);
            }
            let matched = search_once(state, &pattern, &subject, init)?
                .map_err(|err| match_error(state, StringPatternFunction::Find, err))?;
            // Captures are copied out of the subject, so a string subject
            // stays in slot 1 below the results until they are pushed.
            state.set_top(subject_floor(&subject))?;
            match matched {
                Some(matcher) => {
                    let range = matcher.range();
                    state.push_number((range.start + 1) as f64)?;
                    state.push_number(range.end as f64)?;

                    let n = matcher.num_matches();
                    check_captures_finished(
                        state,
                        (1..n).map(|i| matcher.capture(i)),
                        StringPatternFunction::Find,
                    )?;
                    if n > 1 {
                        // bounded: one step per capture, at most LUA_MAXCAPTURES.
                        for i in 1..n {
                            push_capture_value(
                                state,
                                &subject,
                                matcher.capture(i),
                                StringPatternFunction::Find,
                            )?;
                        }
                    }
                    // The pattern module asserts at compile time that its
                    // match limit plus the two positions fits a u8.
                    let capture_returns = u8::try_from(n.saturating_sub(1))
                        .expect("Lua pattern captures fit the callback result count");
                    Ok(2 + capture_returns)
                }
                None => {
                    state.push_nil()?;
                    Ok(1)
                }
            }
        }
    }),
    // string.format(formatstring, ...)
    ("string.format", super::string_format::format),
    // string.len(s)
    ("string.len", |state| {
        let len = match state.typ(1) {
            LuaType::String => state.to_bytes(1)?.len(),
            _ => {
                check_string_or_number(state, 1, "len")?;
                charge_call(state, Charge::NumberToText)?;
                crate::number_text::number_to_text(state.to_number(1)?)
                    .as_bytes()
                    .len()
            }
        };
        state.set_top(0)?;
        state.push_number(len as f64)?;
        Ok(1)
    }),
    // string.upper(s)
    ("string.upper", |state| {
        map_ascii_case(
            state,
            "upper",
            Charge::StringUpper,
            u8::is_ascii_lowercase,
            |s| {
                s.make_ascii_uppercase();
            },
        )
    }),
    // string.lower(s)
    ("string.lower", |state| {
        map_ascii_case(
            state,
            "lower",
            Charge::StringLower,
            u8::is_ascii_uppercase,
            |s| {
                s.make_ascii_lowercase();
            },
        )
    }),
    // string.reverse(s)
    ("string.reverse", |state| {
        check_string_or_number(state, 1, "reverse")?;
        // Copied straight into final order: one pass over the bytes.
        let s = if state.typ(1) == LuaType::Number {
            let text = crate::number_text::number_to_text(state.to_number(1)?);
            let s = BytesCopy::reversed(text.as_bytes());
            charge_call(state, Charge::NumberToText)?;
            s
        } else {
            BytesCopy::reversed(state.to_bytes(1)?)
        };
        charge_per_byte(state, Charge::StringReverse, s.as_slice().len())?;
        state.set_top(0)?;
        s.push(state)?;
        Ok(1)
    }),
    // string.match(s, pattern [, init])
    ("string.match", |state| {
        let s = string_or_number_arg(state, 1, "match")?;
        let pattern = string_or_number_arg(state, 2, "match")?;
        let s_len = string_arg_len(state, &s)?;
        charge_call(state, Charge::StringMatch)?;
        let init = opt_integer(state, 3, "match")?.map_or(0, |init| lua_start_index(s_len, init));

        if init > s_len {
            state.set_top(0)?;
            state.push_nil()?;
            return Ok(1);
        }
        let matched = search_once(state, &pattern, &s, init)?
            .map_err(|err| match_error(state, StringPatternFunction::Match, err))?;
        state.set_top(subject_floor(&s))?;
        if let Some(matcher) = matched {
            push_captures(state, &s, &matcher, StringPatternFunction::Match)
        } else {
            state.push_nil()?;
            Ok(1)
        }
    }),
    // string.gmatch(s, pattern [, init])
    ("string.gmatch", |state| {
        let s = string_or_number_arg(state, 1, "gmatch")?;
        let pattern = string_or_number_arg(state, 2, "gmatch")?;
        let s_len = string_arg_len(state, &s)?;
        let pattern_len = string_arg_len(state, &pattern)?;
        charge_call(state, Charge::StringGmatch)?;
        // Lua 5.4's optional `init`; past the end it parks the iterator at
        // `len + 1`, where the first call returns nothing.
        let init = opt_integer(state, 3, "gmatch")?
            .map_or(0, |init| lua_start_index(s_len, init))
            .min(s_len + 1);

        // An empty pattern matches at every position without examining a
        // byte, so its iterator keeps only the subject's length and runs no
        // matcher; each step pays the one `MatchStep` an empty match is.
        if pattern_len == 0 {
            state.set_top(0)?;
            state.push_gmatch(GmatchIter::Empty {
                pos: init,
                len: s_len,
            })?;
            return Ok(1);
        }

        // The iterator keeps the subject and pattern values. A string
        // argument is pushed as the value it already is (it is not
        // re-interned, which would hash every byte again); a number argument
        // is interned here, the one pattern function whose state keeps it
        // beyond the call. Both stay rooted on the stack until the iterator,
        // which roots them from then on, is published. The pattern is kept
        // as given: a leading `^` is literal because `push_gmatch` takes the
        // iterator's program from the cache under `AnchorMode::Literal`.
        state.set_top(2)?;
        state.push_string_arg(&s)?;
        state.push_string_arg(&pattern)?;
        let subject = state
            .string_ptr_at(3)?
            .expect("push_string_arg pushes a string");
        let pattern = state
            .string_ptr_at(4)?
            .expect("push_string_arg pushes a string");
        state.push_gmatch(GmatchIter::General {
            subject,
            pattern,
            pos: init,
            resumed: false,
        })?;
        Ok(1)
    }),
    // string.gsub(s, pattern, repl [, n])
    ("string.gsub", |state| {
        let s = string_or_number_arg(state, 1, "gsub")?;
        let pattern = string_or_number_arg(state, 2, "gsub")?;
        let pattern_len = string_arg_len(state, &pattern)?;
        let repl_type = state.typ(3);

        if !matches!(
            repl_type,
            LuaType::String | LuaType::Number | LuaType::Function | LuaType::Table
        ) {
            return Err(super::argument_error(
                state,
                3,
                "gsub",
                crate::error::ArgDetail::StringFunctionOrTableExpected,
            ));
        }
        // A negative count replaces nothing; one past `usize::MAX` behaves
        // exactly like `usize::MAX`.
        let max_replacements = opt_integer(state, 4, "gsub")?.map(saturating_cast::<usize, i64>);
        charge_call(state, Charge::StringGsub)?;
        if max_replacements == Some(0) {
            // The subject is the result: a string is returned as the value
            // it already is, a number's rendering interned.
            state.set_top(subject_floor(&s))?;
            state.push_string_arg(&s)?;
            state.push_number(0.0)?;
            return Ok(2);
        }

        // A string or number replacement never runs Lua, so its whole scan
        // runs in one borrow of the arguments (`gsub_with_string`), out of
        // line so none of it is in this frame while a callback path below
        // re-enters Lua.
        if matches!(repl_type, LuaType::String | LuaType::Number) {
            return gsub_with_string(state, &s, &pattern, max_replacements);
        }

        // Each callback path is its own out-of-line function so that only
        // the path in use is live on the native stack while a replacement
        // function runs (docs/limits.md, "Native stack").
        //
        // The empty pattern keeps its own path: the plain path would never
        // advance, and this one needs no matcher, examines no subject byte
        // and charges one `MatchStep` per empty match it replaces
        // (`charge_empty_match`), polling once per position.
        if pattern_len == 0 {
            crate::native_call!(
                "lib:string.gsub->gsub_empty_pattern",
                gsub_empty_pattern(state, &s, &repl_type, max_replacements)
            )
        } else if crate::patterns::is_plain(state.string_arg_bytes(&pattern)?) {
            crate::native_call!(
                "lib:string.gsub->gsub_plain_pattern",
                gsub_plain_pattern(state, &s, &pattern, &repl_type, max_replacements)
            )
        } else {
            crate::native_call!(
                "lib:string.gsub->gsub_lua_pattern",
                gsub_lua_pattern(state, &s, &pattern, &repl_type, max_replacements)
            )
        }
    }),
];

#[inline(never)]
fn gsub_empty_pattern(
    state: &mut State,
    s: &StringArg,
    repl_type: &LuaType,
    max_replacements: Option<usize>,
) -> Result<u8> {
    let s_len = string_arg_len(state, s)?;
    let mut result = state.take_result_buffer();
    result.reserve(s_len);
    let mut count = 0usize;
    let mut pieces = GsubPieces::default();
    // Whether the last subject byte appended extends a run already counted
    // as a piece (no replacement since).
    let mut run_open = false;
    for i in 0..=s_len {
        // A safepoint per position: no matcher runs here, and a long
        // template of empty captures applies once per subject byte.
        state.poll_interrupt()?;
        if max_replacements.is_none_or(|max| count < max) {
            // The poll above is this match step's: one per position.
            state.charge(Charge::MatchStep, 1)?;
            let captures = [LuaCapture::Bytes { start: i, end: i }];
            crate::native_call!(
                "gsub_empty_pattern->append_gsub_replacement",
                append_gsub_replacement(state, &mut result, repl_type, s, i..i, &captures)
            )?;
            charge_gsub_piece(state, &mut pieces)?;
            run_open = false;
            count += 1;
        }
        if i < s_len {
            append_subject_range(state, &mut result, s, i..i + 1)?;
            if !run_open {
                run_open = true;
                charge_gsub_piece(state, &mut pieces)?;
            }
        }
    }

    state.set_top(0)?;
    state.push_result_buffer(result)?;
    state.push_number(count as f64)?;
    Ok(2)
}

#[inline(never)]
fn gsub_plain_pattern(
    state: &mut State,
    s: &StringArg,
    pattern: &StringArg,
    repl_type: &LuaType,
    max_replacements: Option<usize>,
) -> Result<u8> {
    let s_len = string_arg_len(state, s)?;
    let pattern_len = string_arg_len(state, pattern)?;
    // Sized at the first match: a call with no match returns the subject.
    let mut result = state.take_result_buffer();
    let mut pos = 0usize;
    let mut count = 0usize;
    let mut pieces = GsubPieces::default();

    // safepoint: every iteration searches with `find_subslice`, which polls
    // once per candidate, and a match advances past a non-empty pattern.
    while pos < s_len {
        if max_replacements.is_some_and(|max| count >= max) {
            break;
        }

        let Some(match_start) = find_subslice(state, s, pos, pattern)? else {
            break;
        };

        let start = pos + match_start;
        let end = start + pattern_len;
        if count == 0 {
            result.reserve(s_len);
        }
        append_subject_range(state, &mut result, s, pos..start)?;
        if start > pos {
            charge_gsub_piece(state, &mut pieces)?;
        }

        let captures = [LuaCapture::Bytes { start, end }];
        crate::native_call!(
            "gsub_plain_pattern->append_gsub_replacement",
            append_gsub_replacement(state, &mut result, repl_type, s, start..end, &captures)
        )?;
        charge_gsub_piece(state, &mut pieces)?;

        pos = end;
        count += 1;
    }

    finish_gsub(state, s, result, pos, count)
}

/// Admit the join a `gsub` piece just built pays, if any (`GsubPieces`).
fn charge_gsub_piece(state: &mut State, pieces: &mut GsubPieces) -> Result<()> {
    if pieces.joined() {
        state.charge_units(Charge::Join, 1)?;
    }
    Ok(())
}

/// Push `gsub`'s two results: the output (`result` plus the subject from
/// `copied` on), and the replacement count. With no replacement the output
/// is the subject itself: a string subject is returned as the value it
/// already is, so the call copies, interns and collects nothing; a number
/// subject's rendering is interned as any pushed string is.
fn finish_gsub(
    state: &mut State,
    s: &StringArg,
    mut result: Vec<u8>,
    copied: usize,
    count: usize,
) -> Result<u8> {
    if count == 0 {
        state.set_top(subject_floor(s))?;
        state.push_string_arg(s)?;
        state.return_result_buffer(result);
    } else {
        let s_len = string_arg_len(state, s)?;
        append_subject_range(state, &mut result, s, copied..s_len)?;
        if copied < s_len {
            // The tail follows at least one replacement, so it pays its join.
            state.charge_units(Charge::Join, 1)?;
        }
        state.set_top(0)?;
        state.push_result_buffer(result)?;
    }
    state.push_number(count as f64)?;
    Ok(2)
}

#[inline(never)]
fn gsub_lua_pattern(
    state: &mut State,
    s: &StringArg,
    pattern: &StringArg,
    repl_type: &LuaType,
    max_replacements: Option<usize>,
) -> Result<u8> {
    // Only the program and the copied capture offsets stay in this frame
    // while a replacement runs Lua: each search's state, capture slots
    // included, lives and dies inside `search_captures`, so a recursion
    // through the replacement carries no matcher state per native level.
    let program = pattern_program(state, pattern)?;
    let s_len = string_arg_len(state, s)?;
    // Sized at the first match: a call with no match returns the subject.
    let mut result = state.take_result_buffer();
    let mut captures = Vec::new();
    // The subject before `copied` is in `result`; the bytes from `copied` to
    // the cursor are pending, appended at the next match or at the end.
    let mut copied = 0usize;
    let mut count = 0usize;
    let mut pieces = GsubPieces::default();
    // The scan's position between searches: the scanner itself lives only
    // inside each `search_captures`, which applies Lua 5.4's empty-match
    // rule and the anchoring (`Scanner::next`).
    let mut cursor = Cursor::at(0, None);

    // safepoint: every iteration runs the matcher, whose first step polls
    // (`MatchState::charge`).
    loop {
        if max_replacements.is_some_and(|max| count >= max) {
            break;
        }

        // A rejected empty match leaves its skipped byte pending behind
        // `copied`, but the size cap is checked as if it were appended, so
        // a refusal still comes before the next matcher run.
        let len = result.len();
        let found = state
            .with_string_arg(s, Charge::MatchStep, |subject, fuel, step, interrupt| {
                program.search_captures(
                    subject,
                    &mut cursor,
                    fuel,
                    step,
                    interrupt,
                    |pos| {
                        crate::limits::checked_string_growth(len, pos + 1 - copied)
                            .map(drop)
                            .map_err(GsubStop::from)
                    },
                    &mut captures,
                )
            })?
            .map_err(|stop| gsub_stop_error(state, stop))?;
        let Some(range) = found else {
            break;
        };
        if count == 0 {
            result.reserve(s_len);
        }
        append_subject_range(state, &mut result, s, copied..range.start)?;
        if range.start > copied {
            charge_gsub_piece(state, &mut pieces)?;
        }
        // The capture buffer is reused across matches and is the only copy
        // of the captures: the search wrote it and kept no slots of its own.
        // Both replacement arms take the same slice, and a function
        // replacement validates all its arguments before pushing the call
        // window.
        crate::native_call!(
            "gsub_lua_pattern->append_gsub_replacement",
            append_gsub_replacement(state, &mut result, repl_type, s, range.clone(), &captures)
        )?;
        charge_gsub_piece(state, &mut pieces)?;
        count += 1;
        copied = range.end;
    }

    finish_gsub(state, s, result, copied, count)
}

/// The compiled program for argument 2 of a `gsub` with a function or table
/// replacement, which holds only the program across its replacement calls.
///
/// A string pattern comes from the State's compiled-pattern cache; a number
/// coerced to `pattern` has no interned key and compiles fresh. Compilation
/// is free in the cost model either way, and a cached program raises its lazy
/// malformed-pattern errors at exactly the points a fresh one would.
///
/// Caching the rendered number was weighed and refused: interning it for a
/// key hashes and allocates a heap string per call, no cheaper than
/// compiling a pattern of a few bytes, and a side cache keyed by the rendered
/// bytes would be a second cache for a rare case no workload shows.
/// `gmatch` is not affected: it interns its arguments (they outlive the
/// call), so its iterator takes a cached program.
fn pattern_program(state: &mut State, pattern: &StringArg) -> Result<SharedPattern> {
    match pattern {
        StringArg::Slot(idx) => state.cached_pattern_program(*idx),
        StringArg::Rendered(text) => {
            Ok(SharedPattern::compile(text.as_bytes(), AnchorMode::Honour))
        }
    }
}

/// One search of `subject` from `init` with the program of `pattern` lent
/// from the same sources as `pattern_program` (`State::with_lent_pattern`):
/// the accepted match, copied out of the scan so its captures outlive the
/// borrow.
fn search_once(
    state: &mut State,
    pattern: &StringArg,
    subject: &StringArg,
    init: usize,
) -> Result<std::result::Result<Option<Matched>, MatchError>> {
    state.with_lent_pattern(
        pattern,
        [subject],
        Charge::MatchStep,
        |[subject], program, fuel, step, interrupt| {
            let mut scanner = Scanner::new(
                subject,
                program,
                Cursor::at(init, None),
                fuel,
                step,
                interrupt,
            );
            Ok(scanner
                .next(|_| Ok::<(), MatchError>(()))?
                .map(|_| scanner.matched()))
        },
    )
}

pub(crate) fn open_string(state: &mut State) -> Result<()> {
    // Create the string table
    state.new_table_with_capacity(STRING_LIBRARY_CAPACITY)?;

    super::install_library_functions(state, super::STRING_SEGMENT)?;

    // Strings index through a shared metatable whose `__index` is this table,
    // captured here: rebinding or hiding the global `string` later does not
    // change what `s:upper()` resolves to, as in reference Lua.
    state.install_string_metatable()?;

    // Set the string table as a global
    state.pop_to_global("string")
}

/// The step of every `string.gmatch` iterator (`GmatchIter`): the call of an
/// iterator enters it with the iterator itself in slot 1 and the call's own
/// arguments, which it ignores, above. Anything else in slot 1 (a host
/// calling the step's registered id directly) is refused before the stack
/// changes.
///
/// The record is trusted: only `string.gmatch` creates one, and snapshot load
/// checks a saved one against the bounds `GmatchIter` documents. A step
/// stages every result first and commits the advanced record last, so a
/// refused push or an interrupted or refused match leaves the iterator where
/// it was and a later call retries the same match. A refusal after the step
/// returns is not the step's: a host call with a fixed result count that
/// fails the stack cap while padding the results (`finish_call`) leaves the
/// committed advance, as `State::call` documents for every callee's writes,
/// so a retry sees the next match.
pub(super) fn gmatch_step(state: &mut State) -> Result<u8> {
    let Some((iterator, record)) = state.gmatch_at(1) else {
        return Err(state.library_error(LibraryError::NotAGmatchIterator));
    };
    let (subject, pattern, pos, resumed) = match record {
        GmatchIter::Empty { pos, len } => {
            if pos > len {
                // Exhausted: no results, as reference `gmatch_aux` returns.
                state.set_top(0)?;
                return Ok(0);
            }
            // The ignored call arguments go first, so they cannot crowd the
            // result off the stack.
            // The empty match's step, admitted before anything changes, so
            // a refused or interrupted step leaves the cursor in place.
            charge_empty_match(state)?;
            state.set_top(1)?;
            state.push_bytes(b"")?;
            state.set_gmatch(iterator, GmatchIter::Empty { pos: pos + 1, len });
            return Ok(1);
        }
        GmatchIter::General {
            subject,
            pattern,
            pos,
            resumed,
        } => (subject, pattern, pos, resumed),
    };
    if pos > state.string_ptr_len(subject) {
        // Exhausted: no results, as reference `gmatch_aux` returns.
        state.set_top(0)?;
        return Ok(0);
    }
    // End of the previous accepted match, for Lua 5.4's empty-match rule:
    // every accepted match leaves the iterator at its end, and a fresh one
    // has none.
    let lastmatch = resumed.then_some(pos);
    // The subject goes into slot 2 for the search and the capture pushes,
    // which read it from the stack. The iterator holds its compiled program,
    // so nothing reads the pattern in slot 3; it is pushed anyway so the
    // step's stack footprint, and with it where a call at the stack cap is
    // refused, stays as it was when the matcher looked the program up there.
    state.set_top(1)?;
    state.push_string_ptr(subject)?;
    state.push_string_ptr(pattern)?;

    // Lua 5.4 semantics: an empty match ending where the previous accepted
    // match ended is rejected and the scan resumes one byte later, so
    // `gmatch("abc", "%a*")` yields only "abc", not 5.2's "abc" then ""
    // (`Scanner::next`). The scanner's advanced cursor is not kept: the
    // record is committed below, after every result is staged.
    let matched =
        state.with_gmatch_program(iterator, 2, |subject, program, fuel, step, interrupt| {
            let mut scanner = Scanner::new(
                subject,
                program,
                Cursor::at(pos, lastmatch),
                fuel,
                step,
                interrupt,
            );
            Ok::<_, MatchError>(
                scanner
                    .next(|_| Ok::<(), MatchError>(()))?
                    .map(|_| scanner.matched()),
            )
        })?;
    let matched = matched.map_err(|err| match_error(state, StringPatternFunction::Gmatch, err))?;
    if let Some(matcher) = matched {
        // Captures are read off the copied match: the returned ones are
        // 1.. when the pattern has captures, else the whole match.
        let range = matcher.range();
        let n = matcher.num_matches();
        let returned = if n > 1 { 1..n } else { 0..1 };
        check_captures_finished(
            state,
            returned.clone().map(|i| matcher.capture(i)),
            StringPatternFunction::Gmatch,
        )?;
        let num_returns =
            crate::error::results_count(returned.len()).map_err(|kind| state.error(kind))?;
        // bounded: one step per capture, at most LUA_MAXCAPTURES.
        for i in returned {
            push_gmatch_capture(state, matcher.capture(i))?;
        }

        // Every result is staged: the commit cannot fail, and the callback
        // ABI keeps only the top `num_returns` values.
        state.set_gmatch(
            iterator,
            GmatchIter::General {
                subject,
                pattern,
                pos: range.end,
                resumed: true,
            },
        );
        Ok(num_returns)
    } else {
        // No match left: the completed miss leaves the iterator exhausted,
        // so a later call takes the exhausted exit above instead of
        // rescanning the suffix and recharging its steps (reference
        // `gmatch_aux` rescans). Only a search that ran to its end gets
        // here; an interrupt, a budget refusal or a malformed-pattern error
        // returned above, leaving the cursor where it was.
        state.set_top(0)?;
        let len = state.string_ptr_len(subject);
        state.set_gmatch(
            iterator,
            GmatchIter::General {
                subject,
                pattern,
                pos: len + 1,
                resumed: false,
            },
        );
        Ok(0)
    }
}

fn push_gmatch_capture(state: &mut State, capture: LuaCapture) -> Result<()> {
    match capture {
        LuaCapture::Bytes { start, end } => state.push_bytes_from_stack_range(2, start..end),
        LuaCapture::Position(offset) => state.push_number((offset + 1) as f64),
        LuaCapture::Unfinished => Err(unfinished_capture_error(
            state,
            StringPatternFunction::Gmatch,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One application of `repl` against fixed captures at `budget`: the
    /// output, the balance after it and how it stopped. `warm` applies it
    /// once first on an unmetered balance, so the measured application runs
    /// the compiled plan; otherwise it interprets.
    fn template_record(repl: &[u8], budget: Option<i64>, warm: bool) -> String {
        let subject = b"key=value";
        let captures = [
            LuaCapture::Bytes { start: 0, end: 9 },
            LuaCapture::Bytes { start: 0, end: 3 },
            LuaCapture::Position(4),
            LuaCapture::Bytes { start: 4, end: 9 },
        ];
        let weights = GsubWeights {
            step: 1,
            join: 2,
            render: 3,
        };
        let mut template = Template::new(repl, captures.len());
        if warm {
            let mut out = Vec::new();
            let mut fuel = Fuel::count_only();
            if template
                .apply(&mut out, subject, |i| captures[i], &mut fuel, weights, true)
                .is_err()
            {
                return "unapplied".to_owned();
            }
        }
        let mut out = b"<".to_vec();
        let mut fuel = budget.map_or_else(Fuel::count_only, Fuel::finite);
        let stop =
            match template.apply(&mut out, subject, |i| captures[i], &mut fuel, weights, true) {
                Ok(()) => "ok".to_owned(),
                Err(GsubStop::Match(error)) => format!("{error:?}"),
                Err(GsubStop::InvalidCapture(index)) => format!("capture {index}"),
                Err(GsubStop::InvalidEscape) => "escape".to_owned(),
                Err(GsubStop::Unfinished) => "unfinished".to_owned(),
                Err(GsubStop::Error(error)) => format!("{:?}", error.kind()),
            };
        format!("{} {} {stop}", String::from_utf8_lossy(&out), fuel.used())
    }

    /// A compiled replacement plan writes, charges and stops at every
    /// budget exactly as reading the replacement's bytes does.
    #[test]
    fn template_plan_matches_interpretation_at_every_budget() {
        let templates: [&[u8]; 9] = [
            b"%2:%1",
            b"<%0>",
            b"%%a%%%%b%3c",
            b"",
            b"plain",
            b"%2%2%2",
            b"%1-%2-%3-%%",
            b"x%3%%",
            b"%%",
        ];
        for repl in templates {
            let cold = template_record(repl, None, false);
            assert_eq!(template_record(repl, None, true), cold, "{repl:?}");
            let total: i64 = cold
                .rsplit(' ')
                .nth(1)
                .map(|used| used.parse::<i64>().expect("the record carries the balance"))
                .expect("the record carries the balance");
            for budget in 0..=total {
                assert_eq!(
                    template_record(repl, Some(budget), true),
                    template_record(repl, Some(budget), false),
                    "{repl:?} at budget {budget}"
                );
            }
        }
    }

    /// The byte-at-a-time nested scan `find_subslice` replaced. The skip-scan
    /// claims charge-for-charge equivalence with this loop, budget-exhaustion
    /// boundary included; this twin keeps that claim checked.
    fn naive_find(state: &mut State, haystack: &[u8], needle: &[u8]) -> Result<Option<usize>> {
        if needle.is_empty() {
            return Ok(Some(0));
        }
        if needle.len() > haystack.len() {
            return Ok(None);
        }
        for start in 0..=haystack.len() - needle.len() {
            for (offset, needle_byte) in needle.iter().enumerate() {
                state.charge(Charge::ScanCompare, 1)?;
                if haystack[start + offset] != *needle_byte {
                    break;
                }
                if offset + 1 == needle.len() {
                    return Ok(Some(start));
                }
            }
        }
        Ok(None)
    }

    /// `find_subslice` over arguments pushed as strings, read in their slots.
    fn fast_find(state: &mut State, haystack: &[u8], needle: &[u8]) -> Result<Option<usize>> {
        state.set_top(0)?;
        state.push_bytes(haystack)?;
        state.push_bytes(needle)?;
        find_subslice(state, &StringArg::Slot(1), 0, &StringArg::Slot(2))
    }

    #[test]
    fn find_subslice_matches_the_naive_scan_at_every_budget() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"xxxxab", b"ab"),
            (b"aaaaaa", b"aab"),
            (b"abababab", b"abb"),
            (b"hello world", b"world"),
            (b"hello world", b"worlds"),
            (b"aaa", b"aaaa"),
            (b"", b""),
            (b"abc", b""),
            (b"mississippi", b"issip"),
            (b"aaaaab", b"aaab"),
            (b"ab", b"ab"),
            (b"ba", b"ab"),
            // Long shared prefixes: late mismatches, a late match, and a
            // long first-byte skip, so clipped windows land mid-prefix.
            (
                b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                b"aaaaaaaaaaaab",
            ),
            (b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab", b"aaaaaaaaaaab"),
            (b"abcabcabcabcabcabcabcabcabcabd", b"abcabcabd"),
            (b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxab", b"ab"),
            (b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx", b"ab"),
        ];
        // A weight past 1 puts the balance between whole comparisons, where
        // `admissible` rounds up.
        let models = [
            crate::cost_model::CostModel::default(),
            crate::cost_model::CostModel::default().with(Charge::ScanCompare, 3),
        ];
        for model in &models {
            sweep_find_cases(model, cases);
        }
    }

    fn sweep_find_cases(model: &crate::cost_model::CostModel, cases: &[(&[u8], &[u8])]) {
        let new_state = || {
            State::builder()
                .costing(crate::cost_model::Costing::Metered(model.clone()))
                .build()
        };
        for (haystack, needle) in cases {
            // Unbudgeted runs must agree on result and total charge.
            let mut fast_state = new_state();
            let mut slow_state = new_state();
            let fast = fast_find(&mut fast_state, haystack, needle).unwrap();
            let slow = naive_find(&mut slow_state, haystack, needle).unwrap();
            assert_eq!(fast, slow, "result for {haystack:?}/{needle:?}");
            assert_eq!(
                fast_state.cost_used(),
                slow_state.cost_used(),
                "cost for {haystack:?}/{needle:?}"
            );
            let total = fast_state.cost_used();

            // Every budget up to just past the total must succeed or fail at
            // the same point with identical counters.
            for budget in 0..=total + 1 {
                let mut fast_state = new_state();
                fast_state
                    .set_cost_budget(i64::try_from(budget).expect("test scan budgets fit in i64"))
                    .expect("the State is metered");
                let mut slow_state = new_state();
                slow_state
                    .set_cost_budget(i64::try_from(budget).expect("test scan budgets fit in i64"))
                    .expect("the State is metered");
                let fast = fast_find(&mut fast_state, haystack, needle);
                let slow = naive_find(&mut slow_state, haystack, needle);
                match (&fast, &slow) {
                    (Ok(a), Ok(b)) => assert_eq!(a, b, "{haystack:?}/{needle:?} @{budget}"),
                    (Err(fast_error), Err(slow_error)) => {
                        assert!(
                            matches!(fast_error.kind(), ErrorKind::BudgetExceeded { .. }),
                            "fast scan returned a non-budget error: {fast_error}"
                        );
                        assert!(
                            matches!(slow_error.kind(), ErrorKind::BudgetExceeded { .. }),
                            "naive scan returned a non-budget error: {slow_error}"
                        );
                    }
                    _ => panic!(
                        "budget outcome diverged for {haystack:?}/{needle:?} @{budget}: \
                         fast={fast:?} slow={slow:?}"
                    ),
                }
                assert_eq!(
                    fast_state.cost_used(),
                    slow_state.cost_used(),
                    "cost_used for {haystack:?}/{needle:?} @{budget}"
                );
                assert_eq!(
                    fast_state.cost_remaining(),
                    slow_state.cost_remaining(),
                    "cost_remaining for {haystack:?}/{needle:?} @{budget}"
                );
            }
        }
    }

    #[test]
    fn plain_gsub_string_replacement_matches_each_budget_event() {
        use Charge::{Join, ScanCompare, StringGsub};

        // xabzabtt: each match takes one miss and two hit comparisons.
        // Each <ab adds a template join and an outer join. The gap z adds
        // one join before the second replacement. The last miss is at tt,
        // which finish_gsub then joins onto the result.
        let valid = [
            StringGsub,
            ScanCompare,
            ScanCompare,
            ScanCompare,
            Join,
            Join,
            ScanCompare,
            ScanCompare,
            ScanCompare,
            Join,
            Join,
            Join,
            ScanCompare,
            Join,
        ];
        // The invalid escape is read at the first match, before any
        // replacement joins or comparisons for the second match.
        let invalid = [StringGsub, ScanCompare, ScanCompare, ScanCompare];
        let model = crate::cost_model::CostModel::default()
            .with(StringGsub, 2)
            .with(ScanCompare, 3)
            .with(Join, 5);
        let new_state = || {
            State::builder()
                .costing(crate::cost_model::Costing::Metered(model.clone()))
                .build()
        };
        let cases: &[(&[u8], &[Charge])] = &[(b"<%0", &valid), (b"<%?", &invalid)];
        for &(replacement, events) in cases {
            let total: i64 = events
                .iter()
                .map(|&event| i64::from(model.weight(event)))
                .sum();
            for budget in 0..=total + 1 {
                let mut actual = new_state();
                actual.get_global("string").unwrap();
                actual.push_bytes(b"gsub").unwrap();
                actual.get_table_raw(-2).unwrap();
                actual.remove(-2).unwrap();
                actual.push_bytes(b"xabzabtt").unwrap();
                actual.push_bytes(b"ab").unwrap();
                actual.push_bytes(replacement).unwrap();
                actual.set_cost_budget(budget).unwrap();
                let outcome = actual.call(ArgCount::Fixed(3), RetCount::Fixed(2));

                let mut twin = new_state();
                twin.set_cost_budget(budget).unwrap();
                let expected = events.iter().try_for_each(|&event| twin.charge(event, 1));
                let context = format!("{replacement:?} at budget {budget}");
                match (outcome, expected) {
                    (Err(actual), Err(expected)) => {
                        assert!(
                            matches!(
                                (actual.kind(), expected.kind()),
                                (
                                    ErrorKind::BudgetExceeded { used: a, budget: b },
                                    ErrorKind::BudgetExceeded { used: c, budget: d },
                                ) if a == c && b == d
                            ),
                            "{context}: actual={actual:?}, expected={expected:?}"
                        );
                    }
                    (Err(error), Ok(())) if replacement == b"<%?" => {
                        assert!(
                            matches!(
                                error.kind(),
                                ErrorKind::LibraryError(LibraryError::InvalidGsubEscape)
                            ),
                            "{context}: {error:?}"
                        );
                    }
                    (Ok(()), Ok(())) if replacement == b"<%0" => {
                        assert_eq!(actual.to_bytes(1).unwrap(), b"x<abz<abtt", "{context}");
                        assert_eq!(
                            actual.to_number(2).unwrap().to_bits(),
                            2.0_f64.to_bits(),
                            "{context}"
                        );
                    }
                    (actual, expected) => {
                        panic!("{context}: actual={actual:?}, expected={expected:?}");
                    }
                }
                assert_eq!(actual.cost_used(), twin.cost_used(), "{context}");
                assert_eq!(actual.cost_remaining(), twin.cost_remaining(), "{context}");
            }
        }
    }

    /// The clipped skip window reaches one start past the misses the budget
    /// bills: a first-byte hit there is a candidate whose interrupt poll
    /// precedes its refused charge, while a hit one start later is refused
    /// inside the skip, before any poll. Both leave the same balance.
    #[test]
    fn clipped_skip_window_keeps_the_poll_before_the_refusal() {
        let interrupt = AtomicBool::new(true);
        let cases: [(&[u8], bool); 2] = [(b"xxxabxxxxxxx", true), (b"xxxxabxxxxxx", false)];
        for (haystack, interrupted) in cases {
            let mut fuel = Fuel::finite(3);
            let outcome = scan_subslice(&mut fuel, 1, &interrupt, haystack, b"ab");
            let expected = if interrupted {
                MatchError::Interrupted
            } else {
                MatchError::BudgetExceeded
            };
            assert!(
                matches!(
                    (&outcome, &expected),
                    (Err(MatchError::Interrupted), MatchError::Interrupted)
                        | (Err(MatchError::BudgetExceeded), MatchError::BudgetExceeded)
                ),
                "{haystack:?}: {outcome:?}"
            );
            assert_eq!(fuel.used(), 3, "{haystack:?}");
        }
    }
}
