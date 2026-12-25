-- The script behind [bench.versus] (brokkr.d/bench.toml): the README
-- comparison table. One iteration runs one Lua implementation on one
-- ms-scale workload file as a fresh process, standalone, the way a user
-- would: the built `dellingr` CLI, or the external program the `comparator`
-- entry names. The measured wall is that child's, launch to reap, so process
-- startup is inside it. A nonzero exit or a missing workload success line
-- fails the cell. An implementation that cannot run a workload shows as n/a.

local report = require("report")

function bench(params, keys)
    local file = params.workload.file
    local program = params.comparator.program
    local r
    if program == nil then
        r = binary_with({ measured = true }, file):ok()
    else
        -- Ignore LUA_INIT and versioned startup files for every external Lua.
        r = binary_with({ program = program, measured = true }, "-E", file):ok()
    end
    -- Each implementation may render the intermediate result differently.
    report.workload(r.stdout, file.path)
end
