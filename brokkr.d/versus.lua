-- The script behind [bench.versus] (brokkr.d/bench.toml): the README
-- comparison table. One iteration runs one Lua implementation on one
-- ms-scale workload file as a fresh process, standalone, the way a user
-- would: the built `dellingr` CLI, or the external program the `comparator`
-- entry names. The measured wall is that child's, launch to reap, so process
-- startup is inside it. A nonzero exit fails the cell; an implementation
-- that cannot run a workload shows as n/a in the table.

function bench(params, keys)
    local program = params.comparator.program
    if program == nil then
        binary_with({ measured = true }, params.workload.file):ok()
    else
        binary_with({ program = program, measured = true }, params.workload.file):ok()
    end
end
