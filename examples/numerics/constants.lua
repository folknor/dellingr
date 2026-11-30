-- Historical probe: literal-only arithmetic in a hot loop. It tracked
-- parse-time constant folding (commit 2685dd6) until the cost model's
-- one-schedule rule (the same work costs the same however it is spelled)
-- removed folding: `60 * 1000` and `-5` are charged on every iteration, as
-- their spellings over locals are. The loop is a typed region whose pass
-- runs as a value program (`FastPass` in vm/numeric_loop.rs): literal-only
-- values are computed once per region entry, on its first fully debited
-- pass, and every later pass charges each operation and runs only the
-- accumulations. It measures that value program, not canonical dispatch of
-- literal operand loads. Compare against numerics/arithmetic.lua, where
-- every operand involves a loop variable.

function _bench()
    local sum = 0
    for i = 1, 1000 do
        sum = sum + 60 * 1000
        sum = sum - 24 * 60
        sum = sum + -5
        sum = sum + 2 * 3 * 7
        sum = sum + 1024 / 4
    end
    return sum
end

for i = 1, 700 do _bench() end
print("numerics/constants: " .. tostring(_bench()) .. ": true")
