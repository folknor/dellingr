-- Shared contract for the harness and standalone comparison drivers.
local M = {}

-- Workload binaries back to b585548 emit this entire base report. Before
-- 183b8ea meter is absent (allowed only when unbound). Before cold_result
-- the footer alone supplies the verdict. Scenarios require the complete
-- v2 report including the kind-specific counters. No v1 aliases.
local workload = "state_new_us parse_us cold_call_us cold_cost warm_iterations "
    .. "warm_avg_us warm_avg_cost warm_total_cost cost_per_us "
    .. "setup_heap_bytes setup_object_count final_heap_bytes final_object_count"
local extras = {
    compile_v2 = "source_bytes",
    many_chunks_v2 = "chunks final_object_count",
    snapshot_save_v2 = "save_bytes",
    snapshot_load_v2 = "save_bytes",
}
local decimals = {
    warm_avg_us = "^%d+%.%d%d%d$",
    cost_per_us = "^%d+%.%d%d$",
    per_op_ns = "^%d+%.%d$",
}

local function metric(key, value)
    if not value then fail("missing harness field " .. key) end
    local n = tonumber(value)
    if not string.match(value, decimals[key] or "^%d+$") or not n or n >= math.huge then
        fail("invalid harness field " .. key)
    end
    if not decimals[key] and n > 9007199254740991 then
        fail("inexact harness integer " .. key)
    end
    if (key == "count" or key == "chunks") and (n < 1 or n > 100000000) then
        fail("invalid scenario scale " .. key)
    end
    if key == "warm_iterations" and (n < 1 or n > 4294967295) then
        fail("invalid warm_iterations")
    end
    return n
end

local function read_report(stderr, path, meter, scenario)
    local fields = {}
    for line in string.gmatch(stderr, "[^\n]+") do
        local key, value = string.match(line, "^([%w_]+)=(.*)$")
        if key then
            if fields[key] then fail("duplicate harness field " .. key) end
            fields[key] = value
        end
    end
    if fields.target ~= path then fail("missing or mismatched harness target") end
    if fields.scenario ~= scenario then fail("missing or mismatched scenario") end
    if meter then
        if fields.meter ~= meter then
            fail("the harness reported meter " .. tostring(fields.meter) .. ", not " .. meter)
        end
    elseif fields.meter and fields.meter ~= "count" then
        fail("an unbound meter must run count-only, the harness reported " .. fields.meter)
    end
    local required = workload
    if scenario then
        required = "count setup_us measured_us per_op_ns " .. (extras[scenario] or "")
    elseif fields.cold_result then
        -- Keep the producer's shortest round-trip decimal in the verdict.
        local value = fields.cold_result
        local n = tonumber(value)
        if not (string.match(value, "^%-?%d+$") or string.match(value, "^%-?%d+%.%d+$"))
            or not n or math.abs(n) >= math.huge then
            fail("invalid cold_result")
        end
        record.cold_result = value
    end
    record.target = path
    record.meter = fields.meter
    record.scenario = scenario
    for key in string.gmatch(required, "[%w_]+") do
        record[key] = metric(key, fields[key])
    end
    for key in pairs(fields) do
        if record[key] == nil then fail("unexpected harness field " .. key) end
    end
end

function M.run(file, meter, scenario)
    local r
    if meter then
        r = binary_with({ hotpath = "harness" }, file, "--meter", meter):ok()
    else
        r = binary_with({ hotpath = "harness" }, file):ok()
    end
    read_report(r.stderr, file.path, meter, scenario)
    return r.stdout
end

local function last_line(stdout)
    for line in string.gmatch(stdout, "[^\n]+") do
        if string.match(line, ": false%s*$") then fail("explicit failure line") end
    end
    return string.match(stdout, "([^\n]*)\n?$")
end

function M.host(stdout, scenario)
    local line = last_line(stdout)
    local label, count = string.match(line, "^host/([%w_]+): (%d+): true$")
    if label ~= scenario then fail("missing or mismatched scenario verdict") end
    if tonumber(count) ~= record.count then
        fail("the success line's count disagrees with the count KV")
    end
    return line
end

function M.workload(stdout, path)
    -- Both registrations of large_source bind examples/parse/large_source.lua.
    local label = string.match(path, "/examples/([%w_]+/[%w_]+)%.lua$")
    local line = last_line(stdout)
    if label then
        local actual = string.match(line, "^([%w_]+/[%w_]+): [^:]+: true$")
        if actual == label then return line end
    else
        label = string.match(path, "/(bench/[%w_]+)%.lua$")
        if label and line == label .. ": true" then
            if record.cold_result then return label .. ": " .. record.cold_result .. ": true" end
            return line
        end
    end
    fail("missing or mismatched workload verdict")
end

return M
