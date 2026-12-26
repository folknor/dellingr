# Performance record

Each measurement records the commit, host and Cargo profile. Compare runs
within the same profile, whether they come from the current `brokkr bench`
script benches or the historical `brokkr dellingr` command. Historical stored
results retained the same workload names across profile changes.

## Build profiles

Until 0779c08 the repository's `[profile.release]` set fat LTO and one
codegen unit, and every release benchmark, envelope figure and README timing
taken before then is under that profile. Since the change after 0779c08 the
repository sets no release overrides, so release means Cargo's default
release profile (opt-level 3, thin-local LTO, 16 codegen units), the profile
an embedder most likely builds dellingr under. See reference/native-calls.md
("Current native bytes per level") for the probe and dated measurements.
"Native stack frames and cycles" below tracks the largest measured cycle
across both profiles.

## Default string sort and raw shifts: where they stand, 2026-12-26

This section states the outcome of the dated sections below it, down to
"Unary math and raw table operations". They record the rounds in reverse
order. Commits named there as reverted or superseded are history. All
figures are from bygg, release.

**The string sort is the form of bd63f5a.** `table.sort` without a
comparator, on a range that holds only strings, does the following:

1. It finds the bytes every string shares and skips them if there are at
   least four.
2. It takes the next four bytes of each of the first 64 strings as a word
   and counts repeats.
3. With fewer than 16 repeats it sorts on cached words. Each key is a
   four-byte word and a source slot. Equal words look up and compare both
   strings.
4. With 16 repeats or more it sorts on byte slices, resolved once per
   string and carried with the value.

Every form runs the same heap sort and gives the same order. The baseline
is 0b48ebb, the last commit before 383e208 made the sort look up both
strings at every comparison and doubled its time. 0b48ebb also sorted on
slices resolved once, without skipping a shared prefix. The table gives
the median paired wall change over 15 pairs, five alignment recipes, with
the finite meter, the one the game uses. Negative is faster. 3d0f877 is
the alternative that was turned down: cached words refined by a rank for
each distinct word, up to eight of them.

| Workload | Input | bd63f5a, kept | 3d0f877 |
|---|---|---:|---:|
| sort | numbers, and short strings | -29.2% | -30.1% |
| prefix_sort | one long shared prefix | -37.2% | -37.8% |
| diverse_sort | names with distinct starts | -19.5% | -21.6% |
| string_sort | short strings | -2.3% | -5.2% |
| group_sort | names in two families | +0.1% | -3.2% |
| nine_sort | names in nine families | +0.2% | +63.0% |
| sort_proxy | numbers through metamethods | +0.3% | +0.4% |

**Why this form.** 3d0f877 is 1% to 4% faster than bd63f5a wherever its
ranks or words suffice, and over 60% slower than the baseline from the
ninth family on. That loss is in the changed code, held in every pair
under every recipe, and nine kinds of names in one table is an ordinary
input. Sampling has no such step at nine families.

**The sort_proxy result does not decide it.** The plain build of bd63f5a
lost all 16 matched wall pairs on sort_proxy, by about 5%. The workload
never enters the string sort. The five-launch controls ran the same
binary, by artifact hash, with the same arguments, and took 3006 to 3053
ms, where the matched medians were 3154 to 3173 ms for it and 2999 to
3013 ms for 0b48ebb. One binary spans most of the difference, so the
loss is not a fixed property of the code.
What separates the two groups of runs is unknown. The controls had no
baseline arm, so they do not show parity either. Nor does going back
clear the bar of no loss on any workload: 3d0f877 won only 2 of the same
16 pairs against 0b48ebb, with repeat medians 1.4% and 1.9% higher.

**Known limits of the string sort, none of them timed:**

- The sample is the front of the table. A table already in name order puts
  equal starts together, so it can take slices where words would do. That
  gives up some or all of the gain of the words. The all-slices e0a8fe9
  ran 1% to 4% slower than 0b48ebb on the inputs it lost.
- A varied front followed by large families selects words. Each tie then
  looks up both strings, as on nine_sort under 3d0f877.
- 16 repeats need at least 17 strings, and more with more families: the
  first 24 names of nine_sort have 15. Smaller tables always use words,
  even if every pair ties. Every string probe sorts 2,000 strings, so
  nothing here prices small tables.

A change to the sample or its threshold needs all seven sort workloads
again under every recipe, plus probes for the input it targets.

**Raw positional shifts keep a loss.** `table.insert` and `table.remove`
in the middle of a raw table were last measured at bb7147f, on raw_shift.
They took 4.1% longer than 0b48ebb in count and 3.7% in finite on the
plain build, and 1.1% to 9.0% across recipe medians, slower in every pair.
The comparison spans every change between the two commits. It does not say
which of them costs the time, or how much of it correct charging needs.

## Sampling string sort keys, 2026-12-26

On bygg, release, all arms built from commits. Three interleaved
rounds with one launch per cell on wall (5ed0b7dd) and under all five
alignment recipes (c10fcd14). Five more interleaved wall rounds on
sort_proxy and string_sort (a6be04ec) check the two borderline results.

**Keep bd63f5a.** The fallback fixes nine groups and keeps the two
group case near parity. The section above gives the reason for the
choice. On sort_proxy the default build lost all 16 wall and WARM pairs
against both 0b48ebb and 3d0f877 across the two wall invocations. Against
0b48ebb the repeat medians rose 5.3% in count and 5.0% in finite. Against
3d0f877 they rose 3.8% and 3.0%. The none recipe lost all six pairs
against both references. It injects no flags and ran the same bd63f5a
artifact, so it repeats the default result and adds no second build.

This proxy sorts numbers through metamethods and never runs the string
selector. The loss changes direction with layout. Across all recipes
the median paired difference against 0b48ebb was only +0.03% in count
and +0.34% in finite, with 11 of 30 pairs won. The five-launch controls
at bd63f5a, taken before the matched runs, ran the same artifact
(f5cc43c2) with the same arguments. Their medians were 3019.6 and 3031.2
ms, about 4% to 5% below the matched ones. The result repeats in matched
comparisons and is absent from the controls, so build layout alone does
not explain it either. The cause is not established.

Short strings also gave back much of the earlier gain. Against 0b48ebb
they won 26/30 layout wall pairs but only 16/30 WARM pairs. Median
paired WARM gains were 0.07% in count and 0.16% in finite. Against
3d0f877 they lost 30/30 on wall and 29/30 on WARM. The five-round
repeat won 7/10 wall pairs and 3/10 WARM pairs against 0b48ebb.
Mixed sort, diverse names and the shared prefix retained clear wins,
each taking all 30 layout pairs on wall and WARM against 0b48ebb.
A 13.5% spread in one count diverse_sort cell on plain wall did not
change the direction of the historical comparison.

**What 3d0f877 costs.** When a ninth distinct word stops
group refinement, comparisons within each family still tie. On
nine_sort, 3d0f877 lost all 30 layout pairs against 0b48ebb on both
wall and WARM. Wall medians were 61.3% to 65.2% higher in count and
61.3% to 66.1% higher in finite. The sampled sort beat its parent in
all 30 pairs on both measures. On two groups the ranks of 3d0f877 won
every layout wall pair against 0b48ebb, a gain of about 3% that bd63f5a
gives up. Both group probes stay: they were written for the two sides of
the group limit, which the header of nine_sort still names, and now
check two degrees of repetition on the slice path.

### Paired wall differences against 0b48ebb on bygg

Median percentage change over 15 pairs per meter across the five
alignment recipes. Negative is faster. Wins count faster pairs for
bd63f5a against 0b48ebb, out of 15.

| Workload | Meter | 3d0f877 | bd63f5a | Wall wins | WARM wins |
|---|---|---:|---:|---:|---:|
| diverse_sort | count | -22.20% | -20.05% | 15 | 15 |
| diverse_sort | finite | -21.64% | -19.51% | 15 | 15 |
| group_sort | count | -3.10% | +0.54% | 7 | 6 |
| group_sort | finite | -3.20% | +0.13% | 6 | 7 |
| nine_sort | count | +62.64% | -0.02% | 8 | 7 |
| nine_sort | finite | +62.99% | +0.16% | 7 | 7 |
| prefix_sort | count | -38.17% | -37.45% | 15 | 15 |
| prefix_sort | finite | -37.83% | -37.21% | 15 | 15 |
| sort | count | -30.27% | -28.91% | 15 | 15 |
| sort | finite | -30.09% | -29.22% | 15 | 15 |
| sort_proxy | count | +0.04% | +0.03% | 7 | 7 |
| sort_proxy | finite | +0.42% | +0.34% | 4 | 4 |
| string_sort | count | -3.65% | -1.07% | 11 | 8 |
| string_sort | finite | -5.17% | -2.25% | 15 | 8 |

### Sample bias on bygg at bd63f5a

This is an input calculation, with no timing of reordered inputs.
After the common-prefix skip, sort the first 64 four-byte words and
count equal adjacent pairs. At least 16 repeats select resolved slices.
The counts below use the same generated strings in the registered
order, then in ascending and descending byte order.

| Probe | Original | Ascending | Descending |
|---|---:|---:|---:|
| group_sort | 62 | 63 | 63 |
| nine_sort | 55 | 63 | 63 |
| diverse_sort | 0 | 0 | 0 |
| prefix_sort | 0 | 12 | 7 |
| string_sort and the string half of sort | 0 | 39 | 11 |

Repeatedly sorting a name list can change the path. The short decimal
names illustrate it. Sorting puts strings with the same leading digits
together. A concentrated beginning can select slices even if most
comparisons elsewhere would be decided by the word. That costs a second
buffer, wider swaps and byte comparisons throughout. The earlier
e0a8fe9 measurements on bygg show the risk of losing the cached advantage
on diverse names. They used a different implementation and input order,
so they cannot price this particular mistake.

The count of 16 is absolute. A range of 16 strings or fewer has at most
15 repeats and always uses cached words. The first 24 names of nine_sort
have 15 repeats and use them too. No probe sorts a small table.

Conversely, a diverse beginning followed by a few large families can
select cached words. Each tied comparison then needs two arena lookups.
The nine_sort comparison below shows the cost of those ties at 3d0f877
when its ninth group disabled refinement. It illustrates the downside
but does not time a misleading sample at bd63f5a. No registered probe
forces either misclassification. A new family appended beyond the sample
cannot erase observed ties, but an unrepresentative sample can persist.

### Sampled string sort on bygg, all comparisons

All medians in ms, **bd63f5a / 3d0f877 / 0b48ebb**. Wins in each
column compare bd63f5a with 3d0f877, bd63f5a with 0b48ebb, then 3d0f877
with 0b48ebb. Each count is out of three except the repeat, out of five.
WARM is the repeated-call sidecar span. SETUP includes the standalone
footer. Wall and layout none are separate runs of the same build.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---|---:|---|
| group_sort | count | wall | 642.7 / 622.9 / 636.0 | 0 / 0 / 3 | 246.4 / 242.8 / 245.3 | 0 / 0 / 2 |
| prefix_sort | count | wall | 560.2 / 552.5 / 894.1 | 0 / 3 / 3 | 218.3 / 215.3 / 348.1 | 0 / 3 / 3 |
| string_sort | count | wall | 637.2 / 618.1 / 644.6 | 0 / 3 / 3 | 248.7 / 241.1 / 248.1 | 0 / 1 / 3 |
| sort | count | wall | 1142.0 / 1112.9 / 1620.1 | 0 / 3 / 3 | 444.2 / 434.7 / 628.8 | 0 / 3 / 3 |
| sort_proxy | count | wall | 3157.5 / 3065.8 / 2998.8 | 0 / 0 / 0 | 1239.2 / 1199.5 / 1175.7 | 0 / 0 / 0 |
| nine_sort | count | wall | 661.3 / 1065.2 / 655.8 | 3 / 1 / 0 | 254.3 / 416.2 / 253.2 | 3 / 1 / 0 |
| diverse_sort | count | wall | 513.9 / 498.1 / 642.9 | 1 / 3 / 3 | 200.1 / 193.8 / 246.5 | 1 / 3 / 3 |
| group_sort | finite | wall | 642.1 / 621.7 / 640.4 | 0 / 2 / 3 | 243.8 / 242.7 / 245.7 | 0 / 3 / 3 |
| prefix_sort | finite | wall | 564.1 / 553.0 / 898.3 | 0 / 3 / 3 | 220.3 / 215.0 / 349.6 | 0 / 3 / 3 |
| string_sort | finite | wall | 638.4 / 617.5 / 642.9 | 0 / 3 / 3 | 249.1 / 241.3 / 247.6 | 0 / 1 / 3 |
| sort | finite | wall | 1131.3 / 1116.5 / 1614.9 | 0 / 3 / 3 | 440.7 / 436.9 / 627.8 | 0 / 3 / 3 |
| sort_proxy | finite | wall | 3156.8 / 3050.4 / 3008.3 | 0 / 0 / 0 | 1237.2 / 1195.6 / 1178.9 | 0 / 0 / 0 |
| nine_sort | finite | wall | 658.7 / 1070.0 / 657.7 | 3 / 2 / 0 | 253.8 / 419.0 / 253.1 | 3 / 1 / 0 |
| diverse_sort | finite | wall | 516.5 / 499.6 / 645.7 | 0 / 3 / 3 | 200.4 / 194.2 / 249.7 | 0 / 3 / 3 |
| sort_proxy | count | repeat | 3173.1 / 3055.8 / 3013.4 | 0 / 0 / 1 | 1241.7 / 1198.2 / 1181.3 | 0 / 0 / 1 |
| string_sort | count | repeat | 636.9 / 619.4 / 641.9 | 0 / 4 / 5 | 248.6 / 241.8 / 246.9 | 0 / 1 / 5 |
| sort_proxy | finite | repeat | 3154.0 / 3061.2 / 3003.2 | 0 / 0 / 1 | 1236.0 / 1199.6 / 1177.1 | 0 / 0 / 1 |
| string_sort | finite | repeat | 636.0 / 623.6 / 653.1 | 0 / 3 / 5 | 248.5 / 242.8 / 248.6 | 0 / 2 / 5 |
| group_sort | count | f5 | 643.1 / 627.3 / 645.4 | 0 / 2 / 3 | 246.1 / 245.6 / 246.7 | 1 / 2 / 1 |
| prefix_sort | count | f5 | 561.7 / 554.4 / 902.8 | 1 / 3 / 3 | 219.1 / 216.3 / 352.9 | 1 / 3 / 3 |
| string_sort | count | f5 | 635.3 / 625.4 / 646.5 | 0 / 3 / 3 | 247.5 / 245.4 / 247.8 | 0 / 3 / 3 |
| sort | count | f5 | 1138.1 / 1115.9 / 1610.6 | 0 / 3 / 3 | 445.1 / 436.0 / 626.0 | 0 / 3 / 3 |
| sort_proxy | count | f5 | 3040.4 / 3027.6 / 3029.0 | 1 / 1 / 1 | 1191.4 / 1185.5 / 1184.2 | 0 / 1 / 1 |
| nine_sort | count | f5 | 648.3 / 1073.9 / 658.7 | 3 / 2 / 0 | 248.6 / 419.6 / 252.1 | 3 / 2 / 0 |
| diverse_sort | count | f5 | 517.6 / 502.9 / 646.6 | 0 / 3 / 3 | 200.8 / 195.7 / 248.7 | 0 / 3 / 3 |
| group_sort | finite | f5 | 642.2 / 623.9 / 660.2 | 0 / 2 / 3 | 247.3 / 243.4 / 256.3 | 0 / 2 / 3 |
| prefix_sort | finite | f5 | 565.8 / 554.5 / 891.2 | 0 / 3 / 3 | 221.2 / 216.2 / 347.7 | 0 / 3 / 3 |
| string_sort | finite | f5 | 635.2 / 631.8 / 656.8 | 0 / 3 / 3 | 247.5 / 247.4 / 254.7 | 1 / 3 / 3 |
| sort | finite | f5 | 1122.1 / 1121.7 / 1609.0 | 1 / 3 / 3 | 438.0 / 437.1 / 625.9 | 0 / 3 / 3 |
| sort_proxy | finite | f5 | 3028.7 / 3027.9 / 3015.3 | 2 / 0 / 0 | 1186.8 / 1187.2 / 1182.0 | 2 / 0 / 0 |
| nine_sort | finite | f5 | 654.7 / 1078.7 / 663.7 | 3 / 3 / 0 | 254.1 / 420.9 / 257.3 | 3 / 3 / 0 |
| diverse_sort | finite | f5 | 514.1 / 503.6 / 644.3 | 0 / 3 / 3 | 200.0 / 196.2 / 248.1 | 0 / 3 / 3 |
| group_sort | count | f6 | 652.4 / 627.1 / 638.6 | 0 / 1 / 3 | 251.9 / 244.6 / 245.0 | 0 / 0 / 2 |
| prefix_sort | count | f6 | 560.3 / 557.3 / 894.2 | 1 / 3 / 3 | 218.6 / 217.1 / 349.6 | 1 / 3 / 3 |
| string_sort | count | f6 | 643.3 / 623.2 / 645.5 | 0 / 1 / 3 | 250.8 / 243.3 / 251.8 | 0 / 1 / 3 |
| sort | count | f6 | 1146.6 / 1122.5 / 1610.7 | 0 / 3 / 3 | 447.9 / 438.7 / 624.0 | 0 / 3 / 3 |
| sort_proxy | count | f6 | 3028.6 / 3025.3 / 3040.9 | 1 / 3 / 3 | 1187.5 / 1185.7 / 1192.3 | 1 / 3 / 3 |
| nine_sort | count | f6 | 658.1 / 1079.6 / 656.7 | 3 / 2 / 0 | 252.7 / 421.2 / 253.6 | 3 / 2 / 0 |
| diverse_sort | count | f6 | 512.1 / 502.5 / 642.2 | 0 / 3 / 3 | 198.7 / 195.4 / 247.4 | 0 / 3 / 3 |
| group_sort | finite | f6 | 649.2 / 632.8 / 646.5 | 0 / 1 / 3 | 249.1 / 246.7 / 246.3 | 0 / 1 / 2 |
| prefix_sort | finite | f6 | 561.3 / 555.8 / 890.0 | 0 / 3 / 3 | 219.1 / 216.7 / 347.6 | 0 / 3 / 3 |
| string_sort | finite | f6 | 642.1 / 626.3 / 647.7 | 0 / 3 / 3 | 250.3 / 244.3 / 246.5 | 0 / 0 / 3 |
| sort | finite | f6 | 1148.1 / 1136.5 / 1619.2 | 0 / 3 / 3 | 448.1 / 444.7 / 626.7 | 0 / 3 / 3 |
| sort_proxy | finite | f6 | 3030.7 / 3014.3 / 3045.4 | 0 / 2 / 3 | 1187.4 / 1181.5 / 1194.8 | 0 / 2 / 2 |
| nine_sort | finite | f6 | 647.5 / 1089.4 / 655.8 | 3 / 2 / 0 | 248.6 / 425.1 / 253.8 | 3 / 2 / 0 |
| diverse_sort | finite | f6 | 510.8 / 501.7 / 646.6 | 0 / 3 / 3 | 198.9 / 195.5 / 249.4 | 0 / 3 / 3 |
| group_sort | count | f6l64 | 648.9 / 620.8 / 641.7 | 0 / 2 / 3 | 248.3 / 242.4 / 247.8 | 0 / 2 / 3 |
| prefix_sort | count | f6l64 | 558.3 / 551.9 / 896.1 | 0 / 3 / 3 | 218.1 / 215.1 / 349.0 | 0 / 3 / 3 |
| string_sort | count | f6l64 | 637.1 / 623.3 / 653.1 | 0 / 3 / 3 | 248.7 / 242.7 / 250.6 | 0 / 2 / 3 |
| sort | count | f6l64 | 1142.0 / 1123.1 / 1595.3 | 0 / 3 / 3 | 446.2 / 437.8 / 621.8 | 0 / 3 / 3 |
| sort_proxy | count | f6l64 | 3037.1 / 3047.0 / 3060.0 | 2 / 3 / 2 | 1189.8 / 1193.4 / 1198.9 | 2 / 3 / 2 |
| nine_sort | count | f6l64 | 673.1 / 1073.6 / 661.5 | 3 / 1 / 0 | 255.9 / 418.3 / 253.8 | 3 / 1 / 0 |
| diverse_sort | count | f6l64 | 520.5 / 505.4 / 651.2 | 0 / 3 / 3 | 202.7 / 197.6 / 248.8 | 0 / 3 / 3 |
| group_sort | finite | f6l64 | 652.8 / 624.1 / 650.5 | 0 / 1 / 3 | 250.6 / 243.6 / 249.1 | 0 / 1 / 3 |
| prefix_sort | finite | f6l64 | 558.1 / 553.5 / 898.8 | 0 / 3 / 3 | 217.0 / 216.4 / 350.5 | 0 / 3 / 3 |
| string_sort | finite | f6l64 | 634.1 / 620.4 / 658.2 | 0 / 3 / 3 | 248.2 / 240.4 / 252.2 | 0 / 2 / 3 |
| sort | finite | f6l64 | 1151.5 / 1117.6 / 1596.9 | 0 / 3 / 3 | 447.9 / 437.2 / 620.5 | 0 / 3 / 3 |
| sort_proxy | finite | f6l64 | 3030.5 / 3054.8 / 3065.4 | 2 / 2 / 2 | 1187.6 / 1197.0 / 1200.3 | 2 / 2 / 2 |
| nine_sort | finite | f6l64 | 663.1 / 1070.9 / 664.0 | 3 / 1 / 0 | 254.2 / 417.9 / 255.6 | 3 / 2 / 0 |
| diverse_sort | finite | f6l64 | 519.6 / 508.3 / 645.2 | 0 / 3 / 3 | 202.7 / 197.8 / 246.5 | 0 / 3 / 3 |
| group_sort | count | l64 | 648.3 / 624.6 / 643.1 | 0 / 0 / 3 | 249.9 / 244.5 / 248.9 | 0 / 1 / 2 |
| prefix_sort | count | l64 | 564.0 / 551.0 / 894.1 | 1 / 3 / 3 | 220.3 / 214.7 / 347.0 | 1 / 3 / 3 |
| string_sort | count | l64 | 639.1 / 620.4 / 644.1 | 0 / 3 / 3 | 249.3 / 241.3 / 248.6 | 0 / 1 / 3 |
| sort | count | l64 | 1146.1 / 1123.6 / 1591.5 | 0 / 3 / 3 | 448.4 / 440.3 / 619.7 | 0 / 3 / 3 |
| sort_proxy | count | l64 | 3036.1 / 3031.8 / 3027.0 | 1 / 0 / 1 | 1189.4 / 1187.5 / 1186.1 | 1 / 0 / 2 |
| nine_sort | count | l64 | 664.2 / 1077.2 / 652.0 | 3 / 0 / 0 | 254.7 / 418.5 / 250.8 | 3 / 0 / 0 |
| diverse_sort | count | l64 | 522.1 / 508.9 / 653.5 | 0 / 3 / 3 | 203.1 / 198.0 / 248.1 | 0 / 3 / 3 |
| group_sort | finite | l64 | 649.9 / 624.1 / 646.2 | 0 / 0 / 3 | 248.7 / 242.8 / 248.1 | 0 / 1 / 3 |
| prefix_sort | finite | l64 | 561.1 / 553.0 / 891.5 | 0 / 3 / 3 | 219.1 / 215.9 / 348.0 | 0 / 3 / 3 |
| string_sort | finite | l64 | 644.9 / 622.8 / 654.8 | 0 / 3 / 3 | 252.1 / 242.9 / 249.1 | 0 / 1 / 3 |
| sort | finite | l64 | 1150.1 / 1119.7 / 1587.7 | 0 / 3 / 3 | 449.6 / 436.7 / 617.3 | 0 / 3 / 3 |
| sort_proxy | finite | l64 | 3040.3 / 3051.2 / 3024.5 | 3 / 0 / 0 | 1191.6 / 1188.9 / 1183.7 | 1 / 0 / 0 |
| nine_sort | finite | l64 | 672.8 / 1081.5 / 653.3 | 3 / 0 / 0 | 256.6 / 422.2 / 252.4 | 3 / 0 / 0 |
| diverse_sort | finite | l64 | 522.1 / 507.9 / 642.5 | 0 / 3 / 3 | 203.5 / 197.7 / 247.5 | 0 / 3 / 3 |
| group_sort | count | none | 645.2 / 622.2 / 646.6 | 0 / 2 / 3 | 247.7 / 242.2 / 245.4 | 0 / 1 / 3 |
| prefix_sort | count | none | 565.8 / 552.0 / 893.0 | 0 / 3 / 3 | 220.8 / 215.5 / 349.9 | 0 / 3 / 3 |
| string_sort | count | none | 647.9 / 618.3 / 641.0 | 0 / 1 / 3 | 253.6 / 241.2 / 245.1 | 0 / 1 / 3 |
| sort | count | none | 1127.6 / 1113.6 / 1618.0 | 1 / 3 / 3 | 442.0 / 435.9 / 630.6 | 1 / 3 / 3 |
| sort_proxy | count | none | 3167.3 / 3037.2 / 3005.4 | 0 / 0 / 0 | 1240.0 / 1190.2 / 1172.2 | 0 / 0 / 0 |
| nine_sort | count | none | 657.7 / 1067.1 / 661.4 | 3 / 3 / 0 | 252.7 / 416.3 / 252.6 | 3 / 2 / 0 |
| diverse_sort | count | none | 516.7 / 496.1 / 638.3 | 0 / 3 / 3 | 200.9 / 193.2 / 246.0 | 0 / 3 / 3 |
| group_sort | finite | none | 643.3 / 621.8 / 642.6 | 0 / 2 / 3 | 248.1 / 242.5 / 247.2 | 0 / 2 / 3 |
| prefix_sort | finite | none | 560.8 / 549.9 / 899.0 | 0 / 3 / 3 | 218.6 / 214.9 / 350.0 | 0 / 3 / 3 |
| string_sort | finite | none | 638.6 / 616.4 / 652.2 | 0 / 3 / 3 | 249.3 / 240.8 / 249.6 | 0 / 2 / 3 |
| sort | finite | none | 1133.2 / 1102.2 / 1610.3 | 0 / 3 / 3 | 446.2 / 430.3 / 626.4 | 0 / 3 / 3 |
| sort_proxy | finite | none | 3150.0 / 3063.1 / 2994.2 | 0 / 0 / 0 | 1234.7 / 1196.7 / 1173.6 | 0 / 0 / 0 |
| nine_sort | finite | none | 660.5 / 1066.0 / 655.1 | 3 / 1 / 0 | 255.0 / 416.2 / 249.6 | 3 / 0 / 0 |
| diverse_sort | finite | none | 516.0 / 499.5 / 636.9 | 0 / 3 / 3 | 200.4 / 194.0 / 245.0 | 0 / 3 / 3 |

### Five-launch controls for the sampled sort on bygg

Release, median (minimum to maximum) in ms.

| Commit | Workload | Meter | Wall | WARM | Run |
|---|---|---|---|---|---|
| bd63f5a | group_sort | count | 643.4 (639.0 to 663.2) | 247.9 (244.9 to 251.5) | d041b2dd |
| bd63f5a | prefix_sort | count | 562.1 (561.8 to 569.8) | 219.3 (219.1 to 222.4) | 25b6e5eb |
| bd63f5a | string_sort | count | 646.7 (636.4 to 648.0) | 252.4 (248.2 to 253.9) | ce674722 |
| bd63f5a | sort | count | 1126.9 (1122.9 to 1135.5) | 439.1 (437.6 to 441.6) | 4474e5a5 |
| bd63f5a | sort_proxy | count | 3019.6 (3009.2 to 3020.3) | 1182.7 (1180.3 to 1183.9) | a802a6b2 |
| bd63f5a | nine_sort | count | 659.1 (653.4 to 670.3) | 254.8 (250.7 to 257.7) | c34ecef9 |
| bd63f5a | diverse_sort | count | 514.1 (513.3 to 519.3) | 199.8 (199.3 to 202.2) | 19de1c96 |
| bd63f5a | group_sort | finite | 648.0 (643.1 to 648.2) | 248.1 (245.6 to 249.7) | 223fc02d |
| bd63f5a | prefix_sort | finite | 562.0 (560.3 to 564.3) | 219.4 (218.2 to 220.2) | 85816d62 |
| bd63f5a | string_sort | finite | 643.5 (636.2 to 648.7) | 252.2 (248.1 to 253.7) | 6c96c469 |
| bd63f5a | sort | finite | 1127.9 (1122.9 to 1133.6) | 440.4 (438.1 to 446.5) | 5efafce7 |
| bd63f5a | sort_proxy | finite | 3031.2 (3006.4 to 3052.6) | 1188.3 (1181.8 to 1197.0) | a038fc0b |
| bd63f5a | nine_sort | finite | 664.1 (657.8 to 667.4) | 256.0 (252.1 to 257.9) | 0ebf76bc |
| bd63f5a | diverse_sort | finite | 516.3 (515.0 to 522.7) | 200.6 (200.2 to 202.8) | 1a5e869f |

## Resolved string slices against cached words, 2026-12-26

On bygg, release, three interleaved rounds, one launch per cell, every
arm built with `--commit`. Wall invocation 3300fee1, layout 14a12861.
Plain wall and the none recipe are separate samples. WARM is the
repeated-call span in each sidecar. SETUP includes the standalone
footer. The five-launch controls below measure same-binary spread.

**Revert e0a8fe9.** It removes the group cutoff and takes nine families
back to roughly the speed of 0b48ebb. It also loses to 0b48ebb on
mixed sort in all 30 alignment pairs and on short strings in 29/30,
with the same counts on WARM. Both workloads lost on every recipe
median under both meters. Mixed sort took 1.9% to 4.1% longer in
count and 2.2% to 3.9% longer in finite. Short strings took 1.8% to
2.9% longer in count and 1.0% to 4.0% longer in finite. Individual
differences can fit within launch noise. The repeated direction across
rounds, meters and layouts makes the losses credible. The simpler code
does not meet the baseline requirement.

The mixed workload sorts separate number and string arrays. Short
strings all start with the same byte. The resolved implementation
builds a second buffer for strings, scans for the common prefix and
adjusts every slice when even one byte is shared. These runs measure
the combined change. They cannot attribute the mixed loss to any
individual pass or to a particular backend.

### Change in wall time against 0b48ebb on bygg

Each entry is the median of 15 paired percentages over the five layout
recipes. Negative means faster. The last column is the median of
`100 * (resolved - cached) / baseline` within those same rounds, in
percentage points of baseline time. It can differ from subtracting the
two medians. Positive values show time given back.

| Workload | Meter | Cached 3593f66 | Resolved e0a8fe9 | Change (pp) |
|---|---|---:|---:|---:|
| diverse_sort | count | -22.42% | +0.32% | +22.64 |
| diverse_sort | finite | -21.93% | +0.30% | +22.42 |
| group_sort | count | -3.08% | +0.36% | +3.19 |
| group_sort | finite | -4.37% | +0.15% | +3.58 |
| nine_sort | count | +62.09% | -0.09% | -62.63 |
| nine_sort | finite | +63.52% | -0.38% | -63.73 |
| prefix_sort | count | -38.14% | -25.01% | +13.12 |
| prefix_sort | finite | -37.98% | -24.69% | +13.45 |
| sort | count | -30.50% | +4.04% | +33.73 |
| sort | finite | -30.66% | +2.96% | +33.38 |
| sort_proxy | count | +0.01% | +0.09% | -0.20 |
| sort_proxy | finite | +0.02% | -0.29% | -0.06 |
| string_sort | count | -3.53% | +2.33% | +6.02 |
| string_sort | finite | -3.35% | +1.93% | +5.34 |

Nine groups won every alignment pair against 3593f66 and split 17/30
against 0b48ebb. Two groups split 14/30 against 0b48ebb. Both now use
the same resolved comparison. The two probes still distinguish the
cached implementation's refinement and early exit. Diverse names with
1,998 distinct leading words give back nearly the entire cached gain.
Their small remaining wall differences against 0b48ebb change sign
across recipes. Only the fully shared long prefix retained a large win
against 0b48ebb, in all 30 pairs. Proxy sort uses a different path and
split 16/30 against the parent and 13/30 against 0b48ebb. Within-cell
wall spread reached 15.7% on finite f5 group_sort and 12.5% on count
none sort_proxy. Neither cell forms the basis for the ruling.

### Sort medians and agreement on bygg

Wall and WARM medians in ms are **e0a8fe9 / 3593f66 / 0b48ebb**.
Wins out of three compare resolved with cached, resolved with baseline,
and cached with baseline, in that order.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| group_sort | count | wall | 658.4 / 622.5 / 637.0 | 0 / 0 / 3 | 249.7 / 242.6 / 245.1 | 0 / 0 / 2 |
| prefix_sort | count | wall | 675.0 / 555.5 / 896.3 | 0 / 3 / 3 | 258.7 / 217.5 / 349.9 | 0 / 3 / 3 |
| string_sort | count | wall | 659.0 / 619.7 / 653.4 | 0 / 1 / 3 | 253.8 / 242.0 / 250.1 | 0 / 0 / 3 |
| sort | count | wall | 1662.3 / 1110.4 / 1614.4 | 0 / 0 / 3 | 650.9 / 432.3 / 629.8 | 0 / 0 / 3 |
| sort_proxy | count | wall | 3040.5 / 3026.4 / 3000.9 | 1 / 0 / 0 | 1190.1 / 1187.2 / 1176.5 | 1 / 0 / 0 |
| nine_sort | count | wall | 670.1 / 1073.9 / 660.4 | 3 / 0 / 0 | 256.7 / 419.6 / 252.3 | 3 / 0 / 0 |
| diverse_sort | count | wall | 652.8 / 500.0 / 637.4 | 0 / 0 / 3 | 251.3 / 194.4 / 245.0 | 0 / 0 / 3 |
| group_sort | finite | wall | 647.3 / 620.9 / 641.7 | 0 / 1 / 3 | 247.4 / 242.7 / 246.7 | 0 / 1 / 2 |
| prefix_sort | finite | wall | 678.4 / 550.8 / 897.3 | 0 / 3 / 3 | 262.1 / 215.0 / 349.5 | 0 / 3 / 3 |
| string_sort | finite | wall | 663.7 / 626.0 / 647.6 | 0 / 0 / 3 | 255.2 / 244.7 / 250.0 | 0 / 0 / 3 |
| sort | finite | wall | 1645.6 / 1109.8 / 1609.1 | 0 / 0 / 3 | 637.7 / 434.4 / 627.9 | 0 / 0 / 3 |
| sort_proxy | finite | wall | 3046.5 / 3032.2 / 3003.3 | 1 / 0 / 0 | 1192.1 / 1188.9 / 1177.6 | 1 / 0 / 0 |
| nine_sort | finite | wall | 665.6 / 1072.3 / 660.2 | 3 / 1 / 0 | 255.8 / 419.8 / 252.5 | 3 / 0 / 0 |
| diverse_sort | finite | wall | 655.8 / 498.0 / 643.0 | 0 / 0 / 3 | 251.7 / 194.0 / 247.6 | 0 / 0 / 3 |
| group_sort | count | f5 | 651.7 / 625.3 / 643.8 | 0 / 1 / 3 | 251.0 / 243.7 / 248.9 | 0 / 1 / 3 |
| prefix_sort | count | f5 | 672.2 / 556.3 / 899.3 | 0 / 3 / 3 | 259.1 / 216.7 / 350.5 | 0 / 3 / 3 |
| string_sort | count | f5 | 662.9 / 627.1 / 648.7 | 0 / 0 / 3 | 253.7 / 244.6 / 248.2 | 0 / 0 / 2 |
| sort | count | f5 | 1650.3 / 1112.7 / 1620.0 | 0 / 0 / 3 | 643.4 / 436.8 / 626.5 | 0 / 0 / 3 |
| sort_proxy | count | f5 | 3026.7 / 3024.9 / 3023.9 | 1 / 1 / 1 | 1186.2 / 1185.9 / 1185.7 | 1 / 1 / 2 |
| nine_sort | count | f5 | 659.0 / 1079.2 / 668.5 | 3 / 1 / 0 | 251.6 / 420.2 / 258.0 | 3 / 2 / 0 |
| diverse_sort | count | f5 | 651.1 / 504.4 / 649.2 | 0 / 1 / 3 | 252.7 / 196.5 / 250.6 | 0 / 0 / 3 |
| group_sort | finite | f5 | 644.6 / 627.7 / 641.4 | 0 / 1 / 3 | 247.7 / 245.3 / 249.0 | 0 / 2 / 2 |
| prefix_sort | finite | f5 | 670.4 / 557.9 / 894.3 | 0 / 3 / 3 | 258.5 / 219.2 / 349.9 | 0 / 3 / 3 |
| string_sort | finite | f5 | 671.4 / 626.7 / 645.7 | 0 / 1 / 3 | 255.1 / 244.8 / 247.1 | 0 / 1 / 2 |
| sort | finite | f5 | 1643.3 / 1113.7 / 1606.8 | 0 / 0 / 3 | 640.1 / 433.4 / 625.3 | 0 / 0 / 3 |
| sort_proxy | finite | f5 | 3009.0 / 3022.2 / 3024.7 | 1 / 2 / 2 | 1178.9 / 1184.4 / 1185.6 | 1 / 2 / 2 |
| nine_sort | finite | f5 | 654.3 / 1079.5 / 656.5 | 3 / 2 / 0 | 251.0 / 421.8 / 253.5 | 3 / 2 / 0 |
| diverse_sort | finite | f5 | 656.2 / 506.2 / 648.6 | 0 / 1 / 3 | 252.4 / 196.9 / 249.4 | 0 / 1 / 3 |
| group_sort | count | f6 | 641.2 / 621.5 / 634.6 | 0 / 0 / 2 | 246.8 / 242.9 / 243.3 | 0 / 0 / 1 |
| prefix_sort | count | f6 | 663.1 / 551.8 / 888.0 | 0 / 3 / 3 | 252.8 / 214.8 / 345.9 | 0 / 3 / 3 |
| string_sort | count | f6 | 660.5 / 619.0 / 644.1 | 0 / 0 / 3 | 252.8 / 241.7 / 246.3 | 0 / 0 / 3 |
| sort | count | f6 | 1663.8 / 1120.3 / 1615.2 | 0 / 0 / 3 | 647.0 / 438.7 / 629.7 | 0 / 0 / 3 |
| sort_proxy | count | f6 | 3052.6 / 3050.9 / 3036.5 | 1 / 0 / 1 | 1196.8 / 1194.9 / 1190.2 | 1 / 0 / 1 |
| nine_sort | count | f6 | 660.5 / 1079.2 / 667.3 | 3 / 2 / 0 | 253.8 / 422.1 / 263.8 | 3 / 2 / 0 |
| diverse_sort | count | f6 | 644.5 / 500.7 / 647.8 | 0 / 1 / 3 | 248.4 / 194.8 / 249.6 | 0 / 1 / 3 |
| group_sort | finite | f6 | 643.4 / 623.3 / 646.8 | 0 / 2 / 3 | 245.8 / 243.2 / 249.4 | 1 / 2 / 3 |
| prefix_sort | finite | f6 | 667.8 / 552.3 / 891.5 | 0 / 3 / 3 | 255.1 / 215.6 / 348.6 | 0 / 3 / 3 |
| string_sort | finite | f6 | 656.2 / 623.0 / 649.6 | 0 / 0 / 3 | 251.5 / 245.3 / 246.9 | 0 / 0 / 3 |
| sort | finite | f6 | 1659.4 / 1117.6 / 1611.6 | 0 / 0 / 3 | 645.4 / 436.3 / 626.0 | 0 / 0 / 3 |
| sort_proxy | finite | f6 | 3059.0 / 3049.6 / 3050.2 | 1 / 1 / 1 | 1196.8 / 1194.9 / 1193.8 | 1 / 1 / 1 |
| nine_sort | finite | f6 | 652.4 / 1079.2 / 659.4 | 3 / 3 / 0 | 251.8 / 422.4 / 255.6 | 3 / 3 / 0 |
| diverse_sort | finite | f6 | 646.1 / 500.2 / 642.0 | 0 / 1 / 3 | 248.8 / 194.5 / 246.8 | 0 / 1 / 3 |
| group_sort | count | f6l64 | 643.8 / 621.9 / 655.2 | 0 / 3 / 3 | 248.7 / 242.9 / 252.0 | 0 / 2 / 3 |
| prefix_sort | count | f6l64 | 669.7 / 551.1 / 902.0 | 0 / 3 / 3 | 256.2 / 215.2 / 351.2 | 0 / 3 / 3 |
| string_sort | count | f6l64 | 661.6 / 617.3 / 649.8 | 0 / 0 / 3 | 254.2 / 241.2 / 250.1 | 0 / 0 / 3 |
| sort | count | f6l64 | 1654.7 / 1120.3 / 1588.9 | 0 / 0 / 3 | 645.9 / 437.8 / 616.7 | 0 / 0 / 3 |
| sort_proxy | count | f6l64 | 3053.2 / 3041.0 / 3051.4 | 1 / 1 / 2 | 1194.7 / 1191.9 / 1196.7 | 1 / 2 / 1 |
| nine_sort | count | f6l64 | 659.5 / 1071.0 / 664.6 | 3 / 3 / 0 | 253.6 / 418.2 / 255.5 | 3 / 2 / 0 |
| diverse_sort | count | f6l64 | 643.0 / 501.1 / 644.6 | 0 / 1 / 3 | 246.6 / 195.5 / 247.4 | 0 / 2 / 3 |
| group_sort | finite | f6l64 | 652.6 / 620.2 / 649.5 | 0 / 1 / 3 | 249.1 / 242.2 / 250.4 | 0 / 1 / 3 |
| prefix_sort | finite | f6l64 | 680.1 / 550.3 / 897.6 | 0 / 3 / 3 | 259.2 / 214.9 / 350.5 | 0 / 3 / 3 |
| string_sort | finite | f6l64 | 659.2 / 618.6 / 649.9 | 0 / 0 / 3 | 253.6 / 241.5 / 249.5 | 0 / 0 / 3 |
| sort | finite | f6l64 | 1654.8 / 1119.8 / 1606.6 | 0 / 0 / 3 | 642.9 / 437.0 / 624.8 | 0 / 0 / 3 |
| sort_proxy | finite | f6l64 | 3041.8 / 3045.5 / 3068.6 | 3 / 3 / 3 | 1191.3 / 1193.3 / 1202.7 | 3 / 3 / 3 |
| nine_sort | finite | f6l64 | 656.9 / 1063.1 / 667.6 | 3 / 3 / 0 | 252.3 / 415.3 / 256.7 | 3 / 3 / 0 |
| diverse_sort | finite | f6l64 | 645.1 / 503.5 / 643.3 | 0 / 0 / 3 | 249.3 / 195.8 / 246.7 | 0 / 1 / 3 |
| group_sort | count | l64 | 639.8 / 624.8 / 644.7 | 0 / 3 / 3 | 244.7 / 243.9 / 248.0 | 1 / 3 / 3 |
| prefix_sort | count | l64 | 672.0 / 555.3 / 889.8 | 0 / 3 / 3 | 258.2 / 216.4 / 347.0 | 0 / 3 / 3 |
| string_sort | count | l64 | 661.3 / 625.1 / 642.5 | 0 / 0 / 3 | 253.9 / 244.0 / 247.8 | 0 / 0 / 2 |
| sort | count | l64 | 1653.2 / 1121.3 / 1589.1 | 0 / 0 / 3 | 643.4 / 438.3 / 617.8 | 0 / 0 / 3 |
| sort_proxy | count | l64 | 3012.8 / 3028.4 / 3027.7 | 2 / 2 / 2 | 1182.0 / 1185.8 / 1185.8 | 2 / 3 / 2 |
| nine_sort | count | l64 | 660.6 / 1075.9 / 652.0 | 3 / 0 / 0 | 252.6 / 420.2 / 250.9 | 3 / 0 / 0 |
| diverse_sort | count | l64 | 650.4 / 509.2 / 641.8 | 0 / 0 / 3 | 249.9 / 198.1 / 245.0 | 0 / 0 / 3 |
| group_sort | finite | l64 | 647.4 / 624.8 / 642.5 | 0 / 0 / 3 | 248.1 / 243.8 / 249.1 | 0 / 2 / 3 |
| prefix_sort | finite | l64 | 675.6 / 554.9 / 890.6 | 0 / 3 / 3 | 259.9 / 216.6 / 348.0 | 0 / 3 / 3 |
| string_sort | finite | l64 | 657.3 / 627.8 / 643.9 | 0 / 0 / 3 | 251.7 / 244.5 / 248.3 | 0 / 0 / 2 |
| sort | finite | l64 | 1650.7 / 1127.4 / 1588.7 | 0 / 0 / 3 | 641.0 / 440.2 / 616.8 | 0 / 0 / 3 |
| sort_proxy | finite | l64 | 3015.8 / 3024.0 / 3016.6 | 2 / 2 / 1 | 1182.4 / 1187.7 / 1182.8 | 2 / 2 / 1 |
| nine_sort | finite | l64 | 661.6 / 1078.6 / 646.0 | 3 / 1 / 0 | 253.6 / 420.5 / 248.8 | 3 / 1 / 0 |
| diverse_sort | finite | l64 | 646.0 / 510.3 / 656.3 | 0 / 3 / 3 | 248.6 / 198.5 / 250.9 | 0 / 3 / 3 |
| group_sort | count | none | 655.6 / 620.1 / 637.3 | 0 / 0 / 3 | 252.4 / 242.1 / 244.2 | 0 / 0 / 2 |
| prefix_sort | count | none | 679.1 / 551.1 / 895.4 | 0 / 3 / 3 | 260.9 / 215.9 / 349.5 | 0 / 3 / 3 |
| string_sort | count | none | 664.6 / 626.6 / 649.5 | 0 / 0 / 3 | 255.9 / 244.2 / 248.6 | 0 / 0 / 3 |
| sort | count | none | 1681.3 / 1115.7 / 1620.5 | 0 / 0 / 3 | 657.5 / 435.7 / 629.1 | 0 / 0 / 3 |
| sort_proxy | count | none | 3041.6 / 3051.5 / 2997.7 | 3 / 1 / 1 | 1194.7 / 1193.3 / 1175.2 | 2 / 1 / 1 |
| nine_sort | count | none | 663.7 / 1074.4 / 663.6 | 3 / 2 / 0 | 254.6 / 419.2 / 253.7 | 3 / 1 / 0 |
| diverse_sort | count | none | 654.1 / 498.4 / 643.6 | 0 / 0 / 3 | 251.1 / 194.4 / 247.4 | 0 / 1 / 3 |
| group_sort | finite | none | 656.7 / 627.1 / 666.8 | 0 / 3 / 3 | 251.4 / 245.8 / 255.0 | 0 / 2 / 3 |
| prefix_sort | finite | none | 693.6 / 558.0 / 908.2 | 0 / 3 / 3 | 265.2 / 217.9 / 353.5 | 0 / 3 / 3 |
| string_sort | finite | none | 665.6 / 628.0 / 649.8 | 0 / 0 / 3 | 256.0 / 245.0 / 249.9 | 0 / 0 / 3 |
| sort | finite | none | 1655.0 / 1112.9 / 1620.0 | 0 / 0 / 3 | 644.3 / 435.6 / 629.0 | 0 / 0 / 3 |
| sort_proxy | finite | none | 3070.4 / 3047.2 / 2999.8 | 1 / 0 / 0 | 1211.6 / 1192.6 / 1176.4 | 1 / 0 / 0 |
| nine_sort | finite | none | 678.0 / 1071.3 / 661.6 | 3 / 0 / 0 | 258.2 / 419.2 / 254.7 | 3 / 0 / 0 |
| diverse_sort | finite | none | 656.6 / 497.4 / 639.4 | 0 / 0 / 3 | 251.0 / 193.6 / 246.1 | 0 / 0 / 3 |

### Resolved sort controls on bygg

Release, five launches, median (minimum to maximum) in ms.

| Commit | Workload | Meter | Wall | WARM | Run |
|---|---|---|---|---|---|
| e0a8fe9 | group_sort | count | 655.9 (643.7 to 663.4) | 248.1 (246.5 to 253.3) | 9efad0d0 |
| e0a8fe9 | prefix_sort | count | 675.8 (665.9 to 681.6) | 259.3 (256.5 to 262.0) | 04c67dc7 |
| e0a8fe9 | string_sort | count | 667.6 (661.2 to 668.6) | 255.2 (253.5 to 257.5) | b0f07895 |
| e0a8fe9 | sort | count | 1679.9 (1635.3 to 1695.5) | 655.7 (635.2 to 657.5) | 635f5fde |
| e0a8fe9 | sort_proxy | count | 3054.3 (3044.8 to 3063.3) | 1199.9 (1193.2 to 1200.8) | 23599013 |
| e0a8fe9 | nine_sort | count | 671.1 (663.6 to 675.7) | 257.4 (254.0 to 259.3) | fe063cc1 |
| e0a8fe9 | diverse_sort | count | 653.9 (649.1 to 659.8) | 251.6 (250.9 to 253.1) | cd16b954 |
| e0a8fe9 | group_sort | finite | 650.8 (648.2 to 651.8) | 249.9 (248.8 to 250.2) | 5e1bf274 |
| e0a8fe9 | prefix_sort | finite | 673.5 (667.4 to 676.6) | 257.6 (256.2 to 258.1) | 8daaa1ff |
| e0a8fe9 | string_sort | finite | 661.3 (655.8 to 663.3) | 253.1 (252.0 to 253.9) | cc7d30c4 |
| e0a8fe9 | sort | finite | 1672.8 (1649.7 to 1691.4) | 648.2 (641.0 to 657.3) | 90e6f717 |
| e0a8fe9 | sort_proxy | finite | 3052.3 (3041.9 to 3058.0) | 1196.1 (1192.2 to 1198.4) | aa12a78f |
| e0a8fe9 | nine_sort | finite | 675.7 (674.1 to 679.2) | 258.5 (257.5 to 260.0) | d3c610b6 |
| e0a8fe9 | diverse_sort | finite | 656.1 (650.4 to 659.9) | 251.4 (248.3 to 253.8) | 9274be6e |

## Inlining raw shifts, 2026-12-26

On bygg, release, all arms built from commits, three interleaved rounds
with one launch per cell. Wall invocation 476916c1, layout 3f128969.
Medians in ms are **bb7147f / 68ce58d / 0b48ebb**. Wins count faster
pairs out of three for bb7147f against its parent and the historical
baseline respectively. WARM is the repeated-call sidecar span. SETUP
includes the standalone footer. Plain wall and layout none are separate
runs. Five-launch controls follow the comparisons.

**Keep bb7147f.** Inlining lets each caller specialize the shared plan
for its direction. Against 68ce58d, raw_shift and heap_leaves each won
all six plain wall and WARM pairs. Across alignment recipes raw_shift
won 28/30 on wall and 26/30 on WARM, including every finite pair on
both measures. Heap leaves won 25/30 on wall and 23/30 on WARM.
The size of the gain is layout sensitive. The parent took about 965 ms
on raw_shift under f5 on both meters, far above its other recipes.
Even excluding f5 the shift won 22/24 wall pairs against the parent.
Heap leaves lost on f6l64. Against 0b48ebb heap leaves split 14/30
on wall and 10/30 on WARM, with wall medians from 2.4% faster to 4.0%
slower. No consistent historical wall loss remains there.

**Close the positional investigation with a remaining loss.** Against
0b48ebb, raw_shift took 4.1% longer in count and 3.7% longer in finite
on plain wall. It lost every layout pair on wall and WARM. Recipe wall
medians were 1.1% to 8.6% higher in count and 1.8% to 9.0% in finite.
Alignment changes the size but did not reverse the loss. The current
plan must distinguish holes and settle only writes reached when storage
can fail. The dense probe never takes those failure paths. This
comparison spans every other change since 0b48ebb. It does not establish
that the shift code causes the whole loss, how much of the remaining
cost is necessary, or which instructions account for it.

Raw move uses neither shift path. Against the parent it won 11/30
layout pairs on wall and 12/30 on WARM. Recipe wall medians differed
by at most 0.9% against the parent and 1.6% against 0b48ebb. One count
f6 cell spanned 10.7% across launches. The signs changed across recipes.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| heap_leaves | count | wall | 3175.2 / 3403.6 / 3211.2 | 3 / 3 | 1243.3 / 1323.4 / 1257.9 | 3 / 3 |
| raw_shift | count | wall | 793.2 / 820.3 / 761.9 | 3 / 0 | 310.6 / 321.2 / 297.8 | 3 / 0 |
| raw_move | count | wall | 767.5 / 763.1 / 757.2 | 0 / 0 | 300.2 / 298.1 / 296.8 | 0 / 0 |
| heap_leaves | finite | wall | 3162.5 / 3347.2 / 3191.6 | 3 / 2 | 1242.0 / 1316.1 / 1247.2 | 3 / 2 |
| raw_shift | finite | wall | 793.4 / 816.5 / 764.9 | 3 / 0 | 310.6 / 320.2 / 299.2 | 3 / 0 |
| raw_move | finite | wall | 761.7 / 762.8 / 756.1 | 2 / 0 | 298.1 / 299.1 / 296.1 | 2 / 0 |
| heap_leaves | count | f5 | 3237.1 / 3488.6 / 3195.3 | 3 / 0 | 1270.3 / 1369.3 / 1246.9 | 3 / 0 |
| raw_shift | count | f5 | 780.5 / 968.0 / 753.7 | 3 / 0 | 305.8 / 379.3 / 294.2 | 3 / 0 |
| raw_move | count | f5 | 763.6 / 763.2 / 762.2 | 1 / 1 | 299.3 / 298.9 / 298.1 | 1 / 1 |
| heap_leaves | finite | f5 | 3273.6 / 3470.8 / 3271.2 | 3 / 1 | 1291.3 / 1360.1 / 1271.8 | 3 / 1 |
| raw_shift | finite | f5 | 785.2 / 965.0 / 752.2 | 3 / 0 | 308.5 / 377.8 / 294.7 | 3 / 0 |
| raw_move | finite | f5 | 764.1 / 762.6 / 772.9 | 0 / 3 | 299.2 / 298.5 / 302.6 | 1 / 3 |
| heap_leaves | count | f6 | 3194.6 / 3359.1 / 3221.3 | 3 / 3 | 1256.7 / 1314.2 / 1251.9 | 3 / 2 |
| raw_shift | count | f6 | 817.5 / 832.4 / 752.5 | 3 / 0 | 320.1 / 326.5 / 294.8 | 3 / 0 |
| raw_move | count | f6 | 762.5 / 762.7 / 775.3 | 2 / 3 | 298.6 / 298.7 / 309.1 | 2 / 3 |
| heap_leaves | finite | f6 | 3190.5 / 3334.9 / 3199.7 | 3 / 1 | 1264.1 / 1303.4 / 1257.4 | 3 / 1 |
| raw_shift | finite | f6 | 817.4 / 828.1 / 749.6 | 3 / 0 | 320.2 / 325.0 / 293.3 | 3 / 0 |
| raw_move | finite | f6 | 760.9 / 763.3 / 761.6 | 2 / 2 | 296.8 / 298.9 / 298.3 | 2 / 2 |
| heap_leaves | count | f6l64 | 3320.1 / 3286.7 / 3227.8 | 1 / 0 | 1299.7 / 1286.0 / 1266.6 | 1 / 0 |
| raw_shift | count | f6l64 | 804.6 / 832.7 / 745.5 | 3 / 0 | 314.4 / 326.4 / 291.7 | 3 / 0 |
| raw_move | count | f6l64 | 762.0 / 764.5 / 752.4 | 3 / 0 | 298.1 / 298.9 / 294.8 | 3 / 0 |
| heap_leaves | finite | f6l64 | 3351.2 / 3284.1 / 3223.3 | 1 / 0 | 1326.2 / 1285.6 / 1263.6 | 0 / 0 |
| raw_shift | finite | f6l64 | 800.0 / 832.9 / 750.4 | 3 / 0 | 312.5 / 326.8 / 297.8 | 3 / 0 |
| raw_move | finite | f6l64 | 762.0 / 763.7 / 754.9 | 2 / 0 | 298.3 / 299.0 / 294.8 | 2 / 0 |
| heap_leaves | count | l64 | 3191.7 / 3252.2 / 3271.7 | 3 / 3 | 1252.7 / 1264.2 / 1279.8 | 3 / 3 |
| raw_shift | count | l64 | 791.0 / 809.9 / 782.3 | 2 / 0 | 309.1 / 316.9 / 305.0 | 2 / 0 |
| raw_move | count | l64 | 763.0 / 757.7 / 757.7 | 0 / 0 | 298.3 / 296.1 / 296.4 | 0 / 0 |
| heap_leaves | finite | l64 | 3209.1 / 3241.6 / 3258.8 | 2 / 3 | 1276.1 / 1263.9 / 1270.3 | 1 / 1 |
| raw_shift | finite | l64 | 785.8 / 791.5 / 771.8 | 3 / 0 | 307.3 / 310.0 / 302.0 | 3 / 0 |
| raw_move | finite | l64 | 763.5 / 756.9 / 759.0 | 0 / 1 | 298.8 / 295.6 / 297.2 | 0 / 2 |
| heap_leaves | count | none | 3202.5 / 3346.4 / 3178.7 | 3 / 1 | 1250.4 / 1320.1 / 1244.7 | 3 / 1 |
| raw_shift | count | none | 793.0 / 793.0 / 761.6 | 2 / 0 | 309.9 / 309.8 / 298.5 | 0 / 0 |
| raw_move | count | none | 765.8 / 762.9 / 755.6 | 0 / 0 | 299.6 / 298.2 / 296.0 | 0 / 0 |
| heap_leaves | finite | none | 3181.3 / 3343.4 / 3190.9 | 3 / 2 | 1248.9 / 1312.1 / 1248.9 | 3 / 1 |
| raw_shift | finite | none | 792.9 / 797.7 / 768.8 | 3 / 0 | 310.7 / 312.2 / 301.0 | 3 / 0 |
| raw_move | finite | none | 764.7 / 763.2 / 754.6 | 1 / 0 | 299.4 / 298.9 / 296.0 | 1 / 0 |

### Same-binary controls for inlining on bygg

Release, median (minimum to maximum) in ms.

| Commit | Workload | Meter | Wall | WARM | Run |
|---|---|---|---:|---:|---|
| bb7147f | heap_leaves | count | 3206.3 (3145.7 to 3230.0) | 1267.5 (1232.5 to 1268.1) | e982d22a |
| bb7147f | raw_shift | count | 800.1 (786.0 to 804.4) | 313.4 (307.1 to 314.7) | 5bd47076 |
| bb7147f | raw_move | count | 765.6 (760.0 to 771.0) | 299.4 (297.1 to 301.1) | b2237262 |
| bb7147f | heap_leaves | finite | 3162.1 (3156.3 to 3167.7) | 1242.4 (1236.2 to 1246.1) | 0ff3794d |
| bb7147f | raw_shift | finite | 802.5 (798.9 to 812.1) | 313.8 (312.4 to 319.3) | bf85a9bd |
| bb7147f | raw_move | finite | 768.2 (762.1 to 768.7) | 300.2 (297.8 to 300.7) | 1a4e18f4 |

## Single writes, shift settlement and grouped names, 2026-12-26

On bygg, release. All builds used `--commit`. Three interleaved rounds
per recipe, one launch per cell. The plain wall run and layout `none`
are independent. Tables give medians in ms and faster pairs out of
three. WARM measures the repeated calls from the sidecar. SETUP includes
the standalone footer. The five-launch controls below give the spread
within one binary. Small differences that change direction with alignment
do not isolate a cause.

### Raw table operations on bygg

Wall d89c4613, layout 2e2436de. The four medians in each column are
**f76ae47 / d2d3b74 / 3026d25 / 0b48ebb**. Wins are in comparison order:

1. d2d3b74 against 3026d25 (single write against parent).
2. d2d3b74 against 0b48ebb.
3. f76ae47 against d2d3b74 (reuse the admitted total against parent).
4. f76ae47 against 0b48ebb.

`heap_leaves` inserts at the end and removes the last element twice.
Every call reaches just one write, including a refused storage attempt.
`raw_shift` copies six elements before each final write. Neither script
needs the other's branch. `raw_move` uses neither and serves as a control.

**Keep d2d3b74 for single writes.** On heap leaves it won 9/15 count
and 11/15 finite layout pairs, with median paired changes of -1.2% and
-1.3%. The evidence is mixed. The default wall gain was under 1% and
WARM won only one pair per meter. But the f5 and f6 recipes won 12/12 pairs
on wall and 11/12 on WARM, with 2.9% to 5.7% lower wall medians. The risk
is f6l64, where it lost every pair by about 10% on medians. That loss
also disappears in the next commit, whose changed branch this workload
never takes. The size and even direction of the effect depend on layout.
There is no evidence here for a uniform saving of the cost of planning.

**Keep f76ae47 for full shifts.** It won all six default raw_shift pairs
on both wall and WARM and 23/30 layout pairs on wall, 21/30 on WARM.
The median paired wall gain was 2.1% in count and 2.0% in finite across
recipes. Both meters lost on `none`. Reusing the successful admission
avoids repeating the calculation. Failed storage still needs the
reached prefix, and a run outside the fold still needs exact clipping.
The heap workload split 16/30 on wall and 16/30 on WARM.

**Remaining cost at f76ae47 against 0b48ebb.** The shift lost every
layout pair on both wall and WARM. Recipe medians were 3.4% to 7.9%
higher in count and 3.4% to 8.0% higher in finite. The heap workload
lost 23/30 wall pairs, but l64 won all six. Its recipe medians ranged
from -3.2% to +7.0% in count and -3.3% to +6.5% in finite. Layout can
reverse the heap result. It did not erase the positional loss. Neither
comparison establishes that the remaining time is required for correct
charging. In particular these dense shifts do not exercise a refusal
or a split at a hole. The shared helper still receives the direction
at run time in source. Whether call-site specialization helps is open.

Raw move changed by at most 0.7% on recipe medians against either
immediate parent. The finite control had one 807.1 ms launch and the
count f6 sweep had a 10.3% within-cell spread. The pair signs split.
There is no consistent move gain or loss attributable to these changes.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| heap_leaves | count | wall | 3347.4 / 3337.8 / 3354.9 / 3176.7 | 2 / 0 / 0 / 0 | 1314.7 / 1319.7 / 1308.4 / 1243.0 | 1 / 0 / 1 / 0 |
| raw_shift | count | wall | 812.0 / 844.7 / 834.8 / 773.8 | 0 / 0 / 3 / 0 | 318.4 / 331.1 / 327.2 / 301.9 | 0 / 0 / 3 / 0 |
| raw_move | count | wall | 759.8 / 755.4 / 763.8 / 759.4 | 3 / 2 / 1 / 2 | 297.1 / 295.2 / 298.8 / 297.5 | 3 / 2 / 1 / 3 |
| heap_leaves | finite | wall | 3350.9 / 3335.6 / 3370.2 / 3180.7 | 2 / 0 / 0 / 0 | 1302.7 / 1310.0 / 1316.1 / 1244.7 | 1 / 0 / 2 / 0 |
| raw_shift | finite | wall | 825.5 / 842.3 / 838.9 / 773.7 | 2 / 0 / 3 / 0 | 326.7 / 329.7 / 328.3 / 302.3 | 2 / 0 / 3 / 0 |
| raw_move | finite | wall | 758.7 / 757.3 / 763.9 / 755.4 | 3 / 1 / 0 / 0 | 296.8 / 296.0 / 299.1 / 296.2 | 3 / 2 / 0 / 1 |
| heap_leaves | count | f5 | 3299.4 / 3292.8 / 3425.5 / 3152.0 | 3 / 0 / 1 / 0 | 1290.2 / 1292.6 / 1342.4 / 1234.8 | 3 / 0 / 2 / 0 |
| raw_shift | count | f5 | 803.3 / 820.5 / 826.3 / 744.5 | 3 / 0 / 3 / 0 | 315.7 / 321.2 / 323.6 / 291.3 | 3 / 0 / 2 / 0 |
| raw_move | count | f5 | 762.7 / 763.2 / 760.5 / 761.4 | 0 / 1 / 1 / 1 | 298.3 / 298.6 / 297.8 / 298.2 | 1 / 1 / 2 / 1 |
| heap_leaves | finite | f5 | 3297.2 / 3313.6 / 3411.5 / 3139.5 | 3 / 0 / 3 / 0 | 1292.8 / 1302.8 / 1329.1 / 1228.8 | 2 / 0 / 3 / 0 |
| raw_shift | finite | f5 | 800.4 / 815.8 / 829.9 / 740.8 | 3 / 0 / 3 / 0 | 314.6 / 318.5 / 324.6 / 289.8 | 3 / 0 / 3 / 0 |
| raw_move | finite | f5 | 763.9 / 761.1 / 766.5 / 759.2 | 2 / 0 / 1 / 0 | 299.1 / 297.6 / 300.0 / 297.3 | 2 / 1 / 1 / 0 |
| heap_leaves | count | f6 | 3415.7 / 3286.8 / 3470.2 / 3192.2 | 3 / 0 / 0 / 0 | 1333.1 / 1282.8 / 1359.0 / 1250.6 | 3 / 0 / 0 / 0 |
| raw_shift | count | f6 | 819.6 / 848.7 / 823.8 / 772.7 | 0 / 0 / 3 / 0 | 320.9 / 332.3 / 322.8 / 301.2 | 0 / 0 / 3 / 0 |
| raw_move | count | f6 | 764.7 / 763.3 / 762.6 / 763.9 | 2 / 1 / 1 / 2 | 298.9 / 298.7 / 298.5 / 299.1 | 2 / 2 / 1 / 2 |
| heap_leaves | finite | f6 | 3412.4 / 3287.2 / 3486.8 / 3221.1 | 3 / 0 / 1 / 0 | 1343.7 / 1288.4 / 1365.0 / 1259.7 | 3 / 0 / 0 / 0 |
| raw_shift | finite | f6 | 818.4 / 848.0 / 827.8 / 779.0 | 0 / 0 / 3 / 0 | 320.1 / 332.0 / 322.9 / 301.4 | 0 / 0 / 3 / 0 |
| raw_move | finite | f6 | 763.0 / 761.8 / 763.8 / 759.4 | 3 / 1 / 1 / 1 | 298.7 / 298.3 / 299.0 / 297.4 | 3 / 1 / 1 / 1 |
| heap_leaves | count | f6l64 | 3309.9 / 3683.0 / 3326.9 / 3263.0 | 0 / 0 / 3 / 0 | 1303.7 / 1447.9 / 1302.9 / 1272.9 | 0 / 0 / 3 / 0 |
| raw_shift | count | f6l64 | 796.7 / 803.7 / 826.0 / 770.7 | 3 / 0 / 3 / 0 | 311.8 / 314.8 / 323.8 / 301.0 | 3 / 0 / 3 / 0 |
| raw_move | count | f6l64 | 762.2 / 764.3 / 762.7 / 752.2 | 1 / 0 / 1 / 0 | 298.8 / 299.1 / 299.2 / 294.3 | 2 / 0 / 1 / 0 |
| heap_leaves | finite | f6l64 | 3306.1 / 3707.3 / 3353.6 / 3266.3 | 0 / 0 / 3 / 1 | 1290.7 / 1462.8 / 1312.5 / 1281.5 | 0 / 0 / 3 / 1 |
| raw_shift | finite | f6l64 | 798.1 / 794.8 / 821.1 / 772.0 | 3 / 0 / 2 / 0 | 312.8 / 311.2 / 321.5 / 301.9 | 3 / 0 / 1 / 0 |
| raw_move | finite | f6l64 | 762.3 / 763.1 / 762.6 / 749.0 | 2 / 0 / 2 / 0 | 298.2 / 298.5 / 298.7 / 292.5 | 2 / 0 / 2 / 0 |
| heap_leaves | count | l64 | 3196.1 / 3236.7 / 3238.9 / 3303.4 | 2 / 3 / 2 / 3 | 1251.6 / 1269.0 / 1265.3 / 1291.3 | 1 / 3 / 2 / 3 |
| raw_shift | count | l64 | 793.4 / 834.8 / 830.9 / 751.3 | 1 / 0 / 3 / 0 | 309.5 / 327.1 / 325.4 / 293.7 | 1 / 0 / 3 / 0 |
| raw_move | count | l64 | 755.4 / 758.4 / 754.9 / 752.4 | 1 / 0 / 2 / 1 | 295.1 / 296.6 / 295.1 / 294.5 | 1 / 0 / 2 / 1 |
| heap_leaves | finite | l64 | 3186.9 / 3199.8 / 3224.7 / 3295.2 | 2 / 3 / 2 / 3 | 1252.4 / 1259.0 / 1263.1 / 1290.4 | 2 / 3 / 2 / 3 |
| raw_shift | finite | l64 | 784.8 / 837.4 / 829.2 / 751.6 | 0 / 0 / 3 / 0 | 306.2 / 328.1 / 324.3 / 293.8 | 0 / 0 / 3 / 0 |
| raw_move | finite | l64 | 755.4 / 756.5 / 756.4 / 758.8 | 1 / 1 / 2 / 2 | 295.4 / 296.1 / 295.5 / 297.5 | 1 / 1 / 1 / 2 |
| heap_leaves | count | none | 3351.2 / 3393.1 / 3364.8 / 3179.6 | 1 / 0 / 1 / 0 | 1315.2 / 1322.9 / 1322.2 / 1240.9 | 2 / 0 / 1 / 0 |
| raw_shift | count | none | 809.2 / 794.1 / 816.5 / 782.6 | 3 / 0 / 0 / 0 | 317.6 / 310.8 / 319.4 / 306.5 | 3 / 0 / 0 / 0 |
| raw_move | count | none | 758.3 / 755.0 / 759.3 / 755.2 | 3 / 2 / 1 / 1 | 296.4 / 295.5 / 296.8 / 295.3 | 3 / 1 / 1 / 1 |
| heap_leaves | finite | none | 3367.9 / 3305.7 / 3359.8 / 3162.8 | 3 / 0 / 0 / 0 | 1313.6 / 1298.9 / 1318.9 / 1239.5 | 3 / 0 / 0 / 0 |
| raw_shift | finite | none | 811.2 / 795.0 / 825.6 / 779.7 | 3 / 0 / 0 / 0 | 316.9 / 311.0 / 322.7 / 306.0 | 3 / 0 / 0 / 0 |
| raw_move | finite | none | 757.2 / 757.3 / 760.4 / 755.0 | 2 / 1 / 1 / 1 | 296.3 / 296.3 / 297.3 / 295.7 | 2 / 1 / 1 / 2 |

### String sorts on bygg

Wall a1603a6f, layout 850839c6. Medians are **ea9b4ac / f76ae47 /
0b48ebb**. The two win counts compare ea9b4ac with its parent f76ae47
and with 0b48ebb, respectively.

**Keep ea9b4ac.** Two interleaved groups won all 30 layout pairs
against the parent on wall and WARM. Wall medians fell 53.4% to 55.0%.
Against 0b48ebb they fell 2.9% to 4.7%, winning 30/30 on wall and
28/30 on WARM. Ranking the two words leaves three bytes for the
varying suffix. Remaining ties still use the original strings.

All three earlier wins against 0b48ebb held in every layout wall pair.
Short strings gained 2.8% to 5.7%, the shared prefix 37.9% to 39.1%
and mixed sort 29.7% to 31.7%. Against f76ae47 these workloads stayed
within 1.6% either way on recipe medians. Proxy sort uses a different
path. Its default finite loss against 0b48ebb changed direction across
recipes, and the finite f6 and none runs included cells with over 7%
spread. There is no consistent proxy change against the parent.

**The ninth word still matters.** All three name probes use the same
2,000 decimal suffixes. The first four bytes of each name yield two
words in group_sort, nine in nine_sort and 1,998 in diverse_sort.
Both new probes take the early exit when the ninth word arrives.
Diverse names retained a 21.4% to 23.6% win over 0b48ebb in every
recipe, winning 30/30 on wall and WARM. Nine groups lost every pair
on both measures, with wall medians 61.3% to 65.2% higher. The loss
was already present in f76ae47. Against that parent nine groups split
15/30 on wall and 16/30 on WARM, within 1.4% on recipe medians. The
early exit preserves the parent's key words. With nine groups, every
within-group comparison still ties. The data rule out layout as a
sufficient explanation for the historical gap. They do not establish
an optimal cutoff or separate the cost of ties from the other changes
since 0b48ebb.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| group_sort | count | wall | 621.2 / 1380.2 / 645.3 | 3 / 3 | 242.8 / 539.5 / 244.8 | 3 / 2 |
| prefix_sort | count | wall | 551.7 / 552.4 / 894.0 | 2 / 3 | 215.3 / 215.7 / 348.8 | 1 / 3 |
| string_sort | count | wall | 623.7 / 632.6 / 642.8 | 3 / 3 | 244.4 / 248.1 / 248.3 | 3 / 3 |
| sort | count | wall | 1104.1 / 1131.7 / 1620.3 | 3 / 3 | 434.0 / 441.3 / 630.5 | 3 / 3 |
| sort_proxy | count | wall | 3058.9 / 3060.4 / 3014.9 | 2 / 0 | 1198.2 / 1200.8 / 1182.5 | 2 / 0 |
| nine_sort | count | wall | 1078.7 / 1083.2 / 658.4 | 3 / 0 | 421.1 / 422.5 / 253.8 | 3 / 0 |
| diverse_sort | count | wall | 498.9 / 500.9 / 642.9 | 2 / 3 | 194.7 / 194.9 / 246.8 | 2 / 3 |
| group_sort | finite | wall | 623.2 / 1381.3 / 647.2 | 3 / 3 | 242.9 / 543.2 / 248.9 | 3 / 3 |
| prefix_sort | finite | wall | 553.6 / 552.9 / 898.2 | 1 / 3 | 215.4 / 215.8 / 350.1 | 2 / 3 |
| string_sort | finite | wall | 622.9 / 624.9 / 649.8 | 3 / 3 | 243.9 / 243.8 / 249.3 | 1 / 3 |
| sort | finite | wall | 1108.1 / 1128.1 / 1604.8 | 3 / 3 | 436.1 / 441.8 / 625.3 | 3 / 3 |
| sort_proxy | finite | wall | 3051.4 / 3049.0 / 3007.5 | 2 / 0 | 1196.9 / 1193.3 / 1178.4 | 2 / 0 |
| nine_sort | finite | wall | 1080.0 / 1084.2 / 668.5 | 3 / 0 | 420.8 / 426.0 / 255.4 | 3 / 0 |
| diverse_sort | finite | wall | 496.4 / 501.5 / 649.1 | 3 / 3 | 193.5 / 195.2 / 249.1 | 3 / 3 |
| group_sort | count | f5 | 629.2 / 1351.1 / 652.0 | 3 / 3 | 243.9 / 527.5 / 246.4 | 3 / 2 |
| prefix_sort | count | f5 | 554.1 / 549.2 / 902.3 | 1 / 3 | 216.0 / 214.2 / 352.9 | 1 / 3 |
| string_sort | count | f5 | 624.9 / 621.6 / 645.0 | 0 / 3 | 244.3 / 242.6 / 248.9 | 1 / 3 |
| sort | count | f5 | 1113.2 / 1113.2 / 1625.6 | 2 / 3 | 440.3 / 434.7 / 631.2 | 1 / 3 |
| sort_proxy | count | f5 | 3047.3 / 3031.1 / 3029.4 | 0 / 1 | 1196.0 / 1189.7 / 1185.6 | 0 / 1 |
| nine_sort | count | f5 | 1088.3 / 1073.1 / 673.1 | 0 / 0 | 423.5 / 418.7 / 259.2 | 0 / 0 |
| diverse_sort | count | f5 | 503.3 / 501.0 / 658.0 | 1 / 3 | 195.7 / 194.8 / 255.4 | 1 / 3 |
| group_sort | finite | f5 | 624.1 / 1348.8 / 648.0 | 3 / 3 | 243.6 / 527.5 / 246.7 | 3 / 3 |
| prefix_sort | finite | f5 | 553.3 / 551.8 / 896.2 | 1 / 3 | 216.0 / 214.5 / 350.6 | 0 / 3 |
| string_sort | finite | f5 | 633.7 / 624.2 / 652.1 | 1 / 3 | 247.4 / 242.7 / 250.1 | 0 / 2 |
| sort | finite | f5 | 1112.4 / 1117.5 / 1625.6 | 2 / 3 | 434.0 / 432.8 / 640.7 | 1 / 3 |
| sort_proxy | finite | f5 | 3045.2 / 3029.7 / 3031.3 | 0 / 0 | 1191.4 / 1188.1 / 1187.1 | 0 / 0 |
| nine_sort | finite | f5 | 1087.7 / 1079.0 / 659.5 | 0 / 0 | 424.6 / 420.7 / 251.8 | 1 / 0 |
| diverse_sort | finite | f5 | 501.6 / 499.8 / 653.0 | 1 / 3 | 195.5 / 194.6 / 249.9 | 1 / 3 |
| group_sort | count | f6 | 621.5 / 1381.4 / 652.4 | 3 / 3 | 242.6 / 541.8 / 249.5 | 3 / 3 |
| prefix_sort | count | f6 | 551.7 / 552.8 / 901.5 | 1 / 3 | 215.9 / 215.8 / 352.0 | 1 / 3 |
| string_sort | count | f6 | 619.3 / 620.9 / 645.7 | 1 / 3 | 241.3 / 241.6 / 247.8 | 2 / 3 |
| sort | count | f6 | 1127.8 / 1131.2 / 1619.7 | 3 / 3 | 441.5 / 441.9 / 630.0 | 1 / 3 |
| sort_proxy | count | f6 | 3004.3 / 3021.9 / 3019.9 | 3 / 2 | 1176.1 / 1182.8 / 1185.8 | 3 / 3 |
| nine_sort | count | f6 | 1077.4 / 1081.0 / 652.1 | 2 / 0 | 420.1 / 422.5 / 253.2 | 3 / 0 |
| diverse_sort | count | f6 | 498.4 / 499.9 / 649.3 | 2 / 3 | 194.0 / 193.9 / 249.3 | 2 / 3 |
| group_sort | finite | f6 | 621.2 / 1381.8 / 644.2 | 3 / 3 | 242.6 / 539.9 / 249.2 | 3 / 2 |
| prefix_sort | finite | f6 | 547.0 / 550.7 / 898.8 | 2 / 3 | 213.2 / 215.2 / 352.6 | 2 / 3 |
| string_sort | finite | f6 | 616.7 / 619.7 / 650.3 | 2 / 3 | 240.6 / 241.6 / 250.3 | 2 / 3 |
| sort | finite | f6 | 1119.9 / 1123.7 / 1621.7 | 1 / 3 | 437.2 / 441.2 / 629.2 | 1 / 3 |
| sort_proxy | finite | f6 | 3049.5 / 3024.2 / 3024.6 | 1 / 1 | 1195.2 / 1183.4 / 1188.1 | 1 / 1 |
| nine_sort | finite | f6 | 1077.4 / 1079.6 / 659.5 | 2 / 0 | 421.4 / 421.2 / 252.6 | 1 / 0 |
| diverse_sort | finite | f6 | 501.4 / 499.5 / 645.1 | 0 / 3 | 194.8 / 194.5 / 247.0 | 2 / 3 |
| group_sort | count | f6l64 | 626.0 / 1377.8 / 644.7 | 3 / 3 | 245.8 / 539.1 / 246.9 | 3 / 3 |
| prefix_sort | count | f6l64 | 558.2 / 551.1 / 899.0 | 1 / 3 | 217.9 / 215.0 / 350.4 | 1 / 3 |
| string_sort | count | f6l64 | 628.4 / 625.0 / 651.5 | 1 / 3 | 245.8 / 245.4 / 250.6 | 2 / 3 |
| sort | count | f6l64 | 1115.4 / 1117.3 / 1607.2 | 2 / 3 | 436.1 / 437.7 / 623.2 | 2 / 3 |
| sort_proxy | count | f6l64 | 3046.9 / 3052.5 / 3071.8 | 2 / 3 | 1194.3 / 1196.2 / 1206.4 | 2 / 3 |
| nine_sort | count | f6l64 | 1069.0 / 1070.3 / 660.2 | 1 / 0 | 417.1 / 418.5 / 254.7 | 1 / 0 |
| diverse_sort | count | f6l64 | 501.3 / 503.6 / 643.9 | 3 / 3 | 195.3 / 195.9 / 247.4 | 3 / 3 |
| group_sort | finite | f6l64 | 621.9 / 1379.4 / 651.6 | 3 / 3 | 242.5 / 538.6 / 249.3 | 3 / 3 |
| prefix_sort | finite | f6l64 | 550.4 / 552.5 / 900.8 | 3 / 3 | 215.1 / 215.9 / 351.1 | 3 / 3 |
| string_sort | finite | f6l64 | 623.5 / 622.7 / 645.1 | 2 / 3 | 241.8 / 243.5 / 248.4 | 2 / 3 |
| sort | finite | f6l64 | 1113.1 / 1119.8 / 1595.8 | 2 / 3 | 435.7 / 437.7 / 619.3 | 1 / 3 |
| sort_proxy | finite | f6l64 | 3048.3 / 3047.8 / 3040.2 | 2 / 1 | 1192.3 / 1195.5 / 1192.1 | 3 / 1 |
| nine_sort | finite | f6l64 | 1068.9 / 1072.7 / 662.8 | 2 / 0 | 417.7 / 418.9 / 256.0 | 2 / 0 |
| diverse_sort | finite | f6l64 | 504.0 / 502.6 / 640.9 | 1 / 3 | 196.3 / 195.6 / 246.9 | 1 / 3 |
| group_sort | count | l64 | 623.9 / 1378.8 / 648.4 | 3 / 3 | 243.2 / 538.9 / 248.4 | 3 / 3 |
| prefix_sort | count | l64 | 551.1 / 549.9 / 892.8 | 1 / 3 | 215.1 / 215.0 / 348.7 | 1 / 3 |
| string_sort | count | l64 | 620.3 / 621.9 / 646.9 | 2 / 3 | 242.5 / 244.4 / 247.9 | 2 / 3 |
| sort | count | l64 | 1119.0 / 1120.0 / 1608.1 | 2 / 3 | 437.7 / 436.9 / 624.4 | 1 / 3 |
| sort_proxy | count | l64 | 3032.5 / 3017.7 / 3063.6 | 0 / 3 | 1189.4 / 1183.5 / 1201.4 | 0 / 3 |
| nine_sort | count | l64 | 1070.4 / 1072.6 / 658.9 | 3 / 0 | 418.7 / 419.6 / 251.1 | 3 / 0 |
| diverse_sort | count | l64 | 499.0 / 500.7 / 648.0 | 3 / 3 | 194.3 / 194.6 / 247.9 | 3 / 3 |
| group_sort | finite | l64 | 625.8 / 1370.5 / 650.4 | 3 / 3 | 244.5 / 535.7 / 248.0 | 3 / 3 |
| prefix_sort | finite | l64 | 550.6 / 551.1 / 890.8 | 2 / 3 | 214.8 / 215.4 / 347.1 | 2 / 3 |
| string_sort | finite | l64 | 628.6 / 618.9 / 648.6 | 0 / 3 | 246.0 / 241.3 / 248.6 | 0 / 2 |
| sort | finite | l64 | 1129.0 / 1124.8 / 1605.9 | 2 / 3 | 440.4 / 441.9 / 622.8 | 2 / 3 |
| sort_proxy | finite | l64 | 3025.1 / 3017.2 / 3047.4 | 0 / 3 | 1185.4 / 1181.9 / 1195.5 | 1 / 3 |
| nine_sort | finite | l64 | 1077.5 / 1070.7 / 656.5 | 1 / 0 | 421.4 / 419.1 / 251.9 | 0 / 0 |
| diverse_sort | finite | l64 | 499.9 / 501.0 / 642.5 | 2 / 3 | 194.2 / 193.5 / 246.6 | 1 / 3 |
| group_sort | count | none | 621.6 / 1379.2 / 645.3 | 3 / 3 | 242.1 / 538.4 / 247.8 | 3 / 3 |
| prefix_sort | count | none | 551.0 / 552.4 / 896.6 | 2 / 3 | 215.6 / 216.2 / 349.4 | 3 / 3 |
| string_sort | count | none | 616.7 / 623.6 / 654.2 | 3 / 3 | 240.7 / 243.7 / 251.1 | 3 / 3 |
| sort | count | none | 1103.9 / 1120.4 / 1608.5 | 3 / 3 | 431.4 / 438.1 / 625.4 | 3 / 3 |
| sort_proxy | count | none | 3043.5 / 3046.0 / 3013.8 | 2 / 0 | 1192.6 / 1193.3 / 1181.5 | 2 / 0 |
| nine_sort | count | none | 1072.8 / 1083.0 / 659.8 | 3 / 0 | 419.4 / 423.5 / 254.2 | 3 / 0 |
| diverse_sort | count | none | 498.3 / 500.7 / 652.5 | 1 / 3 | 193.3 / 194.8 / 247.8 | 2 / 3 |
| group_sort | finite | none | 619.8 / 1376.7 / 639.0 | 3 / 3 | 242.1 / 537.2 / 248.1 | 3 / 3 |
| prefix_sort | finite | none | 550.7 / 552.0 / 897.4 | 3 / 3 | 214.8 / 215.5 / 349.4 | 3 / 3 |
| string_sort | finite | none | 621.8 / 625.1 / 642.0 | 2 / 3 | 242.4 / 243.3 / 246.2 | 3 / 3 |
| sort | finite | none | 1104.4 / 1122.3 / 1616.5 | 3 / 3 | 433.7 / 438.6 / 628.0 | 3 / 3 |
| sort_proxy | finite | none | 3055.7 / 3067.4 / 3003.4 | 2 / 0 | 1197.8 / 1207.5 / 1176.6 | 2 / 0 |
| nine_sort | finite | none | 1075.6 / 1077.5 / 661.5 | 1 / 0 | 419.9 / 421.6 / 252.4 | 2 / 0 |
| diverse_sort | finite | none | 497.1 / 501.9 / 645.6 | 3 / 3 | 193.8 / 194.7 / 248.4 | 2 / 3 |

### Five launches of each binary on bygg

Release, median (minimum to maximum) in ms.

| Commit | Workload | Meter | Wall | WARM | Run |
|---|---|---|---:|---:|---|
| f76ae47 | heap_leaves | count | 3372.5 (3344.7 to 3452.9) | 1323.2 (1310.9 to 1358.5) | 954aa4a9 |
| f76ae47 | raw_shift | count | 808.4 (792.4 to 817.2) | 316.9 (310.7 to 318.0) | e749acd5 |
| f76ae47 | raw_move | count | 758.7 (755.7 to 759.7) | 296.4 (295.1 to 297.3) | ae67d2f2 |
| f76ae47 | heap_leaves | finite | 3375.0 (3338.4 to 3375.6) | 1320.8 (1306.6 to 1329.2) | 853c145b |
| f76ae47 | raw_shift | finite | 809.3 (807.6 to 821.4) | 316.6 (315.7 to 321.4) | 9a402de8 |
| f76ae47 | raw_move | finite | 757.8 (754.2 to 807.1) | 296.1 (294.2 to 315.3) | c3adcd20 |
| ea9b4ac | group_sort | count | 622.0 (620.6 to 628.3) | 242.5 (242.1 to 245.1) | 706a8ca9 |
| ea9b4ac | prefix_sort | count | 551.2 (551.0 to 554.2) | 215.0 (214.6 to 215.9) | 5dd4afce |
| ea9b4ac | string_sort | count | 627.2 (619.4 to 633.6) | 244.6 (241.5 to 245.3) | fce7d441 |
| ea9b4ac | sort | count | 1108.9 (1104.6 to 1121.7) | 432.0 (430.7 to 435.7) | 7efcd78e |
| ea9b4ac | sort_proxy | count | 3034.8 (3025.7 to 3101.7) | 1188.6 (1188.3 to 1215.0) | 0a89b811 |
| ea9b4ac | nine_sort | count | 1073.0 (1070.5 to 1081.7) | 420.1 (417.5 to 422.4) | 54ccc848 |
| ea9b4ac | diverse_sort | count | 496.4 (495.8 to 503.0) | 192.9 (192.3 to 195.3) | 319ecfe4 |
| ea9b4ac | group_sort | finite | 619.3 (617.5 to 624.3) | 242.3 (241.0 to 242.7) | cec431e6 |
| ea9b4ac | prefix_sort | finite | 549.9 (547.5 to 556.4) | 214.4 (213.3 to 216.9) | 23ca5f5c |
| ea9b4ac | string_sort | finite | 617.8 (614.8 to 626.3) | 241.1 (240.3 to 244.8) | c43f1e2e |
| ea9b4ac | sort | finite | 1102.2 (1095.4 to 1119.7) | 430.4 (427.8 to 437.0) | 1d20fc02 |
| ea9b4ac | sort_proxy | finite | 3032.1 (3015.4 to 3040.2) | 1184.8 (1181.2 to 1191.0) | 0d361af5 |
| ea9b4ac | nine_sort | finite | 1075.8 (1069.4 to 1082.8) | 420.4 (417.4 to 425.2) | a7968633 |
| ea9b4ac | diverse_sort | finite | 497.0 (496.1 to 499.1) | 193.2 (192.9 to 194.0) | 4768cfc1 |

## Skipping shared string prefixes and rechecking heap leaves, 2026-12-26

On bygg, release, three interleaved rounds with all arms built by
`--commit`, one launch per cell. Each table gives medians in ms. Wins
count faster rounds out of three for the first commit against each
following commit in order. WARM is the repeated-call span from each
sidecar. The standalone footer runs in SETUP. The plain wall run and the
`none` recipe are separate samples.

**Keep 61b6b4e.** On `prefix_sort` it won all 30 alignment pairs
against each reference on both wall and WARM. Across the recipes and
meters the wall medians fell 69.8% to 70.3% against 5b1fc19 and 37.8%
to 39.3% against 0b48ebb. There is no remaining shared-prefix loss on
this input. Finding the common bytes takes an extra pass, but avoids
two source lookups on every comparison of distinct keys in this probe.

The 2,000 keys have 1,767 distinct strings. On `prefix_sort` the scan
skips 65 bytes, including the common s after the 64 added bytes. All
distinct decimal suffixes then fit in four bytes. On `string_sort` the
scan stops early and the four bytes include the s, giving just 716
distinct cached words. This explains how the longer strings can sort
faster. Equal cached words still require full comparisons. A prefix
shared by only a subset of the range can still produce many ties.

Short strings retained their win against 0b48ebb in all 30 alignment
pairs, by 3.2% to 5.4% on recipe medians. Against 5b1fc19, short
strings won 17 of 30 pairs, mixed sort 15 and proxy sort 20. All three
changed direction across recipes, within 2% either way. The default
proxy loss against 0b48ebb also changed sign across recipes.

**The heap-leaf loss survived relinking.** On the default build 4a1c67f
took 6.8% longer than 0b48ebb in count and 5.2% longer in finite, slower
in all six wall and WARM pairs. Every alignment recipe gave a slower
median, ranging from 1.9% to 9.8% in count and 3.2% to 10.1% in finite.
The current build lost 29 of 30 wall pairs and 28 of 30 WARM pairs.
This measures the combined changes since 0b48ebb. The earlier comparison
of dc88f61 with 4646f1a isolates shift admission and includes a different
mix of wins and losses. The historical gap cannot all be assigned to it.

### Sort on bygg, 61b6b4e / 5b1fc19 / 0b48ebb

Wall invocation 6d549a83, layout invocation ca48f6a9.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| prefix_sort | count | wall | 551.0 / 1842.5 / 901.1 | 3 / 3 | 215.7 / 721.6 / 350.6 | 3 / 3 |
| string_sort | count | wall | 620.3 / 622.6 / 649.8 | 2 / 3 | 242.5 / 243.1 / 248.0 | 2 / 3 |
| sort | count | wall | 1114.1 / 1106.3 / 1612.5 | 1 / 3 | 434.9 / 431.3 / 628.1 | 1 / 3 |
| sort_proxy | count | wall | 3091.9 / 3088.7 / 3036.2 | 1 / 0 | 1218.1 / 1207.8 / 1182.6 | 1 / 1 |
| prefix_sort | finite | wall | 559.1 / 1880.5 / 907.0 | 3 / 3 | 218.1 / 734.4 / 354.4 | 3 / 3 |
| string_sort | finite | wall | 627.9 / 628.1 / 668.9 | 3 / 3 | 245.3 / 244.4 / 252.6 | 1 / 3 |
| sort | finite | wall | 1138.3 / 1130.5 / 1645.2 | 1 / 3 | 441.7 / 444.8 / 646.4 | 2 / 3 |
| sort_proxy | finite | wall | 3045.3 / 3075.8 / 3018.9 | 2 / 0 | 1194.7 / 1202.5 / 1182.6 | 2 / 0 |
| prefix_sort | count | f5 | 549.7 / 1844.2 / 902.5 | 3 / 3 | 214.4 / 721.5 / 352.0 | 3 / 3 |
| string_sort | count | f5 | 619.1 / 619.2 / 648.6 | 2 / 3 | 242.0 / 241.7 / 248.2 | 1 / 3 |
| sort | count | f5 | 1122.4 / 1115.5 / 1614.8 | 1 / 3 | 440.2 / 435.5 / 627.0 | 1 / 3 |
| sort_proxy | count | f5 | 3026.9 / 3047.9 / 3054.9 | 3 / 3 | 1185.8 / 1194.7 / 1197.4 | 3 / 3 |
| prefix_sort | finite | f5 | 549.0 / 1842.3 / 896.2 | 3 / 3 | 214.3 / 721.0 / 349.7 | 3 / 3 |
| string_sort | finite | f5 | 622.8 / 620.7 / 649.1 | 1 / 3 | 243.2 / 244.2 / 248.4 | 1 / 3 |
| sort | finite | f5 | 1138.7 / 1117.5 / 1629.1 | 1 / 3 | 445.3 / 437.4 / 632.3 | 1 / 3 |
| sort_proxy | finite | f5 | 3034.3 / 3047.7 / 3051.1 | 3 / 3 | 1189.5 / 1194.6 / 1195.3 | 3 / 3 |
| prefix_sort | count | f6 | 553.9 / 1843.4 / 890.7 | 3 / 3 | 216.3 / 721.5 / 347.8 | 3 / 3 |
| string_sort | count | f6 | 622.8 / 619.5 / 644.7 | 1 / 3 | 243.3 / 241.4 / 246.8 | 1 / 3 |
| sort | count | f6 | 1123.4 / 1122.2 / 1619.3 | 1 / 3 | 441.8 / 438.7 / 628.7 | 1 / 3 |
| sort_proxy | count | f6 | 3044.0 / 3014.4 / 3018.3 | 0 / 0 | 1196.2 / 1185.8 / 1182.6 | 0 / 0 |
| prefix_sort | finite | f6 | 551.0 / 1844.3 / 892.9 | 3 / 3 | 215.1 / 722.9 / 348.0 | 3 / 3 |
| string_sort | finite | f6 | 620.5 / 621.4 / 653.2 | 2 / 3 | 242.0 / 242.8 / 253.6 | 2 / 3 |
| sort | finite | f6 | 1126.9 / 1124.5 / 1618.6 | 1 / 3 | 438.9 / 438.5 / 628.5 | 1 / 3 |
| sort_proxy | finite | f6 | 3049.1 / 3036.3 / 3017.8 | 0 / 0 | 1191.9 / 1186.9 / 1183.5 | 0 / 0 |
| prefix_sort | count | f6l64 | 553.6 / 1836.4 / 900.9 | 3 / 3 | 216.2 / 719.2 / 351.5 | 3 / 3 |
| string_sort | count | f6l64 | 630.3 / 627.7 / 651.3 | 1 / 3 | 245.9 / 245.8 / 249.2 | 1 / 3 |
| sort | count | f6l64 | 1124.6 / 1118.2 / 1602.2 | 1 / 3 | 440.7 / 436.6 / 622.6 | 1 / 3 |
| sort_proxy | count | f6l64 | 3038.5 / 3061.3 / 3037.4 | 3 / 1 | 1191.2 / 1199.9 / 1190.1 | 3 / 1 |
| prefix_sort | finite | f6l64 | 550.1 / 1836.4 / 905.6 | 3 / 3 | 214.7 / 718.7 / 353.9 | 3 / 3 |
| string_sort | finite | f6l64 | 620.0 / 625.9 / 655.6 | 3 / 3 | 242.3 / 246.1 / 252.3 | 3 / 3 |
| sort | finite | f6l64 | 1129.9 / 1122.3 / 1597.8 | 1 / 3 | 442.3 / 441.7 / 621.1 | 1 / 3 |
| sort_proxy | finite | f6l64 | 3020.2 / 3051.6 / 3037.6 | 3 / 3 | 1184.3 / 1198.1 / 1190.8 | 3 / 3 |
| prefix_sort | count | l64 | 552.5 / 1837.6 / 893.9 | 3 / 3 | 215.7 / 719.1 / 348.6 | 3 / 3 |
| string_sort | count | l64 | 620.3 / 617.8 / 655.7 | 1 / 3 | 242.3 / 241.3 / 251.5 | 1 / 3 |
| sort | count | l64 | 1120.8 / 1125.0 / 1593.8 | 3 / 3 | 438.0 / 441.8 / 618.7 | 3 / 3 |
| sort_proxy | count | l64 | 3048.0 / 3022.3 / 3044.4 | 0 / 1 | 1194.9 / 1184.7 / 1192.7 | 0 / 1 |
| prefix_sort | finite | l64 | 551.6 / 1840.5 / 891.9 | 3 / 3 | 215.3 / 720.3 / 348.1 | 3 / 3 |
| string_sort | finite | l64 | 620.2 / 626.2 / 648.9 | 2 / 3 | 242.3 / 244.1 / 248.7 | 3 / 3 |
| sort | finite | l64 | 1125.9 / 1116.3 / 1593.9 | 1 / 3 | 438.7 / 435.9 / 620.7 | 1 / 3 |
| sort_proxy | finite | l64 | 3013.5 / 3017.3 / 3063.2 | 2 / 3 | 1180.9 / 1180.1 / 1200.8 | 1 / 3 |
| prefix_sort | count | none | 547.5 / 1841.3 / 893.4 | 3 / 3 | 213.7 / 721.4 / 348.7 | 3 / 3 |
| string_sort | count | none | 622.8 / 631.4 / 657.7 | 3 / 3 | 243.3 / 246.5 / 253.7 | 3 / 3 |
| sort | count | none | 1102.2 / 1106.8 / 1615.4 | 3 / 3 | 432.8 / 432.8 / 627.7 | 3 / 3 |
| sort_proxy | count | none | 3027.7 / 3041.3 / 2999.2 | 3 / 0 | 1186.4 / 1192.7 / 1175.4 | 3 / 0 |
| prefix_sort | finite | none | 550.9 / 1837.5 / 893.1 | 3 / 3 | 215.0 / 719.5 / 348.4 | 3 / 3 |
| string_sort | finite | none | 622.2 / 618.4 / 648.2 | 1 / 3 | 243.2 / 241.4 / 249.7 | 1 / 3 |
| sort | finite | none | 1099.0 / 1111.3 / 1622.3 | 2 / 3 | 429.0 / 437.1 / 629.5 | 3 / 3 |
| sort_proxy | finite | none | 3053.9 / 3065.2 / 2994.3 | 3 / 1 | 1202.5 / 1201.5 / 1173.0 | 2 / 1 |

### Heap leaves on bygg, 4a1c67f / 0b48ebb

Wall invocation a09b541b, layout invocation 587eec2d.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| heap_leaves | count | wall | 3421.0 / 3202.0 | 0 | 1344.1 / 1255.6 | 0 |
| heap_leaves | finite | wall | 3382.5 / 3215.2 | 0 | 1326.9 / 1251.2 | 0 |
| heap_leaves | count | f5 | 3455.8 / 3146.5 | 0 | 1348.3 / 1226.3 | 0 |
| heap_leaves | finite | f5 | 3469.6 / 3152.7 | 0 | 1349.4 / 1230.9 | 0 |
| heap_leaves | count | f6 | 3486.5 / 3212.3 | 0 | 1361.2 / 1259.8 | 0 |
| heap_leaves | finite | f6 | 3533.1 / 3207.7 | 0 | 1387.1 / 1259.4 | 0 |
| heap_leaves | count | f6l64 | 3348.1 / 3213.7 | 0 | 1307.1 / 1259.1 | 1 |
| heap_leaves | finite | f6l64 | 3341.0 / 3236.4 | 0 | 1309.2 / 1275.3 | 0 |
| heap_leaves | count | l64 | 3310.6 / 3247.5 | 0 | 1294.5 / 1277.9 | 0 |
| heap_leaves | finite | l64 | 3376.4 / 3240.7 | 1 | 1320.5 / 1268.3 | 1 |
| heap_leaves | count | none | 3350.0 / 3162.2 | 0 | 1315.1 / 1236.0 | 0 |
| heap_leaves | finite | none | 3374.7 / 3197.1 | 0 | 1314.2 / 1253.9 | 0 |

### Same-binary controls on bygg

Five launches per workload and meter, median (minimum to maximum) in ms.

| Commit | Workload | Meter | Wall | WARM | Run |
|---|---|---|---:|---:|---|
| 61b6b4e | prefix_sort | count | 551.7 (547.6 to 553.3) | 214.8 (213.4 to 216.2) | 90e7ebbb |
| 61b6b4e | string_sort | count | 620.3 (616.6 to 629.6) | 242.2 (240.2 to 245.8) | ab32c17f |
| 61b6b4e | sort | count | 1103.7 (1099.2 to 1107.5) | 429.2 (428.2 to 432.4) | c4d88b43 |
| 61b6b4e | sort_proxy | count | 3050.4 (3027.1 to 3070.5) | 1199.3 (1186.5 to 1203.7) | 5b51e6c1 |
| 61b6b4e | prefix_sort | finite | 552.0 (548.6 to 559.2) | 214.9 (213.9 to 216.8) | 0d94fac3 |
| 61b6b4e | string_sort | finite | 620.4 (619.9 to 628.7) | 242.2 (241.9 to 245.6) | ba02e1d7 |
| 61b6b4e | sort | finite | 1118.7 (1101.8 to 1128.4) | 438.3 (429.8 to 441.9) | 17f99a59 |
| 61b6b4e | sort_proxy | finite | 3029.8 (3023.7 to 3072.9) | 1186.9 (1184.1 to 1204.7) | b351fff4 |
| 4a1c67f | heap_leaves | count | 3341.9 (3327.8 to 3377.6) | 1311.5 (1301.3 to 1325.5) | a9dab9dc |
| 4a1c67f | heap_leaves | finite | 3386.3 (3378.4 to 3426.9) | 1334.8 (1325.4 to 1366.0) | 20a80847 |

## Math and table candidate comparisons, 2026-12-26

On bygg, release, three interleaved rounds with one launch per cell,
all three arms built with `--commit`. Each candidate adds one change to
its parent. The older baseline predates the original slowdown and other
changes. Only the parent comparison isolates the candidate. The candidate
and baseline comparisons use the same launches.

| Change | Candidate | Parent | Older baseline | Wall invocation | Layout invocation |
|---|---|---|---|---|---|
| math | 3f727f6 | 5dc7462 | f6e87cf | 1d2770b4 | 6e467237 |
| move | 4646f1a | 3f727f6 | 0b48ebb | 6ed39c9f | c9591084 |
| shift | dc88f61 | 4646f1a | 0b48ebb | 289d4ee8 | 4c5c66c0 |
| sort | 5b1fc19 | dc88f61 | 0b48ebb | b97acd42 | 8a87de20 |

`string_sort` uses short strings. `prefix_sort` prepends the same 64 bytes
to every key, preserving the ordering and forcing a tie on every cached
word in 5b1fc19. `sort` mixes strings and numbers in separate arrays.
`sort_proxy` uses numbers through metamethods. The two leaves workloads
mix calls, including math in `library_leaves` and end insertions and
removals in `heap_leaves`.

**Keep 3f727f6.** The specialized unary path won all 30 alignment pairs
against its parent and 27 of 30 on mixed library calls. Its finite unary
median was within 0.8% of f6e87cf in all recipes. Counting and validation
still come from the shared evaluator. The mixed finite default-recipe
sample split, with paired WARM deltas from -7.7% to +5.3%. The repeat
below won all six mixed-call pairs against the parent.

**Keep 4646f1a.** The raw read has just checked usability. Removing the
second check retains the debit on each reached write and won 29 of 30
alignment pairs. The one loss was a 7.0% WARM increase between decreases
of 6.2% and 5.6%. One independent finite control reached 830.2 ms against
a 767.9 ms median. The gap to 0b48ebb was at most 1.5% across recipes,
too small to price the debit separately. The neighbouring shift lost
up to 2.8% in the sweep but improved in both plain wall comparisons.

**Keep dc88f61.** Short shifts won 29 of 30 alignment pairs. The mixed
heap workload lost on the initial default build, but won 16 of 30
alignment pairs and changed sign with layout. The best-of-three repeat
confirmed the default build tradeoff. Count lost 3.5% on heap leaves
against a 2.9% shift gain. Finite lost 1.7% against a 4.8% shift gain.
These scripts have different operation mixes and iteration counts.
The decision favors the consistent shift improvement across layouts and
the larger relative gain on the game meter. The default mixed-workload
loss is real for these builds and merits a recheck after relinking.
Raw moves stayed within
1.1% of the parent across recipes. Short shifts remain 4.9% to 8.3%
above 0b48ebb in count and 4.8% to 10.2% in finite, losing all 30
historical pairs. The current algorithm checks whether a hole requires a
split and settles the writes reached after storage can fail. Those
obligations survive the faster full admission. The historical comparison
cannot assign the entire remainder to them or establish a lower bound.

**Keep 5b1fc19 and address tied keys.** Short strings and mixed sort each
won all 30 alignment pairs against both references. Proxy sort moved
between -1.4% and +1.0% against the parent. With a long common prefix the
candidate lost every pair, 13.9% to 15.8% above its parent and 103.6% to
107.1% above 0b48ebb. Every comparison now reads the cached words and
then follows two source indices to fetch both full strings. The parent
also fetches both strings but has the values directly. The older baseline
cached byte slices in a second buffer. Full comparison on a tie preserves
byte ordering, including embedded zeros. Caching a word that always ties
is avoidable. Skipping bytes common to the entire input before caching
the next word is a follow-up outside these timings.

### Candidate medians and agreement

Each timing cell gives candidate / parent / older baseline medians in ms.
Wins count the rounds out of three where the candidate was faster than
the parent / older baseline. Wall includes the standalone footer in SETUP.
WARM is the sidecar span for repeated calls after setup. The unmodified
layout recipe (`none`) is a separate run from `wall`.


**Math wall**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| unary_math | count | wall | 685.6 / 779.1 / 683.8 | 3 / 1 | 267.3 / 304.6 / 266.9 | 3 / 1 |
| library_leaves | count | wall | 3008.5 / 3104.5 / 2999.3 | 3 / 1 | 1164.6 / 1206.0 / 1166.4 | 3 / 2 |
| unary_math | finite | wall | 681.1 / 788.2 / 676.7 | 3 / 0 | 266.6 / 309.3 / 265.2 | 3 / 0 |
| library_leaves | finite | wall | 3034.3 / 3084.2 / 2959.1 | 2 / 0 | 1184.4 / 1206.8 / 1151.9 | 2 / 0 |

**Move wall**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| raw_move | count | wall | 766.3 / 818.2 / 761.2 | 3 / 0 | 299.8 / 320.2 / 298.2 | 3 / 0 |
| raw_shift | count | wall | 840.4 / 852.3 / 754.9 | 3 / 0 | 328.8 / 333.5 / 295.1 | 3 / 0 |
| raw_move | finite | wall | 767.4 / 816.8 / 763.6 | 3 / 0 | 300.5 / 319.5 / 298.6 | 3 / 0 |
| raw_shift | finite | wall | 849.3 / 867.7 / 755.0 | 3 / 0 | 332.3 / 340.2 / 295.0 | 3 / 0 |

**Shift wall**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| raw_shift | count | wall | 822.3 / 841.6 / 762.1 | 3 / 0 | 322.0 / 329.3 / 298.4 | 3 / 0 |
| heap_leaves | count | wall | 3498.0 / 3352.5 / 3201.4 | 0 / 0 | 1350.9 / 1311.9 / 1254.1 | 0 / 0 |
| raw_move | count | wall | 765.9 / 767.5 / 758.5 | 3 / 1 | 299.6 / 299.7 / 296.8 | 2 / 0 |
| raw_shift | finite | wall | 820.7 / 854.4 / 752.8 | 3 / 0 | 322.2 / 334.0 / 294.1 | 3 / 0 |
| heap_leaves | finite | wall | 3461.1 / 3348.3 / 3181.3 | 0 / 0 | 1348.2 / 1310.5 / 1245.3 | 1 / 0 |
| raw_move | finite | wall | 766.6 / 766.4 / 758.4 | 0 / 0 | 300.1 / 299.5 / 296.7 | 0 / 0 |

**Sort wall**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| string_sort | count | wall | 623.6 / 1345.6 / 650.4 | 3 / 3 | 243.4 / 526.0 / 249.5 | 3 / 3 |
| prefix_sort | count | wall | 1852.2 / 1608.0 / 903.7 | 0 / 0 | 724.0 / 630.5 / 352.4 | 0 / 0 |
| sort | count | wall | 1115.3 / 2044.2 / 1616.9 | 3 / 3 | 436.2 / 800.3 / 626.8 | 3 / 3 |
| sort_proxy | count | wall | 3052.4 / 3038.2 / 3055.8 | 0 / 2 | 1197.0 / 1192.3 / 1197.6 | 0 / 2 |
| string_sort | finite | wall | 619.1 / 1333.6 / 639.7 | 3 / 3 | 241.6 / 522.2 / 245.5 | 3 / 3 |
| prefix_sort | finite | wall | 1838.8 / 1607.8 / 900.6 | 0 / 0 | 719.7 / 628.6 / 350.7 | 0 / 0 |
| sort | finite | wall | 1118.0 / 2038.1 / 1619.6 | 3 / 3 | 436.5 / 797.8 / 629.7 | 3 / 3 |
| sort_proxy | finite | wall | 3084.4 / 3035.7 / 3045.7 | 0 / 0 | 1208.8 / 1190.4 / 1194.0 | 0 / 0 |

**Math alignment sweep**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| unary_math | count | f5 | 677.4 / 777.8 / 680.4 | 3 / 2 | 265.1 / 304.4 / 266.4 | 3 / 2 |
| library_leaves | count | f5 | 2946.1 / 3206.0 / 2972.0 | 3 / 3 | 1155.5 / 1262.3 / 1161.8 | 3 / 2 |
| unary_math | finite | f5 | 681.5 / 778.1 / 679.1 | 3 / 1 | 269.4 / 304.5 / 265.0 | 3 / 1 |
| library_leaves | finite | f5 | 2960.1 / 3188.3 / 2957.3 | 3 / 1 | 1153.3 / 1236.3 / 1162.4 | 3 / 2 |
| unary_math | count | f6 | 694.1 / 781.4 / 676.3 | 3 / 1 | 265.5 / 306.2 / 264.7 | 3 / 1 |
| library_leaves | count | f6 | 3012.2 / 3101.3 / 2944.7 | 2 / 0 | 1172.5 / 1218.7 / 1152.5 | 3 / 1 |
| unary_math | finite | f6 | 677.9 / 777.7 / 678.5 | 3 / 2 | 264.6 / 303.3 / 265.7 | 3 / 3 |
| library_leaves | finite | f6 | 2974.0 / 3093.8 / 2943.3 | 3 / 1 | 1139.5 / 1210.4 / 1154.0 | 3 / 3 |
| unary_math | count | f6l64 | 680.7 / 774.4 / 678.8 | 3 / 1 | 266.1 / 303.0 / 265.4 | 3 / 1 |
| library_leaves | count | f6l64 | 2999.0 / 3073.6 / 2943.9 | 3 / 0 | 1162.3 / 1204.8 / 1149.7 | 3 / 0 |
| unary_math | finite | f6l64 | 679.7 / 777.8 / 677.0 | 3 / 0 | 266.1 / 304.4 / 264.6 | 3 / 0 |
| library_leaves | finite | f6l64 | 3042.2 / 3097.6 / 2943.3 | 3 / 0 | 1166.4 / 1222.0 / 1155.2 | 3 / 1 |
| unary_math | count | l64 | 677.5 / 787.2 / 678.9 | 3 / 1 | 265.6 / 307.5 / 266.4 | 3 / 2 |
| library_leaves | count | l64 | 2995.0 / 3152.6 / 2924.7 | 3 / 1 | 1168.9 / 1240.7 / 1139.9 | 3 / 1 |
| unary_math | finite | l64 | 678.6 / 792.9 / 682.2 | 3 / 1 | 265.1 / 314.8 / 268.2 | 3 / 1 |
| library_leaves | finite | l64 | 2963.0 / 3188.4 / 2936.4 | 3 / 1 | 1160.7 / 1270.5 / 1150.9 | 3 / 1 |
| unary_math | count | none | 677.8 / 773.6 / 676.2 | 3 / 0 | 265.2 / 302.5 / 264.4 | 3 / 1 |
| library_leaves | count | none | 3005.8 / 3132.5 / 3134.2 | 3 / 3 | 1174.3 / 1241.2 / 1216.2 | 3 / 3 |
| unary_math | finite | none | 680.1 / 776.1 / 674.9 | 3 / 1 | 266.0 / 303.7 / 264.8 | 3 / 1 |
| library_leaves | finite | none | 3174.5 / 3128.5 / 2988.2 | 1 / 0 | 1262.2 / 1215.2 / 1154.2 | 1 / 0 |

**Move alignment sweep**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| raw_move | count | f5 | 763.6 / 817.3 / 762.4 | 3 / 1 | 299.4 / 319.5 / 298.3 | 3 / 1 |
| raw_shift | count | f5 | 866.2 / 863.5 / 748.0 | 0 / 0 | 339.3 / 338.3 / 293.3 | 0 / 0 |
| raw_move | finite | f5 | 761.8 / 815.4 / 761.6 | 3 / 1 | 298.1 / 319.3 / 298.3 | 3 / 2 |
| raw_shift | finite | f5 | 892.5 / 886.9 / 748.4 | 2 / 0 | 349.4 / 348.0 / 292.8 | 2 / 0 |
| raw_move | count | f6 | 762.5 / 812.9 / 762.9 | 3 / 2 | 298.5 / 317.9 / 298.5 | 3 / 3 |
| raw_shift | count | f6 | 855.2 / 855.2 / 749.6 | 2 / 0 | 335.0 / 334.6 / 293.9 | 1 / 0 |
| raw_move | finite | f6 | 763.0 / 813.9 / 762.8 | 3 / 1 | 297.9 / 318.4 / 298.7 | 3 / 2 |
| raw_shift | finite | f6 | 873.0 / 870.5 / 751.1 | 1 / 0 | 342.2 / 341.6 / 292.2 | 1 / 0 |
| raw_move | count | f6l64 | 764.5 / 811.0 / 753.1 | 3 / 0 | 299.2 / 317.2 / 294.5 | 3 / 0 |
| raw_shift | count | f6l64 | 833.1 / 819.9 / 744.0 | 0 / 0 | 326.0 / 320.4 / 291.1 | 0 / 0 |
| raw_move | finite | f6l64 | 763.7 / 811.7 / 752.3 | 3 / 0 | 299.0 / 318.1 / 294.1 | 3 / 0 |
| raw_shift | finite | f6l64 | 847.9 / 834.5 / 745.2 | 0 / 0 | 331.9 / 326.8 / 291.1 | 0 / 0 |
| raw_move | count | l64 | 760.1 / 810.1 / 756.7 | 3 / 1 | 296.3 / 316.9 / 295.9 | 3 / 2 |
| raw_shift | count | l64 | 870.2 / 846.4 / 777.1 | 0 / 0 | 340.9 / 332.5 / 304.0 | 0 / 0 |
| raw_move | finite | l64 | 765.9 / 811.5 / 757.6 | 2 / 1 | 299.8 / 317.5 / 296.8 | 2 / 1 |
| raw_shift | finite | l64 | 885.9 / 870.1 / 779.8 | 0 / 0 | 347.0 / 340.5 / 304.7 | 0 / 0 |
| raw_move | count | none | 765.4 / 809.8 / 755.1 | 3 / 0 | 299.6 / 316.7 / 295.5 | 3 / 0 |
| raw_shift | count | none | 866.8 / 855.0 / 777.1 | 0 / 0 | 338.6 / 334.6 / 304.4 | 0 / 0 |
| raw_move | finite | none | 761.2 / 814.9 / 758.1 | 3 / 0 | 297.6 / 318.6 / 296.7 | 3 / 1 |
| raw_shift | finite | none | 873.3 / 879.8 / 784.5 | 3 / 0 | 342.4 / 344.3 / 306.3 | 3 / 0 |

**Shift alignment sweep**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| raw_shift | count | f5 | 803.3 / 871.8 / 766.0 | 3 / 0 | 315.5 / 341.1 / 300.4 | 3 / 0 |
| raw_move | count | f5 | 764.7 / 764.3 / 766.6 | 0 / 2 | 299.7 / 298.2 / 299.6 | 0 / 1 |
| heap_leaves | count | f5 | 3334.7 / 3364.4 / 3199.1 | 2 / 0 | 1306.3 / 1312.9 / 1242.5 | 2 / 0 |
| raw_shift | finite | f5 | 807.0 / 879.9 / 769.7 | 3 / 0 | 315.1 / 343.8 / 300.6 | 3 / 0 |
| raw_move | finite | f5 | 762.9 / 761.7 / 764.7 | 1 / 2 | 298.8 / 298.6 / 299.6 | 1 / 2 |
| heap_leaves | finite | f5 | 3324.3 / 3345.6 / 3145.3 | 2 / 0 | 1298.7 / 1315.7 / 1231.8 | 2 / 0 |
| raw_shift | count | f6 | 826.7 / 840.6 / 764.8 | 2 / 0 | 323.9 / 329.3 / 300.8 | 2 / 0 |
| raw_move | count | f6 | 760.7 / 766.7 / 765.4 | 3 / 2 | 298.1 / 300.5 / 299.3 | 3 / 2 |
| heap_leaves | count | f6 | 3497.7 / 3397.8 / 3226.5 | 0 / 0 | 1372.1 / 1328.0 / 1268.8 | 0 / 0 |
| raw_shift | finite | f6 | 827.5 / 859.6 / 750.6 | 3 / 0 | 324.1 / 337.4 / 293.5 | 3 / 0 |
| raw_move | finite | f6 | 776.3 / 767.9 / 763.1 | 0 / 0 | 304.0 / 299.5 / 298.9 | 0 / 0 |
| heap_leaves | finite | f6 | 3511.2 / 3456.8 / 3182.2 | 0 / 0 | 1365.9 / 1345.2 / 1249.2 | 0 / 0 |
| raw_shift | count | f6l64 | 798.0 / 862.4 / 742.7 | 3 / 0 | 313.3 / 339.2 / 290.4 | 3 / 0 |
| raw_move | count | f6l64 | 767.0 / 766.7 / 757.3 | 1 / 0 | 300.3 / 299.2 / 295.8 | 1 / 0 |
| heap_leaves | count | f6l64 | 3352.9 / 3408.2 / 3214.4 | 3 / 0 | 1307.3 / 1323.7 / 1256.0 | 3 / 0 |
| raw_shift | finite | f6l64 | 801.5 / 865.9 / 755.4 | 3 / 0 | 314.6 / 339.1 / 295.3 | 3 / 0 |
| raw_move | finite | f6l64 | 765.3 / 764.8 / 754.5 | 1 / 0 | 298.6 / 297.8 / 295.0 | 1 / 0 |
| heap_leaves | finite | f6l64 | 3337.9 / 3398.6 / 3225.2 | 2 / 0 | 1307.1 / 1330.1 / 1267.7 | 2 / 0 |
| raw_shift | count | l64 | 813.2 / 845.4 / 758.3 | 3 / 0 | 318.1 / 331.6 / 297.5 | 3 / 0 |
| raw_move | count | l64 | 759.0 / 761.0 / 760.0 | 2 / 1 | 296.7 / 297.8 / 297.0 | 2 / 2 |
| heap_leaves | count | l64 | 3245.8 / 3333.3 / 3252.8 | 3 / 1 | 1268.6 / 1307.0 / 1267.7 | 3 / 1 |
| raw_shift | finite | l64 | 815.2 / 862.8 / 760.2 | 3 / 0 | 317.2 / 336.7 / 297.0 | 3 / 0 |
| raw_move | finite | l64 | 762.2 / 766.3 / 760.7 | 3 / 1 | 296.5 / 298.6 / 297.4 | 3 / 2 |
| heap_leaves | finite | l64 | 3254.2 / 3355.3 / 3257.3 | 3 / 1 | 1274.3 / 1311.1 / 1272.6 | 3 / 1 |
| raw_shift | count | none | 841.6 / 870.8 / 777.3 | 3 / 0 | 329.4 / 340.5 / 305.0 | 3 / 0 |
| raw_move | count | none | 764.4 / 765.1 / 758.2 | 1 / 0 | 298.9 / 299.3 / 296.6 | 2 / 0 |
| heap_leaves | count | none | 3430.4 / 3329.9 / 3178.4 | 0 / 0 | 1345.6 / 1302.1 / 1254.9 | 0 / 0 |
| raw_shift | finite | none | 843.4 / 873.0 / 777.1 | 3 / 0 | 331.0 / 340.9 / 303.9 | 3 / 0 |
| raw_move | finite | none | 763.2 / 761.1 / 755.6 | 1 / 0 | 298.8 / 297.7 / 296.5 | 1 / 0 |
| heap_leaves | finite | none | 3461.5 / 3400.5 / 3163.6 | 1 / 0 | 1354.0 / 1327.9 / 1240.2 | 1 / 0 |

**Sort alignment sweep**

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| string_sort | count | f5 | 628.9 / 1341.4 / 646.0 | 3 / 3 | 245.1 / 524.0 / 248.1 | 3 / 2 |
| prefix_sort | count | f5 | 1853.3 / 1601.1 / 900.5 | 0 / 0 | 725.7 / 627.3 / 351.8 | 0 / 0 |
| sort | count | f5 | 1117.7 / 2054.1 / 1616.6 | 3 / 3 | 438.1 / 804.3 / 626.1 | 3 / 3 |
| sort_proxy | count | f5 | 3051.1 / 3022.9 / 3022.6 | 0 / 0 | 1196.1 / 1187.3 / 1185.7 | 0 / 0 |
| string_sort | finite | f5 | 625.2 / 1334.9 / 644.8 | 3 / 3 | 244.0 / 522.7 / 246.5 | 3 / 3 |
| prefix_sort | finite | f5 | 1837.5 / 1597.4 / 895.4 | 0 / 0 | 719.5 / 625.5 / 350.0 | 0 / 0 |
| sort | finite | f5 | 1118.3 / 2050.2 / 1609.2 | 3 / 3 | 436.8 / 802.9 / 627.1 | 3 / 3 |
| sort_proxy | finite | f5 | 3060.2 / 3028.5 / 3017.7 | 0 / 0 | 1198.5 / 1187.4 / 1183.2 | 0 / 0 |
| string_sort | count | f6 | 617.6 / 1336.2 / 643.2 | 3 / 3 | 241.2 / 522.1 / 247.7 | 3 / 3 |
| prefix_sort | count | f6 | 1842.8 / 1599.3 / 890.0 | 0 / 0 | 721.2 / 625.6 / 346.5 | 0 / 0 |
| sort | count | f6 | 1121.9 / 2050.3 / 1611.4 | 3 / 3 | 439.6 / 803.5 / 626.5 | 3 / 3 |
| sort_proxy | count | f6 | 3024.1 / 3058.9 / 3022.7 | 3 / 1 | 1184.1 / 1199.9 / 1184.4 | 3 / 2 |
| string_sort | finite | f6 | 619.4 / 1332.5 / 648.9 | 3 / 3 | 241.8 / 521.6 / 250.5 | 3 / 3 |
| prefix_sort | finite | f6 | 1842.3 / 1601.3 / 894.4 | 0 / 0 | 721.3 / 626.2 / 349.9 | 0 / 0 |
| sort | finite | f6 | 1122.1 / 2052.1 / 1612.3 | 3 / 3 | 439.6 / 802.5 / 627.7 | 3 / 3 |
| sort_proxy | finite | f6 | 3031.1 / 3045.4 / 3025.1 | 3 / 0 | 1188.1 / 1192.4 / 1183.9 | 2 / 0 |
| string_sort | count | f6l64 | 620.9 / 1331.0 / 647.3 | 3 / 3 | 242.4 / 521.4 / 249.3 | 3 / 3 |
| prefix_sort | count | f6l64 | 1834.5 / 1603.4 / 899.1 | 0 / 0 | 718.3 / 627.4 / 350.8 | 0 / 0 |
| sort | count | f6l64 | 1119.8 / 2048.4 / 1601.7 | 3 / 3 | 438.7 / 801.9 / 620.6 | 3 / 3 |
| sort_proxy | count | f6l64 | 3031.6 / 3046.3 / 3032.1 | 3 / 1 | 1185.7 / 1193.4 / 1188.3 | 3 / 1 |
| string_sort | finite | f6l64 | 619.3 / 1337.2 / 651.0 | 3 / 3 | 241.5 / 522.6 / 249.5 | 3 / 3 |
| prefix_sort | finite | f6l64 | 1830.6 / 1602.0 / 899.1 | 0 / 0 | 717.2 / 627.3 / 350.7 | 0 / 0 |
| sort | finite | f6l64 | 1130.5 / 2053.4 / 1594.9 | 3 / 3 | 441.4 / 802.5 / 618.6 | 3 / 3 |
| sort_proxy | finite | f6l64 | 3043.6 / 3043.5 / 3023.8 | 1 / 0 | 1194.3 / 1196.1 / 1184.9 | 2 / 0 |
| string_sort | count | l64 | 619.0 / 1337.6 / 646.4 | 3 / 3 | 242.1 / 523.0 / 247.1 | 3 / 3 |
| prefix_sort | count | l64 | 1836.5 / 1612.2 / 895.6 | 0 / 0 | 718.6 / 630.6 / 349.6 | 0 / 0 |
| sort | count | l64 | 1117.7 / 2054.0 / 1595.5 | 3 / 3 | 435.3 / 804.5 / 620.7 | 3 / 3 |
| sort_proxy | count | l64 | 3036.0 / 3060.7 / 3027.5 | 3 / 1 | 1193.3 / 1199.1 / 1186.1 | 3 / 1 |
| string_sort | finite | l64 | 620.6 / 1333.2 / 642.0 | 3 / 3 | 242.2 / 522.6 / 247.7 | 3 / 3 |
| prefix_sort | finite | l64 | 1838.0 / 1609.4 / 889.8 | 0 / 0 | 718.9 / 631.1 / 347.1 | 0 / 0 |
| sort | finite | l64 | 1118.6 / 2042.2 / 1597.1 | 3 / 3 | 436.8 / 799.8 / 620.8 | 3 / 3 |
| sort_proxy | finite | l64 | 3026.4 / 3069.1 / 3038.3 | 3 / 3 | 1185.1 / 1205.1 / 1189.4 | 3 / 3 |
| string_sort | count | none | 617.5 / 1336.1 / 652.9 | 3 / 3 | 241.1 / 522.4 / 249.5 | 3 / 3 |
| prefix_sort | count | none | 1830.1 / 1599.4 / 893.9 | 0 / 0 | 716.5 / 626.0 / 349.0 | 0 / 0 |
| sort | count | none | 1113.3 / 2030.4 / 1614.3 | 3 / 3 | 432.1 / 796.0 / 628.6 | 3 / 3 |
| sort_proxy | count | none | 3040.4 / 3033.7 / 2993.2 | 2 / 0 | 1191.8 / 1189.2 / 1174.0 | 2 / 0 |
| string_sort | finite | none | 619.6 / 1333.7 / 647.1 | 3 / 3 | 243.4 / 522.3 / 249.6 | 3 / 3 |
| prefix_sort | finite | none | 1834.9 / 1602.4 / 892.1 | 0 / 0 | 719.2 / 626.8 / 348.0 | 0 / 0 |
| sort | finite | none | 1103.6 / 2035.4 / 1613.7 | 3 / 3 | 431.4 / 796.7 / 628.2 | 3 / 3 |
| sort_proxy | finite | none | 3024.1 / 3043.4 / 3005.3 | 2 / 0 | 1186.0 / 1193.2 / 1178.4 | 2 / 0 |

### Default build repeat

On bygg, release, the same three commits in the same column order for
each change. Three interleaved rounds, best of three launches per cell,
with WARM from the winning wall launch. Math is invocation 5e054700,
shift fa1311c9. Both mixed workloads warranted a repeat because the
default recipe and the wider alignment sweep disagreed.

| Workload | Meter | Recipe | Wall | Wins | WARM | Wins |
|---|---|---|---:|---:|---:|---:|
| library_leaves | count | wall | 2988.9 / 3118.0 / 2982.3 | 3 / 1 | 1173.8 / 1206.8 / 1169.4 | 3 / 1 |
| library_leaves | finite | wall | 2967.2 / 3074.5 / 2958.7 | 3 / 0 | 1162.6 / 1205.3 / 1156.6 | 3 / 0 |
| raw_shift | count | wall | 835.0 / 859.7 / 772.8 | 3 / 0 | 326.2 / 336.9 / 302.5 | 3 / 0 |
| heap_leaves | count | wall | 3417.9 / 3301.9 / 3161.8 | 0 / 0 | 1339.6 / 1294.7 / 1237.8 | 0 / 0 |
| raw_shift | finite | wall | 829.1 / 871.1 / 770.6 | 3 / 0 | 325.3 / 341.7 / 301.0 | 3 / 0 |
| heap_leaves | finite | wall | 3394.4 / 3339.2 / 3172.9 | 0 / 0 | 1330.1 / 1308.3 / 1243.0 | 0 / 0 |

### Five-launch controls

Same candidate binary within each cell, one launch per sample. Each
timing gives the median and the minimum to maximum in ms.

| Commit | Workload | Meter | Wall | WARM | Run |
|---|---|---|---:|---:|---|
| 3f727f6 | unary_math | count | 684.5 (682.1 to 694.9) | 266.7 (266.2 to 267.2) | 998e3918 |
| 3f727f6 | library_leaves | count | 3063.9 (2966.3 to 3072.1) | 1181.2 (1163.1 to 1197.1) | ae9508e2 |
| 3f727f6 | unary_math | finite | 679.4 (676.7 to 680.5) | 265.6 (264.3 to 266.7) | 5e0ffd39 |
| 3f727f6 | library_leaves | finite | 3023.0 (2962.9 to 3040.2) | 1183.8 (1163.3 to 1226.8) | f799de6a |
| 4646f1a | raw_move | count | 770.3 (768.5 to 775.4) | 301.5 (300.9 to 303.4) | ad269279 |
| 4646f1a | raw_shift | count | 885.2 (882.9 to 898.5) | 346.5 (344.8 to 351.5) | d760ccbd |
| 4646f1a | raw_move | finite | 767.9 (765.8 to 830.2) | 300.4 (299.0 to 324.6) | 7b8fd879 |
| 4646f1a | raw_shift | finite | 904.1 (891.3 to 911.1) | 351.1 (348.9 to 354.1) | 59a3afb8 |
| dc88f61 | raw_shift | count | 839.9 (825.0 to 860.3) | 329.4 (322.5 to 336.7) | 2b88c151 |
| dc88f61 | heap_leaves | count | 3420.4 (3407.4 to 3450.1) | 1338.5 (1335.4 to 1353.0) | f8cbdcff |
| dc88f61 | raw_move | count | 762.8 (760.6 to 763.6) | 299.0 (298.3 to 299.2) | d03417f3 |
| dc88f61 | raw_shift | finite | 835.1 (834.7 to 842.4) | 328.1 (327.3 to 330.3) | 9b6d84d8 |
| dc88f61 | heap_leaves | finite | 3457.8 (3453.8 to 3463.5) | 1354.1 (1337.8 to 1361.5) | 22e1f581 |
| dc88f61 | raw_move | finite | 761.4 (758.8 to 767.1) | 298.6 (296.7 to 301.3) | 089fe5bd |
| 5b1fc19 | string_sort | count | 622.7 (618.4 to 662.9) | 242.7 (241.2 to 247.7) | 02cc6fe7 |
| 5b1fc19 | prefix_sort | count | 1838.7 (1830.4 to 1854.4) | 721.0 (715.7 to 726.7) | a496218c |
| 5b1fc19 | sort | count | 1113.1 (1103.9 to 1130.4) | 434.4 (429.7 to 441.4) | 2bf7d048 |
| 5b1fc19 | sort_proxy | count | 3028.6 (3015.4 to 3050.2) | 1185.7 (1180.5 to 1190.6) | f444e2b4 |
| 5b1fc19 | string_sort | finite | 619.7 (618.1 to 627.6) | 241.8 (241.1 to 246.2) | 3a71ef76 |
| 5b1fc19 | prefix_sort | finite | 1841.2 (1838.1 to 1845.2) | 720.0 (719.0 to 721.7) | 6f7ae897 |
| 5b1fc19 | sort | finite | 1104.8 (1096.9 to 1110.7) | 431.4 (427.8 to 435.2) | 2ff98c5f |
| 5b1fc19 | sort_proxy | finite | 3031.4 (3026.0 to 3039.4) | 1186.2 (1185.7 to 1192.5) | 25e12de0 |

## Unary math and raw table operations, 2026-12-26

On bygg, release, `brokkr bench wall` with two `--commit` builds and three
interleaved rounds per workload and meter, one launch per cell. The
`unary_math` pair is f6e87cf to 2392533 (invocation eb915219). All three
table pairs are 0b48ebb to 383e208 (c035463f). The probes use local aliases
for floor and sqrt in a while loop, overlapping 256-element moves in both
directions, insertion and removal at position two in a seven-element array,
and default sorting of 2,000 strings. No comparator, proxy, iterator or
failing call runs in these kernels.

Medians in ms, parent to child. WARM excludes the standalone footer.
Both wall and WARM were slower in all three pairs in every row. One finite
move WARM pair was 21.5% slower, the other two 7.4% and 7.9%. Five more
launches of the same child binary per meter give the control median and
range for the whole process.

| Workload | Meter | Wall | WARM | Control wall (min to max) |
|---|---|---:|---:|---:|
| unary_math | count | 679.7 to 759.1 | 265.5 to 296.1 | 758.5 (754.8 to 774.6) |
| unary_math | finite | 681.2 to 757.6 | 266.1 to 296.1 | 761.2 (756.8 to 773.1) |
| raw_move | count | 759.8 to 810.9 | 297.3 to 317.4 | 815.6 (814.1 to 830.0) |
| raw_move | finite | 757.9 to 819.6 | 296.8 to 321.0 | 811.3 (807.9 to 817.6) |
| raw_shift | count | 763.4 to 856.3 | 299.1 to 337.1 | 861.1 (852.6 to 869.0) |
| raw_shift | finite | 765.9 to 882.2 | 299.9 to 349.8 | 875.4 (872.1 to 881.4) |
| string_sort | count | 647.4 to 1344.2 | 248.1 to 526.6 | 1344.6 (1339.3 to 1345.6) |
| string_sort | finite | 655.8 to 1346.7 | 250.8 to 526.8 | 1346.0 (1343.6 to 1351.2) |

The same commit pairs on bygg, release, with `brokkr bench layout`
(invocations cbf4f380 and 3d49ad7d), three interleaved rounds per recipe
and meter. Each cell gives parent/child median wall in ms. All 120 pairs
were slower on the child, including all WARM comparisons.

| Workload | Meter | none | f5 | f6 | l64 | f6l64 |
|---|---|---:|---:|---:|---:|---:|
| unary_math | count | 679.5/755.9 | 682.1/759.7 | 683.1/753.5 | 674.8/743.3 | 677.4/763.3 |
| unary_math | finite | 678.1/755.5 | 684.1/766.4 | 680.1/752.7 | 678.5/747.4 | 675.1/755.7 |
| raw_move | count | 759.0/809.9 | 764.4/816.5 | 762.9/816.1 | 760.3/814.3 | 755.0/812.2 |
| raw_shift | count | 774.6/829.7 | 738.9/877.7 | 774.0/877.9 | 760.9/857.3 | 735.7/840.8 |
| string_sort | count | 639.6/1339.1 | 647.8/1342.3 | 653.7/1407.6 | 644.2/1340.9 | 660.4/1333.9 |
| raw_move | finite | 757.2/822.5 | 764.9/820.9 | 766.2/814.2 | 761.5/809.7 | 754.8/812.2 |
| raw_shift | finite | 775.2/840.4 | 736.4/889.9 | 737.3/877.8 | 757.2/874.8 | 736.8/842.7 |
| string_sort | finite | 648.0/1341.1 | 645.6/1339.9 | 656.7/1337.3 | 656.0/1345.1 | 653.4/1348.2 |

The direction held across all tested layouts. The size varied, especially
for short shifts. These comparisons measure the combined changes at each
revision. Neither the focused scripts nor the recipes separate changes in
shared callers, code generation or storage from the new leaf dispatch,
write accounting and key lookup.

## Record batch calibration, 2026-12-26

On bygg, 19bc56b, release, explicit count meter, uninstrumented
`records_v2`. Each count is a multiple of 64 so every entity receives
the same number of updates. The targets were about 3 seconds of host work
and 5 ms for the profiling input. These are independent calibration runs
at different counts. WARM covers the update loop and excludes setup and
verification. Brokkr stores the pilots too, under the old file hashes.

| Bench | Count | Launches | Median wall (ms) | Median WARM (ms) | WARM range (ms) | Run |
|---|---:|---:|---:|---:|---:|---|
| host | 12,800,000 | 3 | 1964.138 | 1962.236 | 1933.822 to 1985.743 | e7f0fcf0 |
| host | 19,584,000 | 3 | 2900.987 | 2898.923 | 2893.701 to 2904.936 | 6fc73e48 |
| host_kernel | 64,000 | 5 | 11.598 | 10.037 | 9.090 to 10.106 | 4ae62b36 |
| host_kernel | 32,000 | 5 | 6.214 | 4.727 | 4.502 to 4.810 | c688bbb2 |

## Alternate field positions per site, 2026-12-01

`calls/entity_tick` runs one canonical tick over four classes whose
constructors place `x`, `y`, `vx` and `vy` at different positions. The
instrumented run counted six `resolve_index` calls per entity: each of the
five GET_FIELD sites missed the dispatch hint and refilled its own-field
entry from the keyed lookup, and the SELF site, whose receivers hold no raw
`step`, missed its two method entries over four classes. A field slot now
keeps three displaced positions, read key-checked inside the resolver before
the keyed probe. Matched `--commit` rounds on bygg against 74df6d1 with the
workload added, three rounds per code-alignment recipe (invocation
ceb448cd): `entity_tick` 4896 to 4290 ms (f6), 4947 to 4238 (l64), 5169 to
4274 (none), 3 of 3 each; `wide_sweep` 1822 to 1837 and 1813 to 1835 (under
1 percent; the unaligned base build was the slow 2772); `record_tables` and
`object_fields` within 3 percent with the sign moving with the recipe.

Measured and not landed, each against that base unless named: the positions
as three full-width `KeyedIndex` cells (24 bytes per slot) made `wide_sweep`,
which never reaches them, about 8 percent slower under every recipe
(invocation 3c89e399); four method identity entries with FIFO replacement
bought `entity_tick` about 1 percent and slowed `method_step` and
`object_fields` (invocation fad64627); a cross-receiver store hint through
the entry's position and three store-side alternates, against the landed
read side without it, moved `entity_tick` with the recipe and slowed
`object_fields` 1.5 to 2.7 percent (invocation de60f632). Reasons at
`FieldLookupCacheSlot` and `State::store_field`.

## Region mirror published only for a serviced checkpoint, 2026-12-01

`column_key`'s inner loop, a typed region since the keyed record read,
measured slower than canonical dispatch of the same loop: on 8e74179, bygg,
`brokkr bench wall` best of 3, 2636 ms with the region against 2315 ms with
every numeric-`for` region turned off at `FOR_PREP` (dirty experiment);
`store_loop`, `alive_update`, `object_fields`, `method_step`, `cull`,
`numeric_index`, `closed_tally`, `closed_mode`, `method_polymorphic` and
`arithmetic` all won with regions on. Its record and the record's value
share one register, so the record write cleared the slot's published bit
and every back edge republished the mirror. The control runner now
publishes and services only when the poll flag is set; nothing reads the
frame's registers in between, and every exit still publishes. Matched
interleaved rounds, `--commit 8e74179` against the change, 3 rounds best of
3 (invocation 424779a2): `column_key` 2610 to 2417 ms, 3 of 3;
`numeric_index` flat (4192 against 4192 ms). Reusing the last segment's
admission for the tail charge, built alongside, took `column_key` to 2386
ms but made `numeric_index` slower under every code-alignment
recipe, 0.3 to 3 percent (invocation 620dc303, with the publication change),
so it is not kept. `store_loop` moved about 1 percent with the sign set by
the recipe.

## Uncounted frame runtime borrow, declined, 2026-12-01

The c60b9d3 variant replaced the frame's `Arc<BytecodeRuntime>` with a
borrowed pointer, removing one atomic increment per call and one decrement
per return. The user ruled that the gains did not justify the required
`unsafe`, and frames now own an `Arc` again.

Matched `--commit` rounds on bygg, 031e829 against the variant built as a
local commit, three interleaved single-iteration cells each (invocation
0b8cc30b): `arithmetic` (recursive `fib`) 1381 to 1240 ms (3 of 3),
`tail_call` 3799 to 2966 ms (3 of 3), `rust_boundary` 3046 to 2810 ms (3
of 3), `closure` 1345 to 1265 ms (2 of 3), `method` 606 to 564 ms (2 of 3).
The variant left `native_bytes_per_level` rows unchanged in dev and release.

## `string.format` directive parse, declined, 2026-12-01

Neither a cached template plan nor a bare-directive fast path was taken
(reasoning at `format`). `perf stat -r 5` on bygg, release, b74738c
against an uncommitted variant that built a default `Directive` and
skipped `validate_directive` when the byte after `%` is a conversion
letter. Two unregistered probes, 3M iterations each with integer and
plain-string arguments: bare directives (`%d,%d,%d,%d`, `%s=%d`,
`%s:%s:%s`, one `%5d|%-3s|%x`) 46.41e9 to 44.41e9 instructions, 8.39e9
to 8.23e9 cycles; every directive modified (`%5d`, `%-8s`, `%.3s`, ...)
37.01e9 to 37.77e9 instructions, 6.55e9 to 6.87e9 cycles.
`bench/format_literals.lua`: 6.571e9 to 6.348e9 instructions, 1.348e9 to
1.310e9 cycles. These are counter readings of single binaries, not
layout-controlled `brokkr bench` verdicts. A cached plan would remove the
parse, the per-`%` `memchr` (about 2 percent of cycles on the bare probe)
and loop bookkeeping, against a per-call keyed lookup; its incremental
benefit over the fast path is unmeasured, and the strongest untested
shapes are long modifier runs and long stable templates. `format_literals`
has no steady-state output growth to recover: its results are under the
reused result buffer's 4096-byte cap.

## Handler and iterator continuations, declined, 2026-12-01

The handler probes were corrected: `handler_plain`'s handler
had run as an activation-free numeric leaf, so the pair's old gap (about 6
ns of 38 per call) measured the leaf, not the nested invocation. Guarded
out of the leaf plan in both files, at 031e829 on bygg, best of 3:
`handler_reentry` 33.1 ms per warm run against `handler_plain` 34.2 ms, at
equal charged cost. Running handlers and iterators as activations of the
calling loop was refused on that (reasoning at `State::index_call`).

## Array state overlapped with the hash part, declined, 2026-12-01

A `Table` whose array state (56 bytes) shared storage with the hash part,
the hash part boxed once a table had an array part, shrank the release
table slot from 168 to 112 bytes. Matched `--commit` rounds on bygg, c60b9d3
against the variant as a local commit (e61bc5f, not kept), three interleaved
single-iteration cells: `record_tables` 1178 to 1300 ms (3 of 3 slower),
`list_literals` 1965 to 2234 ms (3 of 3), `numeric_index` 4157 to 4270 ms
(3 of 3); `short_tables` 2365 to 2334 ms and `table_mixed` 2618 to 2555 ms
(3 of 3 faster); `fill` and `queue` flat. The `--layout all` sweep held the
two slowdowns under every recipe: `record_tables` +9% to +14%,
`list_literals` +10% to +15%. The variant was not landed; the reasons are
at the `Table` doc in `src/vm/table.rs`.

## Typed object arenas, 2026-11-26

Tables, Lua closures and gmatch iterators moved out of one shared
`RawObject` arena into one arena per kind, and `Val` gained a tag per kind,
so `typ` and every kind test read only the value word and a closure or
iterator no longer occupies a table-sized slot (`Option<Closure>` is 24
bytes; a table slot is unchanged). Matched `--commit` rounds on bygg,
f26fc35 against the variant built as a local commit, three interleaved
single-iteration cells each: `record_tables` 1.4-1.5 s to 1.3 s (3 of 3),
`factory_closure` 4.4-4.5 s to 4.3-4.4 s, `gc_churn` 2.4 s to 2.3-2.4 s,
`list_literals` 2.1 s to 2.0-2.1 s, `fill` 1.0 s to 993-1000 ms;
`closure`, `same_obj_read` and `handler_reentry` flat. The release
`native_bytes_per_level` peak fell from 1808 to 1792 bytes; the
release-with-snapshot rows moved up to 32 bytes either way (the table in
`native-calls.md`).

## Activation records keyed by runtime-cache identity, 2026-11-25

A Lua call used to take two `Arc` owners: `classify_callee` cloned the
callee's bytecode `Arc` into its `CallInfo`, and `admitted_frame` cloned the
runtime into its frame. `CallInfo` now holds the bytecode's runtime-cache
key and resolves it through `State::bytecode_caches` for tracebacks,
`print` and host source context; the record keeps that entry and its nested
prototypes' entries alive through the `ActiveChunk` root, so the key also
outlives a retired tail caller whose closure is collected. Admission copies
the callee's three layout fields instead. `call_from_lua` also looks at the
callee once for both the cost publication and the numeric leaf gate, calling
the out-of-line `try_numeric_leaf` only for a closure with a leaf plan.

Matched `--commit` rounds on bygg, ddc9716 against the variant built as a
local commit, three interleaved single-iteration cells each: `tail_call`
4.4 s to 3.8 s (3 of 3), `closure` 2.1 s to 1.9-2.0 s (3 of 3),
`rust_boundary` 3.3 s to 3.1 s (3 of 3), `method` 527-559 ms to 518-529 ms,
`global` flat at about 1.0 s. Release `native_bytes_per_level` rows are
unchanged; dev rows move 16 bytes, up on the index, newindex, length and
generic-for rows and down on the rest.

## Closure calls: no admission value across the numeric leaf, 2026-12-01

The 2026-11-30 local-changes batch (605e10a) was measured after landing,
on bygg, five interleaved matched `--commit` rounds against its parent
ba6727b, both meters (invocation e4d74d90): `closure` 1252 to 1288 ms
count and 1234 to 1291 finite (5 of 5 slower both), `constants` 1003 to
1000 and 1003 to 997, `short_results` 834 to 824 and 831 to 812 (4 and 5
of 5 faster), `library_leaves` flat. A layout sweep of the same pair on
`closure` (invocation f45f8531) held the slowdown in every recipe, 32 to
110 ms. Two of its changes sat on the closure path: `call_from_lua`
computed the callee's admission layout before the out-of-line
`try_numeric_leaf`, keeping it live across that call, and the direct leaf
call started its mirror from the leaf's literal seed by a runtime-length
copy. Variants on 8a3f500 (invocations 3d6fc144, 8b70c0ee, ad43edaa):
the zeroed mirror alone recovered about half; the later callee read alone
nothing measurable; both together brought `closure` to 1240 and 1228 ms
against HEAD's 1325 and 1338 (4 and 5 of 5), level with ba6727b, with
`constants` flat. Its layout sweep against 8a3f500 (invocation dcbb52f3,
finite) is faster in every recipe, 62 to 121 ms. Both landed; the seed
stays for a region's leaf calls.

`native_bytes_per_level`: the change moves no dev, release or
release-snapshot row (instrumented native-call-coverage rows are 16 bytes
smaller on the host rows). 605e10a against ba6727b: every release row 48
bytes smaller, release-snapshot rows 16 smaller (gsub pattern rows 16).
`reference/native-calls.md`'s table is re-measured at this tree.

`closed_mode`'s 1.1 to 1.4% slowdown at 53eb604 (against 183b8ea) is
layout-sensitive: a layout sweep of that pair (invocation 3a91e094, both
meters) is slower by 54 to 64 ms under `f6` and no alignment, and faster
by 18 to 40 ms under `f6l64` and `l64`; it is not attributed to the
mechanism.

## Long result-buffer misses copy out, 2026-11-30

A long `gsub`, `string.format` or `table.concat` result that missed the
pool used to become the string's storage, leaving the spare empty, so the
next producer started a fresh buffer (`string.format` reserving its
literal hint again). `State::push_result_buffer` now interns any result
whose buffer the spare would keep (spare out, capacity at most 4096) by
slice, as a short one is: a miss copies into exact storage and the buffer
stays warm. A buffer too large to keep is still adopted. Both pushes run
the same usability, stack and size checks, the same allocation-policy
collection point and the same probe, so it is not replay-visible. Release
wall, five interleaved matched `--commit` rounds on bygg, 605e10a against
the change (an unreferenced variant that also moved the pattern-cache
lookup inside `State::with_lent_pattern`), count meter, medians:
`format_literals` 501 to 408 ms (5 of 5 faster), `short_results` 814 to
796 (5 of 5), `gsub_replace` 340 to 335, `patterns` 610 to 611
(invocation 404c788c).

## Long result-buffer hits recycle their buffer, 2026-11-25

A `gsub`, `string.format` or `table.concat` result longer than 22 bytes
that hits an existing string after the allocation policy ran used to drop
its buffer, so the next producer allocated a fresh one. The pool now hands
the unused `Vec` back (`StringPool::intern_storage`) and
`State::push_result_buffer` returns it to the spare under the existing rule
(spare out, capacity at most 4096). The policy check, probe, identity,
resident length and root set are unchanged, so it is not replay-visible.
Other owned producers (`..`, `tostring`, `upper`/`lower`/`reverse`) still
drop a hit's buffer: they size their own, and donating them would change
the capacity a later producer starts from (`string.format` skips its
reservation on any spare with capacity).

Counts, bygg, `brokkr bench --hotpath alloc`: on the `patterns` hotpath
file essentially every long result hits (4567 owned interns, 3 per kernel
call, against 15 KB of pool allocation in 12303 interns, 32 collections);
total allocation fell from 1.1 MB to 285 KB a run. `format_literals` misses
more often (96 collections), 2.1 to 1.6 MB.

Wall, f1e4a6d against the change, five matched `--commit` rounds on bygg,
medians: `patterns` 755 to 737 ms (5 of 5 faster), `gsub_replace` 401 to
405, `short_results` 776 to 776, `format_literals` 476 to 488 (0 of 5).
The layout sweep (invocation 48dc8831, three rounds per recipe) settles
both: `patterns` is faster 3 of 3 in every recipe (-15 to -38 ms), robust
across the tested recipes; `format_literals` is slower in `none`, `f5` and
`f6` and flat in `l64` and `f6l64` although it allocates less, so it is
recipe-sensitive, cause unattributed, investigation closed. The same sweep
of the reusable-result-buffer pair (2f78fa8 against 625e787, invocation
4349bc4e) puts its `format_literals` loss in the same class: +16 ms in
`none`, +9 in `f5`, +6 in `f6l64`, flat in `f6` and `l64`.

`strings/patterns` against the 0.2.0-era README: the 30 ms recorded then
and the 160 then 65 ms of 2026-07-25 are history; the README run at
20b9088 (plantasjen, 2026-10-25, the same `bench.sh` hyperfine method on
the unchanged kernel) records 29 ms, 1.54x lua5.2 against 1.62x then, so
the residual once recorded as unaccounted for no longer exists.

## Code-alignment recipe sweeps, 2026-11-25

`brokkr bench layout` is `wall` built under one of the `data.layouts`
recipes in `brokkr.d/bench.toml`: `none` (the plain release build), `f5` and
`f6` (`-align-all-functions` 5 and 6, 32- and 64-byte function entries),
`l64` (`-align-loops=64`) and `f6l64` (both). `--commit A --commit B
--layout all` pairs the two commits within each recipe, three ABBA rounds
per recipe, the recipes run one after another. The recipes pin entry and
loop offsets but leave function order and block placement free, so a delta
that holds in every recipe is robust across the tested recipes and one
that moves with them is sensitive to them; neither verdict names a cause.
Host bygg, both runs below on 2026-11-25 at a0aa551's tree, `--rounds 3`,
paired medians of the wall.

**`numeric_index`, 212d8e6 (control runner split by loop head) against
63e5a4c**, invocation e70a7dc7: `none` +70.4 ms (slower 3 of 3, about
+1.5%, the residue recorded at the change), `f5` -28.8 (faster 2 of 3),
`f6` -25.4 (2 of 3), `f6l64` -26.0 (2 of 3), `l64` -56.9 (3 of 3). 212d8e6
retires about 0.5% fewer instructions (161.9G against 162.7G). The cycle
residue is sensitive to the tested recipes; cause unattributed,
investigation closed. The control runner has changed in several commits
since, so 212d8e6's default-recipe placement no longer exists in any
shipped build, and nothing here shows a cost at HEAD.

**`patterns`, eb33341 (owned results interned without a second copy)
against 81090d3**, invocation 4d87c84a: `none` -15.8 ms (faster 2 of 3),
`f5` +10.8 (slower 2 of 3), `f6` +36.3 (3 of 3), `f6l64` +42.5 (3 of 3),
`l64` +8.8 (3 of 3). The default recipe read +11.5 ms, slower 11 of 12, in
invocation c5f3b532 a day earlier ("Owned results interned without a second
copy" below). Slower median in four of five recipes, cause unattributed.
The intern hit was symmetric between the arms (both dropped the producer's
`Vec`; only a miss differed, copy into a box against conversion of the
`Vec`), so the hit path is not implicated, and the producers measured
there were since rewritten (stack-built short results, the reusable result
buffer), so the pair is provenance rather than a lead at HEAD.

Two older layout-signature observations were closed unreproduced the same
day, because no arm of either can be built by the current harness (it
exists from b585548) and the measured path is gone:

- `method` about 2% slower after the slot-token move (de47a5d against
  c969d9f, plantasjen, 2026-11-04; +2.2%, +1.7% in matched pairs, with no
  added steady-state work found in `resolve_index` or `Frame::run`). The
  `method` workload has since moved into a typed loop region that resolves
  the method at entry, so it no longer runs that lookup per call.
- `arithmetic` +11% after compare-and-branch fusion (fd4d333..6cc8493
  against 1efb68e, plantasjen, 2026-09-03), persisting with fusion emission
  disabled; later same-signature readings on `fill` (b33d4a1 against
  67f07aa), `benchmark` and `constants` (afcd2f0 against c2932f8) and
  `arithmetic` on the register loop (the call-site recording move against
  6539ac7, 2026-10-23). The fused evaluator was deleted with the register VM.
  Binary-dependent, split between placement and native codegen
  unattributed.

## Release profile change, 2026-10-25

Host plantasjen (AMD Ryzen 9 5900X, x86-64 Linux 7.3, governor
`performance`), `rustc 1.101.0-nightly (e9bbadf68 2026-10-12)`, host
rustflags `-Ctarget-cpu=native` with the `wild` linker. The same source,
0779c08, built twice by `brokkr dellingr --bench` (best of 3 launches per
cell, 20 warm calls each): **A** under the old fat-LTO, one-codegen-unit
profile (`--commit 0779c08`, stored rows), **B** under Cargo's default
release profile (the working tree with only the profile removed, run with
`--force` because the tree was dirty, so not stored). Three interleaved
rounds, A B, B A, A B. Figures are the harness's `warm_avg_us`, in ms.

| Workload | A rounds | B rounds | A median | B median | B vs A |
|---|---|---|---|---|---|
| `benchmark` | 103.00, 101.72, 102.01 | 105.19, 105.22, 105.92 | 102.01 | 105.22 | +3.1% |
| `arithmetic` | 67.77, 67.80, 67.58 | 67.48, 67.25, 67.56 | 67.77 | 67.48 | -0.4% |
| `method` | 77.55, 73.58, 74.05 | 74.53, 73.83, 74.48 | 74.05 | 74.48 | +0.6% |
| `mixed` | 71.87, 72.54, 71.52 | 74.68, 77.72, 78.23 | 71.87 | 77.72 | +8.1% |
| `gc_churn` | 78.14, 76.99, 77.35 | 86.69, 86.92, 87.69 | 77.35 | 86.92 | +12.4% |
| `sort` | 100.72, 102.60, 102.64 | 101.33, 101.73, 101.80 | 102.60 | 101.73 | -0.8% |

Every pair of `benchmark`, `mixed` and `gc_churn` is slower under the default
profile (by 2.1 to 3.8%, 3.9 to 9.4% and 10.9 to 13.4% per round), so those
three are real costs of the profile; which functions lost what was not
attributed. `arithmetic`, `method`
and `sort` change by less than their round-to-round spread, with mixed
signs, so they show no effect. No same-binary control was run for these
cells; binary layout differences between the two builds are part of what
this measures.

## Pattern arguments read in place, 2026-11-05

`string.find`, `match`, `gsub` and `gmatch` stopped copying a string subject
and pattern into owned buffers on every call (and `gmatch` stopped
re-interning them); they read them in their stack slots (`vm/string_arg.rs`).
The change against its parent ca5f49f on plantasjen (as above), default
release profile, `brokkr dellingr --bench` cells (best of 3 launches, the
harness's elapsed ms), base and change interleaved:

| Workload | ca5f49f | Change |
|---|---|---|
| `large_subject` | 4901 | 2274 |
| `literal_find` | 4469, 4468, 4446 | 4466, 4466, 4473, 4436 |
| `patterns` | 2277, 2268, 2265 | 2274, 2262 |

`large_subject` is a probe registered for this change: a 64 KB subject and
calls that stop after a few bytes of matching, so the per-call copy is most
of the work. On the short subjects of `literal_find` and `patterns` the
removed copies are below the noise. A first version of the change validated
the gsub subject's slot twice per matcher run and measured `patterns` at
2288, 2313 and 2300; reading one argument through its own helper removed
that. An early `find`-only prototype measured `literal_find` at 4156 and
4124, which the full change does not reproduce; it was not a same-binary
control, so treat that gap as layout.

## Owned results interned without a second copy, 2026-11-24

Library results built in an owned `Vec` (`gsub`, `upper`, `lower`,
`reverse`, `sub` of a number, `string.format`, `table.concat`, `tostring` of
a non-string, and `..`) go into the string pool through `push_owned_bytes` /
`alloc_string_owned`: an intern miss converts the buffer with
`into_boxed_slice` instead of copying it from a slice. Same probe, collection
point, identities and resident length, so not replay-visible. The table
below, against its parent 81090d3 on bygg (`brokkr bench wall`, best of 3,
ms, two pairs, the second in reversed order), is not a matched pair: the
parent arm was a `--commit` worktree build and the change arm the live dirty
tree, which differ in more than the commit. Every row of it is qualified by
that, the gains as much as the slowdowns.

| Workload | 81090d3 | Change |
|---|---|---|
| `format_literals` | 742, 767 | 718, 716 |
| `mixed` | 2230, 2234 | 2190, 2194 |
| `large_subject` | 1283, 1270 | 1284, 1283 |
| `patterns` | 1177, 1180 | 1194, 1196 |
| `sequence_len` | 2303, 2312 | 2373, 2377 |

A diagnostic variant that took only buffers with capacity equal to length
and copied the rest (also a live-tree cell) measured `format_literals` 757
and `sequence_len` 2416. `large_subject` shows no gain: its `gsub` output is
mostly an intern hit, and the copy a miss saves is small against its scan.

Re-measured with both arms as `--commit` builds, interleaved `--rounds`,
one launch per cell, on bygg the same day. eb33341 against 81090d3:
`sequence_len` faster in 6 of 6 rounds, median paired -80 ms (invocation
ec5c73c0), so the slowdown above was the unmatched arm and is withdrawn;
`patterns` slower in 4 of 6 (+13 ms) and then 11 of 12 (+11.5 ms,
invocation c5f3b532), so about 1% there is real for that binary pair, cause
unattributed.

At fe88e6a, against a local diagnostic commit that routed
`State::alloc_string_owned` through the borrowed copy (owned path dead), 8
rounds each: `mixed` is 64 ms (2.9%) faster with adoption, 8 of 8 (its `..`
results are intern misses, so adoption saves a copy on each); `patterns` is
15 ms and then 9 ms slower with adoption (8 of 8, 5 of 8); `format_literals`
about 6 ms slower (5 of 8, 7 of 8); `large_subject` tied; `sequence_len` 27
ms faster with adoption (6 of 8) although its `table.concat` results are all
intern hits. Adoption is kept for the `mixed` gain. A third arm adopting only
exact-capacity buffers ran `format_literals` 27 ms slower than both pure
arms (8 of 8). It changes the executed path, so it is not a layout control,
but a hybrid landing outside both behaviours it mixes leaves wall time at
this size unable to attribute the `patterns` cost.

## Host call forms, 2026-11-24

The host call and retained-runtime figures below predate the v2 scenario
names. Their per-operation figures divide whole-process walls by count,
including setup and validation. The original WARM spans also included
driver preparation and validation. In v2, `measured_us` and WARM cover
the loop alone.

The `invoke_typed` and `invoke_stack` scenarios (60 million calls of
`step(i, 0.5)`) split, release wall on bygg, six interleaved `--commit`
rounds per comparison, every round sign-consistent. At 310e646, `invoke`
took 3490 ms (58 ns a call) and the push, push, `call_anchor`, `to_number`,
`pop` sequence 5039 ms (84 ns). A measurement build without the MXCSR read
in `State::check_usable` took 3201 and 3340 ms, and the same build with the
stack driver pushing the callee first (no `Vec::insert` in `call_anchor`)
3290 ms. So each control-register read cost about 5.6 ns (`stmxcsr` waits
for in-flight floating-point work, since MXCSR holds the sticky status
flags), the stack sequence paid five against `invoke`'s one, and that was
the whole gap; the callee insert is not measurable. `call_anchor` has only
the entry check `invoke` also pays, so it had nothing to shed.

The value moves now refuse poison only (`State::check_poisoned`; the list
and the argument are in `docs/determinism.md`). Against 310e646, same
protocol: `invoke_stack` 5065 to 3684 ms (61 ns a call), `invoke_typed`
3484 to 3471 (3 of 6 rounds faster, no change).

## Collections over many retained runtimes, 2026-11-24

The `many_chunks` scenario (1000 loaded chunks each retaining one leaf
closure, 70,000 explicit collections), release wall on bygg, six
interleaved `--commit` rounds per comparison, every round sign-consistent.
At 310e646 a collection took about 31 us (2189 ms). Measurement builds:
pruning runtime caches on every collection instead of every 65,536th, 2751
ms, so the cadence saves about 8 us a collection on code-heavy, data-light
state; skipping `sweep_bytecode_caches` after setup, about 1.7 s, so the
per-runtime reconcile was about 7 us. Its cost was a set insert and lookup
per retained runtime. A reached runtime is now retained by its own flag and
only one with nested prototypes walks its tree into the set: 2183 to 1802
ms (about 26 us a collection).

The scenario was about 1.9 s at 0cc99ec and moved to about 2.2 s with
b85864e (three interleaved rounds of fe88e6a, b6e2bfa, dbf3841 and b85864e:
1.9, 1.9, 1.9, 2.2 s). The scenario has no gmatch object to trace; the step
was an inlining decision the commit tipped. `perf stat` retired
instructions, identical to 0.01% across launches: dbf3841 45.92G, b85864e
54.25G (+18%, about 119k a collection). `<Val as Markable>::mark_reachable`
is byte-identical in both, but in b85864e `Table::mark_values` calls it out
of line once per key and value (instruction samples 810 to 4340 in it, 2935
to 2011 in the scan). 66a7fff still called it out of line (43.63G); forcing
it inline drops the scenario to 33.12G, about 1.95 s to 1.45 s wall on
pinned launches on bygg. That figure covers every marking caller (roots, anchors,
closed upvalues), not only the historical table-scan change.

## Short interned strings inline, 2026-11-24

A string of at most 22 bytes is stored inside its arena slot rather than in
a separate `Box<[u8]>`; the slot grows from 32 to 40 bytes (pinned by a
const assertion in `vm/object.rs`). Identity, collection points and
resident accounting are unchanged. Release wall, best of 3, two matched
`--commit` rounds of b6e2bfa against the change on bygg, second round:
`mixed` 2214 to 2183 ms, `patterns` 796 to 782 (first round 794 to 775),
`fill` 1515 to 1488, `format_literals` 644 to 640 (one round). Every pair
moved the same way, but each delta is inside the layout noise floor, so
this records no attributed speedup; `state_new_us` in the records fell
from about 42 to 28 us.

## Short producer results built in stack storage, 2026-11-25

Producers that know a result's length before building it now build a short
one in a stack array and intern it by slice: `..` (an inline prefix pass
that moves to a heap buffer at the first operand crossing 22 bytes),
`upper`/`lower`/`reverse`, number `sub`, number `tostring` (a `NumberText`
rendering arm), and `table.concat`'s separator. `string.format`, `gsub`
and the `table.concat` result keep their `Vec`. Release wall, five matched
`--commit` rounds of c1667e8 against the change on bygg, medians:
`mixed` 2250 to 2246 ms (2 of 5 faster), `patterns` 781 to 772 (4 of 5),
`fill` 1493 to 1478 (4 of 5), `gsub_replace` 386 to 387 (1 of 5),
`format_literals` 507 to 534 (0 of 5). `format_literals` runs none of the
changed producers on its hot path (its `%s` arguments are strings, its
results all longer than 22 bytes), so its loss is read as layout, not
mechanism; the others are inside the noise floor. The mechanism is
confirmed by counts: on the `mixed` hotpath file, owned interns fell from
65224 to 63757 per run, the difference being concat results built in
place.

Rejected on the way: a small-buffer `StrBuf` replacing the `Vec` in every
producer, with a per-append inline-or-heap test, measured `mixed` +3 to
+7%, `format_literals` +12 to +15% and `gsub_replace` +4 to +10% in
matched rounds; about half of the format loss went away with format alone
back on a `Vec`. A per-append storage test taxes every append of a long
result to save one allocation on a short one, so storage is decided once,
where the length is known.

## Growing producers reuse one result buffer, 2026-11-25

`string.format`, `gsub` and `table.concat` take the State's spare result
buffer (`State::take_result_buffer`), append to it as a plain `Vec`, and
decide storage once at the push: a result of at most 22 bytes is interned
by slice (inline, no allocation) and the buffer goes back for the next
producer, a longer one is adopted as before. The spare is kept only up to
4096 bytes of capacity (format's literal hint), so a `gsub` sized to a
large subject is not pinned outside the heap's accounting. Float
directive bodies and `%q` numbers render into a 512-byte stack buffer in
outlined leaves instead of a `Vec` each. Release wall, five matched
`--commit` rounds of 2f78fa8 against the change on bygg, medians: the new
`short_results` probe 852 to 765 ms (5 of 5 faster), `fill` 1537 to 1470
(5 of 5), `gsub_replace` 394 to 391 (3 of 5), `mixed` 2211 to 2218 (0 of
5), `patterns` 769 to 776 (1 of 5), `format_literals` 506 to 530 (0 of
5). `format_literals` and `mixed` have identical allocation and call
counts in both arms (their results are long), so their moves are read as
layout. Release `format` native frames fell 48 bytes
([native-calls.md](native-calls.md)).

Not done: returning a percent-free template as slot 1 itself. The result
is interned after `set_top(0)`, so the allocation policy can collect with
the template unrooted; returning slot 1 would keep a dynamic template
alive through that collection and preserve a `%p` identity the current
path can lose, which is replay-visible.

## gmatch iterators hold their compiled program, 2026-11-24

A gmatch step used to resolve its program from the pattern cache on every
call (a hash lookup, an Arc clone and two string checks); the iterator
object now holds the program, taken from the cache at creation or load.
Release wall on bygg, `brokkr bench wall` best of 3 in ms, both arms built
with `--commit`, two interleaved pairs, against the parent dbf3841:

| Workload | dbf3841 | Change |
|---|---|---|
| `gmatch_bytes` | 4765, 4648 | 4467, 4221 |
| `failed_scan` | 966, 955 | 932, 925 |
| `patterns` | 775, 779 | 769, 764 |

`gmatch_bytes` is a probe of one-byte successful steps, so its ratio
overstates the effect on real scripts. No same-binary control was run; the
`patterns` delta is inside the layout spread. Every `native_bytes_per_level`
row is unchanged once `cached_pattern_at` is kept out of line.

## Typed gmatch iterators, 2026-11-24

A `string.gmatch` iterator became a typed heap object (`GmatchIter`) whose
call runs the library step directly, in place of a Lua closure from a
compiled wrapper chunk over a private state table. Each step used to admit
the wrapper's Lua frame, call the step as a nested Rust function, intern
six field keys and make four raw table reads and two writes; it now reads
and writes the record. Creation allocates one object instead of the
wrapper's closures and table, and makes no call from Rust. Against its
parent 7cad369 on bygg, `brokkr bench wall` (best of 3, ms), two interleaved
pairs:

| Workload | 7cad369 | Change |
|---|---|---|
| `patterns` | 1204, 1189 | 802, 800 |
| `failed_scan` | 2261, 2266 | 946, 955 |
| `large_subject` | 1292, 1294 | 1089, 1092 |

The pairs were taken on an intermediate build whose `begin_call` had two
call sites for `invoke_rust_fn`; the committed single-site shape measured
788 (`patterns`), 950 (`failed_scan`) and 1.1 s (`large_subject`) in one
cell. `failed_scan` runs many short gmatch scans, so the per-step state
traffic was most of its time; `large_subject` takes one step per iterator,
so its gain is creation. As a control, `benchmark` (3581 to 3556) and
`method` (535 to 524) did not move. No same-binary control was run; the
gmatch deltas are far outside the layout spread recorded elsewhere in this
file. In `native_bytes_per_level`, the release frame grew 16 bytes on the
index-key scenarios and shrank 16 on `host_invoke`, everything else equal
(release + snapshot also shrank 48 on the `gsub_pattern_*` rows);
the dev frame grew 96 to 256 bytes a level, from the iterator's dispatch
arms in `begin_call` and `instr_tfor_call`.

## One scanner per scan, compiled `gsub` templates, 2026-11-30

Every search built a `MatchState` and zeroed its 32 capture slots of 24 bytes
(768), and a success copied them into a `LuaPattern` (itself built with a
second zeroed array) whose reads asserted; `find` and `match` took two `Arc`
references per call and `gmatch` moved a `LuaPattern` out of every step. A
string-replacement `gsub` re-read its template per match. Now:

- `luapat::Scanner` holds one `MatchState` for a whole scan, its slots zeroed
  once (the `MatchState::captures` invariant covers reuse across searches);
  `next` owns Lua 5.4's empty-match rule and anchoring for every multi-match
  caller. A capture slot is two `u32`s (256 bytes for the array). The
  string-replacement `gsub` reads captures off the scanner in place; `find`,
  `match` and `gmatch` copy one `Matched` out of the borrow; the callback
  `gsub` keeps only a `Cursor` across its replacement.
- `find`, `match` and the string-replacement `gsub` borrow a cached program
  by its index inside their one split borrow (`State::with_lent_pattern`),
  and `gmatch` borrows its iterator's program: no `Arc` traffic on a hit.
- Capture items take their depth level in `match_at`'s loop instead of a
  native tail recursion, and a lone `Repeat::One` atom is a scalar byte test
  rather than a run of one through `one_run`.
- A `gsub` template is interpreted on its first application and compiled on
  its second (`Template`): literal runs keep one size check each, and the
  template joins and the replacement's own join are one `Fuel::charge_run`.

Costs, refusal points and errors are unchanged (the kernel fingerprint and
the corpus costs hold; new sweeps compare one scanner against fresh searches
and the compiled template against interpretation at every budget).

Matched interleaved `--commit` pairs, the measured variant bb4ff56 against
ce82ae6, three rounds, on bygg (ms, `wall`):

| workload | meter | before | after |
|---|---|---|---|
| `gsub_replace` | count | 409, 453, 409 | 337, 334, 334 |
| `patterns` | count | 732, 729, 718 | 628, 617, 622 |
| `gmatch_bytes` | count | 4600, 4400, 4500 | 3600, 3600, 3500 |
| `failed_scan` | count | 912, 857, 857 | 765, 783, 767 |
| `gsub_replace` | finite | 431, 461, 465 | 361, 360, 364 |
| `patterns` | finite | 756, 757, 748 | 640, 641, 650 |

`native_bytes_per_level`: dev `gsub_pattern_*` rows 64 bytes smaller (10048
to 9984, 10016 to 9952), every other dev row and every gsub release row
unchanged. Release `move_read` read 1248 against 1104 at ce82ae6 with no
change to its source path (`table.move`, `move_element`); marking
`move_element` out of line did not move it. The cause was not located (no
disassembly of the path was taken), so it is recorded as a row that moved
with unrelated code, not attributed.

## Native kernels charge the live balance directly, 2026-11-30

The matcher, plain scan and string-replacement `gsub` charged through a
`CostMeter` (a borrow of the balance plus a unit) whose per-unit admission
divided by the unit on every finite-budget call, a single step included, and
which the matcher reached through two pointers. Each event is now
`Fuel::charge(w)` with a weight read once per call, and a run is
`Fuel::charge_run`: one debit when the run fits, the quotient only on the
clipping path. Costs, refusals and errors are unchanged. A kernel-local lease
was considered and not taken (reasoned at `Fuel::charge_run`).

Matched interleaved `--commit` pairs, 53eb604 against c9b79c6, three rounds,
on bygg (ms, `wall`):

| workload | meter | before | after |
|---|---|---|---|
| `patterns` | finite | 1100, 1100, 1100 | 771, 749, 746 |
| `gsub_replace` | finite | 755, 757, 761 | 444, 460, 431 |
| `patterns` | count | 761, 761, 757 | 729, 725, 734 |
| `gsub_replace` | count | 465, 467, 477 | 424, 417, 446 |

The finite budget now runs as fast as count-only.

## Batched matcher kernels, 2026-11-17

Every matcher step polled the interrupt flag and entered the cost meter,
once per subject byte in a greedy run and twice per failed start position.
Five kernels now scan first and settle the steps they covered in one
`consume_units` batch, after one poll: a greedy class run (`max_expand`), a
run of single atoms in `match_at`, the start positions an unanchored search
must fail at (a program opening with capture items and an `x` or `x+` atom,
`StartSkip`), the `%b` scan and the backreference compare. Each kernel only
inspects bytes whose steps `CostMeter::admissible_units` admits, and hands
the exact position back to the scalar step at the budget edge, so cost,
matches, captures and errors are unchanged, budget refusal included
(`kernels_keep_the_scalar_steps_at_every_budget` pins a fingerprint taken
from the step-per-byte matcher). An explicit continuation stack in place of
the native recursion was considered and not taken: recursion happens per
backtracking point, not per byte.

Bygg, `brokkr bench wall` (best of 3), base 895cf3b and the change,
interleaved pairs, ms:

| Workload | 895cf3b | Kernels |
|---|---|---|
| `failed_scan` | 2785, 2809 | 2251, 2285 |
| `patterns` | 1309, 1320 | 1193, 1188 |

## Matcher capture state per search, 2026-11-05

`str_match` built a fresh `MatchState` for every start position it tried,
and with it a 768-byte capture array (32 slots of 24 bytes): the release
build called `memset` for 768 bytes before every `match_at` entry, so a
failed search over n bytes paid it n times, and gsub and gmatch paid it
again on every match. The change builds one `MatchState` per search, shares
its slots across start positions without a reset (sound because a path
reads only slots it wrote itself; `MatchState::captures` states the rule),
drops `CaptureEnd`'s restore on failure for the same reason, and on success
copies the program's slots into the matcher (`CaptureSlots`), which
converts a slot when it is read and refuses reads after a failed search.

A first version kept no per-search array at all: the matcher's own slots,
reached from `MatchState` through a `&mut` borrow. In release that second
live pointer grew `match_at`, which recurses natively up to `MAXCCALLS`,
from 168 to 200 bytes per level (and `min_expand` from 72 to 120), and it
measured slower than the shipped shape, which keeps `match_at` at 168 and
`min_expand` at 72. `str_match`'s own frame stays 888 bytes; it is one
level, not part of the recursion. Its work is finished before gsub calls a
replacement, but until 2026-11-25 it was inlined into `gsub_lua_pattern`,
so its `MatchState` sat in the frame that recurs per native level, beside
the matcher's own `CaptureSlots` ("2026-11-25: callback gsub holds no
matcher state across its replacement").

Plantasjen (as above), default release profile, `brokkr dellingr --bench`
cells (best of 3 launches, the harness's elapsed ms), base and both shapes
interleaved:

| Workload | 58e2808 | Matcher-owned slots | Per-search slots (shipped) |
|---|---|---|---|
| `failed_scan` | 4938, 4940, 4946 | 4582, 4557, 4556, 4572 | 4518, 4495, 4506 |
| `patterns` | 2256, 2269, 2258 | 2184, 2190, 2189, 2189 | 2160, 2161, 2176 |
| `large_subject` | 2308, 2264, 2302 | 2298, 2273, 2276, 2280 | 2260, 2247, 2267 |

`failed_scan` is a probe registered for this change: searches over a
few-hundred-byte subject that try nearly every start position. The shipped
shape is 8.8% faster there and 4.3% faster on `patterns` (medians); `large_subject`,
whose searches stop after a few bytes, moves within its spread. The native
cycles in reference/native-calls.md moved with `LuaPattern`'s layout:
release `gsub_pattern_function` went from 3184 (3248 with snapshot) at
58e2808 to 3168 (3216).

## `string.format` literal runs batched, 2026-11-05

`string.format` appended every literal byte of its format string as its own
growth check and atomic charge, and sent `%%` through the directive parser
and `format_argument` to emit one byte. The change batched each run of
literal text between `%`s into one copy with the same per-byte charging
semantics, using the batched appender that `gsub` used for template
literals at the time. It also treated `%%` as literal text and batched
literal runs on the first `gsub` template application. The change
preserved costs, the exhaustion point and the cap boundary, as pinned by
the per-byte literal tests of the time; cost model 9 later removed per-byte
literal charges and those tests with them.

Plantasjen (as above), default release profile, `brokkr dellingr --bench`
cells (best of 3 launches, the harness's elapsed ms), base and change
interleaved:

| Workload | d98e154 | Change |
|---|---|---|
| `format_literals` | 1847, 1847, 1861 | 1204, 1186, 1262 |
| `patterns` | 2162, 2153, 2168 | 2134, 2138, 2141 |
| `failed_scan` | 4502, 4498, 4501 | 4521, 4457, 4462 |

`format_literals` is a probe registered for this change: templates of mostly
literal text with a few `%d`, `%s` and `%%`. It is 35% faster (medians);
`patterns` and `failed_scan` move within their spread. The `format` native
cycle shrank (release 1520 to 1472, 1488 with snapshot; dev 12912 to
12528). Release default `gsub_*` cycles grew 16 bytes (`gsub_pattern_function`
3168 to 3184, back to its 58e2808 figure); dev and release + snapshot are
unchanged. The cause of the gsub move is unproven; marking the appender
`#[inline(never)]` did not change it, so it was left inlinable.

## `string.format` renders into one buffer, 2026-11-24

`string.format` copied its template per call, allocated a `raw` Vec per
directive, rendered each directive into a Vec of its own (plus a digit
`String` per integer) and then copied that into the output. The change reads
the template in place from slot 1 (reacquired after any `__tostring`),
keeps a directive's bytes as a range, finds the next `%` with one scan per
literal run, and writes every conversion straight into the output buffer
with digits in fixed scratch. Each directive still raises its rendering
errors before the aggregate cap check, `%q` keeps its piece-relative
checks, and `%p` resolves its identity before the size check, so results,
errors, reported sizes and charges are unchanged.

bygg, release, `brokkr bench wall --workload format_literals`, best of 3,
cells interleaved against eb33341: 731, 736 ms to 648, 646 ms (about 12%).
The release `format` native cycle went from 1568 to 1408 bytes (measured
under a newer compiler than the previous table; see
[native-calls.md](native-calls.md)).

## Direct byte searches with memchr, 2026-11-24

On bygg, `brokkr bench wall` built release commits 649adf0b (A) and
196aa737 (B) with `--commit`. Each workload ran two interleaved pairs
(A B, B A), with one launch per cell. The measured B commit is the code
revision before this documentation was added. Times are the sidecar
`WARM` phase in milliseconds, in round order (invocation 10f71224).

| Workload | A rounds | B rounds | Median change |
|---|---|---|---|
| `format_literals` | 203.67, 201.55 | 204.05, 201.44 | +0.1% |
| `patterns` | 306.25, 308.72 | 304.55, 298.06 | -2.0% |
| `large_subject` | 432.66, 431.91 | 432.69, 429.75 | -0.2% |

Both `patterns` pairs favor B, and the other workloads change direction
between pairs. All three shifts fall within the roughly 11% code-layout
noise band.

## Sequence library reads off the stack, 2026-11-17

`table.concat` and `unpack` read each element straight from the table
when the raw value is non-nil or the metatable has no `__index`, and
`table.concat` appends string bytes from the pool and numbers through
`number_to_text` with no per-element owned copy (`sequence_raw_get`,
`concat_append_raw` and `push_sequence_raw` in `vm/table_ops.rs`). Only a
raw miss with an `__index` handler takes the key push and
`get_table_unguarded`. `table.pack` stores its arguments into the table
directly, and raw `table.insert`/`table.remove` compute the border once.
The change against its parent e0441d3 on bygg, `brokkr bench wall` (best of
3), base and change interleaved:

| Workload | e0441d3 | Change |
|---|---|---|
| `mixed` | 2.7 s, 2.7 s | 2.2 s |
| `sequence_len` | 3.6 s, 3.6 s | 2.7 s |

`mixed` joins a 500-string table once per kernel call; `sequence_len` is
short insert, remove, unpack and concat calls on plain tables and on tables
with an unrelated metatable or a `__len` handler. Native bytes per level
(`native_bytes_per_level`): release `remove_*` rows grew 16 bytes, the other
release rows are unchanged; in the dev profile the `concat_*` rows shrank
128 bytes and the `unpack_*` rows grew 48.

## Dense-prefix proof for the length operator, 2026-11-18

A table keeps a `dense` bit, a proof that its live array keys are exactly
`1..=array_live`, so `array_len` returns that count instead of
binary-searching `1..=vlen` when the last array slot is nil. Tail pushes
and pops keep it, as do shifts of a dense prefix by `table.insert` and
`table.remove`; other writes that might leave a hole clear it, and it
comes back when the array empties. The answer is the border the search
would return, so nothing replay-visible moves. The bit shares a word with
the hash part's tombstone count (`TombstonesAndDense`), because a separate
field grew every table, and so every object slot, by 8 bytes. Against its
parent 5c4f6e5 on bygg, `brokkr bench wall` (best of 3), interleaved
pairs of the packed layout:

| Workload | 5c4f6e5 | Change |
|---|---|---|
| `deep_stack` | 441 ms | 331 ms |
| `record_tables` | 2.4 s, 2.5 s | 2.6 s, 2.6 s |
| `sequence_len` | 2.3 s | 2.3 s |
| `fill`, `queue` | 1.5 s | 1.5 s |
| `rekey` | 1.0 s | 1.0 s |
| `list_literals` | 2.6 s | 2.6 s |

`deep_stack` pushes and pops 32 entries on a stack 500 deep whose logical
array once reached 1024 keys, taking `#s` on every operation.
`record_tables` is about 5% slower (WARM blocks 47 ms against 50 ms, in
every block). It never reaches the array part; its executed differences
are code generation around the template constructor, which then rebuilt
each instance's hash part key by key: `push_new` went outlined and staged
key and value through the stack. Forcing `push_new` inline did not recover
it (2.6 s). The next entry removes that per-instance build.

## Constructor templates copied from a prototype, 2026-11-18

A named-field constructor template used to build every instance's hash
part key by key: hash, probe and insert each key as a nil placeholder.
Each bytecode runtime now builds one `TemplatePrototype` per template on its
first execution and every instance copies it: the slot vector at the
reserved capacity, the hashbrown index by `clone`, which keeps the bucket
layout. Slot order, backing bytes charged to the collector, snapshots and
costs are those of the key-by-key build. Taken on bygg against fb1081f
(release, `brokkr bench wall`, best of 3, the change run from a dirty tree),
interleaved with 5c4f6e5:

| Workload | 5c4f6e5 | fb1081f | Change |
|---|---|---|---|
| `record_tables` | 2.4 s | 2.6 s | 2.0 s, 2.0 s |

On `examples/alloc/record_tables.lua` with 2000 warm iterations, `perf
stat` against fb1081f: cycles 2.53G to 2.00G, instructions 10.44G to
8.79G, `ex_no_retire.load_not_complete` 0.87G to 0.64G. This also retires
the fb1081f regression above: the code whose generation shifted no longer
runs per construction.

## Static constructor writes fused after the allocation, 2026-11-25

After a `NEW_TABLE_TEMPLATE`, the leading run of free value loads and
pinned writes into the new table runs in one outlined call
(`Frame::template_init_run`), each write still admitting its own charge at
its own cursor. Matched interleaved pairs on bygg against 8b07d97, release,
3 rounds best of 3 (`brokkr bench --rounds 3 --iterations 3 --commit`):

| Workload | 8b07d97 | Change | Paired rounds faster |
|---|---|---|---|
| `static_records` | 1601 ms | 1471 ms | 3 of 3 |
| `record_tables` | 1577 ms | 1553 ms | 3 of 3 |
| `short_tables` | 3514 ms | 3528 ms | 1 of 3 |
| `method_step` | 2255 ms | 2258 ms | 1 of 3 |

`record_tables` fuses only its first field (the rest follow an `ADD_RK`).
Native bytes per level: release unchanged, dev 16 bytes more.

## Template tables share their prototype's index, 2026-11-25

Constructor-template tables share the prototype's position index
copy-on-write instead of cloning it; the first structural write detaches a
clone of the same size, and every table is charged the full index, so
collection pacing, snapshots and costs are unchanged. Matched interleaved
pairs on bygg against d97a7db, release, 3 rounds best of 3:

| Workload | d97a7db | Change | Paired rounds faster |
|---|---|---|---|
| `static_records` | 1303 ms | 1191 ms | 3 of 3 |
| `record_tables` | 1527 ms | 1436 ms | 3 of 3 |
| `wide_sweep` | 2015 ms | 1988 ms | 3 of 3 |
| `object_fields` | 2350 ms | 2374 ms | 0 of 3 |

`object_fields` builds its tables by stores, not templates; its 1% is the
owned-or-shared dispatch on every probe, or layout.

## Stores through a metatable without `__newindex`, 2026-11-18

A store into a table with a metatable used to look the key up on the
receiver to decide whether `__newindex` runs, read `__newindex` from the
metatable when the key was absent, then look the key up again inside the
insert. A metatable now carries a proof, learned from a nil `__newindex`
lookup and forgotten whenever its hash part may gain a live key, that it
holds no `__newindex`; a store through it is the plain table's one insert.
New workload `object_fields` (objects built field by field after
`setmetatable({}, Class)`). On bygg against f827b9f (release, `brokkr bench
wall`, best of 3, the change run from a dirty tree), two interleaved pairs:

| Workload | f827b9f | Change |
|---|---|---|
| `object_fields` | 3.8 s, 3.8 s (warm call 76.4 ms) | 3.5 s, 3.5 s (warm call 69.8 ms) |
| `method_polymorphic` | 3.5 s | 3.6 s (warm call 70.0 ms both) |
| `method` | 2.9 s | 2.8 s |
| `fill` | 1.5 s | 1.5 s |

## Inherited routes under a writer-side epoch, 2026-11-18

A field read through more than one `__index` table used to walk the whole
chain on every call; a validate-on-hit route cache had been built and
refused because each hit still resolved every table on the path. A site
now caches the route behind one heap-wide route epoch: the walk marks
every table it read for a link or a miss, and a write that may change a
route moves the epoch when it reaches a marked table (which writes count
is in the next two sections), so a hit checks the receiver's own miss, its metatable
identity and the epoch, takes the route's depth units and reads the
terminal slot. The warm one-level method hit also stops resolving the
metatable twice for `C.__index = C`. On bygg against c429707 (release,
`brokkr bench wall`, best of 3, the change run from a dirty tree), two
interleaved pairs:

| Workload | c429707 | Change |
|---|---|---|
| `method_chain` | 2.6 s, 2.6 s | 2.2 s, 2.1 s |
| `method_chain_wide` | 3.0 s, 3.1 s | 2.1 s, 2.2 s |
| `method` | 3.0 s, 3.0 s | 2.8 s, 2.8 s |
| `method_polymorphic` | 3.6 s | 3.5 s |
| `object_fields` | 3.5 s | 3.5 s |
| `write` | 2.3 s | 2.3 s |

## Route-preserving writes to class tables, 2026-11-18

The route epoch above moved on every mutable handout of a marked table,
so a class written in a loop retired every route on each write. Two
writes no longer move it: the terminal table is not marked (the entry
names it and reads its version-carrying slot live), and a cached
SET_FIELD that overwrites a live slot takes `GcHeap::overwrite_live_slot`,
which leaves the epoch alone (the set cache is never filled for an
`__index` store, and a live overwrite creates no key and changes no
link). `method_chain_counter` bumps a static counter on the receiver's
metatable on every two-level method call. On bygg against 3adbfb7
(release, best of 3, the change run from a dirty tree), interleaved:

| Workload | 3adbfb7 | Change |
|---|---|---|
| `method_chain_counter`, `wall` | 3.1 s, 3.2 s | 3.1 s, 3.0 s |
| `method_chain_counter`, `kernel` warm average | 355 us | 312 us |
| `method_chain`, `wall` | 2.2 s | 2.2 s |
| `write`, `wall` | 2.3 s | 2.3 s |

Under `--hotpath`, `resolve_index` went from 49 ns to 12 ns average over
the same 422006 calls and the cold walk's `Table::get` calls disappeared:
the read now hits the route. The thrash was cheap to begin with, since a
two-table cold walk is short; deeper or map-storage routes pay more.

## Route retirement classified per mutation, 2026-11-18

Every other store still retired every route at the handout, even a live
overwrite: an uncached or polymorphic SET_FIELD, SET_TABLE with a string
key, `rawset`, host stores and `__newindex` table stores. `TableEditor`
now classifies each mutation instead: on a marked table, a non-nil store
under a key other than `__index` that finds the key live writes that entry
and leaves the epoch alone; anything else retires first. An unmarked
table pays one bit test, as before. Only a raw `GcHeap::as_table` borrow
(`setmetatable`, the sort writeback) still retires at the handout. The
cached global store refuses a marked global table rather than classify
inline, since a call there grew the dispatch loop's release native frame
by 16 bytes; its keyed fallback classifies. Release native frames are
unchanged; the dev build grew 32 bytes a level. No registered workload
writes a route table through these paths, so the gain is the cold walk
each such write used to force. On bygg (A 8db1c49, B the change from a
dirty tree, best of 3): `write` 2.4 s, 2.4 s; `global` 884 ms, 896 ms;
`object_fields` 3.4 s, 3.4 s; `method_chain_counter` 1.6 s, 1.5 s.

## Closure creation in one allocation, 2026-11-17

A closure is stored inline in its heap slot (no `Box`), its runtime owns
its bytecode (one handle instead of two), and `reg_closure` collects its
captures straight into the shared `Arc<[UpvalueRef]>` with no staging
`Vec`: a capturing closure went from three allocations, one immediate free
and two reference-count increments to one allocation and one increment; a
capture-free one (every `string.gmatch` call then made one, its wrapper's
main closure) allocates nothing
of its own. The cache sweep's chunk-retention set is a reused hash set kept
by the heap instead of a fresh `BTreeSet` per collection. Against its parent
851d129 on bygg, `brokkr bench wall` (best of 3), base and change
interleaved as A B B A:

| Workload | 851d129 | Change |
|---|---|---|
| `closure` | 3.5 s, 3.5 s | 2.9 s, 2.9 s |
| `gc_churn` | 3.2 s, 3.2 s | 2.9 s, 2.9 s |
| `arithmetic` | 2.9 s | 2.9 s |
| `method` | 3.1 s | 3.2 s |

`arithmetic` and `method` are one pair each, a check that the call path
(which now reads a closure's bytecode through its runtime) did not regress;
the `method` step is inside the layout-noise band.

## Capture lists of zero or one inline, 2026-11-18

`Closure` and `Frame` hold a two-word `Captures` instead of an
`Arc<[UpvalueRef]>`: no capture or one capture is stored inline and cloned
by copy, two or more share one `Arc` slice as before. A one-capture closure
now allocates nothing of its own, and admitting a call to a closure with at
most one capture (every captureless method, every self-recursive local
function) does no reference-count increment or decrement for its captures.
The empty marker is `usize::MAX`, an index no pool slot can have. Native
bytes per level were unchanged in every profile. Against its parent
da19bdb on bygg, `brokkr bench wall` (best of 3), base and change
interleaved as A B B A:

| Workload | da19bdb | Change |
|---|---|---|
| `closure` | 3.1 s, 3.0 s | 2.3 s, 2.3 s |
| `arithmetic` | 2.0 s, 2.0 s | 1.8 s, 1.8 s |
| `method` | 3.3 s, 3.2 s | 2.9 s, 2.9 s |

## Value captures and captured-number leaves, 2026-11-30

A local no code writes after its declaration is captured by value
(`UpvalueDesc::Value`): `CLOSURE` puts its current value in a fresh closed
cell instead of searching and inserting into the open-upvalue list, and
the scope's `CLOSE` then finds nothing open. A function reading only
parameters and number captures (`function(y) return x + y end`) is a
numeric leaf: a direct call reads the captures at entry and runs without
an activation. The closure is still allocated, and every `CLOSE` stays in
the bytecode. Against b40124f on bygg, `brokkr bench wall`, three matched
rounds of one iteration, both arms built from commits (invocation
cfdc47594a8346a69bb3a66d38917c2a):

| Workload | b40124f | Change |
|---|---|---|
| `closure` | 1.9-2.0 s | 1.2-1.3 s |
| `factory_closure` | 4.3-4.4 s | 4.2 s |
| `closed_mode` | 4.2 s | 4.2 s |

## Captured-number leaves called from typed loop regions, 2026-12-01

A loop region now calls a leaf that reads number captures: each binding
(a resolved call site, a method cache entry) reads the callee's captures
once, at the region's entry or the method's admission, into a seed of
its own (`State::capture_seed`), declining on a non-number or on a cell
open on the region's frame. A body with calls writes no upvalue, so no
cell can change during the run. A leaf may also mix number captures with
field receivers (`return t.x * k`, `s.c = k * y`): `NumericLeaf::recognize` marks
the upvalue loads used as receivers in one pass before lowering a
mixed body. No registered workload has either shape, so neither is
measured.

A value capture still takes a pool cell. Storing it inline in the
capture list was refused unmeasured: a `Value` descriptor carries no
immutability invariant (the verifier admits a `SET_UPVAL` on one from a
snapshot), and a nested closure capturing it through
`UpvalueDesc::Upvalue` shares the cell, so an inline value would need a
read-only proof over the whole forwarding chain or promotion to a cell,
plus a new `Captures` and save encoding. The instrumented `closure`
probe at fc3d0bb put `UpvaluePool::alloc` at 2.6 percent of its time,
which bounds neither the saving (marking and the read's dependent load
are not in it) nor a wall-clock gain.

## The `FOR_LOOP` charge on `closure`, 2026-11-30

Cost model 9 (cde2246) made `FOR_LOOP` charge `Add`. A three-round matched
run had read `closure` 10% slower than f4ffa82 (invocation
5821956870a1483296036bf34dfee7a3, one round of three near even). On bygg,
`brokkr bench wall`, iterations 3, all arms built from commits, the
measurement arms deleting only the `fixed_cost!` line of the `FOR_LOOP`
dispatch arm (opcode table untouched; unreferenced commit objects, never
landed):

- Six rounds of f4ffa82, cde2246 and cde2246 without the dispatch charge
  (555aa6f, invocation 6b616b2b8d3449378377a2467eb909a9): f4ffa82 1885 ms,
  cde2246 1936 ms (slower 6 of 6, median paired +54 ms), the elided arm
  1915 ms (16.5 ms faster than cde2246, 5 of 6). The 10% did not
  reproduce; the deletion, with whatever codegen it changes, recovered
  about a third of the rerun's gap. The rest is unattributed: other
  changes in the model 9 range or code layout.
- Six rounds of ae9bcb4 against ae9bcb4 without the dispatch charge
  (5712175, invocation 2e4029f005f14823a241feb985eb5e14), both meters:
  count +0.7 ms (3 of 6 each way), finite +2.9 ms (slower 4 of 6) on about
  1.23 s. With one live balance, the charge gives no consistent wall
  change on `closure` under the default build recipe. No layout sweep was
  run; the claim is that recipe only.

## Resident-payload GC pacing, 2026-11-17

Measured on bygg with `brokkr bench wall`, using the same pinned workloads
for both arms in A B B A order. A used the Rust sources from `5c2cd0766`.
B used `f285ceedf` plus the GC checkpoint changes. The Rust sources were
swapped in place on main because the historical build required writes to
`.git`. Both arms are stored as `f285ceed-dirty`, with artifact prefixes
`5aebd0c4` for A and `731bfbab` for B. All verdicts and warm opcode costs
agreed across arms.

Each cell is the best of three launches in seconds, followed by its Brokkr
run ID. The change compares the median of the two cells per arm.

| Workload | A1 | B1 | B2 | A2 | Median wall change |
|---|---:|---:|---:|---:|---:|
| `gc_scalar_churn` | 9.279 (66e68d81) | 0.177 (b21458fd) | 0.177 (af8fce56) | 9.035 (becb7e2b) | -98.1% |
| `gc_payload_churn` | 1.630 (91436e36) | 1.524 (4de0b14b) | 1.447 (c54e115f) | 1.687 (d679f06e) | -10.4% |
| `gc_churn` | 2.901 (9d310100) | 2.956 (622e1599) | 2.999 (891b096d) | 2.894 (a83819d2) | +2.8% |
| `fill` | 1.546 (76c57f13) | 1.539 (63b777fb) | 1.528 (53efff3f) | 1.544 (ba7fdfa1) | -0.7% |
| `queue` | 1.458 (86a53e3a) | 1.443 (5e51badb) | 1.442 (0bc0dc82) | 1.454 (8d56e016) | -0.9% |
| `list_literals` | 2.699 (7b74ad21) | 3.115 (682304a3) | 3.132 (bc15163c) | 2.681 (f6d032e7) | +16.1% |
| `rekey` | 1.013 (5a156d6d) | 1.018 (0d8d5026) | 1.020 (4dc75714) | 1.012 (0f2038c6) | +0.7% |

Both pairs agree in direction for every workload. The six launches per
workload and artifact show the within-binary spread. In scalar churn,
the A launches ranged from 9.03 to 12.17 s. Sidecars put most of that
variation in SETUP, which ranged from 3.97 to 7.07 s. WARM took 4.63 to
4.84 s on A and 60 to 61 ms on B. Payload churn also improved in WARM,
from 636-701 ms on A to 558-593 ms on B, with a smaller margin.

List literals slowed by 15.4% and 16.8% in the two pairs. The WARM ranges
were 1.063-1.098 s on A and 1.207-1.240 s on B, with a slowdown in SETUP
as well. These builds measure the whole pacing change together, so they
leave the cause of the list-literal slowdown open, including code layout.
The shifts in `gc_churn`, `fill`, `queue` and `rekey` are small enough
that this campaign leaves them inconclusive.

Follow-up on the list-literal slowdown (bygg, same day). It was already
present at `f285ceedf` (3.1 s against 2.7 s for `5c2cd0766`), so the GC
checkpoints did not cause it. It survived when payload pacing was
neutralized (collection count back to the A count) and when the meter's
add and remove were no-ops. The two builds allocated the same bytes per
function. On perf, cycles went from 14.8G to 17.0G and
`ex_no_retire.load_not_complete` from 5.06G to 7.56G, while L1 misses
fell. The stall sat in the bulk append of `Table::set_list`. In the
metered build, `array.extend(values.inspect(..))` was outlined into a
`spec_extend` that spilled each `Val` through overlapping stack slots and
then reloaded it, a store-forwarding failure. `set_list` now takes a
`&[Val]` and copies with `extend_from_slice`. With that change the
workload measures 2.5 s best of 3 (run `b0083be9`, dirty tree). Stall
cycles in `insert` and the hash push also rose by about 0.5G. They were
left alone because the fixed build beats the baseline.

## Typed numeric loop regions, 2026-11-18

`src/vm/numeric_loop.rs` runs a numeric `for` with a straight-line
arithmetic body as one native loop over an `f64` mirror. Measured on bygg
with `brokkr bench wall`, best of three, A at `341813c` (`--commit`), B the
same tree plus the region (dirty), in A B A order for `arithmetic` and B A
for the controls:

| Workload | A | B | A |
|---|---:|---:|---:|
| `arithmetic` | 2.9 s (2f267db4) | 2.0 s (9991db01) | 2.9 s (82d082e4) |
| `same_obj_read` | | 2.4 s (907cd5eb) | 2.4 s (6599563c) |
| `benchmark` | | 4.1 s (bc2de4e0) | 4.5 s (27446959) |

`same_obj_read` has no qualifying loop (its body reads fields) and does not
move. `benchmark`'s section 1 loop (`sum = sum + i * 2 - 1`) qualifies.
`native_bytes_per_level` is unchanged in dev and release, default and
snapshot: the `FOR_PREP` arm only passes two more arguments to its helper,
and the region runs in an outlined function that is never live across a
native re-entry.

## Invariant field reads and numeric leaves, 2026-11-18

The typed loop region also takes `GET_UPVAL r; GET_FIELD r r k` and
`GET_FIELD` on a register the body never writes, reading each field once at
entry (the region stores, calls and allocates nothing, so the receiver and its
field cannot change). A Lua function whose code up to its first `RETURN` is
the same arithmetic, returning one value, runs inside `call_from_lua` without
an activation when its arguments are numbers (`State::try_numeric_leaf`).
Measured on bygg with `brokkr bench wall`, best of three, A at `528a5b5`
(`--commit`), B the same tree plus both changes (dirty):

| Workload | A | B |
|---|---:|---:|
| `same_obj_read` | 2.4 s (4504964e) | 473 ms (5891aab5) |
| `global` | 6.0 s (c5aa2185) | 2.1 s (4eba9b62) |
| `arithmetic` | 1.8 s (c588fd30) | 1.8 s (cc40b853) |
| `benchmark` | 3.6 s (c5e09438) | 3.6 s (fc82b13b) |
| `method` | 3.0 s (2c3ffdfa) | 2.9 s (524d8734) |
| `rust_boundary` | 3.8 s (cc93a66f) | 3.8 s (05e0cf56) |

`global`'s `add_one` is a leaf; `arithmetic`'s and `benchmark`'s hot calls
are `fib`, which branches and calls, so they are not. `method` and
`rust_boundary` are the controls for the leaf check every Lua-object call now
makes. `native_bytes_per_level` is identical to `528a5b5` in dev and release:
the check is an outlined call from `call_from_lua`.

## Leaf calls inside typed loop regions, 2026-11-18

The typed loop region also takes a callee load (`GET_GLOBAL r k` or
`GET_UPVAL r u`) and its `CALL r` with fixed arguments and one result when
the callee, read once at region entry, has a numeric-leaf plan; the leaf runs
on the region's mirror. Each call still reads the poll flag as its admission
would, and hands the call to canonical dispatch when the flag is set or a leaf
charge could be refused. Measured on bygg with `brokkr bench wall`, best of
three, A at `16e16d5` (`--commit`), B the same tree plus the change (dirty):

| Workload | A | B |
|---|---:|---:|
| `global` | 2.1 s (c6bfd6b6) | 897 ms (7ab71330) |
| `benchmark` | 3.6 s (9175ec9f) | 3.6 s (8da1afdf) |
| `arithmetic` | 1.8 s (47d48688) | 1.9 s (8fb54aae) |
| `same_obj_read` | 473 ms (596b9763) | 489 ms (0c8a61f2) |
| `constants` | 994 ms (2b890054) | 996 ms (a3265f14) |

`arithmetic`'s wall moved without its region moving: a hotpath kernel pair
(f4e7905b, bdf1ca57) puts `run_numeric_loop` at 15.0 ms and 14.8 ms of about
265 ms in both, and the rest is `fib`'s call path, which the change does not
touch, so the delta reads as code layout. Region bodies without calls keep
passes of their own, compiled apart from the call-carrying ones.
`native_bytes_per_level` is unchanged in dev and release, default and
snapshot: the region stays an outlined function that is never live across a
native re-entry.

## Field leaves, 2026-11-18

A numeric leaf may also read and store string-keyed fields of a table
parameter or an upvalue table, and may return nothing: the method shape
`self.count = self.count + n`. Every field site is resolved to a live slot at
entry, and the call runs canonically unless every one is raw present (a
number where it is read) and no stored key is `__index`; the body then reads
and overwrites those slots in order. At this step a loop region called only
leaves with no field and one result (method calls from regions are the
section after next). The candidates weighed were next-opcode fusion of
`GET_FIELD`, arithmetic and `SET_FIELD` in the dispatch loop, and a
persisted fused opcode; both keep the activation and remove two dispatches
of a method call's ten, where the leaf removes the activation, the return
and the body's dispatches together. Measured on bygg with `brokkr bench
wall`, best of three, A at `a77b68f` (`--commit`), B the same tree plus the
change (dirty):

| Workload | A | B |
|---|---:|---:|
| `method` | 3.1 s (a27619f2) | 1.7 s (aee20ab3) |
| `method_chain_counter` | 3.0 s (3f9b9e2d) | 1.6 s (9b7d305d) |
| `method_polymorphic` | 3.5 s (ace7272f) | 2.1 s (c19c6b11) |
| `object_fields` | 3.6 s (51a19861) | 3.4 s (c6d7edd9) |
| `global` | 871, 868 ms (d55d8af7, f7c2495c) | 896, 888 ms (c3def6aa, 41ffa368) |
| `arithmetic` | 1.9 s (4125c38b) | 1.9 s (7fa74398) |

`object_fields` takes only `Unit:damage`; its construction, indexing and the
caller's own field update still dispatch. `global`'s region-called leaf runs
the same code as before apart from an entry check, and its 2 to 3% is
unattributed (no same-binary control was run). `native_bytes_per_level` is
unchanged in dev and release default; release with snapshot moved
`error_tostring` up 16 bytes and the `gsub_pattern_*` rows down 80, which no
changed function is live across (reference/native-calls.md has the table).

## Branches and indexed reads in typed loop regions, 2026-11-18

A region body without calls may also hold forward number compare-branches
and `JMP`s whose targets stay inside the body, and raw element reads
(`GET_UPVAL t u; GET_TABLE t t k`, or `GET_TABLE` on a register the body
never writes) of a table resolved once at entry. Such a body runs through
`State::run_control_region`, which steps its operations by index. Guards come
from a must-written dataflow over the forward edges; a slot first written on
a later pass is published before that pass's checkpoint; an element that is
not a number exits to canonical dispatch at the read's first instruction,
both of which are free. The alternatives weighed were next-opcode fusion of
the pairs in the dispatch loop, which the literal-load and branch-on-true
experiments had already measured flat on this kind of code, and a
whole-function lowered stream, which `cull` does not need: its hot loop
sits inside a `FOR_PREP`. Measured on bygg with `brokkr bench wall`, best of
three, A at `803c19a`, B the same tree plus the change (dirty):

| Workload | A | B |
|---|---:|---:|
| `cull` | 1.28 s (82c1c96e) | 765 ms (15622729) |
| `arithmetic` | 1.9 s (1a3b7dba) | 1.9 s (a3469a0a) |
| `same_obj_read` | 499 ms (52fd535e) | 485 ms (35b0a8fd) |

`cull`'s outer loop holds the inner loop, so it still dispatches; only the
inner pair loop runs as a region. `frame.rs` and every path live across a
native re-entry are untouched (the runner is outlined below
`run_numeric_loop`).

## Method calls and field leaves in typed loop regions, 2026-11-18

A straight-line region may also call a method of a receiver the body never
writes (`GET_UPVAL s u; SELF r s k`, or `SELF` on a register), call field
leaves, and make calls that keep no result. At entry the receiver must be a
table, the method is found through `__index` tables only, with no handler
call and within the metamethod depth, and each field leaf's slots are
resolved; a pass then runs the leaf over those slots with no lookup. The
resolution holds for the whole loop because the leaves store only numbers
into live slots, and the region declines when a store key equals a method
key, a callee's global name or a field the region reads once at entry
(`State::resolve_callees`). The alternatives weighed were next-opcode fusion
of `SELF` and `CALL` in the dispatch loop, which keeps the lookup and the
site resolution on every call and saves two of about six dispatches, and
resolving a varying receiver on every pass, which would make the region the
canonical lookup minus its dispatch (a later step took it with a
metatable-keyed cache, "Method calls on records and nested loops in typed
regions"). Measured on bygg with `brokkr bench
wall`, best of three, A at `0ab6e1c` (`--commit`), B the same tree plus the
change (dirty):

| Workload | A | B |
|---|---:|---:|
| `method` | 1.6 s (ece37dc2) | 536 ms (b74e3ae0) |
| `method_chain_counter` | 1.5 s (2c3f87cb) | 565 ms (1b5073b8) |
| `method_chain` | 1.2 s (c0681bc7) | 432 ms (c18d1876) |
| `method_chain_wide` | 1.2 s (128c79e2) | 433 ms (99ccaa61) |
| `method_polymorphic` | 2.1 s (807febf3) | 2.2 s (24081cf4) |
| `object_fields` | 3.4 s (d2362146) | 3.5 s (7eddc69a) |
| `global` | 884 ms, best of 5 (52372b22) | 932 ms (c2785e05) |

`method`, `method_chain`, `method_chain_wide` and `method_chain_counter` call
a method of one object per iteration, so under this change they measure the
region call, not a lookup per call. `method_polymorphic` and `object_fields`
read their receiver inside the loop and still look the method up on every
call. `global` runs pure leaves, whose per-call path gained only
compile-time-specialized branches; four rounds of trimming it moved the wall
from 1.1 s to the figure above, and an instrumented kernel pair ran 21 ms on
both binaries, so the remaining 5% is read as layout, unattributed.

## Records in typed loop regions, 2026-11-24

A region without calls may read a table element per iteration as a record
(`local u = us[i]`) and read and store its number fields raw. Each field
site keeps its last slot and reuses it on the next record by key-checked
position (`Table::renew_slot`), which records built in one order share, so
a site costs a key compare rather than a hash lookup; a store resolves its
slot before its `TableWrite` charge and exits to canonical dispatch when
the key is not live. Next-opcode fusion of `GET_FIELD`, arithmetic and
`SET_FIELD` was passed over as for field leaves: it keeps every dispatch of
the loop but two and the per-site lookup. Measured on bygg with `brokkr
bench wall`, best of three, A at `68da812` (`--commit`), B the same tree
plus the change (dirty):

| Workload | A | B |
|---|---:|---:|
| `store_loop` | 4.2 s (492dcd2e) | 1.7 s (ccbd26da) |
| `cull` | 742 ms (ad73271b) | 754 ms (4f3893ac) |

`object_fields` (3.5 s, f7d2db49) called a method on its record and still
ran canonically at this step. A first build that kept the record arms in the one
control runner put `cull` at 831 ms; compiling the runner apart for bodies
with records brought it back.

## Method calls on records and nested loops in typed regions, 2026-11-24

The control runner now also takes calls beside branches, nested numeric
loops (their `FOR_PREP` and `FOR_LOOP` as operations over the same mirror,
each taken back edge polling), number `GET_UPVAL` reads hoisted to entry,
and `SELF` on a record read this pass. Such a method is looked up on every
pass through a cache of the run keyed by the record's metatable: an entry is
exact for the whole run because no store of the region or of an admitted
leaf is under `__index` or a key the region relies on, so the route
`region_method` walked answers the same. This is what answers the earlier
objection that per-pass resolution would be the canonical lookup minus its
dispatch: a hit costs the record's own raw miss and a pointer compare, and
the leaf's receiver fields reuse key-checked positions across records of
one layout. The recognizer's facts (written, not cleared by a call, holding
a record) are kept per register and met at each loop head with what its back
edges carry, rescanning to a fixpoint. Measured on bygg with `brokkr bench
wall`, best of three, A at `94a39b7` (`--commit`), B the same tree plus the
change (dirty), same day:

| Workload | A | B |
|---|---:|---:|
| `method_polymorphic` | 2.1 s (8d77b035) | 1.4 s (e9848542) |
| `object_fields` | 3.4 s (46b9405d) | 3.0 s (6ec96f74) |
| `store_loop` | 1.7 s (9456bd35) | 1.5 s (ddeba22e) |
| `cull` | 763 ms (c1d1abb4) | 762 ms (44d7724d) |
| `method_step` | 5.7 s (4b1aea6a) | 5.9 s (f9a1127e) |
| `column_key` | 4.9 s (954aa411) | 4.9 s (92cc02a5) |
| `method` | 527 ms (38c3e47e) | 522 ms (3e148426) |
| `global` | 882 ms (843b9874) | 915 ms (e16484da) |

`cull`'s outer loop now runs as a region holding the inner one, and is
flat: its outer dispatch was a small share. Two layout effects were found
on the way: with the runner instantiated for more body shapes, LLVM stopped
inlining `Table::get` and `Table::renew_slot` into it (cull 846 ms,
store_loop 1.9 s), fixed by `Table::get_number` and forcing `renew_slot`
inline; and a `get_number` that inlined the hash probe moved
`HashSlots::find` out of `get_with_index`, slowing `method_step`'s canonical
field reads by 12%. `method_step`'s method is no leaf, so its loops decline
at the lookup; a run that does so on its first pass makes the next 16
entries decline at once. Its remaining 3% and `global`'s 4% are unattributed
(no same-binary control was run). `frame.rs` is untouched.

## Field leaves with forward branches, 2026-11-24

Numeric leaves now take forward control flow up to the function's first
`RETURN`: number compare-branches, `JMP`, and a `GET_FIELD d s k` fused
with the `TEST_FALSE d` or `TEST_TRUE d` after it into a test of the field
site's live truthiness. A leaf with branches is admitted against the sum
of every operation's charge and charges the path it ran (since 2254c64 a
pure leaf called from dispatch whose sum does not fit is run and admitted
by its path; field leaves and region callers keep the sum); the runners report
that path as one bit per operation (at most 64). The straight-line region
runner still charges whole leaf weights, so it declined a loop calling a
leaf with branches (it now hands such a loop to the control runner,
unmeasured: no registered workload has that shape); the control runner and `try_numeric_leaf` follow
paths. `method_step`'s `Body:step` (updates behind `if self.alive`) is
such a leaf, and its caller's loop over records now runs as a region
calling it. Measured on bygg with `brokkr bench wall`, interleaved
`--commit` cells, A `f05b9ae`, B with the same `src/` tree as the landed
`1b783c4` (recorded under the run label `d594c99`), medians of three
(`object_fields` and `global` of eight):

| Workload | A | B |
|---|---:|---:|
| `method_step` | 5.8 s | 2.3 s |
| `method` | 536 ms | 527 ms |
| `method_polymorphic` | 1.4 s | 1.4 s |
| `object_fields` | 3.1 s | 3.2 s |
| `global` | 929 ms | 953 ms |

`method_step`'s 3% from the step before is moot: the path it measured no
longer runs. A first build that tracked paths inside the straight-line
runner too put `method` at 637 ms and `global` at 1.1 s; compiling the leaf
runners apart for straight-line bodies and keeping that runner on whole
weights brought both back. `global` now differs by less than its own
spread (913 ms to 1.1 s within B), with signs mixed across rounds, and its
runner's code is the one before the change. `object_fields` is 3% slower
with a consistent sign over eight pairs and is unattributed: its region
calls a straight-line leaf through the control runner, whose only change
on that path is a test of the leaf's `control` flag and of a full path (a
later matched run did not reproduce it; see "The session's `object_fields`
deltas, re-measured"). A
read and a `MUL` between an update's read and its add, as in `self.x =
self.x + self.vx * dt`, are why a fused `GET_FIELD`, arithmetic,
`SET_FIELD` opcode was not built: it would cover only adjacent updates and
keep the activation. `frame.rs` is untouched.

## Upvalue loads back to back in typed regions, 2026-11-24

A `GET_UPVAL` load still open (not yet read, so not yet known to be a number
or a callee) when another load starts is now hoisted as a number read at
entry, where it used to refuse the region. Codegen loads both operands of
`up + (up - x)` back to back, so `upvalue_bounce`'s loop was declined at
`y = floor + (floor - y)`; a captured callee whose call comes after the
second load's still refuses at its `CALL`. Measured on bygg with `brokkr
bench wall --workload upvalue_bounce`, best of three: A `1b783c4`
(`--commit`) 5.1 s (dd67fe71), B the same tree plus the change (dirty) 2.6
s (2c1cbcdd). No corpus cost row moved. `frame.rs` is untouched.

## Upvalue writes in typed regions and the capture slice, 2026-11-25

Two changes on top of a1b9172, measured on bygg with `brokkr bench
--rounds N --commit A --commit B wall`, one iteration per cell,
interleaved. The arms were local variant commits squashed into the landed
commit afterwards, so their hashes do not survive; each is named by what
it held.

- `Frame::run_frame` selects the running closure's capture slice once per
  activation instead of at every `GET_UPVAL` and `SET_UPVAL`. Before the
  region change, A (the two workloads registered, nothing else) against
  B (the hoist), 3 pairs: `closed_tally` 7.1 / 7.1 / 7.1 s to 6.8 / 6.8 /
  6.8 s, `queue` 1.5 s flat, `arithmetic` 1.9 s flat. With the region
  change in both arms, A without the hoist against B with it, 4 pairs:
  `closed_mode`, which the region declines, 6.0 / 6.0 / 6.2 / 6.0 s to 5.6
  s in every pair; `queue` and `closure` flat (1.5 to 1.6 s, 2.5 to 2.6 s).
  Native stack: +16 bytes per level in release, -32 in dev (see "Native
  stack frames and cycles").
- A typed loop region takes `SET_UPVAL`: each written capture lives in its
  constant mirror slot and is written back at the region's exit. A (the
  hoist) against B (plus the region change), 3 pairs: `closed_tally` 6.8 /
  6.8 / 8.5 s to 3.8 s in every pair, `upvalue_bounce` 3.0 / 2.8 / 2.8 s to
  2.6 s (cause not isolated), `numeric_index` 4.5 /
  4.8 / 4.6 s to 4.4 / 4.4 / 4.5 s, `arithmetic` 1.9 s flat. No corpus cost
  row moved.

## Literal values computed once per region entry, 2026-11-30

A straight-line typed loop region without calls evaluates operations over
literals once per entry (`FastPass` in `src/vm/numeric_loop.rs`) and keeps
every charge per pass; `constants`' pass runs 6 operations instead of 16.
Matched interleaved `--commit` pair on bygg, d664e22 against 6d71be5 (this
change's code; the landed commit amended it with this note), 3
rounds, one iteration per cell, count-only meter (invocation bba59306):
`constants` median 1171 to 1004 ms, faster in all 3 pairs. No corpus cost
row moved.

## Key-position hints for dynamic string keys, 2026-11-24

A `GET_TABLE` site with a string key keeps the position its key last sat
at, in a per-site cache slot (the D operand), and reads that position
first, checking the live key and a non-nil value; a miss is one keyed
lookup that answers and refills the hint. Records of one constructor share
their slot order, so a sweep such as `us[i][key]` skips the hash probe.
Measured on bygg with `brokkr bench wall`, best of three, A at `0cc99ec`
(clean tree and `--commit`), B the same tree plus the change (dirty):

| Workload | A | B |
|---|---:|---:|
| `column_key` | 5440, 5476, 5464 ms (6f28099c, ba6395c4, 0ac7323f) | 4904, 4905 ms (d692946d, 12a775c1) |
| `rekey` | 997 ms (d64872ad) | 1029, 1023 ms (01411aaa, aa1568d8) |
| `fill` | 1503 ms (5273fec2) | 1546, 1525 ms (2c203726, 013c135a) |

Those were single dirty cells. A matched interleaved pair (bygg, 2026-11-24,
`brokkr bench --rounds 5`, `--commit 0cc99ec` against `--commit fe88e6a`,
invocation 3dfac6e8) put `rekey` at 1007 against 1050 ms, slower in 5 of 5
rounds: its hot site names a different string each read, so the position
check fails before every keyed lookup. `fill` measured 1547 against 1529
ms, 3 faster and 2 slower: its hot loops index by number and never take the
hint, so it pays nothing. Two probes bound the mechanism: a hint read through
the general `value_if_key` (key/value pair, array-tag check) gave only 5340
ms, and the same string-first branch with no hint gave 5386 ms, so the gain
is the skipped probe read as a value alone. Forcing `Table::get` and
`HashSlots::find` inline into the handler was flat (5475 ms).

The miss tax then went with a fused lookup: `Table::string_get_hinted`
dispatches on the storage form once for the hint check and the probe,
skips the array-key and valid-key tests a string never needs, takes the
value from the probe's own slot, and the handler fetches the slot only for
a string key. Matched interleaved pair on bygg, `brokkr bench --rounds 5`,
`--commit 9cb5060` against the change committed (invocation f6369874):
`rekey` 1024 to 977 ms (5 of 5 faster), `fill` 1510 to 1487 ms (5 of 5
faster), `numeric_index` 4551 to 4570 ms (2 faster, 3 slower, median paired
difference under 0.1 ms). The `index_key` native level went from 10768 to
10704 bytes in dev and from 720 to 736 in release. `column_key`'s sweep
runs in a typed region and never reads the hint, so the hit side was
measured on `key_sweep` (`column_key`'s kernel written with `repeat` loops,
which no region takes; the site misses once per column and hits the other
63 reads): matched interleaved pair on bygg, `brokkr bench --rounds 5`,
`--commit 9cb5060` against `--commit d08f32c` (invocation 8b396caa, the
verdict file at `K = 2000`), 9.7 s to 8.7-8.8 s in 5 of 5 rounds, about
10 percent faster. The fused lookup pays on its hit side as well.

## Field sites read the cached position in any receiver, 2026-11-25

A GET_FIELD or SELF site whose receiver is not the table its entry names
reads the entry's position in the receiver as a key-checked hint
(`Table::string_value_at`: the slot holds the site's key as the same
interned string, with a live value) and writes nothing back; a failed check
takes the outlined resolver as before. An interned per-table shape id was
the alternative and was refused: a hash slot keeps its key beside its value,
so the guard would cost about what the key compare does, and it needs a
table field, interning, transitions and snapshot handling. Matched
interleaved pairs on bygg, `brokkr bench --rounds 3 --iterations 3`,
`--commit 1e5a451` against the change committed: `wide_sweep` 5.1 to 2.7-2.8
s and `record_tables` 2.2 to 1.6 s (3 of 3 each), `method_step` (2.3 s) and
`same_obj_read` (about 478 ms) flat. Before the change perf put about 56
percent of `wide_sweep`'s cycles in the miss chain (`reg_get_field`,
`resolve_index`, `get_with_index`), call overhead rather than memory stalls.
A first form that renewed the slot token and refilled the entry on every
cross-receiver hit, comparing keys through the generic `Val` equality
(outlined in release), made `wide_sweep` slower, 5.1 to 5.9 s, and
`record_tables` 2.2 to about 2.35 s, in a matched pair of the same shape.
Release native levels are unchanged (`index_field` 640 bytes, `index_key`
736).

## Records read by a register key in typed regions, 2026-11-24

A `GET_TABLE d r k` whose receiver `r` is a record of the pass and whose
key `k` is a register the body never writes is a record field read like
`GET_FIELD`'s: the record site's key is read from `k` once at entry and must
be a string, and each read takes the live slot through the site's
key-checked position (`State::record_slot`), exiting at that `GET_TABLE`
with the record on the stack otherwise. The `GET_TABLE` that reads the
record now counts it as a receiver use too, so `us[i][key]` is a record read
and then a field read, and `column_key`'s inner loop is a region (its outer
loops still decline at `key = cs[c]`). Matched interleaved pairs on bygg,
`brokkr bench --rounds 3` with `--commit` arms against 0c54d48:

| Workload | 0c54d48 | change | invocation |
|---|---:|---:|---|
| `column_key` | 4951 ms | 2777 ms (3 of 3 faster) | 51846acb |
| `column_key` | 4933 ms | 2760 ms (3 of 3 faster) | ad767d3a |
| `object_fields` | 3035, 3016 ms | 3136, 3115 ms (6 of 6 slower) | 88ae816e, ad767d3a |
| `method_step` | 2257 ms | 2292 ms (3 of 3 slower) | 88ae816e |
| `store_loop` | 1480, 1471 ms | 1496, 1480 ms | 88ae816e, ad767d3a |
| `cull` | 767 ms | 762 ms | 88ae816e |

The same change with the position dropped before every read (a hash lookup
each time) gave 3244 ms in 51846acb, so the key-checked position is about
470 ms of the 2.2 s gained. No region of `object_fields`, `method_step` or
`store_loop` changed shape; outlining `resolve_record_keys` put
`object_fields` at 3179 ms, so that delta moves with layout and is not
attributed; a later matched run did not reproduce it (next section). No
corpus cost row moved. `frame.rs` is untouched.

## `ipairs` loops as typed regions, 2026-11-24

A generic `for` over the `ipairs` iterator whose body the region scan
admits runs as a typed region, the pass ending in the iterator step
(`State::ipairs_step`, shared with the dispatch loop's fast step) instead
of `FOR_LOOP`. Before it, `bench/ipairs.lua` cost about 19 ns an element
against about 6 ns for the same sum by numeric `for` and `arr[i]`: the
step was already callback-free, so the gap was the two dispatches per
element. Matched interleaved pairs on bygg, `brokkr bench --rounds 3` with
`--commit` arms, 63e5a4c against 908777f (best of one per cell):

| Workload | 63e5a4c | 908777f | invocation |
|---|---:|---:|---|
| `ipairs` | 5.1, 5.1, 5.1 s | 1.8, 1.8, 1.8 s | b4b25be3 |
| `table_mixed` | 5.0, 5.0, 5.0 s | 3.9, 4.0, 3.9 s | b4b25be3 |
| `vararg` | 4.8, 4.8, 4.8 s | 4.1, 4.1, 4.0 s | b4b25be3 |
| `numeric_index` | 4.5, 4.6, 4.5 s | 4.7, 4.7, 4.7 s | b4b25be3 |
| `object_fields` | 3.1, 3.1, 3.1 s | 2.9, 3.0, 3.0 s | 1cc04ca6 |
| `column_key` | 2.7, 2.8, 2.8 s | 2.8, 2.8, 2.9 s | 1cc04ca6 |
| `method_step` | 2.3, 2.2, 2.3 s | 2.3, 2.6, 2.3 s | 1cc04ca6 |
| `store_loop` | 1.5, 1.5, 1.5 s | 1.5, 1.5, 1.5 s | 1cc04ca6 |

`numeric_index` runs the same region shape on both arms; its 3 of 3
slower pairs were executed work: 162.71G to 168.41G retired instructions
(+3.5%, about seven an element), all in `run_control_region::<false, false,
false>`, whose written-slot mask moved from a register to the stack once the
`ipairs` head state shared the copy (store_loop +0.74% and cull +1.39%
instructions the same way). The head is now a const parameter
(`State::run_control_shape`, sixteen copies): numeric_index 161.89G, store_loop
and cull back to 63e5a4c's counts, `ipairs` unchanged at 67.16G. The warm
call recovered only partly (about 90.5 ms at 63e5a4c, 93 at 908777f, 92.0
after, pinned launches on bygg), a cycle residue with fewer instructions, not
attributed; a recipe sweep later found it sensitive to code alignment ("Code-alignment
recipe sweeps" above). `native_bytes_per_level` is unchanged
in dev and release: the entry hook sits in `Frame::tfor_fused_loop`,
inlined only in release, since a live bool or call-pc local in the
`TFOR_CALL` arm cost 16 to 48 bytes a level.

## `ipairs` loops over records, 2026-11-24

An `ipairs` region whose body uses the value as a record binds it afresh
at the start of every pass (`OpKind::Bind`), so the record is defined in
its own pass as a `GET_TABLE` record is. `ipairs_store` is `store_loop`'s
kernel written over `ipairs`. Matched interleaved pairs on bygg,
`brokkr bench --rounds 3` with `--commit` arms, 212d8e6 against 3d69389
(best of one per cell), invocation b1fbf39f:

| Workload | 212d8e6 | 3d69389 |
|---|---:|---:|
| `ipairs_store` | 4.2, 3.6, 3.6 s | 1.6, 1.5, 1.5 s |
| `store_loop` | 1.5, 1.5, 1.5 s | 1.5, 1.5, 1.5 s |
| `ipairs` | 1.8, 1.8, 1.8 s | 1.8, 1.8, 1.8 s |
| `object_fields` | 2.9, 2.9, 2.9 s | 2.9, 3.0, 2.9 s |

`ipairs_store` now runs at `store_loop`'s speed. `native_bytes_per_level`
is unchanged in dev and release: the bind sits in the control runner, which
is not live across a native re-entry.

## Truth tests of record fields in typed regions, 2026-11-25

A region body may branch on the truthiness of a record field
(`if u.alive then`): `GET_FIELD d r k; TEST d` runs as one operation that
writes the live value to `d` on the stack, so the roots at every checkpoint
are canonical. `alive_update` is `store_loop`'s kernel behind that test,
every other unit alive; before this change the loop ran canonically.
Matched interleaved pairs on bygg, `brokkr bench --rounds 3` with
`--commit` arms, 0288cac5 against the landing build's local variant
(best of one per cell), invocation 4472e2b5:

| Workload | 0288cac5 | variant | pairs |
|---|---:|---:|---|
| `alive_update` | 1482 ms median | 1379 ms median | faster 3 of 3 |
| `store_loop` | 1461 ms median | 1484 ms median | slower 3 of 3 |

`store_loop` runs the same operations in both builds; its delta is read as
layout of the shared control runner. The gain is small because canonical
dispatch of this kernel is already close to the region: about 29 us against
27 us per kernel call in the warm phase.

## Tests of values a region never changes, 2026-12-01

A raw string, nil or truth test (`BR_EQ_RS`, `BR_NE_RS`, `BR_EQ_NIL`,
`BR_NE_NIL`, `TEST_FALSE`, `TEST_TRUE`) of a register the body never writes,
or of an upvalue it never writes loaded just before, is decided once per
region entry (`DecidedTest` in `src/vm/numeric_loop.rs`). `closed_mode`
(`if mode == "wrap" and sum > limit then` over closed captures) ran
canonically before and now runs as a region. `brokkr bench wall`, best of
3, bygg: 4.0 s at bdac62a (a `--commit` build) against 3.1 s for the
landing change's live tree, with `closed_tally` (the same tally without
the mode test, a region before and after) at 3.3 s in the same session.
The pair is unmatched (live tree against a `--commit` build); the delta
is far outside the layout spread recorded under "Code-alignment recipe
sweeps".

## The session's `object_fields` deltas, re-measured, 2026-11-24

Both `object_fields` slowdowns above (the forward-branch leaves and the
register-keyed records) did not reproduce in one matched invocation of all
four builds on bygg: `brokkr bench --rounds 5`, every arm `--commit`,
invocation 232972d8, medians of five single-launch cells:

| Workload | f05b9ae | 1b783c4 | d6030e0 | 4606d29 |
|---|---:|---:|---:|---:|
| `object_fields` | 3078 ms | 2998 ms (5 of 5 faster) | 3080 ms | 3041 ms (4 of 5 faster) |
| `store_loop` | 1477 ms | 1475 ms | 1475 ms | 1474 ms |
| `method_step` | 5856 ms | 2280 ms | 2268 ms | 2277 ms |
| `global` | 921 ms | 945 ms (mixed) | 922 ms | 931 ms (5 of 5 slower) |

Signs are against f05b9ae. The source measured 4% slower as `d594c99`
(identical `src/` to 1b783c4) now measures 2.6% faster, and d6030e0, whose
change runs only at loop recognition, sits 2.7% above 1b783c4. The deltas do
not accumulate: the build at the end of the series is not slower than the one
before it began. Whether each earlier pair was code layout or a small
executed cost hidden under a larger layout swing is not isolated (no plan or
exit counts were compared). `global` at 4606d29 read 0.7% slower with a
consistent sign; 4606d29 retires the same instructions on it as its parent
0c54d48 (33,015,183,090 against 33,015,092,604), so it added no material
executed cost there, and the wall delta stays unattributed. f05b9ae retires
0.55% fewer than both; the build after the `ipairs` head split retires 0.81%
fewer than f05b9ae.

## Host field descriptors, 2026-11-18

`State::raw_field` takes a `FieldName` as well as a `&str`. A descriptor
keeps the slot index where its field was last found; a read whose table has
a live key spelling the name at that index skips the name hash, the
string-pool probe and the table probe. The `host_records` workload measures
it: a host callback (`_host_decode`, installed by the bench harness when the
script asks for it) reads eight scalar fields of persistent eight-field,
map-stored records. Measured on bygg with `brokkr bench wall`, best of
three, one dirty library build at `352a11a` with the harness callback
switched between the two key forms, run interleaved:

| Key form | Wall |
|---|---:|
| `&str` | 8.6 s (5663064c), 8.6 s (4ee6763b) |
| `&FieldName` | 7.0 s (b96c3715), 6.7 s (4c0818d1) |

The `&str` path matches the `raw_field` it replaced (8.6 to 8.8 s with the
same callback) only with its lookup marked `#[inline]`; without it the plain
arm ran at 10.0 s. Marking the descriptor lookup `#[inline]` too moved the
descriptor arm to 8.0 s, so it stays out of line. Both are layout effects
of the kind `AGENTS.md` warns about, and the reason those two attributes
are where they are.

## Batch host field reads, 2026-11-18

`State::raw_fields` reads a tuple of fields with one `check_usable` (on
x86-64 an out-of-line MXCSR read for host code) and one table-argument
resolution, where eight `raw_field` calls pay both eight times. Measured on
bygg with `brokkr bench wall --workload host_records`, best of three, dirty
tree at `221a609` with the harness callback switched between eight
`&FieldName` reads and one eight-field batch, run interleaved:

| Callback | Wall |
|---|---:|
| eight `raw_field` | 6.5 s (54193fc1), 6.6 s (1a52d2c2) |
| one `raw_fields` | 4.5 s (a4679e09) |

About 44 ns per decode over about 46 million decodes. The arms are separate
harness builds, so code layout is not excluded, but the gap is well beyond
the layout spread `AGENTS.md` records. Both scales of `host_records` now
pin `records_batch_v1` and require the batch harness from `8db1c49` on.
The new file digests keep automatic comparisons separate from the older
history, which used one identity for both callers.

## Tier-specialized register dispatch, 2026-11-25

Matched interleaved wall runs on bygg, 02589f4 versus 4f771513,
invocation 3e1136cd. Every candidate round was slower. The first paired
run for each workload also showed slower WARM blocks in the sidecar.

| Workload | Baseline median ms | Candidate median ms | Median paired delta ms | Delta / baseline median | Faster / slower |
| --- | ---: | ---: | ---: | ---: | ---: |
| `closed_mode` | 4282.4 | 4776.2 | +466.1 | +10.9% | 0 / 3 |
| `wide_sweep` | 2011.6 | 2614.3 | +606.1 | +30.1% | 0 / 3 |
| `key_sweep` | 2904.8 | 3541.7 | +637.8 | +22.0% | 0 / 3 |
| `arithmetic` | 1760.6 | 1889.0 | +151.5 | +8.6% | 0 / 3 |
| `benchmark` | 3169.7 | 3407.7 | +237.3 | +7.5% | 0 / 3 |

Release disassembly of both `GET_TABLE` tiers showed direct array
indexing by the register operands after the physical window borrow.
The borrow still emitted multiple checks, and the live-prefix checks
remained at call results and range consumers. The wall runs do not
isolate a cause. Against da09880, the largest recurring cycle at
4f771513 fell from 11856 to 11456 bytes in dev and rose from 1824 to
1984 in release and from 1760 to 1920 in release with snapshot. The
native envelope passed.

The whole design (padded stack, register tiers, tiered dispatch) was then
backed out to the plain `Vec` stack of 02589f4; the reasoning is kept at
`State.stack` in `src/vm.rs`.

## Native stack frames and cycles

The log behind reference/native-calls.md's current table: the frame-size
decisions that shaped the native-stack envelope, oldest first. Figures are
bytes of native stack per scenario cycle from `brokkr test
native_bytes_per_level`, or frame sizes from `scripts/frame_sizes.py` (stack
allocation plus pushes). Only the rows that still describe code in `src/` are
kept; rows for functions since removed or replaced are dropped. These are
compiler-dependent measurements, not limits.

### Largest recurring cycle over time

The largest cycle (one native level; the scenario that sets it is named
where it changed) in bytes. Release before 0779c08 is under the old fat-LTO,
one-codegen-unit profile and does not compare with the default profile.
Hosts: plantasjen from 4a722cf on, bygg where the row says so (a different
host and compiler, so its row does not compare with the one above it); the
2026-10-23 rows name x86-64 Linux only.

| Revision | Dev (also snapshot) | Release | Release + snapshot |
|---|---|---|---|
| 97973d1 (baseline) | 15344 | 3824 | 3872 |
| 22a263a, invocation driver inlined | 15600 | 3776 | 3840 |
| vararg arena on top of that | 15600 | 3776 | 3824 |
| 4a722cf plus the `__index` walk loop | 14720 | 3712 | 3760 |
| df80d81 plus register-native slow paths | 14608 | 3552 | 3520 |
| 41ad774 | 13552 | 3344 | 3360 |
| 0779c08, old release profile | 13680 | 3376 | 3408 |
| 0779c08, Cargo's default release profile | 13680 | 3104 | 3168 |
| 33734f8, Cargo's default release profile | 13680 | 3104 | 3168 |
| 912c2d5 with the dependency bumps that followed it | 15856 | 3280 | 3296 |
| host interrupt safepoints on top of that | 16064 | 3296 | 3312 |
| proper tail calls on top of 2a566c8 | 16304 | 3296 | 3312 |
| matcher capture state per search on top of 58e2808 | 16096 | 3168 | 3216 |
| `string.format` literal runs batched on top of d98e154 | 16096 | 3184 | 3216 |
| bygg, `rustc` of 2026-11-05: `__call` resolution out of line on top of ef5f81a | 15904 | 3136 | 3136 |
| bygg, same `rustc`: unchanged string results returned as values, on top of 380266b | 15840 | 3184 | 3184 |
| bygg, same `rustc`: string-replacement `gsub` in one borrow, on top of c4d8fe1 (the table measured 16816 / 3184 / 3200 there) | 16528 | 3040 | 2992 |
| bygg, same `rustc`: library leaves in call dispatch, on top of 5e7a743 | 16576 | 3040 | 2992 |
| bygg, same `rustc`: typed `State::invoke`, on top of b6da85b (b6da85b itself measured 3008 / 3056 in release; dev not re-measured) | 16576 | 3024 | 3072 |
| bygg, same `rustc`: unsized `State`, on top of bea3fdd (bea3fdd itself measured 16576 / 3024 / 3072) | 16800 | 3104 | 3168 |
| bygg, same `rustc`: `gsub` callback results appended in place, on top of 6a6c2b2 (6a6c2b2 itself measured 16880 / 3120 / 3184) | 16528 | 3104 | 3184 |
| bygg, `rustc` of 2026-11-18: the capture slice selected once per activation, on top of a1b9172 (a1b9172 itself measured 16576 / 3216 / 3184) | 16544 | 3232 | 3200 |
| bygg, same `rustc`: callback `gsub` holds no matcher state, on top of e1ed482 (e1ed482 itself measured 3216 / 3200 in release; dev not re-measured); the dev maximum is now `callable_rust` | 14160 | 1776 | 1712 |
| bygg, same `rustc`: fixed opcode charges through one helper outlined in dev, on top of 83a1132 (83a1132 itself measured 14128 / 1776 / 1712) | 12048 | 1776 | 1712 |
| bygg, `rustc` of 2026-12-04, 19bc56b. Dev peaks at `tail_callable_sort`, release at `gsub_pattern_function` and `gsub_pattern_captures` | 10832 | 1968 | 1904 |
| bygg, same `rustc`, 5b1fc19. Dev peaks at `tail_callable_sort`, release at the same two `gsub` cycles | 10624 | 1968 | 1904 |

### 2026-11-25: fixed charges out of the dev dispatch frame

The configurable weights (022a10c) expanded each costed dispatch arm's
weight read, zero test, batch sum and flush compare inline, and a dev build
gives each expansion's temporaries their own slots in the `Frame::run`
frame, which is live across every native re-entry: that frame grew 5528 to
7976 bytes on plantasjen. `Frame::charge_fixed` now holds that sequence,
forced inline only without debug assertions. Measured on bygg against
83a1132: every dev and dev-snapshot row 2080 bytes smaller per level
(`callable_rust` 14128 to 12048), native-call coverage rows 2592 smaller,
every release and release-snapshot row unchanged. The growth was the
per-arm expansion, as presumed when it was filed.

The typed gmatch iterator's dev growth on re-entry through `begin_call`
and `instr_tfor_call` (96 to 256 bytes a level when it landed, 16 to 32
of it recovered by `classify_callee`) is left as it is: outlining
`State::gmatch_step_of` or adding a second `invoke_rust_fn` site made
release worse, and at `MAX_NATIVE_CALL_DEPTH` the remainder is at most
about 38 KiB of dev recurring stack against about 1.7 MiB used under the
4 MiB dev envelope.

### 2026-11-30: one live cost balance

The dispatch loop's pending cost batch (an escaped `&mut u64` of
`Frame::run`, threaded through every helper and settled every 64 units, at
every call out of the loop and on exit) is gone: every charge debits
`CostState`'s live balance (`Fuel`) in place, and typed regions, folded
leaves and `..` fold a sequence into one debit when it is strictly below the
balance. Matched interleaved `--commit` pairs on bygg, 183b8ea against the
variant, 3 rounds, count-only then `--meter finite`: `constants` 1499 to
1169 ms and 1496 to 1164 (its region no longer drops to the per-operation
path once per interval), `arithmetic` 1558 to 1421 and 1538 to 1436,
`method` 545 to 524 and 542 to 522, `rust_boundary` 3206 to 3080 and 3197
to 3175, `library_leaves` 2992 to 2912 and 3035 to 2903, `closure`, `ipairs`
and `static_records` count-only flat to 2% faster; `closed_mode` 4208 to 4268
and 4195 to 4243 (3 of 3 slower both meters, cause not separated from
layout) and `static_records` finite 1166 to 1179 (1 of 3 faster). Native
bytes per level: every dev row about 240 smaller (`callable_rust` 10800 to
10560); release rows 32 to 80 larger (most 48, `tfor_lua` 64, the gsub
pattern rows 80); release-snapshot rows within 16 either way except the gsub
pattern rows, 96 larger.

### 2026-11-18: unsized `State`

`State` gained an unsized tail so host code cannot move it out of the
`&mut State` a callback holds (the soundness reason is at `State`'s type
documentation). Every `&mut State` became a wide pointer whose length,
always zero, is carried through each out-of-line call. Measured against its
parent bea3fdd on the same host and `rustc`, release rows grew 16 to 80 bytes
per cycle (`host_call` 864 to 912, `host_invoke` 896 to 960, the largest
cycle 3024 to 3104), two shrank (`callable_rust` 1488 to 1472,
`sort_comparator` 1424 to 1392), and dev rows grew 48 to 368. Accepted: the
full-depth envelope tests pass on the documented threads. A thin internal
handle (the engine on a sized inner type, re-widened only where host code is
handed `&mut State`) would recover it, at the price of one layout-dependent
unsafe cast or a trait-object public type; not done.

Re-weighed and refused on 2026-11-24 (bygg, d6030e0). A measurement-only
build that made `State` plain sized everywhere (the tail defaulted to a
zero-length array: unsound, never committed) removes the metadata from
every path at once, so it bounds what a sized inner, a sealed trait
object, a borrowed wrapper or a thin by-value context can save by pointer
width alone. Release: the largest cycle 3184 to 3120, `host_call` 944 to
912, `host_invoke` 976 to 944, most rows 16 to 80 smaller, but
`sort_comparator` 1456 to 1488, `callable_rust` 1536 to 1552,
`sort_metamethods_comparator` 1552 to 1584 and `tfor_lua` 656 to 672 grew.
Dev: the largest cycle 16608 to 16336, rows 64 to 400 smaller. At
`MAX_NATIVE_CALL_DEPTH` that is under 1% of either documented thread.
Wall, interleaved `brokkr bench --commit` pairs of the two builds: the
sized build was never faster; it was slower by 1.2% on `invoke_typed` (5
of 6 rounds), 1.0% on `invoke_stack` (6 of 6), 0.8% on `rust_boundary`,
0.2% on `host_records`, 2.7% on `sort`, 4.7% on `gsub_replace` and 0.1% on
`pairs` (4 rounds each); the cause of those deltas (layout or codegen) was
not isolated. No shape pays for its unsafe proof or API churn on these
numbers. Changing what stays live across re-entry is a separate mechanism;
the gsub matcher state was taken off the recurring frame that way on
2026-11-25.

### 2026-11-25: callback gsub holds no matcher state across its replacement

`gsub_lua_pattern` (function and table replacements) held a `LuaPattern`,
the program plus 32 capture slots, across each replacement call, and
`str_match` with its own 32-slot `MatchState` was inlined into it, so both
arrays recurred once per native level. It now holds only the program
(`SharedPattern`) and its reused capture `Vec`; each search runs in the
out-of-line `SharedPattern::search_captures`, which converts the captures
straight from the search's slots into the `Vec` through `str_match`'s
publisher and returns before the replacement runs. String-replacement
`gsub`, `find`, `match` and `gmatch` keep `LuaPattern`: none re-enters Lua
while a matcher is live, so a `Vec` there would add heap work and save no
recurring frame. bygg, `rustc 1.102.0-nightly (65ce8611f 2026-11-18)`, on
top of e1ed482, release / release + snapshot: `gsub_pattern_function`
(and `gsub_pattern_captures`) 3216 / 3200 to 1776 / 1712,
`gsub_pattern_table` 3136 / 3120 to 1696 / 1632, no other release row
moved. Dev, not re-measured at e1ed482: 13312 and 13440 against the
16416 and 16544 of the previous table (625e787). The largest dev cycle is
now `callable_rust`.

### 2026-11-17: typed host invocation

`State::invoke` (`vm/invoke.rs`) adds one host-api path into
`call_unguarded`'s existing `ArgCount` instance. Its own cycle,
`host_invoke`, is 896 bytes in release against `host_anchor`'s 1024: the
callee is pushed before the arguments, so nothing is inserted and there is
no unguarded wrapper frame. The CLI binary, which never instantiates
`invoke`, still changed: `invoke_rust_fn::<()>` went from 136 to 152 bytes
(`scripts/frame_sizes.py`), a register-allocation change that spills the
callback's returned error pointer, and every release row whose cycle runs a
Rust callback grew 16 bytes with it (`host_call` 848 to 864, `index_rust`
1008 to 1024). The only codegen input that binary sees from the change is
the new `ErrorKind::ResultConversion` variant and its `Display` arm; moving
the variant to the end of the enum did not change the frame. Accepted: the envelope tests pass with it, and the growth is not
in code the change touches.

### 2026-11-18: heap-writing library leaves

`rawset`, `select`, `table.pack`, and raw `table.insert` and `table.remove`
joined the leaves, keeping their arguments in place and running each
callback stack check at the callback's length. Native bytes per level are
unchanged in dev and release, once the new metatable predicate and the
length-taking stack preflight were forced inline (outlined, release rows on
the sort, remove and callable-Rust paths grew 16 bytes). `bench wall`,
bygg, best of 3 against 42ffdee, two interleaved pairs: `heap_leaves` 5.8,
5.7 s -> 4.1, 4.1 s; `sequence_len` 2.5, 2.5 s -> 2.3, 2.3 s; and in the second
pair only, `closure` 2.4 -> 2.3 s and `library_leaves` 3.6 -> 3.7 s, inside
its iteration spread (3.6 to 3.8 s on both sides).

### 2026-11-17: library leaves in call dispatch

`call_from_lua` and `tail_call_from_lua` test the callee's tag inline and
hand a Rust callee to the out-of-line `State::call_leaf` (`vm/leaf.rs`),
which runs the pure library functions without entering a callback. Release
rows are unchanged; every dev row on a path that calls a Rust function from
Lua grew 48 bytes. Moving the tag test out of line too grew dev by only 32
bytes but cost about 3 percent on `closure` (every Lua callee then paid an
extra call), so the tag test stays inline. `bench wall`, bygg, best of 3 against 5e7a743 with the same
workload files: `library_leaves` 6.5, 6.3 s -> 3.5, 3.4 s; `closure` 3.5,
3.5 s -> 3.5, 3.5 s.

### 2026-11-17: string-replacement `gsub` in one borrow

A string or number replacement no longer goes through the per-match
replacement dispatch: `gsub_with_string` runs the whole scan inside one borrow
of the subject, the replacement bytes (and the needle on the plain path), one
meter and the interrupt flag, reads captures off the matcher as the
replacement names them, and interprets the replacement bytes per application
instead of compiling an owned template. Costs are unchanged (no corpus cost
row moved). `bench wall`, bygg, matched pairs against c4d8fe1 with the same
workload files: `gsub_replace` 633, 631 ms -> 470, 470 ms; `patterns` 1.4, 1.3
s -> 1.3, 1.3 s (best of 3 each).

### 2026-11-05: proper tail calls

`OP_TAILCALL` (`State::tail_call_from_lua`, `State::replace_tail_caller`)
added an arm to the dispatch loop and a tail flag to call resolution and the
activation record. Release cycles are unchanged in every row (plantasjen,
`rustc 1.101.0-nightly (e9bbadf68 2026-10-12)`); dev cycles grew 192 bytes
(the `index_*` paths) to 272 (`callable_rust`), 240 for the largest cycle. Three shapes on the way there grew release, each found with
`scripts/frame_sizes.py`:

- The tail-call arm returning a whole `Leave` from its out-of-line helper:
  `Frame::run` reserved a separate return slot, 232 to 264 bytes. The helper
  returns `Result<Option<u8>>` and the arm builds the `Leave`.
- The tail flag as a sixth argument to `begin_callable_call` and a struct of
  two `bool`s for method and tail: LLVM passes such a struct as two
  arguments, so the seventh went on the stack in `call_unguarded`'s frame,
  184 to 200 bytes. `CallShape` packs both flags in one byte.
- A branch building that byte from the method flag made `call_from_lua`
  duplicate its body per flag value; it is built by arithmetic.

The record's chain units and tail mark share one word (`ChainUnits`): as a
`u16` and a `bool` they took two stores per admission.

Wall, interleaved cells of HEAD (`--commit`) against the tree, five pairs,
medians: `tail_call` -2.5%, `method` -1.7%, `closure` -0.8%,
`rust_boundary` -0.7%, `benchmark` -0.4%, `sort` -0.4%, `global` -0.3%,
`arithmetic` +1.5% (B slower in every pair). An A/A control (HEAD in the
main tree against the HEAD worktree) put `arithmetic` at -0.2%, so the
method is unbiased. `arithmetic` runs no tail call. What it does execute
differently is the ordinary call path: a few instructions per call (the tail
flag's subtraction in `admit_lua_call`, the mark mask in `pop_activation`,
building `CallShape`), none of it proportional to depth. Call density argues
strongly against that being the delta: `arithmetic` makes about
8,400 Lua calls per millisecond (26 `fib(20)` per `_bench`, 21,891 calls
each, in about 68 ms), so +1.5% would be about 1.8 ns, roughly 8 cycles, per
call, and `global`, which runs the same call and return path at about 16,000
calls per millisecond, would then lose about 3% unless placement happened to
hide it; it gained 0.3%. The
call-free `constants`, `math` and `fill` workloads were neutral too. A build
with the tail-call arm and its `Leave` variant removed, whose `Frame::run`
diffed identical to HEAD's apart from data addresses, still measured +1.6%,
with `Frame::run` starting at a different offset within its 64-byte line (0
against 32). Placement (of the dispatch loop or of the recursion-heavy
kernel's code) is the best-supported explanation; the evidence is a strong
attribution, not complete isolation. Accepted for the change.

Every scenario's release cycle shrank under the default profile at 0779c08.
The dev figure drifted from 13,552 (41ad774) to 13,680 (0779c08), and every
dev cycle grew by about 2.5 KB between 33734f8 and 912c2d5. Dev builds of
the bench harness on plantasjen place that growth in the dev `Frame::run`
frame: 5512 bytes at 33734f8 and bd9f8d1, 5528 at 9b13569, 7976 at 022a10c
(configurable costs, whose dispatch arms read each charge's weight from the
State and skip a zero weight), 8008 at 912c2d5. Release frames did not move.

### 2026-11-04: interrupt safepoints

Host interrupts (`vm/interrupt.rs`) poll in the dispatch loop, which stays
live across every native re-entry. Release `index_field` per cycle, against
544 bytes without polls:

| Poll placement | Release `index_field` |
|---|---|
| top of the `eval_batched` loop, plus every backward jump | 560 |
| admission (`admit_lua_call`), plus every backward jump | 560 |
| admission (`admit_lua_call`) only | 544 |
| admission, `JMP` and the compare-and-branch and test arms | 544 |
| the above plus `FOR_LOOP` (in its helper or in its arm) | 560 |

The shipped shape polls at admission, in `JMP`, the branch and test arms and
`FOR_LOOP`. Admission refuses backward `FOR_PREP` exits instead of polling
them. (Since then the generic `for` was rotated so that `TFOR_LOOP` is its
back edge and polls like `FOR_LOOP`; the table above predates that and was
not re-measured for it.) `FOR_LOOP` costs 16 bytes per release cycle
wherever its poll sits; it is accepted (2.4 KB at `MAX_NATIVE_CALL_DEPTH`).
Dev grew 160 to 208 bytes per cycle.

Wall cost, 912c2d5 against 3336729 on plantasjen, two interleaved pairs of
`--bench` cells each, medians: arithmetic +1.4%, benchmark +1.7%, closure
+0.6%, method +2.4%, sort +1.4%, patterns +0.5%, the same sign in both pairs
of every workload. Six launches of the 3336729 binary spread 0.5% (method)
and 1.2% (benchmark), and every 912c2d5 cell lies below their minimum, so
the delta belongs to the binary. Its assembly shows no new hot spill: the
cost is the executed poll. LLVM merges every taken jump into one block,
which went from branchless (`cmov`) to a sign branch whose backward side
loads the handle pointer, then the flag, tests and branches; `FOR_LOOP`
continuations and Lua call admissions run the same load, load, test,
branch.

Tried and dropped: a process-wide conservative count of triggered handles
checked before the State's flag, so the fast poll is one load independent
of the State. Method 3791 and 3797 ms against 3817 and 3829 for 3336729,
inside the 3783 to 3802 same-binary spread; arithmetic 3486 and 3465
against 3474 and 3498. The dependent loads were not the cost, and the gate
would have made every State's polls slower while any handle in the process
stayed triggered.

### 2026-11-04: weighted library charges

022a10c (configurable costs) against 9b13569 on plantasjen, two interleaved
pairs of `--bench` cells: patterns 2238 and 2220 ms against 2331 and 2327
(+4.4%), literal_find 4594 and 4577 against 4486 and 4487 (-2.3%), the same
sign in both pairs. The patterns loss is above the same-binary spreads
measured the same day (0.5 to 1.2%). Not the meter's division: the bench
harness then ran every workload count-only, and the per-unit `div_ceil` predates 022a10c. The
release harness shows the cause: before 022a10c `MatchState::singlematch`
was inlined into its callers; after it, with the meter's added `Off` variant
in its body, it is an out-of-line call per subject byte. Marking
`singlematch` and `charge` `#[inline(always)]` (after dbda895): patterns
2290 and 2226 ms against 2376 and 2376 for dbda895, back at 9b13569's level.
`match_at`, which recurses natively up to `MAXCCALLS`, grows 152 to 168
bytes; no per-level row moved.

### 2026-11-04: the host store's entry observer

The public `State::set_table` first shared `get_table_unguarded`'s
`call_unguarded::<(ArgCount, &mut bool)>` instance. With two callers LLVM
outlined it (184 bytes) beside `get_table_unguarded` (200), where the read
had inlined it into one 264-byte frame, so every read path through
`get_table_unguarded` grew 128 bytes per release cycle (`host_get_table` 912
to 1040). Giving the store its own observer type (`StoreEntry`) restores one
inlined instance per caller: reads are back at their earlier figures, and the
table library's writes, which used the shared, outlined
`call_unguarded::<ArgCount>` before, shrink (`sort_metamethods_write` 1168 to
1056 in release, 1200 to 1056 with snapshot). Dev writes grow 80 bytes per
cycle.

### 2026-11-17: `__call` resolution out of line

`begin_callable_call` used to resolve a callable object and call the Rust
handler it reached in one frame, which stays live across that callback. It
now calls `State::resolve_callable` (out of line, returned before the
callback runs) and keeps only the invocation: release frames 232 to 56
bytes, the resolver 216. A Rust-valued handler is now called on the receiver
and arguments unmoved instead of being placed and removed again; inside the
old single frame that shortcut alone grew it from 216 to 232 in every shape
tried, the lookup's result slot apparently staying beside the callback's.
The Rust-callee surplus cut in `call_from_lua` lives in its own function for
the same reason (inline, it grew every dev cycle through `call_from_lua` by
16 bytes). `native_bytes_per_level`, host bygg, base ef5f81a: release and
release + snapshot `callable_rust` 1712 to 1552 and `tail_callable_rust` 1040
to 880, every other release row unchanged; dev `callable_rust` 12976 to
12656, `tail_callable_rust` 11264 to 10960, and every dev cycle through a
call from Lua into Rust 16 bytes smaller (`host_call` 10576 to 10560).

### 2026-11-14: the entry observer marked inside `invoke_rust_fn`

Moving the observer's mark from `begin_call` to just after the interrupt poll
in `invoke_rust_fn` (so an interrupt-refused Rust handler is not reported as
entered) passes the observer as a generic argument. `native_bytes_per_level`,
host bygg, base 684ea4b: every release and release-snapshot scenario is
unchanged; every dev and native-call-coverage scenario that reaches a Rust
callback grows 16 bytes per level (`host_get_table` 10896 to 10912 dev).

### 2026-10-23: invocation driver inlined into `call_unguarded`

Baseline 97973d1, against unmodified 22a263a, against 22a263a with
`run_invocation` forced inline into both `call_unguarded` monomorphizations.
Release frames, **97973d1 / 22a263a / inlined**, in bytes:

| Function | Frame sizes |
|---|---|
| `call_unguarded`, ordinary | 168 / 120 / 168 |
| `call_unguarded`, entry observer | absent / 120 / 168 |
| `begin_call` | inline / inline / inline |
| `begin_callable_call` | 232 / 232 / 232 |
| `run_invocation` | inline / 168 / inline |
| `Frame::run` | 808 / 776 / 776 |
| `invoke_rust_fn` | 120 / 120 / 120 |
| `call_from_lua` | 120 / 120 / 120 |
| `base_ipairs_iter` | 88 / 88 / 88 |
| `tostring_bytes_unguarded` | 56 / 56 / 56 |
| `tostring_rendering` | 168 / 168 / 168 |
| table sort callback | 184 / 216 / 216 |
| table remove callback | 136 / 88 / 88 |
| gsub callback | 168 / 152 / 152 |

The baseline's `call_unguarded` called `Frame::run` directly, whereas
unmodified 22a263a called a separate `run_invocation`. Restoring inlining
removed 128 bytes, including the extra return address, from each ordinary
release cycle. A Rust-handler cycle saved 80 bytes: its Rust-only call arm has
no live invocation driver, and its now-combined call frame grew by 48 bytes
instead.

The sort callback's 32-byte growth was retained. Its `--calls` and `--body`
diffs showed the new fallible `get_array`, root-copy reservations and
`set_array` paths replacing infallible allocation and cloning, and `asm_diff.py
--slots` showed the changed temporary and spill layout (14 distinct offsets
before, 21 after). Removing those checks would undo ordinary-error handling for
table allocation failures. The smaller dispatch frame cancelled that growth in
the default release comparator cycle; snapshot's compiler layout left that
cycle 16 bytes larger than the baseline until the vararg arena below.

In dev, baseline / inlined `Frame::run` was 6456 / 6568 bytes, `invoke_rust_fn`
264 / 280 and `call_from_lua` 200 / 216, reflecting fallible table operations,
entry observation and the retained result-copy path. The baseline's call and
invocation frames were 344 and 328 bytes; the inlined ordinary call was 712 and
the observed call 760. Folding the driver into the Rust-only arm therefore
increased the two-native-level Rust-handler cycles in dev, although ordinary
cycles shrank by 32 bytes relative to unmodified 22a263a. Both dev feature
shapes still passed the unchanged 4 MiB full-depth envelope.

### Shared vararg arena

Dev (both shapes) and plain release kept every number of the inlined column
above. Release with snapshot saved 16 bytes in every native scenario cycle.
Release frames were unchanged from the inlined column (`Frame::run` 776, 824
with snapshot; both `call_unguarded` copies 168; `begin_callable_call` 232;
`invoke_rust_fn` and `call_from_lua` 120); the only other changed VM symbol was
`return_to_caller`, 72 to 56, which does not stay live across re-entry.

Generic-for iterator bookkeeping was tried both inside the iterator helper and
behind a separate direct-path probe in the dispatch arm. Plain release dispatch
grew from 776 to 792 and 808 bytes respectively, and removing the Rust
iterator fallback's redundant error truncate did not reduce either figure, so
the eager record and flush before the iterator call stayed at the time.

The idea was retried on bygg against d59e8b8, measured in bytes per scenario
cycle (`native_bytes_per_level`) rather than `Frame::run` frame size: a
`next`/`ipairs` step tried in the `TFOR_CALL` arm before the record and flush,
with the following `TFOR_LOOP` run from the same arm through one outlined
back-edge body. Release, with and without snapshot, kept every row except
`tfor_lua` 720 to 640, `tfor_ipairs` 1120 to 1040, `tfor_host_iterator` 1008
to 928 and `length` 496 to 480. Dev shrank every scenario cycle by 112 bytes
(the three `tfor_` cycles by 208). Two variants were worse, in the same cycle
measure: expanding the back edge twice as a macro cost dev 368 bytes per
cycle, and forcing the fast step inline cost dev 48, while not forcing it cost
release 16; so the step is forced inline only when debug assertions are off.
That shape replaced the eager boundary. In one interleaved A-B-B-A pair of
`wall` cells on bygg, `pairs` went from 1388 and 1385 ms at d59e8b8 to 1301
and 1298 ms for the working tree on d59e8b8 (WARM 543.6 and 541.9 ms to 509.3
and 507.8 ms; no same-binary control run).

Removing the Rust callee from the stack at a call also stays. The contiguous
callback ABI exposes every slot freed by removing the callee; retaining it
below the arguments would refuse a push one slot earlier at the global stack
cap. Moving the function elsewhere still relocates the arguments, and a
separate result destination alone cannot recover that slot during the callback.

### 4a722cf: `__index` table steps as a loop

Measured on plantasjen, 4a722cf against the working tree on top of it. An
`__index` table step became a loop in one outlined function that also takes the
handler's depth unit and pushes its call window, so the frames that stay live
across the handler call are only the caller's: a table chain no longer recurses
natively. `Frame::run` was unchanged (776, 824 with snapshot). Two
intermediate shapes were measured and dropped: a recursive table step with a
pre-guard terminal check grew every release cycle that reaches an `__index`
function by 96 bytes (the dispatcher gained a second caller and an outlined
frame), and a first loop that returned the final handler for its caller to push
and call grew them by 80 (the returned handler, receiver and unit count stayed
live across the call).

### df80d81: register-native slow paths

Measured on plantasjen on top of df80d81, when the table and length
instructions stopped copying operands above the frame. Each read, store and
length became one outlined resolver (`State::resolve_index`,
`State::store_field` and `State::resolve_newindex`, `State::resolve_length`)
that returns before any handler runs; the handler call is a 24-byte release
frame of its own (`index_call`, `newindex_call`, `len_call`). `__newindex`
table chains and string `__index` handlers became loops too. Release
`Frame::run` went 776 to 728 (824 to 696 with snapshot); `get_table_unguarded`
120 to 264, absorbing the observed `call_unguarded` copy; `call_from_lua` 120
to 136, the one frame on these paths that grew (not attributed: it inlines
admission, whose only change is the `FRAME_HEADROOM` term, and an equivalent
spelling of that check measured the same). The non-reentrant resolvers were
`resolve_index` 280, `store_field` 184, `resolve_newindex` 216 and
`resolve_length` 136. Representative release cycles, before / after:
`index_field` 1520 / 1040, `newindex_field` 1392 / 944, `length` 1168 / 944,
`host_call` 1296 / 1264, `gsub_pattern_table` 3712 / 3520; dev `index_field`
9296 / 7744. The dev `tfor_lua` cycle grew 16 bytes: the iterator call now
keeps its call base to deliver results into the loop registers.

The first build of this shape let the compiler inline the closure, template
constructor and concatenation bodies into `Frame::run` (their buffers, capture
list and runtime handle), which grew it to 808 in plain release. They were made
`inline(never)`; no dispatch cycle pays for them.

### 0779c08: Cargo's default release profile

The repository dropped its `[profile.release]` overrides (fat LTO, one codegen
unit), so release sweeps build Cargo's default release profile (thin-local LTO,
16 codegen units). Measured 2026-10-25 on plantasjen on top of 0779c08, with
`rustc 1.101.0-nightly (e9bbadf68 2026-10-12)` and that host's global rustflags
(`-Ctarget-cpu=native`, the `wild` linker through clang). Every scenario's
release cycle shrank: the largest went from 3,376 to 3,104 bytes (3,408 to
3,168 with snapshot), `index_field` from 832 to 528, `gsub_pattern_table` from
3,344 to 3,072, `tfor_lua` from 704 to 640. Dev is unaffected by the profile
change. Frames were not re-attributed with `scripts/frame_sizes.py` for this
change. The wall-clock side of the same change is in the section above.
