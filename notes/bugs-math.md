# Math kernel, generator and random stream defects

1. An entry is removed entirely when completely resolved. No historical record
   stays here.
2. Stable IDs never change and are never reused; removal leaves a gap.
3. An entry adjudicated against, verified incorrect, or whose outcome is that no
   action is taken owes comments at the code sites it names - and, where the
   claim touches a documented contract, the relevant `reference/` or `docs/`
   page - before the entry is removed, so the finding is not hunted again.
4. Once all findings are resolved, the file gets deleted.
5. Finding IDs are never written into the code or other documents. They are
   stable only until this document is drained; the next hunt writes new ones,
   and they are never deduplicated through git history. Carry the context
   inline instead.

The hunters read the source at bb6b4c9 and did not build or run the VM, its
tests or its benchmarks. Every reproduction and expected value is derived from
the code unless an entry says otherwise. An entry reported from several scopes
carries each hunter's account.

The math hunter also ran both read-only generator checks (they passed) and
worked the numeric witnesses with integer and rational arithmetic. It has no
example of a wrong final Lua result: the kernel entries concern intermediate
helpers.

## MATH-001 - atan2 subtracts the wrong quantity in its tiny-ratio path

Scopes: `math`; in the performance hunt, `math`.

### Account from `math`

**Reachable intermediate defect.** In `src/crmath/atan2.rs`, `atan2_accurate` says it nudges the 192-bit ratio toward zero by two low-limb units. It subtracts 2 from `z.l`, then tests the *new* low limb for `< 2`. It then tests the new middle limb for `< 1` regardless of whether the low subtraction borrowed. A borrow depends on the old limb and the incoming borrow. The code gets both decisions wrong. The pinned upstream C has the same sequence.

Take `u = f64::from_bits(1)` and call `atan2(3*u, 2.0)`, also available as two-argument math.atan. The exponent gap forces the accurate path. The rounded quotient is 2*u and its fused residual is u, so the exact-quotient shortcut does not run. Multiplication by the exact reciprocal 1/2 gives the following Tint at exponent -1073, with limbs shown high to low.

| Stage | h | m | l |
| --- | --- | --- | --- |
| Exact ratio | c000000000000000 | 0000000000000000 | 0000000000000000 |
| Subtract two correctly | bfffffffffffffff | ffffffffffffffff | fffffffffffffffe |
| Actual | bfffffffffffffff | 0000000000000000 | fffffffffffffffe |

The discrepancy is `(2^64 - 1) * 2^64` low-limb units. This invalidates the stated scale of the perturbation and makes the one-unit bound passed to `tint_tod` unsuitable as a bound on the error relative to the intended perturbed value. That function tests the tail before shifting for subnormals. Both values in this example still round to u, the correct side of the midpoint. A final-bits golden alone cannot catch this.

Use chained `overflowing_sub` results and test the limbs directly, including low limbs 0, 1, 2 and 3 with middle limbs 0 and 1. Keep a separate end-to-end midpoint test for both signs. Review the tiny-ratio rounding argument independently of the upstream implementation. Any changed Lua bits would affect replays.

### Account from `math` (performance hunt)

#### Correctness finding unrelated to throughput

The small-ratio nudge in `atan2_accurate` says it subtracts two from h:m:l. It subtracts two from l, tests the **new** l < 2 to decrement m, then tests the **new** m < 1 to decrement h regardless of the first borrow. Those are not multiword subtraction predicates. For example starting with h:0:0 the code produces (h-1):0:(2^64-2). Exact subtraction gives (h-1):(2^64-1):(2^64-2). Starting with h:1:2 it spuriously borrows twice. The other subtraction in `add_tint` explicitly tests wrap against the original word.

A concrete branch test to derive by hand uses u = 2^-1074, y=3u, x=2. The binary64 t rounds to 2u, the residual is u, and the exact wide quotient is 1.5u with zero trailing limbs. The nudge should place it just below the midpoint. Both word patterns above can still round down to u. This example exposes the internal discrepancy, **not a demonstrated wrong binary64 answer**. Check whether the intended operation is only to place the approximation on a particular side under a proved restriction on reachable limbs. Otherwise use overflowing_sub on l and propagate only its borrow through m and h, checking normalization and the err argument to tint_tod. Test exact dyadics, halfway subnormals and nonzero low limbs against the oracle before changing anything. A result correction must be disclosed separately.

## MATH-002 - The final pow converter does not round subnormals to nearest even

Scope: `math`.

**Definite helper error, no demonstrated Lua input.** `src/crmath/qint.rs` specifies nearest-even for both `subnormalize_qint` and `qint_tod`. For a shift of s bits the round bit is bit s-1 and sticky must cover the low s-1 bits and all lower limbs. The mask `!0u64 >> s` selects the low 64-s bits. It can count the round bit itself or miss real sticky bits.

Two positive normalized Qint inputs with hl, lh and ll all zero suffice. Results are raw binary64 bits.

| ex | hh | s | Expected | Actual |
| --- | --- | --- | --- | --- |
| -1023 | 8000000000000800 | 12 | 0008000000000000 | 0008000000000001 |
| -1073 | b000000000000000 | 62 | 0000000000000003 | 0000000000000002 |

The first has an even retained integer and an exact half. The mask includes bit 11 and forces an increment. The second is 2.75 smallest-subnormal units. Bit 60 is sticky but the mask keeps only bits 0 and 1, so it treats 2.75 as a tie at 2.5. The sign mirrors both failures.

This converter is used in phase 3 of `src/crmath/pow.rs`, including the fallback described as rounding the high-precision approximation. Phase 2, exact-power detection and the distribution of phase-3 tails restrict what actually reaches it. The examples establish the conversion error without establishing that any binary64 base and exponent produce these limbs. Do not infer a changed replay from them.

Use the low s-1 bits of hh plus the lower limbs. Prefer a single final conversion to the target grid with explicit guard, sticky and parity, as the phase-2 subnormal converter already does. Test all shifts, both signs, exact ties, just above and below ties, carry into the smallest normal and the half-minimum case. The branches for ex below -1074 late in `qint_tod` are dead after the early return. The analogous branches late in pow's `dint_tod` are dead after its subnormal return.

## MATH-003 - Tangent's wide conversion uses the wrong exponent convention for subnormals

Scope: `math`.

**Internal defect.** `src/crmath/trig_dint.rs` explicitly puts the binary point before the top bit, so its exponent is one higher than pow's for the same value. Its `subnormalize_dint` nevertheless uses pow's cutoff and shift, and the same faulty sticky mask as Qint. A subnormal begins at ex = -1022 here and the shift for a high limb is `-1010 - ex`. The code skips that first binade and otherwise shifts one bit too little. The subsequent floating-point scaling can double round.

For positive `hi = 0x8000000000000801`, `lo = 0`, `ex = -1022`, the exact value in smallest-subnormal units is `2^51 + 1/2 + 1/4096`. Expected bits are `0008000000000001`. The helper skips subnormalization, rounds the significand to `1 + 2^-52` and multiplies by `2^-1023`, leaving an exact tie that goes down to `0008000000000000`. At ex = -1075 it even shifts a u64 by 64 before the later underflow handling, which panics with overflow checks. The far overflow branch also replaces a negative result by positive MAX times MAX.

The actual tan kernel handles tiny inputs before this path. I found no evidence that a non-tiny binary64 argument drives the reduced tangent into these extreme ranges. Remove unsupported generality and state and test the normal-range precondition if that is the proved domain. Otherwise convert exactly once with the correct exponent convention. Giving the two exponent conventions distinct types or explicitly translating at one boundary would prevent copying an apparently identical conversion between them. The header of `dint.rs` still lists cos as a v2 user although the current cosine uses the sine fixed-point machinery.

## MATH-004 - Logarithm limb alignment can drop an entire nonzero operand

Scope: `math`.

**Internal defect.** In `src/crmath/dint.rs`, v1 `add_dint` labels its alignment step "Round to nearest". For shift s it adds the single bit at s-1 to the unshifted significand and then shifts. A one at unit position is not the rounding increment at position s. For example, with s = 3 and discarded bits 101, adding one changes them to 110 and truncation still rounds down. At s = 128 the aligned operand becomes zero unconditionally.

More seriously, let the first operand be positive 1 (ex 0, significand `1 << 127`) and the second negative with ex -1 and both limbs all ones. The exact sum is `2^-128`. At shift one the rounding addition wraps the entire second significand to zero, and the routine returns 1. The first case shows incorrect rounding even without overflow. The second shows why just adding a different constant before the shift is insufficient. Preserve the carry and cancellation information, or implement alignment and renormalization in a wider exact intermediate before rounding.

This is the v1 arithmetic used by the accurate ln and log10 paths. I have no input showing those polynomials generate the all-ones operand. The public rounding claim needs the relevant error bound on the actual intermediate domain. Test that bound against exact integer arithmetic independently of the final log goldens.

## MATH-005 - trig_dint::set_dd loses eleven bits of scale in its low-only branch

Scope: `math`.

**Internal defect, probably outside the reducer's reachable range.** `trig_dint::set_dd` promises the truncated double-double expansion of `c1/2^64 + c0/2^128`. For `c1 = 0` and `c0 = 0x8000000000000001`, the two terms are exactly `2^-65` and `2^-128`. In the low-only branch f is 958 and g is 10. The low result uses biased exponent `f - 64 - g = 884`, giving `2^-139`. After extracting 53 bits the offset should be 53. The ordinary nonzero-high branch already uses that offset. The range-reduction comments give a worst-case leading-zero bound for large inputs that makes the low-only case suspect as dead code. Prove and encode that invariant or test the low-only branch directly.

## MATH-006 - crmath_tables.py mishandles some initializers, missing outputs and interrupted writes

Scope: `math`.

**Generator edge cases and partial failure.** `scripts/crmath_tables.py` advertises standalone specs. Both `dims` and `render` classify a group of strings starting with dots as a struct, so the valid f64 initializer `{.5, .25}` fails splitting on a missing equals sign despite scalar support for leading dots. A decimal `1e-3` also fails the mandatory-dot pattern. The registered files passed. In generation mode the exact output inventory check runs before writing, so a missing generated file prevents regenerating it. All translations finish before writes, but `write_if_changed` writes destinations directly in sequence. An interrupted write can leave a truncated file or mixed generations. The two checks detect drift afterwards. Make the inventory check strict in verification mode, allow generation to recreate missing outputs, and stage complete files before replacement. No atomic batch guarantee is currently documented.

## MATH-007 - The unbiased random range claim is too broad, and an example names a missing constant

Scopes: `math`; in the performance hunt, `math`.

### Account from `math`

**RNG distribution wording.** `random_range_i64` removes modulo bias among accepted raw words and gives equal counts over a full cycle of accepted words at a fixed span. The unqualified "unbiased" in `math.rs` should not be interpreted as an exactly uniform first draw over all seeds. For span 3 exactly raw zero is rejected. Seed `0x61c8864680b583eb` takes the state to zero, then draws seed zero's first word `0xe220a8397b1dcdaf`, residue 1. Every accepted residue has the same count before that retry, which adds one seed to residue 1. This follows from the documented bijection and dependence of successive draws. It is separate from the already acknowledged rounding above 2^53. Keep the stream. Also replace the nonexistent `math.mininteger` in the rejection example with `-2^63`.

### Account from `math` (performance hunt)

Two surprises. The RNG comment suggests math.mininteger for a worst-case span, yet `MATH_CONSTANTS` installs only pi and huge. The interval [-2^63,0] is available numerically. Also `bench/library_leaves.lua` uses random(1), which exercises neither SplitMix nor a single remainder. It cannot decide this redesign.

## MATH-008 - Moves documented as allocation-free can grow the stack

Scope: `math`.

**Floating-point entry documentation.** `docs/determinism.md` and `State::check_poisoned` say the exempt moves run no heap allocation. A new raw State starts with a 256-slot Vec. `set_top(1000)` uses only the poison check, then `resize_stack` grows the Vec. Repeated `push_number` can do the same. The stack backing allocation is distinct from allocating a Lua GC object. Clarify the wording and the comment in `tests/integration/host/float_environment.rs` about allocating pushes. This is consistent with the separate allocator assumption and gives no reason to add a register read on each push. The comment on `check_usable` also says library calls redundantly recheck even though `host_code_active` explicitly skips that read.

## MATH-009 - docs/determinism.md overstates which math sweeps run optimized

Scope: `math`.

**Coverage wording.** The broad statement in `docs/determinism.md` about every sweep and golden running optimized and unoptimized overstates the configured gate. `brokkr.toml` enables the long math sweeps for linting and selects only `golden_matches_oracle` in the release oracle test shape. The forced and production golden tests do have dev and release coverage. The detailed distinction in `reference/deterministic-math.md` is useful. The symbol check also only sees names retained in the CLI, as that reference already explains.

## MATH-010 - The math test input generators are described inaccurately

Scope: `math`.

**Test input descriptions.** `src/crmath/tests/rng.rs::in_range` maps a 53-bit uniform fraction affinely. It cannot sample uniformly among binary64 bit patterns in the interval. On [-1,1) its nonzero magnitudes are at least 2^-52. Even the half-open bound is not general. For lo = 1 and hi = the next double, u greater than 1/2 rounds the output to hi. The separate finite-bit sampler helps coverage. Describe the two distributions accurately.

## MATH-011 - No direct exact-arithmetic tests cover the limb operations that decide rounding

Scope: `math`.

The largest testing opportunity is to complement the end-to-end oracle with direct exact-arithmetic checks of the small number of limb operations that decide rounding and certification. Generate inputs around carries, borrows, exact cancellation, limb-width shifts, and every normal/subnormal transition. Distinguish tests over the helper's declared domain from instrumented evidence that a real kernel reaches a combination. The current final-bit checks and uncertified-rounding flags cannot establish the validity of the arithmetic used to decide whether to raise the flag. Preserve the independent oracle and both FMA paths when revising those internals.
