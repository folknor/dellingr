-- The one script behind [bench.host], [bench.host_kernel], [bench.snapshot]
-- and [bench.snapshot_kernel] (brokkr.d/bench.toml): Rust-driven scenarios.
-- Each bench builds the harness (src/bin/dellingr-bench.rs) and binds
-- `scenario` to one pinned file under bench/host/, whose
-- `-- Harness scenario: <kind>` line selects the driver and whose `count`
-- sets the scale. This runs the harness on it once per iteration, records
-- the KV report it writes to stderr, and returns its success line as the
-- verdict.
--
-- The stored wall and hotpath profiles cover the process, including
-- preparation and validation. SETUP and setup_us cover the fixture plus
-- driver preparation. measured_us sums only the count operations in WARM.
-- Marker writes are outside that clock. A stalled START write can still
-- lengthen the sidecar span.
--
-- snapshot_save_v2 keeps up to 32 outputs per WARM span. It compares and
-- frees them between spans. Read measured_us for the total, or
-- `brokkr sidecar <uuid> --durations --human`, which sums repeated spans.
-- `--phase WARM` selects the first batch only, so its --stat and --samples
-- views describe that batch, not the run. Both snapshot
-- drivers make a reference save in SETUP and verify an independent restore
-- after WARM. Only snapshot_load_v2 includes each restore's teardown in WARM.
--
-- A binary older than the scenario harness, or one that does not know the
-- file's kind, exits nonzero, so a mismatched baseline fails its run and
-- never pairs.
--
-- `--meter count|finite` works as in brokkr.d/bench.lua; here it sets the
-- meter of the fixture State (the harness's `Meter::configure` call in
-- `run_scenario` says what each kind's timed loop sees of it).

local report = require("report")

function bench(params, keys)
    local stdout = report.run(params.scenario.file, params.meter, keys.scenario)
    if record.count ~= params.scenario.count then fail("wrong registered count") end
    return report.host(stdout, keys.scenario)
end
