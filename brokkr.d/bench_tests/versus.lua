local function versus(comparator, response)
    return run {
        bench = "versus",
        params = { "--comparator", comparator, "--workload", "sort" },
        calls = { response or { stdout = "tables/sort: 39: true\n" } },
    }
end

test("versus runs the built CLI on the workload file for dellingr", function()
    local r = versus("dellingr")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    local call = r.calls[1]
    if call.program ~= nil then error("dellingr ran an external program") end
    if not call.measured then error("the call is not measured") end
    if call.argv[1] ~= project_root .. "/examples/tables/sort.lua" then
        error("wrong workload argument")
    end
end)

test("versus runs a dotted comparator key as its external program", function()
    local r = versus("lua5.4")
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
    if r.calls[1].argv[1] ~= "-E" or r.calls[1].argv[2] ~= project_root .. "/examples/tables/sort.lua" then
        error("wrong external arguments")
    end
    if r.calls[1].program ~= "lua5.4" or not r.calls[1].measured then
        error("wrong comparator call")
    end
end)

test("versus fails a cell whose implementation exits nonzero", function()
    local r = versus("luajit", { exit = 1, stderr = "unsupported\n" })
    if r.outcome ~= "failed" then error("a nonzero exit completed") end
end)

test("versus requires the right success flag without comparing number rendering", function()
    for _, line in ipairs({"", "tables/sort: 39: false", "tables/queue: 39: true", "tables/sort: true"}) do
        local r = versus("lua5.2", {stdout = line})
        if r.outcome ~= "failed" then error("accepted " .. line) end
    end
    local r = versus("lua5.4", {stdout = "tables/sort: 39.0: true\n"})
    if r.outcome ~= "completed" then error(r.reason or r.outcome) end
end)
