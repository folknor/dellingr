-- Verdict scale for examples/tables/diverse_sort.lua.

local alphabet = "abcdefghijklmnopqrstuvwxyz"
local function letter(n)
    local i = math.floor(n) % 26 + 1
    return string.sub(alphabet, i, i)
end
local strings = {}
local seed = 12345
for i = 1, 2000 do
    seed = (seed * 16807) % 2147483647
    local prefix = letter(seed) .. letter(seed / 26) .. letter(seed / 676) .. letter(seed / 17576) .. "_"
    strings[i] = prefix .. (seed % 7919)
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
print("bench/diverse_sort: true")
