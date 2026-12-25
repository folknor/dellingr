//! Compiled, byte-oriented Lua patterns.

use core::{ops, result};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use crate::cost_meter::Fuel;
use crate::limits::{LUA_MAXCAPTURES, MAXCCALLS};
use crate::saturate::saturating_cast;

use super::errors::*;

pub(super) const LUA_MAXMATCHES: usize = LUA_MAXCAPTURES + 1;
// string.find returns the start, the end and every capture through the u8
// callback result count; this keeps that conversion infallible.
const _: () = assert!(LUA_MAXMATCHES < u8::MAX as usize);
const L_ESC: u8 = b'%';
const PATTERN_MAGIC_BYTES: &[u8] = b"^$*+?.([%-)";
// The static class table's indices follow this lower/upper pair order.
const ESCAPE_CLASS_LETTERS: [u8; 22] = *b"aAcCdDgGlLpPsSuUwWxXzZ";

pub(super) fn is_pattern_magic(byte: u8) -> bool {
    PATTERN_MAGIC_BYTES.contains(&byte)
}

type Result<T> = result::Result<T, PatternError>;
type MatchResult<T> = result::Result<T, MatchError>;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum LuaCapture {
    Bytes {
        start: usize,
        end: usize,
    },
    /// Zero-based byte offset within the complete subject.
    Position(usize),
    /// A `(` the successful match never closed, as in `string.find("a", "(a")`.
    /// Reference Lua raises "unfinished capture" only when a caller actually
    /// reads such a capture (`get_onecapture`), so the matcher reports it as a
    /// value and leaves raising to the library function that consumes it: a
    /// `gsub` string replacement that never says `%1` does not error.
    Unfinished,
}

/// A capture's length word for a `(` not yet closed on the current path.
const LEN_UNFINISHED: u32 = u32::MAX;
/// A capture's length word for a position capture `()`.
const LEN_POSITION: u32 = u32::MAX - 1;
// Offsets and lengths are at most the string-size cap, so they fit a `u32`
// below both sentinels.
const _: () = assert!(crate::limits::MAX_STRING_BYTES < LEN_POSITION as usize);

/// One capture slot, two `u32`s: its start offset and its length, or one of
/// the sentinels `LEN_UNFINISHED` and `LEN_POSITION`. Eight bytes rather than
/// a `usize` pair and an enum keeps the slot array a search initialises at
/// 256 bytes.
#[derive(Copy, Clone)]
struct Capture {
    init: u32,
    len: u32,
}

impl Capture {
    const EMPTY: Capture = Capture { init: 0, len: 0 };

    /// The capture as its consumers read it.
    fn to_lua(self) -> LuaCapture {
        let start = self.init as usize;
        match self.len {
            LEN_UNFINISHED => LuaCapture::Unfinished,
            LEN_POSITION => LuaCapture::Position(start),
            length => LuaCapture::Bytes {
                start,
                end: start + length as usize,
            },
        }
    }
}

/// An offset into a subject, which the string-size cap keeps below the
/// sentinels.
fn offset32(offset: usize) -> u32 {
    u32::try_from(offset).expect("subject offsets fit u32 under the string-size cap")
}

#[derive(Copy, Clone)]
struct ClassId(usize);

#[derive(Copy, Clone)]
struct ByteClass([u64; 4]);

impl ByteClass {
    const fn empty() -> Self {
        Self([0; 4])
    }
    const fn insert(&mut self, byte: u8) {
        let word = match byte {
            0..=63 => 0,
            64..=127 => 1,
            128..=191 => 2,
            _ => 3,
        };
        self.0[word] |= 1 << (byte % 64);
    }
    fn contains(&self, byte: u8) -> bool {
        self.0[usize::from(byte) / 64] & (1 << (byte % 64)) != 0
    }
    fn union(&mut self, other: &Self) {
        self.0[0] |= other.0[0];
        self.0[1] |= other.0[1];
        self.0[2] |= other.0[2];
        self.0[3] |= other.0[3];
    }
    fn invert(&mut self) {
        // bounded: four words.
        for word in &mut self.0 {
            *word = !*word;
        }
    }
}

/// Character classes are fixed ASCII (the C locale), identical on every host.
/// Reference Lua follows `setlocale`, so bytes 0x80..0xFF can classify
/// differently there; this divergence is deliberate for determinism.
///
/// Const form used to build the immutable table. The unit test below compares
/// every table entry with the per-byte classifier it replaced; independent
/// membership coverage lives in examples/strings/class_membership.lua.
const fn table_match_class(ch: u8, class: u8) -> bool {
    let lower = class.to_ascii_lowercase();
    let result = match lower {
        b'a' => ch.is_ascii_alphabetic(),
        b'c' => ch <= 0x1f || ch == 0x7f,
        b'd' => ch.is_ascii_digit(),
        b'g' => ch.is_ascii_graphic(),
        b'l' => ch.is_ascii_lowercase(),
        b'p' => ch.is_ascii_punctuation(),
        b's' => crate::numeral::is_lua_whitespace(ch),
        b'u' => ch.is_ascii_uppercase(),
        b'w' => ch.is_ascii_alphanumeric(),
        b'x' => ch.is_ascii_hexdigit(),
        b'z' => ch == 0,
        _ => return class == ch,
    };
    if class.is_ascii_uppercase() {
        !result
    } else {
        result
    }
}

const fn build_escape_classes() -> [ByteClass; ESCAPE_CLASS_LETTERS.len()] {
    let mut classes = [ByteClass::empty(); ESCAPE_CLASS_LETTERS.len()];
    let mut class_index = 0;
    // bounded: compile-time table construction over fixed classes.
    while class_index < ESCAPE_CLASS_LETTERS.len() {
        let mut byte = u8::MIN;
        // bounded: the 256 byte values.
        loop {
            if table_match_class(byte, ESCAPE_CLASS_LETTERS[class_index]) {
                classes[class_index].insert(byte);
            }
            if byte == u8::MAX {
                break;
            }
            byte += 1;
        }
        class_index += 1;
    }
    classes
}

static ESCAPE_CLASSES: [ByteClass; ESCAPE_CLASS_LETTERS.len()] = build_escape_classes();

fn escape_class(class: u8) -> ByteClass {
    let index = match class {
        b'a' => 0,
        b'A' => 1,
        b'c' => 2,
        b'C' => 3,
        b'd' => 4,
        b'D' => 5,
        b'g' => 6,
        b'G' => 7,
        b'l' => 8,
        b'L' => 9,
        b'p' => 10,
        b'P' => 11,
        b's' => 12,
        b'S' => 13,
        b'u' => 14,
        b'U' => 15,
        b'w' => 16,
        b'W' => 17,
        b'x' => 18,
        b'X' => 19,
        b'z' => 20,
        b'Z' => 21,
        _ => {
            let mut literal = ByteClass::empty();
            literal.insert(class);
            return literal;
        }
    };
    ESCAPE_CLASSES[index]
}

#[derive(Copy, Clone)]
enum Repeat {
    One,
    Optional,
    ZeroOrMoreGreedy,
    OneOrMoreGreedy,
    ZeroOrMoreMinimal,
}

#[derive(Copy, Clone)]
enum Item {
    Atom {
        class: ClassId,
        repeat: Repeat,
    },
    Balance {
        open: u8,
        close: u8,
    },
    Frontier {
        class: ClassId,
    },
    Backref {
        slot: u8,
    },
    CaptureStart {
        slot: u8,
    },
    CaptureEnd {
        slot: u8,
    },
    PositionCapture {
        slot: u8,
    },
    EndAnchor,
    /// The first malformed point of the pattern. Reference Lua validates a
    /// pattern lazily - only the text the matcher actually reaches - so a
    /// malformed tail behind a prefix that never matches is not an error
    /// there. Compiling the error into the item stream at the position where
    /// reference would detect it reproduces that exactly: matching is strictly
    /// left to right with no alternation, so every reference error site is a
    /// fixed pattern position, and nothing past it is ever reachable.
    Fail(PatternError),
}

/// What a leading `^` means to the compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum AnchorMode {
    /// A leading `^` anchors the match at the start position (`find`,
    /// `match`, `gsub`).
    Honour,
    /// A leading `^` is an ordinary literal byte, as reference `gmatch`
    /// treats it: anchoring would stop the iteration after one match.
    Literal,
}

impl AnchorMode {
    /// The mode that decides how `pattern` compiles. The two modes differ only
    /// on a leading `^`, so every other pattern compiles to the same program
    /// under either and normalises to `Honour`. Compiled-pattern caches key on
    /// this, so `gmatch` and the other string functions share one cache entry
    /// for a pattern without a leading `^`.
    pub(crate) fn effective(self, pattern: &[u8]) -> AnchorMode {
        if pattern.first() == Some(&b'^') {
            self
        } else {
            AnchorMode::Honour
        }
    }
}

/// How an unanchored search can skip start positions that must fail: the
/// program opens with `capture_items` capture or position-capture items and
/// then an atom of `class` that has to match once (`x` or `x+`). A start
/// position whose byte is outside `class`, and the end position, then fail
/// at that atom after exactly `capture_items + 2` matcher steps (one per item
/// reached plus the failing byte test) with no error reachable on the way:
/// the capture items take at most `LUA_MAXCAPTURES` depth levels, far below
/// `MAXCCALLS`, and a failed attempt publishes nothing.
#[derive(Copy, Clone)]
struct StartSkip {
    class: ClassId,
    attempt_units: usize,
}

impl StartSkip {
    fn for_items(items: &[Item]) -> Option<Self> {
        let mut capture_items = 0;
        // bounded: one pass over the compiled items.
        for item in items {
            match *item {
                Item::CaptureStart { .. } | Item::PositionCapture { .. } => capture_items += 1,
                Item::Atom {
                    class,
                    repeat: Repeat::One | Repeat::OneOrMoreGreedy,
                } => {
                    return Some(Self {
                        class,
                        attempt_units: capture_items + 2,
                    });
                }
                _ => return None,
            }
        }
        None
    }
}

pub(crate) struct CompiledPattern {
    items: Vec<Item>,
    classes: Vec<ByteClass>,
    anchored: bool,
    captures: usize,
    /// Present only for an unanchored program that admits the skip.
    start_skip: Option<StartSkip>,
}

impl CompiledPattern {
    /// The bytes this program keeps: the struct and its item and class
    /// arrays. The pattern cache's byte bound counts this, not the source
    /// string, since a decoded program is several times its source.
    pub(crate) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.items.capacity() * std::mem::size_of::<Item>()
            + self.classes.capacity() * std::mem::size_of::<ByteClass>()
    }

    /// Whether a match may start only at the initial position.
    pub(super) fn is_anchored(&self) -> bool {
        self.anchored
    }
}

struct Compiler<'a> {
    pattern: &'a [u8],
    pos: usize,
    items: Vec<Item>,
    classes: Vec<ByteClass>,
    /// Deduplicates identical classes so a pattern like `%a%a%a` or a long
    /// literal run stores one `ByteClass` per *distinct* class, not per item.
    /// `BTreeMap` rather than a hash map: iteration and identity must stay
    /// deterministic.
    class_ids: BTreeMap<[u64; 4], ClassId>,
    capture_stack: [usize; LUA_MAXCAPTURES],
    stack_len: usize,
    captures: usize,
}

impl<'a> Compiler<'a> {
    fn new(pattern: &'a [u8]) -> Self {
        Self {
            pattern,
            pos: 0,
            items: Vec::new(),
            classes: Vec::new(),
            class_ids: BTreeMap::new(),
            capture_stack: [0; LUA_MAXCAPTURES],
            stack_len: 0,
            captures: 0,
        }
    }

    /// Intern a class, returning the id of an identical existing one if there
    /// is one. Every atom - literal byte, `.`, `%a`-style class and bracket
    /// class alike - is compiled to one of these, so matching a single item is
    /// always one bitset test with no per-item branch on atom kind.
    fn intern_class(&mut self, class: ByteClass) -> ClassId {
        if let Some(&id) = self.class_ids.get(&class.0) {
            return id;
        }
        let id = ClassId(self.classes.len());
        self.class_ids.insert(class.0, id);
        self.classes.push(class);
        id
    }

    fn literal_class(&mut self, byte: u8) -> ClassId {
        let mut result = ByteClass::empty();
        result.insert(byte);
        self.intern_class(result)
    }

    fn any_class(&mut self) -> ClassId {
        let mut result = ByteClass::empty();
        result.invert();
        self.intern_class(result)
    }

    fn class_for_escape(&mut self, class: u8) -> ClassId {
        self.intern_class(escape_class(class))
    }

    fn bracket_class(&mut self) -> Result<ClassId> {
        let mut invert = false;
        if self.pattern.get(self.pos) == Some(&b'^') {
            invert = true;
            self.pos += 1;
        }
        let mut scan = self.pos;
        // The first `]` is consumed as a candidate. Without a following byte
        // the scan fails as a missing bracket, which also rejects `[]`/`[^]`.
        // bounded: one pass over the pattern string's bytes.
        let close = loop {
            let Some(&byte) = self.pattern.get(scan) else {
                return Err(PatternError::MalformedPattern(
                    MalformedPattern::MissingBracket,
                ));
            };
            scan += 1;
            if byte == L_ESC && scan < self.pattern.len() {
                scan += 1;
            }
            if scan >= self.pattern.len() {
                return Err(PatternError::MalformedPattern(
                    MalformedPattern::MissingBracket,
                ));
            }
            if self.pattern[scan] == b']' {
                break scan;
            }
        };
        // The three arms below are mutually exclusive and ordered exactly as
        // reference `matchbracketclass`. Flattening them changes which bytes a
        // class contains: an escaped item can never also open a range, and a
        // range never separately contributes its start byte - so `[z-a]`
        // matches nothing rather than `z`, `[%a-z]` is the alphabetic class
        // plus a literal `-`, and `[%--a]` is exactly `-` and `a`.
        let mut class = ByteClass::empty();
        // bounded: one pass over the class's pattern bytes.
        while self.pos < close {
            let byte = self.pattern[self.pos];
            if byte == L_ESC && self.pos + 1 < close {
                let escaped = self.pattern[self.pos + 1];
                self.pos += 2;
                class.union(&escape_class(escaped));
            } else if self.pos + 2 < close && self.pattern[self.pos + 1] == b'-' {
                let end = self.pattern[self.pos + 2];
                self.pos += 3;
                // A descending range such as `[z-a]` is empty, and inserting
                // nothing is what makes it match nothing.
                // bounded: at most the 256 byte values per range item.
                for candidate in byte..=end {
                    class.insert(candidate);
                }
            } else {
                class.insert(byte);
                self.pos += 1;
            }
        }
        self.pos = close + 1;
        if invert {
            class.invert();
        }
        Ok(self.intern_class(class))
    }

    /// Compile the pattern. This never fails: the first malformed point becomes
    /// an `Item::Fail` that raises when (and only when) a match reaches it. An
    /// unclosed `(` is not malformed at all at this level - it surfaces as a
    /// `LuaCapture::Unfinished` result, see there.
    ///
    /// Under `AnchorMode::Literal` a leading `^` is not skipped, so
    /// `compile_items` reads it as an ordinary literal atom, repeat suffix
    /// included: `^*` is zero or more carets, exactly as `%^*` would be.
    fn compile(mut self, mode: AnchorMode) -> CompiledPattern {
        let anchored = mode == AnchorMode::Honour && self.pattern.first() == Some(&b'^');
        if anchored {
            self.pos = 1;
        }
        if let Err(error) = self.compile_items() {
            self.items.push(Item::Fail(error));
        }
        let start_skip = if anchored {
            None
        } else {
            StartSkip::for_items(&self.items)
        };
        CompiledPattern {
            items: self.items,
            classes: self.classes,
            anchored,
            captures: self.captures,
            start_skip,
        }
    }

    /// Every error path below returns before pushing the item it rejects, so
    /// the `Item::Fail` the caller appends sits exactly where the malformed
    /// item would have been.
    fn compile_items(&mut self) -> Result<()> {
        // bounded: each item consumes pattern bytes. The entire compile
        // runs before any matcher poll, even for a new gmatch iterator.
        // Brackets take two scans and up to 256 inserts per range, and
        // class interning searches a tree bounded by the atom count.
        while self.pos < self.pattern.len() {
            let byte = self.pattern[self.pos];
            self.pos += 1;
            match byte {
                b'(' => {
                    if self.captures == LUA_MAXCAPTURES {
                        return Err(PatternError::TooManyCaptures);
                    }
                    let slot = self.captures;
                    self.captures += 1;
                    if self.pattern.get(self.pos) == Some(&b')') {
                        self.pos += 1;
                        self.items.push(Item::PositionCapture { slot: slot as u8 });
                    } else {
                        self.capture_stack[self.stack_len] = slot;
                        self.stack_len += 1;
                        self.items.push(Item::CaptureStart { slot: slot as u8 });
                    }
                }
                b')' => {
                    if self.stack_len == 0 {
                        return Err(PatternError::InvalidPatternCapture);
                    }
                    self.stack_len -= 1;
                    self.items.push(Item::CaptureEnd {
                        slot: self.capture_stack[self.stack_len] as u8,
                    });
                }
                b'$' if self.pos == self.pattern.len() => self.items.push(Item::EndAnchor),
                L_ESC => {
                    let Some(&escaped) = self.pattern.get(self.pos) else {
                        return Err(PatternError::MalformedPattern(
                            MalformedPattern::EndsWithPercent,
                        ));
                    };
                    self.pos += 1;
                    match escaped {
                        b'b' => {
                            let Some(&open) = self.pattern.get(self.pos) else {
                                return Err(PatternError::MalformedPattern(
                                    MalformedPattern::MissingBalancedArguments,
                                ));
                            };
                            let Some(&close) = self.pattern.get(self.pos + 1) else {
                                return Err(PatternError::MalformedPattern(
                                    MalformedPattern::MissingBalancedArguments,
                                ));
                            };
                            self.pos += 2;
                            self.items.push(Item::Balance { open, close });
                        }
                        b'f' => {
                            if self.pattern.get(self.pos) != Some(&b'[') {
                                return Err(PatternError::MalformedPattern(
                                    MalformedPattern::MissingFrontierBracket,
                                ));
                            }
                            self.pos += 1;
                            let class = self.bracket_class()?;
                            self.items.push(Item::Frontier { class });
                        }
                        b'0'..=b'9' => {
                            // `%1`..`%9` are one-based, so `%0` yields -1 and is
                            // always invalid. The short-circuit order keeps
                            // every `as usize` below on a nonnegative value.
                            let index = escaped as i8 - b'1' as i8;
                            let resolved = index >= 0
                                && (index as usize) < self.captures
                                && !self.capture_stack[..self.stack_len]
                                    .contains(&(index as usize));
                            if !resolved {
                                return Err(PatternError::InvalidCaptureIndex(index));
                            }
                            self.items.push(Item::Backref { slot: index as u8 });
                        }
                        _ => {
                            let class = self.class_for_escape(escaped);
                            self.push_atom(class);
                        }
                    }
                }
                b'[' => {
                    let class = self.bracket_class()?;
                    self.push_atom(class);
                }
                b'.' => {
                    let class = self.any_class();
                    self.push_atom(class);
                }
                _ => {
                    let class = self.literal_class(byte);
                    self.push_atom(class);
                }
            }
        }
        Ok(())
    }

    fn push_atom(&mut self, class: ClassId) {
        let repeat = match self.pattern.get(self.pos) {
            Some(b'?') => Repeat::Optional,
            Some(b'*') => Repeat::ZeroOrMoreGreedy,
            Some(b'+') => Repeat::OneOrMoreGreedy,
            Some(b'-') => Repeat::ZeroOrMoreMinimal,
            _ => Repeat::One,
        };
        if !matches!(repeat, Repeat::One) {
            self.pos += 1;
        }
        self.items.push(Item::Atom { class, repeat });
    }
}

struct MatchState<'data, 'fuel> {
    subject: &'data [u8],
    pattern: &'data CompiledPattern,
    /// The live balance every step is debited from, borrowed directly: one
    /// pointer from the state to the counter.
    fuel: &'fuel mut Fuel,
    /// The weight of one matcher step, read once per search.
    step: u64,
    /// The host's interrupt request, polled every step: backtracking can
    /// repeat bounded passes over the subject without bound.
    interrupt: &'data AtomicBool,
    /// The working slots, initialised once per `Scanner` and shared by every
    /// search it runs and every start position each search tries, never
    /// cleared between them.
    ///
    /// None needs clearing: every slot a path reads, it wrote earlier on the
    /// same path. Pattern items are strictly linear, so a successful path
    /// executes every capture item the program holds, in order:
    /// `CaptureStart` and `PositionCapture` overwrite the whole slot, and
    /// `CaptureEnd` (which reads `init`) and `Backref` come after their
    /// slot's start, the compiler turning a backreference to a capture that
    /// is open or absent at that point into an `Item::Fail`. Backtracking
    /// retries a suffix of the items and keeps the slots its retained prefix
    /// wrote, which are still that path's own; any slot an abandoned suffix
    /// changed is overwritten before a later path reads it, because reaching
    /// a read of it means executing its capture items again. A new start
    /// position (of this search or a later one) retains no prefix, so every
    /// slot it reads it writes itself. That is also why a failed
    /// `CaptureEnd` does not restore its slot. Only an accepted match's
    /// slots are ever read by a consumer; a miss, an error or a rejected
    /// empty match leaves them stale.
    ///
    /// The slots live here, inline, rather than behind a borrow of a
    /// caller-owned array: a second pointer live across `match_at`'s native
    /// recursion grew its frame and measured slower (reference/performance.md,
    /// "Matcher capture state per search"). Consumers read them in place
    /// through `Scanner`, or copy them out once (`Matched`).
    captures: [Capture; LUA_MAXCAPTURES],
}

impl MatchState<'_, '_> {
    /// Take one matcher step: an interrupt safepoint, then its charge, one
    /// event of the step weight on the live balance (`Fuel::charge`).
    #[inline(always)]
    fn charge(&mut self) -> MatchResult<()> {
        self.poll()?;
        if self.fuel.charge(self.step) {
            Ok(())
        } else {
            Err(MatchError::BudgetExceeded)
        }
    }

    /// The interrupt safepoint alone: a kernel polls once before its scan.
    #[inline(always)]
    fn poll(&self) -> MatchResult<()> {
        if crate::vm::interrupt_requested(self.interrupt) {
            Err(MatchError::Interrupted)
        } else {
            Ok(())
        }
    }

    /// How many further steps the balance admits, the crossing one included.
    ///
    /// The kernels below replace a run of scalar steps with one scan and one
    /// batched charge. They inspect only bytes whose steps fit inside this
    /// count, so a budget stops a match part way exactly where the scalar
    /// steps would; when the count rather than the subject ends a kernel, it
    /// hands the exact logical position back to the scalar code, whose
    /// `charge` does the refusal (poll first, as always). The batched charge
    /// leaves `used` where the step-at-a-time charges
    /// would (`Fuel::charge_run`), and the matching between charges
    /// is pure, so cost, matches, captures and errors are unchanged. Only a
    /// host interrupt is observed at the kernel's one poll instead of per
    /// byte; a kernel is at most one pass over the subject.
    #[inline(always)]
    fn admissible(&self) -> usize {
        saturating_cast(self.fuel.admissible(self.step))
    }

    /// Charge `steps` matcher steps a kernel has polled for and that
    /// `admissible` admitted.
    #[inline(always)]
    fn settle(&mut self, steps: usize) -> MatchResult<()> {
        let steps: u64 = saturating_cast(steps);
        if self.fuel.charge_run(steps, self.step) == steps {
            Ok(())
        } else {
            Err(MatchError::BudgetExceeded)
        }
    }

    /// How many bytes from `pos`, at most `limit`, are in `class`.
    #[inline(always)]
    fn class_run(&self, pos: usize, class: ClassId, limit: usize) -> usize {
        let class = &self.pattern.classes[class.0];
        let end = self.subject.len().min(pos.saturating_add(limit));
        let window = self.subject.get(pos..end).unwrap_or_default();
        window
            .iter()
            .position(|&byte| !class.contains(byte))
            .unwrap_or(window.len())
    }

    /// Whether the item after `item` is another `Repeat::One` atom, so a run
    /// starting at `item` is longer than one.
    #[inline(always)]
    fn continues_one_run(&self, item: usize) -> bool {
        matches!(
            self.pattern.items.get(item + 1),
            Some(Item::Atom {
                repeat: Repeat::One,
                ..
            })
        )
    }

    /// A run of `Repeat::One` atoms starting at `item`, which is one, with
    /// the step that reached it already charged. Unit order is the first
    /// byte test, then for each later atom its item step and its byte test.
    /// Returns how many atoms matched, or `None` at the first mismatch.
    fn one_run(&mut self, pos: usize, item: usize, class: ClassId) -> MatchResult<Option<usize>> {
        let cap = self.admissible();
        if cap == 0 {
            // The scalar test polls and refuses.
            return Ok(self.singlematch(pos, class)?.then_some(1));
        }
        self.poll()?;
        let pattern = self.pattern;
        let afford = (cap - 1) / 2 + 1;
        let mut matched = 0;
        // bounded: one pass over the run's pattern items, at most one byte each.
        for current in pattern.items[item..].iter().take(afford) {
            let Item::Atom {
                class,
                repeat: Repeat::One,
            } = *current
            else {
                break;
            };
            let hit = self
                .subject
                .get(pos + matched)
                .is_some_and(|&byte| pattern.classes[class.0].contains(byte));
            if !hit {
                self.settle(1 + 2 * matched)?;
                return Ok(None);
            }
            matched += 1;
        }
        self.settle(2 * matched - 1)?;
        Ok(Some(matched))
    }

    /// Before the attempt at `pos`, skip the start positions that must fail
    /// (`StartSkip`), charging their steps in one batch. Returns the next
    /// position to attempt, or `None` when the skip consumed the end
    /// position and the search has failed. A partial attempt at the budget
    /// edge is left to `match_at`.
    fn skip_starts(&mut self, pos: usize, skip: StartSkip) -> MatchResult<Option<usize>> {
        let afford = self.admissible() / skip.attempt_units;
        let class = &self.pattern.classes[skip.class.0];
        let tail = self.subject.get(pos..).unwrap_or_default();
        // A viable first position skips nothing: one byte of lookahead, and
        // `match_at` takes the poll.
        if afford == 0 || tail.first().is_some_and(|&byte| class.contains(byte)) {
            return Ok(Some(pos));
        }
        self.poll()?;
        // The positions `pos..=len`: every byte of the tail, then the end.
        let window = afford.min(tail.len() + 1);
        let skipped = tail
            .iter()
            .take(window)
            .position(|&byte| class.contains(byte))
            .unwrap_or(window);
        self.settle(skipped * skip.attempt_units)?;
        Ok((skipped <= tail.len()).then_some(pos + skipped))
    }
    /// One byte against one class: the matcher's per-byte step. Inlined into
    /// every caller: left to the optimizer it was once outlined, a call per
    /// subject byte (`patterns` measured 4.4% slower; reference/performance.md,
    /// "2026-11-04: weighted library charges").
    #[inline(always)]
    fn singlematch(&mut self, pos: usize, class: ClassId) -> MatchResult<bool> {
        self.charge()?;
        let Some(&byte) = self.subject.get(pos) else {
            return Ok(false);
        };
        Ok(self.pattern.classes[class.0].contains(byte))
    }
    fn match_balance(&mut self, pos: usize, open: u8, close: u8) -> MatchResult<Option<usize>> {
        self.charge()?;
        if self.subject.get(pos) != Some(&open) {
            return Ok(None);
        }
        let mut depth = 1;
        let mut cursor = pos + 1;
        // Kernel: each byte examined is one step, the closing one included,
        // with no step for running off the end.
        let cap = self.admissible();
        // Running off the end takes no step, so it takes no poll either.
        if cap > 0 && cursor < self.subject.len() {
            self.poll()?;
            let end = self.subject.len().min(cursor.saturating_add(cap));
            let mut scanned = 0;
            // bounded: one pass over at most `cap` subject bytes.
            for &byte in &self.subject[cursor..end] {
                scanned += 1;
                if byte == close {
                    depth -= 1;
                    if depth == 0 {
                        self.settle(scanned)?;
                        return Ok(Some(cursor + scanned));
                    }
                } else if byte == open {
                    depth += 1;
                }
            }
            self.settle(scanned)?;
            cursor += scanned;
        }
        // Past the kernel: the subject's end (free) or the budget edge.
        // safepoint: `self.charge()` polls once per byte.
        while let Some(&byte) = self.subject.get(cursor) {
            self.charge()?;
            if byte == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(cursor + 1));
                }
            } else if byte == open {
                depth += 1;
            }
            cursor += 1;
        }
        Ok(None)
    }
    fn recurse(&mut self, pos: usize, item: usize, depth: usize) -> MatchResult<Option<usize>> {
        self.match_at(pos, item, depth + 1)
    }
    fn max_expand(
        &mut self,
        pos: usize,
        item: usize,
        class: ClassId,
        depth: usize,
    ) -> MatchResult<Option<usize>> {
        // `+` pre-advances `pos` past its mandatory first byte, so every
        // expansion here may shrink all the way back to `pos`.
        let mut end = pos;
        // Kernel: one step per byte matched plus the failing test (out of
        // range included), capped so that test also fits the budget.
        let cap = self.admissible();
        let mut concluded = false;
        // With one step left the scan would cover nothing; the scalar test
        // takes it (and its poll).
        if cap > 1 {
            self.poll()?;
            let limit = cap - 1;
            let run = self.class_run(end, class, limit);
            end += run;
            concluded = run < limit;
            self.settle(if concluded { run + 1 } else { run })?;
        }
        if !concluded {
            // At the budget edge one admitted test may remain, so the
            // scalar loop decides between a mismatch and a refusal.
            // safepoint: `singlematch` polls once per byte.
            while self.singlematch(end, class)? {
                end += 1;
            }
        }
        // safepoint: every backtrack enters `match_at`, which polls.
        loop {
            if let Some(result) = self.recurse(end, item + 1, depth)? {
                return Ok(Some(result));
            }
            if end == pos {
                break;
            }
            end -= 1;
        }
        Ok(None)
    }
    fn min_expand(
        &mut self,
        mut pos: usize,
        item: usize,
        class: ClassId,
        depth: usize,
    ) -> MatchResult<Option<usize>> {
        // safepoint: every step enters `match_at` and `singlematch`, which poll.
        loop {
            if let Some(result) = self.recurse(pos, item + 1, depth)? {
                return Ok(Some(result));
            }
            if !self.singlematch(pos, class)? {
                return Ok(None);
            }
            pos += 1;
        }
    }
    /// Recursive by design, mirroring reference `match`: a level is taken
    /// only per backtracking point (capture items, `?`, `*`, `+`, `-`), never
    /// per subject byte, and the per-byte work runs in the batched kernels
    /// above. An explicit continuation stack replacing this recursion was
    /// considered and not taken: it removes no per-byte work, and the native
    /// depth it would retire is already bounded by `MAXCCALLS` and measured
    /// (docs/limits.md, "Native stack"). A compiled block plan billing each
    /// straight-line run of items by outcome was also considered and not
    /// taken: the long runs are already batched kernels, and each block
    /// would still need an exact per-event path for a budget edge, a depth
    /// error, a deferred `Item::Fail` and an interrupt landing mid-block, so
    /// two executors kept equivalent for a gain bounded by the per-item
    /// dispatch. Its one cheap part, capture items without native frames,
    /// is taken below.
    ///
    /// A capture item is a mandatory transition, not a choice: reference
    /// recurses for it and returns the recursion's result unchanged, so it
    /// takes a depth level here too, but in this loop (the local `depth`
    /// grows and is checked before the next item's step, as entry checks
    /// it), with no native frame. The result is the tail recursion's, so
    /// nothing differs but the native stack.
    fn match_at(
        &mut self,
        mut pos: usize,
        mut item: usize,
        mut depth: usize,
    ) -> MatchResult<Option<usize>> {
        if depth >= MAXCCALLS {
            return Err(PatternError::MatchDepthExceeded.into());
        }
        // safepoint: `self.charge()` polls once per item step.
        loop {
            self.charge()?;
            let Some(current) = self.pattern.items.get(item).copied() else {
                return Ok(Some(pos));
            };
            match current {
                Item::CaptureStart { slot } => {
                    self.captures[usize::from(slot)] = Capture {
                        init: offset32(pos),
                        len: LEN_UNFINISHED,
                    };
                    item += 1;
                    depth += 1;
                    if depth >= MAXCCALLS {
                        return Err(PatternError::MatchDepthExceeded.into());
                    }
                }
                Item::CaptureEnd { slot } => {
                    let slot = usize::from(slot);
                    self.captures[slot].len = offset32(pos) - self.captures[slot].init;
                    // No restore on failure: a later read of this slot
                    // re-executes this item or its `CaptureStart` first
                    // (`MatchState::captures`).
                    item += 1;
                    depth += 1;
                    if depth >= MAXCCALLS {
                        return Err(PatternError::MatchDepthExceeded.into());
                    }
                }
                Item::PositionCapture { slot } => {
                    self.captures[usize::from(slot)] = Capture {
                        init: offset32(pos),
                        len: LEN_POSITION,
                    };
                    // Reference routes `()` through `start_capture`, which
                    // recurses, so a position capture costs a depth level just
                    // like `(`. Not taking one would let patterns that
                    // reference rejects match here.
                    item += 1;
                    depth += 1;
                    if depth >= MAXCCALLS {
                        return Err(PatternError::MatchDepthExceeded.into());
                    }
                }
                Item::Balance { open, close } => match self.match_balance(pos, open, close)? {
                    Some(next) => {
                        pos = next;
                        item += 1;
                    }
                    None => return Ok(None),
                },
                Item::Frontier { class } => {
                    let previous = pos
                        .checked_sub(1)
                        .and_then(|i| self.subject.get(i))
                        .copied()
                        .unwrap_or(0);
                    let current = self.subject.get(pos).copied().unwrap_or(0);
                    if self.pattern.classes[class.0].contains(previous)
                        || !self.pattern.classes[class.0].contains(current)
                    {
                        return Ok(None);
                    }
                    item += 1;
                }
                Item::Backref { slot } => {
                    let capture = self.captures[usize::from(slot)];
                    let len = match capture.len {
                        LEN_POSITION => return Ok(None),
                        // The compiler already turns a backreference to a
                        // capture still open at that point into an
                        // `Item::Fail`, so this arm is a guard. Reference
                        // `check_capture` raises "invalid capture index %N"
                        // here, not "unfinished capture".
                        LEN_UNFINISHED => {
                            return Err(PatternError::InvalidCaptureIndex(slot as i8).into());
                        }
                        length => length as usize,
                    };
                    let capture_init = capture.init as usize;
                    // Kernel: one step per in-range byte compared, the
                    // mismatching one included; running off the end is free.
                    let avail = len.min(self.subject.len() - pos);
                    let afford = avail.min(self.admissible());
                    if afford > 0 {
                        self.poll()?;
                        let earlier = &self.subject[capture_init..capture_init + afford];
                        let here = &self.subject[pos..pos + afford];
                        if let Some(at) = earlier.iter().zip(here).position(|(a, b)| a != b) {
                            self.settle(at + 1)?;
                            return Ok(None);
                        }
                        self.settle(afford)?;
                    }
                    // Past the kernel: done, the subject's end (free) or
                    // the budget edge.
                    // safepoint: `self.charge()` polls once per byte.
                    for offset in afford..len {
                        let Some(&byte) = self.subject.get(pos + offset) else {
                            return Ok(None);
                        };
                        self.charge()?;
                        if self.subject[capture_init + offset] != byte {
                            return Ok(None);
                        }
                    }
                    pos += len;
                    item += 1;
                }
                Item::EndAnchor => return Ok((pos == self.subject.len()).then_some(pos)),
                Item::Fail(error) => return Err(error.into()),
                Item::Atom { class, repeat } => match repeat {
                    // A lone atom (no `Repeat::One` atom follows) is one
                    // scalar byte test: `one_run` would read the admissible
                    // count, poll and settle a run of one for the same
                    // event.
                    Repeat::One if !self.continues_one_run(item) => {
                        if !self.singlematch(pos, class)? {
                            return Ok(None);
                        }
                        pos += 1;
                        item += 1;
                    }
                    Repeat::One => match self.one_run(pos, item, class)? {
                        Some(matched) => {
                            pos += matched;
                            item += matched;
                        }
                        None => return Ok(None),
                    },
                    Repeat::Optional => {
                        if self.singlematch(pos, class)?
                            && let Some(result) = self.recurse(pos + 1, item + 1, depth)?
                        {
                            return Ok(Some(result));
                        }
                        item += 1;
                    }
                    // `*` and `-` that cannot match even once take reference's
                    // depth-free accept-empty transition (`goto init`), so they
                    // must advance in this loop rather than recurse through an
                    // expansion helper. Otherwise a long run of them exhausts
                    // the depth budget on a subject they all match emptily.
                    Repeat::ZeroOrMoreGreedy => {
                        if !self.singlematch(pos, class)? {
                            item += 1;
                            continue;
                        }
                        return self.max_expand(pos, item, class, depth);
                    }
                    Repeat::OneOrMoreGreedy => {
                        if !self.singlematch(pos, class)? {
                            return Ok(None);
                        }
                        return self.max_expand(pos + 1, item, class, depth);
                    }
                    Repeat::ZeroOrMoreMinimal => {
                        if !self.singlematch(pos, class)? {
                            item += 1;
                            continue;
                        }
                        return self.min_expand(pos, item, class, depth);
                    }
                },
            }
        }
    }
}

pub(super) fn compile(pattern: &[u8], mode: AnchorMode) -> CompiledPattern {
    Compiler::new(pattern).compile(mode)
}

impl MatchState<'_, '_> {
    /// One search from `init`: the first start position from `init` on (only
    /// `init` itself for an anchored program) where the program matches,
    /// as the whole match's range, leaving its captures in the slots.
    ///
    /// Searching charges nothing beyond `match_at` and the start skip, which
    /// charges exactly the steps of the attempts it skips (`StartSkip`).
    fn search(&mut self, init: usize) -> MatchResult<Option<ops::Range<usize>>> {
        // `""`, and `"^"` under `AnchorMode::Honour`, compile to no items
        // and go through `match_at` like any program: it charges its one
        // step and finds no item left. A match is never free
        // (docs/budget.md, "Native charges": matching the empty pattern at a
        // position is one step).
        let pattern = self.pattern;
        let mut pos = init;
        // safepoint: every start position enters `match_at` (or the skip
        // kernel), which polls.
        loop {
            if let Some(skip) = pattern.start_skip {
                match self.skip_starts(pos, skip)? {
                    Some(next) => pos = next,
                    None => return Ok(None),
                }
            }
            if let Some(end) = self.match_at(pos, 0, 0)? {
                return Ok(Some(pos..end));
            }
            if pattern.is_anchored() || pos == self.subject.len() {
                return Ok(None);
            }
            pos += 1;
        }
    }
}

/// Where a scan of one subject stands between its searches: the next search
/// position, the end of the latest accepted match (Lua 5.4's `lastmatch`),
/// and whether the scan is over. Plain data, so a caller that cannot keep a
/// `Scanner` alive (a `gsub` whose replacement runs Lua, a `gmatch` iterator
/// between calls) keeps this instead and resumes from it.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) struct Cursor {
    pub(crate) pos: usize,
    pub(crate) lastmatch: Option<usize>,
    pub(crate) finished: bool,
}

impl Cursor {
    /// A scan starting at `pos`, which `lastmatch` (an accepted match's end,
    /// if one ended there) constrains.
    pub(crate) fn at(pos: usize, lastmatch: Option<usize>) -> Cursor {
        Cursor {
            pos,
            lastmatch,
            finished: false,
        }
    }
}

/// The successive accepted matches of one program over one subject, with
/// one set of capture slots for the whole scan.
///
/// `next` owns the rules every multi-match caller (`gsub`, `gmatch`) shares:
/// Lua 5.4's empty-match rule (an empty match ending where the previous
/// accepted match ended is rejected, and the scan retries one byte later),
/// the end of the scan at the subject's end, and an anchored program
/// matching at most once. The slots are initialised once per scanner, not
/// per search (`MatchState::captures` is why that is sound), and an accepted
/// match's captures are read in place, valid until the next `next`.
pub(crate) struct Scanner<'data, 'fuel> {
    state: MatchState<'data, 'fuel>,
    cursor: Cursor,
    accepted: Option<ops::Range<usize>>,
}

impl<'data, 'fuel> Scanner<'data, 'fuel> {
    /// A scanner of `subject` (always the complete subject, so `%f` keeps
    /// its left context) resuming from `cursor`. Every matcher step, or
    /// batch of steps scanned in one pass, polls `interrupt` and debits
    /// `step` from `fuel`. Building it charges nothing.
    pub(crate) fn new(
        subject: &'data [u8],
        pattern: &'data CompiledPattern,
        cursor: Cursor,
        fuel: &'fuel mut Fuel,
        step: u64,
        interrupt: &'data AtomicBool,
    ) -> Self {
        Scanner {
            state: MatchState {
                subject,
                pattern,
                fuel,
                step,
                interrupt,
                captures: [Capture::EMPTY; LUA_MAXCAPTURES],
            },
            cursor,
            accepted: None,
        }
    }

    /// The next accepted match's range, or `None` once the scan is over (a
    /// completed miss, a rejected empty match at the subject's end, or the
    /// match an anchored program already made). A rejected empty match calls
    /// `on_reject` with the position it rejected at before the scan moves
    /// one byte on and searches again; its error ends the scan there. A
    /// matcher error leaves the cursor where it was.
    pub(crate) fn next<E: From<MatchError>>(
        &mut self,
        mut on_reject: impl FnMut(usize) -> result::Result<(), E>,
    ) -> result::Result<Option<ops::Range<usize>>, E> {
        self.accepted = None;
        // safepoint: every iteration runs a search, whose first step polls,
        // and a rejection moves one byte on or ends the scan.
        loop {
            if self.cursor.finished {
                return Ok(None);
            }
            let Some(found) = self.state.search(self.cursor.pos)? else {
                self.cursor.finished = true;
                return Ok(None);
            };
            // A rejected match always starts at `pos`: any match found
            // further on ends past the previous one.
            if found.is_empty() && self.cursor.lastmatch == Some(found.end) {
                if self.cursor.pos == self.state.subject.len() {
                    self.cursor.finished = true;
                    return Ok(None);
                }
                on_reject(self.cursor.pos)?;
                self.cursor.pos += 1;
                continue;
            }
            self.cursor.pos = found.end;
            self.cursor.lastmatch = Some(found.end);
            self.cursor.finished = self.state.pattern.is_anchored();
            self.accepted = Some(found.clone());
            return Ok(Some(found));
        }
    }

    /// The scan's position, to resume it later.
    pub(crate) fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// How many captures an accepted match reports, the whole match (0)
    /// included.
    pub(crate) fn num_matches(&self) -> usize {
        self.state.pattern.captures + 1
    }

    /// Capture `i` of the accepted match `next` last returned, 0 being the
    /// whole match.
    pub(crate) fn capture(&self, i: usize) -> LuaCapture {
        let whole = self
            .accepted
            .as_ref()
            .expect("captures are read only after an accepted match");
        capture_of(
            whole,
            &self.state.captures[..self.state.pattern.captures],
            i,
        )
    }

    /// The balance the scan charges, beside a read-only view of the
    /// accepted match `next` last returned: a consumer that charges while it
    /// reads the captures (a `gsub` template) takes both at once.
    pub(crate) fn split(&mut self) -> (&mut Fuel, Accepted<'_>) {
        let whole = self
            .accepted
            .as_ref()
            .expect("captures are read only after an accepted match");
        let slots = &self.state.captures[..self.state.pattern.captures];
        (&mut *self.state.fuel, Accepted { whole, slots })
    }

    /// The accepted match `next` last returned, copied out so it outlives
    /// the scanner's borrows.
    pub(crate) fn matched(&self) -> Matched {
        Matched {
            whole: self
                .accepted
                .clone()
                .expect("only an accepted match is copied out"),
            n_captures: self.state.pattern.captures,
            slots: self.state.captures,
        }
    }
}

/// The accepted match of a scanner, read in place (`Scanner::split`).
#[derive(Copy, Clone)]
pub(crate) struct Accepted<'a> {
    whole: &'a ops::Range<usize>,
    slots: &'a [Capture],
}

impl Accepted<'_> {
    /// Capture `i`, 0 being the whole match.
    pub(crate) fn capture(&self, i: usize) -> LuaCapture {
        capture_of(self.whole, self.slots, i)
    }
}

fn capture_of(whole: &ops::Range<usize>, slots: &[Capture], i: usize) -> LuaCapture {
    match i {
        0 => LuaCapture::Bytes {
            start: whole.start,
            end: whole.end,
        },
        _ => slots[i - 1].to_lua(),
    }
}

/// An accepted match copied out of its scanner: the whole match and the
/// slot array (a copy, never zeroed again; slots past the program's capture
/// count are stale and never read).
#[derive(Clone)]
pub(crate) struct Matched {
    whole: ops::Range<usize>,
    n_captures: usize,
    slots: [Capture; LUA_MAXCAPTURES],
}

impl Matched {
    /// The whole match's range.
    pub(crate) fn range(&self) -> ops::Range<usize> {
        self.whole.clone()
    }

    /// How many captures the match reports, the whole match (0) included.
    pub(crate) fn num_matches(&self) -> usize {
        self.n_captures + 1
    }

    /// Capture `i`, 0 being the whole match.
    pub(crate) fn capture(&self, i: usize) -> LuaCapture {
        capture_of(&self.whole, &self.slots[..self.n_captures], i)
    }
}

/// The per-byte classifier the static escape table replaced, kept as the
/// mapping check for that table, not an independent membership oracle.
#[cfg(test)]
fn match_class(ch: u8, class: u8) -> bool {
    let result = match class.to_ascii_lowercase() {
        b'a' => ch.is_ascii_alphabetic(),
        b'c' => ch.is_ascii_control(),
        b'd' => ch.is_ascii_digit(),
        b'g' => ch.is_ascii_graphic(),
        b'l' => ch.is_ascii_lowercase(),
        b'p' => ch.is_ascii_punctuation(),
        b's' => crate::numeral::is_lua_whitespace(ch),
        b'u' => ch.is_ascii_uppercase(),
        b'w' => ch.is_ascii_alphanumeric(),
        b'x' => ch.is_ascii_hexdigit(),
        b'z' => ch == 0,
        _ => return class == ch,
    };
    if class.is_ascii_lowercase() {
        result
    } else {
        !result
    }
}

#[cfg(test)]
mod tests {
    use super::{ByteClass, escape_class, match_class};

    #[test]
    fn escape_class_table_matches_the_per_byte_classifier() {
        for class in u8::MIN..=u8::MAX {
            let actual = escape_class(class);
            let mut expected = ByteClass::empty();
            for byte in u8::MIN..=u8::MAX {
                if match_class(byte, class) {
                    expected.insert(byte);
                }
            }
            assert_eq!(actual.0, expected.0, "escape byte {class:#04x}");
        }
    }
}
