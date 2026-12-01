local function workload(stdout, stderr, meter)
    local params = { "--workload", "sort" }
    if meter then
        params[3] = "--meter"
        params[4] = meter
    end
    return run {
        bench = "wall",
        params = params,
        calls = { { stdout = stdout, stderr = stderr } },
    }
end

local function expect_failure(stdout, stderr, reason, meter)
    local r = workload(stdout, stderr, meter)
    if r.stage ~= "bench" or r.outcome ~= "failed"
        or not string.find(r.reason or "", reason, 1, true) then
        error(r.reason or r.outcome)
    end
end

local verdict = "bench/sort: true"
local kvs = "warm_avg_cost=123\n"
local target = project_root .. "/bench/sort.lua"

test("wall records the harness report and returns the workload verdict", function()
    local r = workload("setup output\n" .. verdict .. "\n",
        "harness diagnostic\n" .. kvs .. "target=" .. target .. "\n")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.verdict ~= verdict then error("wrong workload verdict") end
    if r.record.warm_avg_cost ~= 123 or r.record.target ~= target then
        error("wrong workload record")
    end
    if r.calls[1].argv[1] ~= target
        or r.calls[1].hotpath ~= "harness" then
        error("wrong workload harness call")
    end
end)

test("a workload with a since floor is refused before it on a preflight", function()
    local r = run {
        bench = "wall",
        params = { "--workload", "host_records" },
        since = { ["221a609"] = false },
    }
    if r.stage ~= "preflight" or r.outcome ~= "refused"
        or not string.find(r.reason or "", "needs a harness from 221a609", 1, true) then
        error(r.reason or r.outcome)
    end
end)

test("a workload with a since floor runs from it on", function()
    local r = run {
        bench = "wall",
        params = { "--workload", "host_records" },
        since = { ["221a609"] = true },
        calls = { { stdout = "bench/host_records: true\n", stderr = kvs } },
    }
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
end)

test("wall refuses a report without warm_avg_cost", function()
    expect_failure(verdict .. "\n", "harness diagnostic\n",
        "the harness wrote no warm_avg_cost KV to stderr")
end)

test("wall refuses stdout without a success line", function()
    expect_failure("setup output\n", kvs, "the workload printed no success line")
end)

test("wall passes a bound meter after the file and requires it back", function()
    local r = workload(verdict .. "\n", kvs .. "meter=finite\n", "finite")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    local argv = r.calls[1].argv
    if argv[2] ~= "--meter" or argv[3] ~= "finite" then
        error("the meter did not reach the harness argv")
    end
    expect_failure(verdict .. "\n", kvs .. "meter=count\n",
        "the harness reported meter count, not finite", "finite")
    expect_failure(verdict .. "\n", kvs,
        "the harness reported meter nil, not finite", "finite")
end)

test("wall without a meter passes no flag and refuses a finite report", function()
    local r = workload(verdict .. "\n", kvs .. "meter=count\n")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.calls[1].argv[2] ~= nil then error("an unbound meter added arguments") end
    expect_failure(verdict .. "\n", kvs .. "meter=finite\n",
        "an unbound meter must run count-only")
end)
