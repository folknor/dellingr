# Deterministic math

Every transcendental result a script can observe comes from `src/crmath/`:
`math.sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `exp`, `log`
(natural and base 10) and the `^` operator (`OP_POW`). Nothing in the library
calls the platform libm for these, and `clippy.toml` bans the `f64`/`f32`
transcendental methods, `powi` and `mul_add` so new code cannot slip back.

The lints see only this crate's source, not dependencies or the libcalls LLVM
emits, so `tests/common/libm_symbols.rs` reads the linked binary's static and
dynamic ELF symbol tables (with the `object` crate, a dev-dependency) for
platform libm transcendental symbols (`fmod`, `sqrt` and the other exact
operations are allowed). `brokkr check` runs it, through the integration test
`corpus::libm_symbols`, on the dev-profile CLI binary of the default and
`snapshot` sweeps. The dedicated `libm_symbols` test target also checks the
release binaries in `release-native-stack` and
`release-native-stack-snapshot`, using each sweep's `CARGO_BIN_EXE_dellingr`.
Only code retained in the linked CLI is covered; discarded library code is
outside this symbol check.

## Why

Game replays must reproduce bit for bit on any host. The Rust `f64` methods
lower to the host libm, or to compiler-builtins' weak symbols depending on
link order, and different libms round differently in the last place, so a
replay recorded on one host could branch differently on another.

## Two properties

1. **Same bits on every supported host.** Each kernel is a fixed sequence of
   operations whose results IEEE 754 specifies exactly: binary64 `+ - * /` and
   `sqrt`, integer and bit manipulation, and fused multiply-add through the
   kernel's FMA backend. Rust never contracts `a * b + c` into an FMA and never
   reassociates floating-point expressions, so the sequence written is the
   sequence executed. This property does not rely on the kernels being
   correctly rounded.
2. **Correct rounding.** The kernels are ports of CORE-MATH's binary64
   implementations, which certify the rounding of every result. Correct
   rounding has one valid answer, so it also matches any other correctly
   rounded libm, and replacing the implementation with another correct one
   would not change replays. Two qualifications:
   - `pow` and `atan2` end in a 256-bit or 192-bit phase whose final rounding
     test could, in principle, fail; upstream then aborts. No binary64 input
     is known to get there (CORE-MATH's worst-case files pass). The port
     rounds the high-precision approximation instead, which keeps property 1
     but could be off by one unit in the last place. A later correction of
     such a case would be replay-visible. Test builds keep both tests and
     record when one fails, and every kernel call the golden and oracle tests
     make (`crmath::tests::oracle`, `Func::port`) fails on that record, so a
     covered input that reaches the gap surfaces as a witness even when its
     result happens to be right. A higher-precision fallback (a Ziv loop past
     the final phase) would make the rounding unconditional and was not
     built: no witness motivates it, and building it on libbeef would leave
     the oracle unable to check it independently.
   - `math.log(x, base)` for a base other than 10 is `ln(x) / ln(base)`, each
     logarithm correctly rounded and the quotient rounded once more.

## FMA

The FMA every kernel uses must be the correctly rounded IEEE operation
everywhere, since CORE-MATH's error analysis depends on it:

- x86/x86_64: the `vfmadd` instruction, chosen at compile time when the build
  targets FMA and otherwise after run-time CPU detection (std caches it);
- aarch64: `f64::mul_add`, which always lowers to `fmadd` there;
- elsewhere, and on x86 CPUs without FMA: `crmath::soft_fma`, an integer
  implementation.

All of these return the same bits, so the choice never reaches results.
`f64::mul_add` is not used where it could become a library call: the `fma`
symbol it would reach may be compiler-builtins' generic one, which is not
correctly rounded (rust-lang/compiler-builtins issue 1353).

Each elementary kernel selects its backend once at entry, not per operation.
A macro instantiates one source body per backend, shared floating-point
helpers included: a software instance on `soft_fma` everywhere, and a
hardware instance on x86 and aarch64. The entry point takes the hardware
instance when the check above allows it. On x86 every hardware helper carries
the FMA target feature, so the instruction inlines throughout the kernel
without a CPU check per operation. `crmath::fma`, the per-call dispatcher,
exists only in test builds.

## Supported hosts

Binary64 arithmetic exactly as IEEE 754 specifies, with gradual underflow and
the default floating-point environment (round to nearest, no flush-to-zero or
denormals-are-zero, exceptions masked). Rust assumes the same environment.
On x86_64 and aarch64 dellingr reads the thread's control register at its
entry points and refuses anything else (`src/fp_env.rs`;
`docs/determinism.md`, "Floating-point environment"). x87-only targets (32-bit
x86 without SSE2) evaluate with excess range and are not supported; `src/lib.rs`
refuses to compile for them. NaN sign and payload bits
are not part of the guarantee: they never affect a non-NaN result, every NaN is
treated as quiet (so `pow(NaN, 0)` and `pow(1, NaN)` are 1 whatever the
NaN's bits), and the VM never lets a script or the host observe them (the
host reads every NaN as one canonical NaN; `docs/determinism.md`, "Number
rendering").

## Porting conventions

- The port is literal: C unsigned arithmetic becomes wrapping arithmetic,
  shifts that C leaves undefined at the limb width are made total, and every
  `__builtin_fma` becomes a call to `fma`, which each kernel instance binds
  to its backend.
- Departures from the literal port:
  - Both wide phases of `pow` and tangent use `round_wide` to round once
    to binary64, including signed underflow and overflow. The guard bit
    lies in the high limb even at half the smallest subnormal. All bits
    strictly below it, including every lower limb, contribute to sticky.
    Tangent subtracts one from its exponent because its binary point
    precedes the leading bit. Its fast reducer normalises both limbs
    together so the second term always starts after 53 bits, even when
    the high limb is zero.
  - The accurate paths of `log` and `log10` add with `v1::add_dint`, which
    keeps the fractional part of the smaller operand through the addition
    and any cancellation, then rounds the normalised sum once to 128
    significant bits, nearest even. The error is at most half an ulp of the
    exact sum. Upstream increments the smaller significand before aligning
    it, which misrounds and can wrap an all-ones operand to zero. In unit
    test builds every such addition is checked against exact integer
    arithmetic.
  - Subtraction across adjacent binades can expose the bit lost to
    alignment. The high-limb sum in `pow` restores it when cancellation
    requires a left shift. The full 128-bit sum shared by `pow` and
    tangent and the 256-bit sum in `pow` also handle a provisional
    difference of exactly one leading bit with a discarded half unit.
    The exact difference is then in the binade below. This includes
    subtracting half of an all-ones significand from itself, where
    Sterbenz's lemma guarantees exact subtraction.
  - Bit-identical simplification: pow's exactness predicate (upstream
    `is_exact`) is narrowed to the one case its only reader, `exact_pow`,
    consults (positive non-integer y, x not a power of two) and evaluated
    there rather than up front. The branches dropped produced values nothing
    read; the doc comment on `is_exact_root` has the argument. Likewise the
    phase-3 branch for x^y very close to 1 returns `1.0` where upstream
    returns `1.0 +- 2^-100`, the same binary64 value in round to nearest.
  - Domain and sentinel safeguards in `pow`: |y| < 2^-969 and x = 1 are
    decided before phase 1 (the result is 1 with the sign), and so is
    |y| >= 2^1014 (overflow or underflow), which kept `exp_2`'s overflow
    sentinel out of the later phases; phase 2 returns infinity on that
    sentinel, `exact_pow` rejects scale factors outside the binary64 range
    before converting them to an integer, and `dint_tod` and `qint_tod` keep
    the sign on overflow. The input that panicked dev builds before these
    guards (x = 0x1.62a88613629b6p+678, y = 2^1014) is pinned in the golden
    file.
  - For tiny positive-x ratios, `atan2` recovers dyadic quotients exactly
    before nudging the magnitude toward zero. The two-unit subtraction
    propagates the low limb's borrow through the upper 128 bits and keeps
    the significand normalized. For non-dyadic ratios the rounding check
    includes the wide division error.
  - Certification window: pow's phase-3 near-boundary test accepts tails 1
    to 60 units below a boundary, where upstream's expression accepts 60 to
    120; the error bound is 60 units, so the port's window is the one the
    bound calls for. This changes which tails are treated as certified.
  - The final aborts of `pow` and `atan2` round instead (see "Two
    properties").
- Hex float literals are written as `h!("0x1.921fb54442d18p+0")`, evaluated at
  compile time by `crmath::hf`, which rejects any literal that is not exactly
  representable.
- The constant tables in `src/crmath/tables/` are generated from the upstream
  C sources by `scripts/crmath_tables.py` and are not edited by hand. Run
  `python3 scripts/crmath_tables.py --check` after regenerating, to verify the
  pinned upstream commit and source files, the table registry, and every
  generated table byte for byte (a manual command, not part of `brokkr
  check`). `--generate` rewrites the tables from that same pinned checkout,
  recreating missing outputs and rejecting unexpected Rust files. Each
  replacement is atomic. After an interruption, rerun generation to finish
  the set before checking it.
  Only the source files the registry names are checked. Where upstream
  carries identical copies of a table in several files, the registry names
  one: `cos` uses `sin.c`'s tables and helpers (upstream `cos.c` copies
  them), and the older double-double trig tables come from `tan.c`. The
  other copies are not compared.
  `reference/core-math-pin.toml` single-sources the commit, clone URL and
  reviewed table SHA-256 digests. The ordinary, checkout-free
  `crmath-table-pins` pre-clippy script check runs
  `python3 scripts/crmath_tables.py --check-pins` (Python 3.11 or later).
  An intentional table update must review and update those digests alongside
  regeneration; the generator does not rewrite the manifest.
- Directed rounding, `errno`, exception flags and upstream's exception-flag
  save/restore are removed; only round-to-nearest is implemented.
- The upstream commit and clone URL are in `reference/core-math-pin.toml`;
  licence notices are in `src/crmath/LICENSE-CORE-MATH`.

## Tests

- `crmath::tests::fma`: `soft_fma` against the hardware instruction and
  against exact big-float arithmetic, including the tie and overflow shapes
  that broke compiler-builtins.
- `crmath::tests::limbs` and the kernel unit tests compare wide sums,
  products and conversions with exact dyadic arithmetic. They check each
  operation at its own precision and error bound. Synthetic operands
  exercise the helpers' domains, including cancellation that the small
  arguments of the `pow` polynomials exclude from their high-limb sums.
  They establish no claim about which operands a binary64 input reaches.
  In test builds both FMA backends also check each wide `pow` certification
  decision they reach against the unshifted integer tail.
- `crmath::tests::rng` supplies two distributions. `finite` rejects
  nonfinite bit patterns from uniform 64-bit draws. `in_range` scales and
  offsets a uniform 53-bit fraction in [0, 1). Rounding can include the
  upper endpoint, and the grid can skip many representable values.
- `crmath::tests::golden`: `tests/fixtures/crmath_golden.txt` pins special
  values, random inputs and a sample of CORE-MATH's worst cases for every
  kernel. Each line is checked under every FMA path the host can run. The
  same file has to pass on every supported host; it is the cross-platform
  guarantee in executable form. These forced paths go through test-only
  dispatch hooks, so the integration test `library::crmath_golden` also runs
  every line through the shipped build: `math` functions and `^` from a
  script. Both run in the dev sweeps and, optimized, in the `release-goldens`
  check shape.
- `crmath::tests::oracle`: an interval Ziv procedure over `libbeef` in
  directed rounding, which certifies the expected values. It reports an error
  instead of guessing if its explicit Ziv loop exceeds its 4096-bit precision
  cap. This cap does not constrain precision escalation internal to a
  `libbeef` primitive. Each function except `log10` is a single `libbeef`
  primitive (`pow` included), so the oracle depends on `libbeef` 0.1.2 or
  later, where those primitives are correct at every precision and argument.
  The `regenerate_crmath_golden` example certifies the golden inputs and
  writes changed bytes to an explicit output path:
  `brokkr run --release regenerate_crmath_golden -- tests/fixtures/crmath_golden.txt`.
  Long oracle sweeps and checkout-dependent checks in `crmath::tests::golden`
  require the explicit `crmath-sweeps` feature, which the release
  `crmath-oracle` check shape enables. `brokkr check` runs only
  `golden_matches_oracle` there: it re-certifies every golden row and needs
  no checkout. `brokkr check --gate` runs all of them in `release-oracle`.
  Run individual tests with `brokkr test <name> --sweep crmath-oracle`.
  The worst-case sweeps read the checkout under `research/core-math`.
  The checkout must be the upstream commit in `reference/core-math-pin.toml`,
  the one the port was taken at (which the golden file's header also names).
  The reader pins each function's parsed input
  count and a digest of those inputs, so the sweeps, the regeneration and
  the cheaper `core_math_corpus_matches_pin` fail on a missing,
  damaged or different corpus instead of testing other inputs; nothing
  else about the checkout is verified. The worst-case files are read to the
  values CORE-MATH's own checkers get from `%la`: a trailing annotation after
  the number is ignored and a hex literal is rounded to nearest binary64, so
  pow's inexact subnormal bases test their rounded value. The reader covers
  the shapes those files use, not all of `%la`; a line it cannot read fails
  the sweep rather than being skipped.
