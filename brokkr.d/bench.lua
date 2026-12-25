-- The one script behind [bench.wall], [bench.kernel] and [bench.alloc]
-- (brokkr.d/bench.toml). Each bench builds the harness
-- (src/bin/dellingr-bench.rs) and binds `workload` to one pinned file; this
-- runs the harness on it once per iteration and records the KV report it
-- writes to stderr. The verdict includes the computed result when available.
-- The iteration's wall is the whole harness process, the
-- workload's top-level footer included: that footer is the measured
-- workload, not warm-up overhead.
--
-- The call is marked as the `harness` hotpath stage, so brokkr points the
-- hotpath crate's JSON report at a file of its own and turns the metrics
-- server off. Under `brokkr bench --hotpath` the instrumented build must
-- capture it; a bare build leaves it missing, which is evidence only.

--
-- `--meter count|finite` (unbound by default) picks the cost meter the
-- harness runs: `finite` is the budgeted production path. A bound meter is
-- passed after the file, so a binary that predates the option exits 2
-- rather than mis-measuring, and the harness must report the same `meter`
-- KV back. An unbound run keeps the historical pairing key, so it accepts
-- an older binary's missing KV or `count` and refuses anything else.

-- A workload whose registration carries `since = "<sha>"` needs a harness
-- from that commit on: an older one can run a different callback or fallback and
-- report a valid-looking result. The preflight refuses such an arm before
-- anything builds, so it never stores a run that could pair.
function preflight(params)
    local floor = params.workload.since
    if floor ~= nil and not since(floor) then
        fail("workload needs a harness from " .. floor .. " on; this commit predates it")
    end
end

local report = require("report")

function bench(params, keys)
    local file = params.workload.file
    local stdout = report.run(file, params.meter)
    -- One round over the 64 records sums to 13024. Both kernels run 20
    -- rounds and the seconds-scale wrapper repeats the kernel 700 times.
    if keys.workload == "host_records" and record.post_setup_result then
        local repeats = string.match(file.path, "/bench/host_records%.lua$") and 700 or 1
        if tonumber(record.post_setup_result) ~= 13024 * 20 * repeats then
            fail("wrong host record aggregate")
        end
    end
    return report.workload(stdout, file.path)
end
