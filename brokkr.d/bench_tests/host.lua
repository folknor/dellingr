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

local verdict = "host/state_new_v2: 800000: true"
local target = project_root .. "/bench/host/state_new_v2.lua"
local base = "target=" .. target .. "\nsetup_us=3\nper_op_ns=0.2\n"
local kvs = base .. "measured_us=125\ncount=800000\nscenario=state_new_v2\n"

test("host records the harness report and returns the scenario verdict", function()
    local r = scenario("setup output\n" .. verdict .. "\n",
        "harness diagnostic\n" .. kvs)
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.verdict ~= verdict then error("wrong scenario verdict") end
    if r.record.measured_us ~= 125 or r.record.count ~= 800000
        or r.record.scenario ~= "state_new_v2" then
        error("wrong scenario record")
    end
    if r.calls[1].argv[1] ~= project_root .. "/bench/host/state_new_v2.lua"
        or r.calls[1].hotpath ~= "harness" then
        error("wrong scenario harness call")
    end
end)

test("host refuses a report without measured_us", function()
    expect_failure(verdict .. "\n", string.gsub(kvs, "measured_us=125\n", ""),
        "missing harness field measured_us")
end)

test("host refuses a report without count", function()
    expect_failure(verdict .. "\n", string.gsub(kvs, "count=800000\n", ""),
        "missing harness field count")
end)

test("host refuses stdout without a success line", function()
    expect_failure("host/state_new_v2: 800000: false\n", kvs,
        "explicit failure line")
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

test("host checks the registration, report and verdict independently", function()
    expect_failure(verdict, base .. "measured_us=1\ncount=800000\n", "mismatched scenario")
    expect_failure(verdict, base .. "scenario=compile_v2\ncount=800000\nmeasured_us=1\n", "mismatched scenario")
    expect_failure("host/compile_v2: 800000: true", kvs, "mismatched scenario verdict")
    expect_failure(verdict, string.gsub(kvs, "state_new_v2%.lua", "compile_v2.lua"), "mismatched harness target")
    expect_failure(verdict, kvs .. "count=800000\n", "duplicate harness field")
    expect_failure(verdict, string.gsub(kvs, "measured_us=125", "measured_us=unknown"), "invalid harness field measured_us")
    expect_failure(verdict, string.gsub(kvs, "count=800000", "count=1.5"), "invalid harness field count")
    expect_failure("host/state_new_v2: 42: true", string.gsub(kvs, "count=800000", "count=42"), "wrong registered count")
end)

test("compile requires the driver-specific source size", function()
    local report = "target=" .. project_root .. "/bench/host/small/compile_v2.lua\n"
        .. "count=10\nscenario=compile_v2\nsetup_us=0\nmeasured_us=1\nper_op_ns=100.0\n"
    local r = run {
        bench = "host_kernel",
        params = {"--scenario", "compile_v2"},
        calls = {{stdout = "host/compile_v2: 10: true", stderr = report}},
    }
    if not string.find(r.reason or "", "missing harness field source_bytes", 1, true) then
        error(r.reason or r.outcome)
    end
end)

test("snapshot drivers require a stable saved source name", function()
    for _, kind in ipairs({"snapshot_save_v2", "snapshot_load_v2"}) do
        local path = project_root .. "/bench/host/small/" .. kind .. ".lua"
        local report = "target=" .. path .. "\nscenario=" .. kind .. "\ncount=20\n"
            .. "setup_us=0\nmeasured_us=1\nper_op_ns=50.0\nsave_bytes=1000\n"
        local function snapshot(source)
            return run {
                bench = "snapshot_kernel",
                params = {"--scenario", kind},
                calls = {{stdout = "host/" .. kind .. ": 20: true", stderr = report .. source}},
            }
        end
        for _, source in ipairs({"", "snapshot_source=" .. path .. "\n"}) do
            local r = snapshot(source)
            if not string.find(r.reason or "", "harness field snapshot_source", 1, true) then
                error(r.reason or r.outcome)
            end
        end
        local r = snapshot("snapshot_source=snapshot fixture\n")
        if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    end
end)
