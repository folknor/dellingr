-- Verdict scale for examples/tables/raw_shift.lua.

local insert, remove = table.insert, table.remove
local t = { 1, 2, 3, 4, 5, 6, 7 }

local function kernel()
    local sum = 0
    for i = 1, 5000 do
        insert(t, 2, i)
        sum = sum + remove(t, 2)
    end
    return sum + t[7]
end

local K = 65

function _bench()
    local acc = 0
    for _ = 1, K do
        acc = acc + kernel()
    end
    return acc
end

for i = 1, 30 do _bench() end
print("bench/raw_shift: true")
