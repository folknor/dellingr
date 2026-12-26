-- Probe: aliased unary math leaves with no numeric for-loop plan.

local floor, sqrt = math.floor, math.sqrt

function _bench()
    local i, sum = 0, 0
    while i < 10000 do
        i = i + 1
        sum = sum + floor(sqrt(i)) + floor(i + 0.5)
    end
    return sum
end

local ok = _bench() == 50666750
print("numerics/unary_math: " .. tostring(_bench()) .. ": " .. tostring(ok))
