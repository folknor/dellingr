local function scenario(stdout, stderr, meter)
    local params = { "--scenario", "state_new_v2" }
    if meter then
        params[3] = "--meter"
        params[4] = meter
    end
    return run {
        bench = "host",
        params = params,
        calls = { { stdout = stdout, stderr = stderr } },
    }
end

local function expect_failure(stdout, stderr, reason, meter)
    local r = scenario(stdout, stderr, meter)
    if r.stage ~= "bench" or r.outcome ~= "failed"
        or not string.find(r.reason or "", reason, 1, true) then
        error(r.reason or r.outcome)
    end
end

local verdict = "host/state_new_v2: 42: true"
local kvs = "measured_us=125\ncount=42\nscenario=state_new_v2\n"

test("host records the harness report and returns the scenario verdict", function()
    local r = scenario("setup output\n" .. verdict .. "\n",
        "harness diagnostic\n" .. kvs)
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.verdict ~= verdict then error("wrong scenario verdict") end
    if r.record.measured_us ~= 125 or r.record.count ~= 42
        or r.record.scenario ~= "state_new_v2" then
        error("wrong scenario record")
    end
    if r.calls[1].argv[1] ~= project_root .. "/bench/host/state_new_v2.lua"
        or r.calls[1].hotpath ~= "harness" then
        error("wrong scenario harness call")
    end
end)

test("host refuses a report without measured_us", function()
    expect_failure(verdict .. "\n", "count=42\n",
        "the harness wrote no scenario KVs to stderr")
end)

test("host refuses a report without count", function()
    expect_failure(verdict .. "\n", "measured_us=125\n",
        "the harness wrote no scenario KVs to stderr")
end)

test("host refuses stdout without a success line", function()
    expect_failure("host/state_new_v2: 42: false\n", kvs,
        "the scenario printed no success line")
end)

test("host refuses a verdict count that disagrees with the report", function()
    expect_failure("host/state_new_v2: 41: true\n", kvs,
        "the success line's count disagrees with the count KV")
end)

test("host passes a bound meter after the file and requires it back", function()
    local r = scenario(verdict .. "\n", kvs .. "meter=finite\n", "finite")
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

test("host without a meter passes no flag and refuses a finite report", function()
    local r = scenario(verdict .. "\n", kvs .. "meter=count\n")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.calls[1].argv[2] ~= nil then error("an unbound meter added arguments") end
    expect_failure(verdict .. "\n", kvs .. "meter=finite\n",
        "an unbound meter must run count-only")
end)
