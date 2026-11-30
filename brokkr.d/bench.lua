-- The one script behind [bench.wall], [bench.kernel] and [bench.alloc]
-- (brokkr.d/bench.toml). Each bench builds the harness
-- (src/bin/dellingr-bench.rs) and binds `workload` to one pinned file; this
-- runs the harness on it once per iteration and records the KV report it
-- writes to stderr, returning the workload's success line as the verdict.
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

function bench(params, keys)
    local r
    if params.meter ~= nil then
        r = binary_with({ hotpath = "harness" }, params.workload.file, "--meter", params.meter):ok()
    else
        r = binary_with({ hotpath = "harness" }, params.workload.file):ok()
    end
    for line in string.gmatch(r.stderr, "[^\n]+") do
        local key, value = string.match(line, "^([%w_]+)=(.*)$")
        if key then
            record[key] = tonumber(value) or value
        end
    end
    if record.warm_avg_cost == nil then
        fail("the harness wrote no warm_avg_cost KV to stderr")
    end
    if params.meter ~= nil then
        if record.meter ~= params.meter then
            fail("the harness reported meter " .. tostring(record.meter) .. ", not " .. params.meter)
        end
    elseif record.meter ~= nil and record.meter ~= "count" then
        fail("an unbound meter must run count-only, the harness reported " .. tostring(record.meter))
    end
    -- The workload's success line (`bench/sort: true`, `tables/sort: 39:
    -- true`) is the verdict: iterations that disagree fail the run, and
    -- `brokkr results --compare` names a verdict that moved between commits.
    local verdict = string.match(r.stdout, "([^\n]*: [^\n]*)\n?$")
    if verdict == nil then
        fail("the workload printed no success line")
    end
    return verdict
end
