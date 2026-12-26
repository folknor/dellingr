-- Verdict scale for examples/numerics/unary_math.lua.

local floor, sqrt = math.floor, math.sqrt

local function kernel()
    local i, sum = 0, 0
    while i < 10000 do
        i = i + 1
        sum = sum + floor(sqrt(i)) + floor(i + 0.5)
    end
    return sum
end

local K = 40

function _bench()
    local acc = 0
    for _ = 1, K do
        acc = acc + kernel()
    end
    return acc
end

for i = 1, 30 do _bench() end
print("bench/unary_math: true")
