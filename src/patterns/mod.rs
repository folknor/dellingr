//! Internal implementation of Lua pattern matching on bytes.
//!
//! Lua patterns operate on bytes. Dellingr only needs the byte matching core.

use core::ops;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::cost_meter::Fuel;

pub(crate) mod errors;
#[cfg(test)]
use self::errors::MalformedPattern;

mod luapat;
#[cfg(test)]
use self::luapat::LUA_MAXMATCHES;
use self::luapat::compile;

pub(crate) use self::errors::{MatchError, PatternError};
pub(crate) use self::luapat::{AnchorMode, CompiledPattern, Cursor, LuaCapture, Matched, Scanner};

/// Whether every byte in `pattern` is literal to the Lua pattern compiler.
///
/// Deliberately context-free: a pattern-leading `-` not followed by a
/// quantifier is literal (`"-foo"`), but recognising that needs a positional
/// rule and a context-aware test for needles that are rare in scripts, and
/// the matcher already returns the same result for them. Reference
/// `string.find` classifies `-` as special everywhere too.
pub(crate) fn is_plain(pattern: &[u8]) -> bool {
    !pattern.iter().any(|byte| luapat::is_pattern_magic(*byte))
}

/// Whether `string.find` can use a plain search without changing Lua 5.4 behavior.
///
/// Lua's `string.find` fast path treats `)` as literal, although the pattern
/// matcher uses it to close captures. `string.gsub` does not have this quirk.
pub(crate) fn is_plain_for_find(pattern: &[u8]) -> bool {
    !pattern
        .iter()
        .any(|byte| luapat::is_pattern_magic(*byte) && *byte != b')')
}

/// An immutable compiled pattern program, shareable between matchers.
///
/// Matching never mutates the program: every scan builds its own scratch
/// state (`Scanner`), so a cached program behaves exactly like a freshly
/// compiled one, including where lazily encoded malformed points raise. The
/// state is fresh per scan, not per search or start position: they share
/// it, which is sound because a path reads only capture slots it wrote
/// itself (`luapat::MatchState::captures` states the rule).
///
/// An `Arc`, not an `Rc`, although the clones are then atomic: the State
/// that holds these is `Send` (`src/lib.rs` asserts it). Scans borrow cache
/// entries by index. Dynamic `gsub` clones a cached handle across replacement
/// calls. A general `gmatch` iterator also takes its own handle at creation
/// or snapshot load, then borrows that program on each step.
#[derive(Clone)]
pub(crate) struct SharedPattern(Arc<CompiledPattern>);

impl SharedPattern {
    /// Compile `bytes` into a shareable program. Compilation cannot fail.
    pub(crate) fn compile(bytes: &[u8], mode: AnchorMode) -> SharedPattern {
        SharedPattern(Arc::new(compile(bytes, mode)))
    }

    /// The program itself, for a scan that borrows it.
    pub(crate) fn program(&self) -> &CompiledPattern {
        &self.0
    }

    /// Whether anything besides this handle owns the program (an iterator, a
    /// `gsub` holding the program across its replacement calls).
    pub(crate) fn has_other_owner(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }

    /// Run the scan at `cursor` to its next accepted match (`Scanner::next`,
    /// `on_reject` included) and, on one, replace `out` with captures 0 (the
    /// whole match) through the program's capture count, returning the
    /// whole match's range and advancing `cursor`. A scan that ends or fails
    /// leaves `out` as it was.
    ///
    /// The scanner, capture slots included, lives in this call's own frame
    /// and is gone when it returns. That is the point: `gsub` holds only the
    /// program, the cursor and the copied offsets while its replacement runs
    /// Lua, so no matcher state recurs on the native stack per level
    /// (`reference/native-calls.md`, "Current native bytes per level"). Out
    /// of line so the caller's frame cannot absorb the search's.
    #[inline(never)]
    #[expect(
        clippy::too_many_arguments,
        reason = "the out-of-line search takes the scan's borrows as separate arguments so none outlives it"
    )]
    pub(crate) fn search_captures<E: From<MatchError>>(
        &self,
        s: &[u8],
        cursor: &mut Cursor,
        fuel: &mut Fuel,
        step: u64,
        interrupt: &AtomicBool,
        on_reject: impl FnMut(usize) -> Result<(), E>,
        out: &mut Vec<LuaCapture>,
    ) -> Result<Option<ops::Range<usize>>, E> {
        let mut scanner = Scanner::new(s, &self.0, *cursor, fuel, step, interrupt);
        let found = scanner.next(on_reject);
        *cursor = scanner.cursor();
        let Some(whole) = found? else {
            return Ok(None);
        };
        out.clear();
        out.extend((0..scanner.num_matches()).map(|i| scanner.capture(i)));
        Ok(Some(whole))
    }

    /// A handle that finds this program while some other owner keeps it.
    pub(crate) fn downgrade(&self) -> HeldPattern {
        HeldPattern(Arc::downgrade(&self.0))
    }
}

/// A non-owning handle on a compiled program (`SharedPattern::downgrade`).
pub(crate) struct HeldPattern(std::sync::Weak<CompiledPattern>);

impl HeldPattern {
    /// The program, if an owner still keeps it.
    pub(crate) fn upgrade(&self) -> Option<SharedPattern> {
        self.0.upgrade().map(SharedPattern)
    }

    /// Whether every owner has dropped the program.
    pub(crate) fn is_dead(&self) -> bool {
        self.0.strong_count() == 0
    }
}

/// A compiled pattern and the latest search's match, for the matcher's own
/// tests: one search per call, as the library's single-search callers
/// (`find`, `match`) run it.
#[cfg(test)]
pub(crate) struct LuaPattern {
    compiled: Arc<CompiledPattern>,
    matched: Option<Matched>,
}

#[cfg(test)]
impl LuaPattern {
    /// Compile with a leading `^` anchoring (`AnchorMode::Honour`).
    pub(crate) fn new(bytes: &[u8]) -> LuaPattern {
        LuaPattern {
            compiled: Arc::new(compile(bytes, AnchorMode::Honour)),
            matched: None,
        }
    }

    pub(crate) fn matches_bytes(&mut self, s: &[u8], fuel: &mut Fuel) -> Result<bool, MatchError> {
        static NEVER: AtomicBool = AtomicBool::new(false);
        self.matches_bytes_from(s, 0, fuel, 1, &NEVER)
    }

    pub(crate) fn matches_bytes_from(
        &mut self,
        s: &[u8],
        init: usize,
        fuel: &mut Fuel,
        step: u64,
        interrupt: &AtomicBool,
    ) -> Result<bool, MatchError> {
        self.matched = None;
        let mut scanner = Scanner::new(
            s,
            &self.compiled,
            Cursor::at(init, None),
            fuel,
            step,
            interrupt,
        );
        let found = scanner.next(|_| Ok::<(), MatchError>(()))?;
        if found.is_some() {
            self.matched = Some(scanner.matched());
        }
        Ok(found.is_some())
    }

    fn published(&self) -> &Matched {
        self.matched
            .as_ref()
            .expect("the latest successful search published captures 0..n_match")
    }

    pub(crate) fn range(&self) -> ops::Range<usize> {
        self.published().range()
    }

    pub(crate) fn capture(&self, i: usize) -> LuaCapture {
        assert!(
            i < self.published().num_matches(),
            "the latest successful search published captures 0..n_match"
        );
        self.published().capture(i)
    }

    pub(crate) fn num_matches(&self) -> usize {
        self.matched.as_ref().map_or(0, Matched::num_matches)
    }

    pub(crate) fn is_anchored(&self) -> bool {
        self.compiled.is_anchored()
    }
}

#[cfg(test)]
impl SharedPattern {
    /// A test matcher over this program.
    pub(crate) fn matcher(&self) -> LuaPattern {
        LuaPattern {
            compiled: Arc::clone(&self.0),
            matched: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_only(fuel: &mut Fuel) -> &mut Fuel {
        fuel
    }

    static NO_INTERRUPT: AtomicBool = AtomicBool::new(false);

    /// A set interrupt stops the matcher at its first step, before charging
    /// it, and is reported apart from budget exhaustion.
    #[test]
    fn a_set_interrupt_stops_the_first_step_uncharged() {
        let set = AtomicBool::new(true);
        let mut used = Fuel::count_only();
        let mut matcher = LuaPattern::new(b"a+b");
        assert_eq!(
            matcher.matches_bytes_from(b"aaab", 0, count_only(&mut used), 1, &set),
            Err(MatchError::Interrupted)
        );
        assert_eq!(used.used(), 0);
    }

    #[test]
    fn plain_classifier_tracks_pattern_grammar_magic_bytes() {
        for byte in u8::MIN..=u8::MAX {
            // Repeat markers are literal alone but active after an atom.
            // Probe both contexts instead of duplicating the magic-byte list.
            let mut literal = true;
            for bytes in [vec![byte], vec![b'a', byte]] {
                let mut matcher = LuaPattern::new(&bytes);
                for subject in [
                    vec![],
                    vec![byte],
                    vec![b'x'],
                    vec![b'a'],
                    vec![b'a', b'a'],
                    vec![b'a', byte],
                    vec![b'a', b'x'],
                ] {
                    let mut used = Fuel::count_only();
                    let result = matcher.matches_bytes(&subject, count_only(&mut used));
                    let exact = matches!(result, Ok(true)) && matcher.range() == (0..bytes.len());
                    if result.is_err() || exact != subject.starts_with(&bytes) {
                        literal = false;
                    }
                }
            }
            assert_eq!(is_plain(&[byte]), literal, "byte {byte:#04x}");
            // Find deliberately treats a closing capture as a literal.
            assert_eq!(is_plain_for_find(&[byte]), literal || byte == b')');
        }
        assert!(!is_plain_for_find(b")*"));
    }

    /// Compile `pattern` (which never fails) and return the error matching it
    /// against `subject` raises.
    fn match_err(pattern: &[u8], subject: &[u8]) -> PatternError {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut matcher = LuaPattern::new(pattern);
        match matcher.matches_bytes(subject, meter) {
            Err(MatchError::Pattern(error)) => error,
            other => panic!("{pattern:?} on {subject:?}: expected a pattern error, got {other:?}"),
        }
    }

    /// Whether `pattern` compiles and finds no match in `subject` without error.
    fn no_match_no_error(pattern: &[u8], subject: &[u8]) -> bool {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut matcher = LuaPattern::new(pattern);
        matches!(matcher.matches_bytes(subject, meter), Ok(false))
    }

    /// The matcher's batched kernels (greedy runs, literal runs, the start
    /// skip, balance and backreference scans) against the step-per-byte
    /// matcher they replaced. The fingerprint folds every case's outcome,
    /// captures and step count; it was taken from the scalar matcher, so a
    /// change to it is a change to matching or to the replay-visible cost.
    /// Every finite budget below a case's cost must stop it with exactly that
    /// budget used, and its exact cost must reproduce the unbudgeted outcome.
    #[test]
    fn kernels_keep_the_scalar_steps_at_every_budget() {
        let mut deep = b"^".to_vec();
        deep.extend(b"a?".repeat(199));
        deep.extend(b"a+");
        let patterns: Vec<Vec<u8>> = [
            &b"%d"[..],
            b"%d+",
            b"(%u%l+)",
            b"%a+",
            b"()a",
            b"(()b)c",
            b"abc",
            b"abd",
            b"ab%",
            b"^abc",
            b"a*b",
            b"a+b",
            b"a-b",
            b"a?b",
            b"^a*a*a*b",
            b"%b()",
            b"x%b()y",
            b"%f[%w]%w+",
            b"(a+)%1",
            b"(ab)c%1$",
            b"[^,]+",
            b"%s*(%S+)$",
            b"(%w+)=(%w+)",
            b".-x",
            b"a.c",
            b"(a",
            b"a[",
            b"%bxx",
            b"((a)(b))%2%3",
            b"^(a*)%1$",
            b"(a*)x%1",
        ]
        .iter()
        .map(|pattern| pattern.to_vec())
        .collect();
        let subjects: Vec<Vec<u8>> = [
            &b""[..],
            b"a",
            b"abc",
            b"aaab",
            b"lorem ipsum 42",
            b"((a)(b)) x(()))y",
            b"key=value other=thing",
            b"abcabcabd",
            b"aaaa",
            b"  trailing  ",
            b"xxax",
            b"ab",
            b"abab",
            b"one,two,,three",
            b"Hello World",
            b"xx",
        ]
        .iter()
        .map(|subject| subject.to_vec())
        .chain([b"a".repeat(40)])
        .collect();
        // The depth limit reached through a greedy kernel's suffix. Only on
        // its own subject: on a shorter one it backtracks exponentially.
        let deep_subject = b"a".repeat(200);
        let cases = patterns
            .iter()
            .flat_map(|pattern| subjects.iter().map(move |subject| (pattern, subject)))
            .chain(std::iter::once((&deep, &deep_subject)));
        let mut fingerprint: u64 = 0xcbf2_9ce4_8422_2325;
        for (pattern, subject) in cases {
            for init in [0, 2] {
                if init > subject.len() {
                    continue;
                }
                let mut used = Fuel::count_only();
                let mut matcher = LuaPattern::new(pattern);
                let outcome = matcher.matches_bytes_from(
                    subject,
                    init,
                    count_only(&mut used),
                    1,
                    &NO_INTERRUPT,
                );
                let used = used.used();
                let mut record = format!("{outcome:?} {used}");
                if outcome == Ok(true) {
                    for i in 0..matcher.num_matches() {
                        record.push_str(&format!(" {:?}", matcher.capture(i)));
                    }
                }
                for byte in record.bytes() {
                    fingerprint = (fingerprint ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                }
                let at = format!("{pattern:?} on {subject:?} from {init}");
                // Every budget for a short case; for a long one the
                // start, the end and a stride across the middle.
                let budgets: Vec<u64> = if used <= 600 {
                    (0..=used).collect()
                } else {
                    (0..=used)
                        .filter(|&b| b < 64 || used - b < 64 || b % 97 == 0)
                        .collect()
                };
                for budget in budgets {
                    let limit = i64::try_from(budget).expect("test budgets are small");
                    let mut spent = Fuel::finite(limit);
                    let meter = &mut spent;
                    let mut matcher = LuaPattern::new(pattern);
                    let result = matcher.matches_bytes_from(subject, init, meter, 1, &NO_INTERRUPT);
                    assert_eq!(spent.used(), budget, "{at} at budget {budget}");
                    if budget < used {
                        assert_eq!(
                            result,
                            Err(MatchError::BudgetExceeded),
                            "{at} at budget {budget}"
                        );
                    } else {
                        assert_eq!(result, outcome, "{at} at its exact cost");
                        if result == Ok(true) {
                            let mut again = String::new();
                            for i in 0..matcher.num_matches() {
                                again.push_str(&format!(" {:?}", matcher.capture(i)));
                            }
                            assert!(record.ends_with(&again), "{at} captures at its exact cost");
                        }
                    }
                }
            }
        }
        assert_eq!(fingerprint, 15_874_795_369_313_267_844, "fingerprint");
    }

    fn assert_exact_finite_cost(pattern: &[u8], subject: &[u8], cost: u64) {
        let mut matcher = LuaPattern::new(pattern);
        let cost_i64 = i64::try_from(cost).expect("test cost must fit in i64");
        let mut used = Fuel::finite(cost_i64);
        let meter = &mut used;
        assert!(matcher.matches_bytes(subject, meter).unwrap());
        assert_eq!(used.used(), cost);

        let mut matcher = LuaPattern::new(pattern);
        let mut used = Fuel::finite(cost_i64 - 1);
        let meter = &mut used;
        assert!(matches!(
            matcher.matches_bytes(subject, meter),
            Err(MatchError::BudgetExceeded)
        ));
        assert_eq!(used.used(), cost - 1);
    }

    #[test]
    fn byte_captures_and_matching() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut pattern = LuaPattern::new(b"^(%a+)");
        assert!(pattern.matches_bytes(b"one dog", meter).unwrap());
        assert_eq!(pattern.capture(0), LuaCapture::Bytes { start: 0, end: 3 });
        assert_eq!(pattern.capture(1), LuaCapture::Bytes { start: 0, end: 3 });
        assert_eq!(pattern.num_matches(), 2);
        assert!(!pattern.matches_bytes(b" one dog", meter).unwrap());
    }

    #[test]
    fn multiple_byte_captures() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut pattern = LuaPattern::new(b"%s*(%d+)%s+(%S+)");
        assert!(pattern.matches_bytes(b" 233   hello dolly", meter).unwrap());
        assert_eq!(pattern.capture(1), LuaCapture::Bytes { start: 1, end: 4 });
        assert_eq!(pattern.capture(2), LuaCapture::Bytes { start: 7, end: 12 });
    }

    /// A search's start positions share capture slots that are never
    /// cleared, so this pins that nothing an abandoned branch or an earlier
    /// start position wrote is read: the first start position closes both
    /// captures before `z` fails. The later searches run on the same matcher.
    #[test]
    fn captures_carry_nothing_across_start_positions_or_searches() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut pattern = LuaPattern::new(b"(x)(y?)()z");
        assert!(pattern.matches_bytes(b"xyq xz", meter).unwrap());
        assert_eq!(pattern.range(), 4..6);
        assert_eq!(pattern.capture(1), LuaCapture::Bytes { start: 4, end: 5 });
        assert_eq!(pattern.capture(2), LuaCapture::Bytes { start: 5, end: 5 });
        assert_eq!(pattern.capture(3), LuaCapture::Position(5));
        assert!(pattern.matches_bytes(b"xyz", meter).unwrap());
        assert_eq!(pattern.capture(2), LuaCapture::Bytes { start: 1, end: 2 });
        assert_eq!(pattern.capture(3), LuaCapture::Position(2));

        // A retry keeps what its retained prefix wrote: `b?` fails to consume,
        // and the retried suffix reads capture 1 without rewriting it.
        let mut prefix = LuaPattern::new(b"(a)b?%1");
        assert!(prefix.matches_bytes(b"aa", meter).unwrap());
        assert_eq!(prefix.range(), 0..2);
        assert_eq!(prefix.capture(1), LuaCapture::Bytes { start: 0, end: 1 });

        let mut unclosed = LuaPattern::new(b"(a)(b%a*c");
        assert!(!unclosed.matches_bytes(b"abd ab", meter).unwrap());
        assert!(unclosed.matches_bytes(b"abc", meter).unwrap());
        assert_eq!(unclosed.capture(1), LuaCapture::Bytes { start: 0, end: 1 });
        assert_eq!(unclosed.capture(2), LuaCapture::Unfinished);
    }

    /// Every accepted match of a scan, its captures and the balance after
    /// it, then how the scan ended. `fresh` rebuilds the scanner (and so its
    /// slots) from the cursor before every search, as the callback `gsub`
    /// and `gmatch` do; otherwise one scanner runs the whole scan, as the
    /// string-replacement `gsub` does.
    fn scan_record(
        program: &SharedPattern,
        subject: &[u8],
        fuel: &mut Fuel,
        fresh: bool,
    ) -> Vec<String> {
        let mut record = Vec::new();
        let mut cursor = Cursor::at(0, None);
        let mut scanner = Scanner::new(subject, program.program(), cursor, fuel, 1, &NO_INTERRUPT);
        // bounded: a scan accepts at most one match per subject position
        // plus one.
        loop {
            let found = scanner.next(|pos| {
                record.push(format!("reject {pos}"));
                Ok::<(), MatchError>(())
            });
            let line = match found {
                Ok(Some(_)) => (0..scanner.num_matches())
                    .map(|i| format!("{:?}", scanner.capture(i)))
                    .collect::<Vec<_>>()
                    .join(" "),
                other => {
                    record.push(format!("end {other:?}"));
                    break;
                }
            };
            record.push(line);
            if fresh {
                cursor = scanner.cursor();
                scanner = Scanner::new(subject, program.program(), cursor, fuel, 1, &NO_INTERRUPT);
            }
        }
        record.push(format!("used {}", fuel.used()));
        record
    }

    /// A multi-match scan reuses one set of capture slots across its
    /// searches: at every budget it must accept, reject and refuse exactly
    /// as scans that start every search with fresh slots, captures and
    /// charges included.
    #[test]
    fn one_scanner_matches_fresh_searches_at_every_budget() {
        let cases: [(&[u8], &[u8]); 9] = [
            (b"(%w+)=(%w+)", b"a=1 bb=22 c= =d eee=333"),
            (b"%a*", b"abc  de"),
            (b"(x)(y?)()z", b"xyq xz xyz"),
            (b"(a)b?%1", b"aa ab aab"),
            (b"(a)(b%a*c", b"abd ab abc"),
            (b"()", b"abc"),
            (b"^(%a+)", b"one two"),
            (b"%f[%w]%w+", b"THE (quick) fox"),
            (b"((a)(b))%2%3", b"abab abba ab"),
        ];
        for (pattern, subject) in cases {
            let program = SharedPattern::compile(pattern, AnchorMode::Honour);
            let mut used = Fuel::count_only();
            let expected = scan_record(&program, subject, &mut used, true);
            let total = used.used();
            let mut again = Fuel::count_only();
            assert_eq!(
                scan_record(&program, subject, &mut again, false),
                expected,
                "{pattern:?} on {subject:?}"
            );
            for budget in 0..=total {
                let limit = i64::try_from(budget).expect("test budgets are small");
                let mut one = Fuel::finite(limit);
                let mut each = Fuel::finite(limit);
                assert_eq!(
                    scan_record(&program, subject, &mut one, false),
                    scan_record(&program, subject, &mut each, true),
                    "{pattern:?} on {subject:?} at budget {budget}"
                );
            }
        }
    }

    /// A failed search publishes nothing, even though it wrote the slots.
    #[test]
    #[should_panic(expected = "the latest successful search published captures 0..n_match")]
    fn a_failed_search_publishes_no_captures() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut pattern = LuaPattern::new(b"(a)b");
        assert!(pattern.matches_bytes(b"ab", meter).unwrap());
        assert!(!pattern.matches_bytes(b"ac", meter).unwrap());
        let _ = pattern.capture(1);
    }

    #[test]
    fn bad_patterns_raise_when_the_match_reaches_them() {
        // Every subject here reaches the malformed point. "unfinished capture"
        // is not a match error at all: see `unclosed_captures_are_reported_as_values`.
        let bad = [
            (
                b"bonzo %".as_slice(),
                b"bonzo ".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::EndsWithPercent),
            ),
            (
                b"alles [%a%[".as_slice(),
                b"alles x".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingBracket),
            ),
            (
                b"frodo %f[%A".as_slice(),
                b"frodo ".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingBracket),
            ),
            (
                b"frodo (1) (2(3)%2)%1".as_slice(),
                b"frodo 1 23".as_slice(),
                PatternError::InvalidCaptureIndex(1),
            ),
            (
                b"%b".as_slice(),
                b"x".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingBalancedArguments),
            ),
            (
                b"%bx".as_slice(),
                b"x".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingBalancedArguments),
            ),
            (
                b"%f".as_slice(),
                b"x".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingFrontierBracket),
            ),
            (
                b"%fx".as_slice(),
                b"x".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingFrontierBracket),
            ),
            (
                b"%f[".as_slice(),
                b"x".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingBracket),
            ),
            // A bracket class is delimited before any byte is tested, so these
            // raise even against an empty subject, as in reference.
            (
                b"[".as_slice(),
                b"".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingBracket),
            ),
            (
                b"[a".as_slice(),
                b"".as_slice(),
                PatternError::MalformedPattern(MalformedPattern::MissingBracket),
            ),
            (
                b"a)".as_slice(),
                b"a".as_slice(),
                PatternError::InvalidPatternCapture,
            ),
            (
                b"(a%1)".as_slice(),
                b"aa".as_slice(),
                PatternError::InvalidCaptureIndex(0),
            ),
        ];

        for (pattern, subject, expected) in bad {
            assert_eq!(match_err(pattern, subject), expected, "{pattern:?}");
        }
    }

    #[test]
    fn malformed_tails_behind_a_failing_prefix_are_not_errors() {
        // Reference validates lazily, so each of these returns nil in lua5.2
        // and lua5.4. `x%1` and `x[` never error for any subject without an x.
        for (pattern, subject) in [
            (b"a)".as_slice(), b"b".as_slice()),
            (b"x(".as_slice(), b"abc".as_slice()),
            (b"x%1".as_slice(), b"abc".as_slice()),
            (b"x[".as_slice(), b"abc".as_slice()),
            (b"x%".as_slice(), b"abc".as_slice()),
            (b"x%b".as_slice(), b"abc".as_slice()),
            (b"x%f".as_slice(), b"abc".as_slice()),
        ] {
            assert!(no_match_no_error(pattern, subject), "{pattern:?}");
        }
        let too_many = [b"a".as_slice(), &b"()".repeat(40)].concat();
        assert!(no_match_no_error(&too_many, b"b"));
    }

    #[test]
    fn unclosed_captures_are_reported_as_values() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        for (pattern, subject) in [
            (b"(".as_slice(), b"a".as_slice()),
            (b"(a".as_slice(), b"abc".as_slice()),
            (b"bonzo (dog (cat)".as_slice(), b"bonzo dog cat".as_slice()),
        ] {
            let mut matcher = LuaPattern::new(pattern);
            assert!(
                matcher.matches_bytes(subject, meter).unwrap(),
                "{pattern:?}"
            );
            assert_eq!(matcher.capture(1), LuaCapture::Unfinished, "{pattern:?}");
        }
        // A closed capture before the unclosed one is still a real value.
        let mut matcher = LuaPattern::new(b"(a)(b");
        assert!(matcher.matches_bytes(b"ab", meter).unwrap());
        assert_eq!(matcher.capture(1), LuaCapture::Bytes { start: 0, end: 1 });
        assert_eq!(matcher.capture(2), LuaCapture::Unfinished);
        // With no match there is no capture to report, and no error.
        assert!(no_match_no_error(b"x(", b"abc"));
    }

    #[test]
    fn class_close_follows_reference_do_while() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        // A class consumes at least one byte before ']' can close it, so `[]]`
        // is a class containing ']'.
        let mut literal_bracket = LuaPattern::new(b"[]]");
        assert!(literal_bracket.matches_bytes(b"]", meter).unwrap());
        assert_eq!(literal_bracket.range(), 0..1);
        assert!(!literal_bracket.matches_bytes(b"x", meter).unwrap());

        // `[^]]` is "any byte except ']'".
        let mut complement = LuaPattern::new(b"[^]]");
        assert!(complement.matches_bytes(b"x", meter).unwrap());
        assert!(!complement.matches_bytes(b"]", meter).unwrap());

        // An escaped `%]` is a class byte too, and does not close the class.
        let mut escaped = LuaPattern::new(b"[%]]");
        assert!(escaped.matches_bytes(b"]", meter).unwrap());

        // `[]` and `[^]` never close, matching reference "malformed pattern
        // (missing ']')" instead of parsing as an empty class.
        for pattern in [b"[]".as_slice(), b"[^]".as_slice(), b"[%]".as_slice()] {
            assert_eq!(
                match_err(pattern, b"]"),
                PatternError::MalformedPattern(MalformedPattern::MissingBracket)
            );
        }
    }

    #[test]
    fn position_captures_are_typed() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut pattern = LuaPattern::new(b"()(a)()");
        assert!(pattern.matches_bytes(b"abc", meter).unwrap());
        assert_eq!(pattern.capture(1), LuaCapture::Position(0));
        assert_eq!(pattern.capture(2), LuaCapture::Bytes { start: 0, end: 1 });
        assert_eq!(pattern.capture(3), LuaCapture::Position(1));
    }

    #[test]
    fn escaped_percent_patterns_match_and_dangling_percent_is_rejected() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        for (pattern, subject, range) in [
            (b"%%".as_slice(), b"%".as_slice(), 0..1),
            (b"%d+%%".as_slice(), b"100%".as_slice(), 0..4),
            (b"%%%%".as_slice(), b"%%".as_slice(), 0..2),
        ] {
            let mut matcher = LuaPattern::new(pattern);
            assert!(matcher.matches_bytes(subject, meter).unwrap());
            assert_eq!(matcher.range(), range);
        }
        assert_eq!(
            match_err(b"%", b"x"),
            PatternError::MalformedPattern(MalformedPattern::EndsWithPercent)
        );
    }

    #[test]
    fn validator_counts_position_captures_and_preserves_closed_lengths() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut matcher = LuaPattern::new(b"()(a)%2");
        assert!(matcher.matches_bytes(b"aa", meter).unwrap());
        assert_eq!(matcher.capture(1), LuaCapture::Position(0));
        assert_eq!(matcher.capture(2), LuaCapture::Bytes { start: 0, end: 1 });
    }

    #[test]
    fn capture_limit_allows_32_and_rejects_33() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let position = b"()".repeat(LUA_MAXMATCHES - 1);
        let mut position_matcher = LuaPattern::new(&position);
        assert!(position_matcher.matches_bytes(b"x", meter).unwrap());
        assert_eq!(position_matcher.num_matches(), LUA_MAXMATCHES);
        assert_eq!(
            position_matcher.capture(LUA_MAXMATCHES - 1),
            LuaCapture::Position(0)
        );

        let ordinary = b"(x)".repeat(LUA_MAXMATCHES - 1);
        let subject = b"x".repeat(LUA_MAXMATCHES - 1);
        let mut ordinary_matcher = LuaPattern::new(&ordinary);
        assert!(ordinary_matcher.matches_bytes(&subject, meter).unwrap());
        assert_eq!(ordinary_matcher.num_matches(), LUA_MAXMATCHES);
        assert_eq!(
            ordinary_matcher.capture(LUA_MAXMATCHES - 1),
            LuaCapture::Bytes { start: 31, end: 32 }
        );

        let mixed = [b"()".repeat(16), b"(x)".repeat(16)].concat();
        let mut mixed_matcher = LuaPattern::new(&mixed);
        assert!(
            mixed_matcher
                .matches_bytes(b"xxxxxxxxxxxxxxxx", meter)
                .unwrap()
        );
        assert_eq!(mixed_matcher.num_matches(), LUA_MAXMATCHES);

        let rejected = [
            (b"()".repeat(LUA_MAXMATCHES), b"x".to_vec()),
            (b"(x)".repeat(LUA_MAXMATCHES), b"x".repeat(LUA_MAXMATCHES)),
        ];
        for (pattern, subject) in rejected {
            assert_eq!(match_err(&pattern, &subject), PatternError::TooManyCaptures);
        }
    }

    #[test]
    fn escaped_uppercase_literals_match_their_original_byte() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        for class in b"BEFHIJKMNOQRTVY" {
            for pattern in [vec![b'%', *class], vec![b'[', b'%', *class, b']']] {
                let mut matcher = LuaPattern::new(&pattern);
                assert!(
                    matcher.matches_bytes(&[*class], meter).unwrap(),
                    "{pattern:?}"
                );
                assert!(
                    !matcher
                        .matches_bytes(&[class.to_ascii_lowercase()], meter)
                        .unwrap()
                );
            }
        }
    }

    #[test]
    fn space_class_includes_vertical_tab() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        for byte in [0x0b, 0x0c] {
            let mut space = LuaPattern::new(b"%s");
            assert!(space.matches_bytes(&[byte], meter).unwrap());
            let mut non_space = LuaPattern::new(b"%S");
            assert!(!non_space.matches_bytes(&[byte], meter).unwrap());
        }
    }

    #[test]
    fn empty_pattern_matches_the_initial_empty_range() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        for subject in [b"".as_slice(), b"abc".as_slice()] {
            let mut matcher = LuaPattern::new(b"");
            assert!(matcher.matches_bytes(subject, meter).unwrap());
            assert_eq!(matcher.range(), 0..0);
            assert_eq!(matcher.num_matches(), 1);
        }
    }

    #[test]
    fn position_capture_backreference_does_not_match() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut matcher = LuaPattern::new(b"()%1");
        assert!(!matcher.matches_bytes(b"abc", meter).unwrap());
    }

    #[test]
    fn zero_capture_index_formats_without_overflow() {
        let error = match_err(b"(a)%0", b"a");
        assert_eq!(error.to_string(), "invalid capture index %0");
    }

    #[test]
    fn end_anchors_try_the_end_position() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut pattern = LuaPattern::new(b"$");
        assert!(pattern.matches_bytes(b"abc", meter).unwrap());
        assert_eq!(pattern.range(), 3..3);
        assert!(pattern.matches_bytes(b"", meter).unwrap());
        assert_eq!(pattern.range(), 0..0);

        let mut anchored = LuaPattern::new(b"^$");
        assert!(anchored.matches_bytes(b"", meter).unwrap());
        assert_eq!(anchored.range(), 0..0);
    }

    #[test]
    fn validator_skips_both_balance_delimiters() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        // `%b((` is valid because both `(` bytes are balance delimiters, not
        // captures.
        let mut pattern = LuaPattern::new(b"%b((");
        assert!(pattern.matches_bytes(b"((", meter).unwrap());
        assert_eq!(pattern.range(), 0..2);
    }

    #[test]
    fn frontier_at_end_is_safe() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut pattern = LuaPattern::new(b"%f[%z]");
        assert!(pattern.matches_bytes(b"abc", meter).unwrap());
        assert_eq!(pattern.range(), 3..3);
    }

    #[test]
    fn runtime_match_errors_are_not_swallowed() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let pattern = b"a?".repeat(200);
        let mut pattern = LuaPattern::new(&pattern);
        assert!(matches!(
            pattern.matches_bytes(&[b'a'; 200], meter),
            Err(MatchError::Pattern(PatternError::MatchDepthExceeded))
        ));
    }

    #[test]
    fn tail_transitions_do_not_consume_or_leak_match_depth() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let literal_pattern = vec![b'a'; 201];
        let mut literals = LuaPattern::new(&literal_pattern);
        assert!(literals.matches_bytes(&vec![b'a'; 201], meter).unwrap());

        let boundary_pattern = b"a?".repeat(199);
        let mut boundary = LuaPattern::new(&boundary_pattern);
        assert!(boundary.matches_bytes(&[b'a'; 199], meter).unwrap());

        let mut scan = LuaPattern::new(b"a%d");
        assert!(!scan.matches_bytes(&vec![b'a'; 250], meter).unwrap());
    }

    #[test]
    fn position_captures_consume_a_depth_level() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        // Reference routes `()` through `start_capture`, which recurses. One
        // initial frame + 32 position captures + N optionals must therefore hit
        // the limit at exactly the same N as reference does.
        let prefix = b"()".repeat(LUA_MAXMATCHES - 1);

        let accepted = [prefix.clone(), b"a?".repeat(167)].concat();
        let mut accepted = LuaPattern::new(&accepted);
        assert!(accepted.matches_bytes(&[b'a'; 167], meter).unwrap());

        let rejected = [prefix, b"a?".repeat(168)].concat();
        let mut rejected = LuaPattern::new(&rejected);
        assert!(matches!(
            rejected.matches_bytes(&[b'a'; 168], meter),
            Err(MatchError::Pattern(PatternError::MatchDepthExceeded))
        ));
    }

    #[test]
    fn resumed_matches_keep_absolute_offsets_and_left_context() {
        let mut used = Fuel::count_only();
        let meter = count_only(&mut used);
        let mut frontier = LuaPattern::new(b"%f[%a]%a");
        assert!(
            !frontier
                .matches_bytes_from(b"ab", 1, meter, 1, &NO_INTERRUPT)
                .unwrap()
        );

        let mut end = LuaPattern::new(b"$");
        assert!(
            end.matches_bytes_from(b"ab", 1, meter, 1, &NO_INTERRUPT)
                .unwrap()
        );
        assert_eq!(end.range(), 2..2);

        let mut captures = LuaPattern::new(b"()(b)()");
        assert!(
            captures
                .matches_bytes_from(b"ab", 1, meter, 1, &NO_INTERRUPT)
                .unwrap()
        );
        assert_eq!(captures.range(), 1..2);
        assert_eq!(captures.capture(1), LuaCapture::Position(1));
        assert_eq!(captures.capture(2), LuaCapture::Bytes { start: 1, end: 2 });
        assert_eq!(captures.capture(3), LuaCapture::Position(2));
    }

    /// `AnchorMode::Literal` must run exactly the program the old `%^`
    /// rewrite produced: same matches, captures, lazy errors and matcher
    /// cost, with no anchoring.
    #[test]
    fn literal_anchor_mode_matches_the_escaped_caret_program() {
        let patterns: &[&[u8]] = &[
            b"^",
            b"^a",
            b"^*",
            b"^+a",
            b"^-a",
            b"^?a",
            b"^(a)",
            b"^()",
            b"^%",
            b"^(a",
            b"^[",
            b"^)",
            b"^%f[%a]a",
            b"^%b()",
            b"^%1",
            b"^$",
        ];
        let subjects: &[&[u8]] = &[b"", b"a", b"^a", b"x^a^^a", b"^(a)", b"^^^"];
        for pattern in patterns {
            let escaped = [b"%".as_slice(), pattern].concat();
            let literal = SharedPattern::compile(pattern, AnchorMode::Literal);
            assert!(!literal.matcher().is_anchored(), "{pattern:?}");
            for subject in subjects {
                for init in 0..=subject.len() {
                    let (mut used_literal, mut used_escaped) =
                        (Fuel::count_only(), Fuel::count_only());
                    let mut literal = literal.matcher();
                    let mut escaped = LuaPattern::new(&escaped);
                    let a = literal.matches_bytes_from(
                        subject,
                        init,
                        count_only(&mut used_literal),
                        1,
                        &NO_INTERRUPT,
                    );
                    let b = escaped.matches_bytes_from(
                        subject,
                        init,
                        count_only(&mut used_escaped),
                        1,
                        &NO_INTERRUPT,
                    );
                    let context = format!("{pattern:?} on {subject:?} from {init}");
                    assert_eq!(format!("{a:?}"), format!("{b:?}"), "{context}");
                    assert_eq!(used_literal, used_escaped, "{context}");
                    if matches!(a, Ok(true)) {
                        assert_eq!(literal.num_matches(), escaped.num_matches(), "{context}");
                        for i in 0..literal.num_matches() {
                            assert_eq!(literal.capture(i), escaped.capture(i), "{context}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn anchor_modes_differ_only_on_a_leading_caret() {
        assert_eq!(AnchorMode::Literal.effective(b"^a"), AnchorMode::Literal);
        assert_eq!(AnchorMode::Literal.effective(b"a^"), AnchorMode::Honour);
        assert_eq!(AnchorMode::Literal.effective(b""), AnchorMode::Honour);
        assert_eq!(AnchorMode::Honour.effective(b"^a"), AnchorMode::Honour);
        assert!(LuaPattern::new(b"^a").is_anchored());
        assert!(!LuaPattern::new(b"a^").is_anchored());
    }

    #[test]
    fn finite_budget_charges_balanced_matches_exactly() {
        assert_exact_finite_cost(b"%b()", b"(a)", 5);
    }

    #[test]
    fn finite_budget_charges_backreferences_exactly() {
        assert_exact_finite_cost(b"(a)%1", b"aa", 7);
    }

    #[test]
    fn finite_budget_charges_each_outer_search_attempt() {
        assert_exact_finite_cost(b"b", b"aaab", 9);
    }

    #[test]
    fn finite_budget_charges_greedy_and_minimal_expansion_exactly() {
        assert_exact_finite_cost(b"a*b", b"aaab", 9);
        assert_exact_finite_cost(b"a-b", b"aaab", 14);
    }

    #[test]
    fn finite_budget_stops_pathological_nested_greedies() {
        let mut matcher = LuaPattern::new(b"^a*a*a*b");
        let mut used = Fuel::finite(20);
        let meter = &mut used;
        assert!(matches!(
            matcher.matches_bytes(b"aaaa", meter),
            Err(MatchError::BudgetExceeded)
        ));
        assert_eq!(used.used(), 20);
    }
}
