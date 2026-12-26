-- Verdict scale for examples/tables/prefix_sort.lua.

local strings = {}
local seed = 12345
for i = 1, 2000 do
    seed = (seed * 16807) % 2147483647
    strings[i] = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdefs" .. (seed % 7919)
end

local function kernel()
    local t = {}
    for i = 1, #strings do t[i] = strings[i] end
    table.sort(t)
    return #t[1] + #t[#t]
end

local K = 80

function _bench()
    local acc = 0
    for _ = 1, K do
        acc = acc + kernel()
    end
    return acc
end

for i = 1, 30 do _bench() end
print("bench/prefix_sort: true")
