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
local target = project_root .. "/bench/sort.lua"
local metrics = "state_new_us=0\nparse_us=1\ncold_call_us=20\ncold_cost=123\n"
    .. "warm_iterations=20\nwarm_avg_us=2.345\nwarm_avg_cost=123\nwarm_total_cost=2460\n"
    .. "cost_per_us=52.45\nsetup_heap_bytes=100\nsetup_object_count=2\n"
    .. "final_heap_bytes=101\nfinal_object_count=3\n"
local kvs = metrics .. "target=" .. target .. "\n"

test("wall records the harness report and returns the workload verdict", function()
    local r = workload("setup output\n" .. verdict .. "\n",
        "harness diagnostic\n" .. kvs)
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.verdict ~= verdict then error("wrong workload verdict") end
    if r.record.warm_total_cost ~= 2460 or r.record.warm_iterations ~= 20 or r.record.target ~= target then
        error("wrong workload record")
    end
    if r.calls[1].argv[1] ~= target
        or r.calls[1].hotpath ~= "harness" then
        error("wrong workload harness call")
    end
end)

test("both host record scales refuse scalar callers before the batch floor", function()
    for _, bench in ipairs({"wall", "kernel"}) do
        local r = run {
            bench = bench,
            params = { "--workload", "host_records" },
            since = { ["8db1c49"] = false },
        }
        if r.stage ~= "preflight" or r.outcome ~= "refused"
            or not string.find(r.reason or "", "needs a harness from 8db1c49", 1, true) then
            error(r.reason or r.outcome)
        end
    end
end)

local function records(result)
    local path = project_root .. "/bench/host_records.lua"
    return run {
        bench = "wall",
        params = { "--workload", "host_records" },
        since = { ["8db1c49"] = true },
        calls = {{
            stdout = "bench/host_records: true\n",
            stderr = metrics .. "target=" .. path .. "\n" .. result,
        }},
    }
end

test("a workload with a since floor runs from it on", function()
    local r = records("")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
end)

test("a stable but wrong record aggregate fails the wall", function()
    local r = records("cold_result=182336000\n")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    r = records("cold_result=182335999\n")
    if not string.find(r.reason or "", "wrong host record aggregate", 1, true) then
        error(r.reason or r.outcome)
    end
end)

test("wall requires the legacy average only on legacy reports", function()
    expect_failure(verdict .. "\n", string.gsub(kvs, "warm_avg_cost=123\n", ""),
        "missing harness field warm_avg_cost")
end)

test("wall records the exact warm fingerprint and the post-setup call", function()
    local current = string.gsub(kvs, "cold_", "post_setup_")
    current = string.gsub(current, "warm_avg_cost=123\n", "")
    current = string.gsub(current, "warm_total_cost=2460", "warm_total_cost=123")
    expect_failure(verdict, current, "missing harness field post_setup_result")
    current = current .. "post_setup_result=42.5\n"
    local r = workload(verdict, current)
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.record.warm_total_cost ~= 123 or r.record.warm_iterations ~= 20
        or r.record.post_setup_call_us ~= 20 or r.record.post_setup_cost ~= 123
        or r.verdict ~= "bench/sort: 42.5: true" then
        error("lost a post-setup metric or warm remainder")
    end
    for _, key in ipairs({"warm_total_cost", "warm_iterations"}) do
        expect_failure(verdict, string.gsub(current, key .. "=%d+\n", ""),
            "missing harness field " .. key)
    end
    expect_failure(verdict, current .. "cold_call_us=20\n", "mixed workload report formats")
    expect_failure(verdict, current .. "warm_avg_cost=6\n", "unexpected harness field")
end)

test("wall refuses stdout without a success line", function()
    expect_failure("setup output\n", kvs, "missing or mismatched workload verdict")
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

test("wall checks the full typed report and target", function()
    expect_failure(verdict, metrics, "mismatched harness target")
    expect_failure(verdict, metrics .. "target=elsewhere\n", "mismatched harness target")
    expect_failure(verdict, kvs .. "target=" .. target .. "\n", "duplicate harness field")
    expect_failure(verdict, kvs .. "warm_avg_cost=123\n", "duplicate harness field")
    expect_failure(verdict, kvs .. "scenario=state_new_v2\n", "mismatched scenario")
    expect_failure(verdict, kvs .. "unknown=1\n", "unexpected harness field")
    expect_failure(verdict, kvs .. "cold_result=nan\n", "invalid post_setup_result")
    for _, bad in ipairs({"unknown", "-1", "0x10", "1.5", "1e999", ""}) do
        local report = string.gsub(kvs, "warm_avg_cost=123", "warm_avg_cost=" .. bad)
        expect_failure(verdict, report, "invalid harness field warm_avg_cost")
    end
end)

test("wall rejects false, unrelated and wrong workload lines", function()
    for _, line in ipairs({"bench/sort: false", "tables/sort: 39: false", "failed: false\n" .. verdict}) do
        expect_failure(line, kvs, "explicit failure line")
    end
    for _, line in ipairs({"warning: incomplete", "bench/queue: true", "tables/sort: 39: true"}) do
        expect_failure(line, kvs, "mismatched workload verdict")
    end
end)

test("wall normalizes a legacy post-footer result", function()
    local r = workload(verdict, kvs .. "cold_result=-123.125\n")
    if r.record.post_setup_result ~= "-123.125" or r.record.warm_avg_cost then
        error("legacy fields were not normalized")
    end
    if r.verdict ~= "bench/sort: -123.125: true" then error(r.reason or "missing result") end
end)

test("examples preserve the computed field at either scale", function()
    for _, case in ipairs({
        {"kernel", "sort", "tables/sort: 39: true", "tables/sort"},
        {"wall", "large_source", "parse/large_source: 123: true", "parse/large_source"},
    }) do
        local path = project_root .. "/examples/" .. case[4] .. ".lua"
        local r = run {
            bench = case[1],
            params = {"--workload", case[2]},
            calls = {{stdout = case[3] .. "\n", stderr = metrics .. "target=" .. path .. "\n"}},
        }
        if r.verdict ~= case[3] then error(r.reason or "lost result") end
    end
end)
