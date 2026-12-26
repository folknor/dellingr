-- Probe: diverse four-letter names with the same decimal suffixes as group_sort.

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

function _bench()
    local t = {}
    for i = 1, #strings do t[i] = strings[i] end
    table.sort(t)
    return #t[1] + #t[#t]
end

local ok = _bench() == 18
print("tables/diverse_sort: " .. tostring(_bench()) .. ": " .. tostring(ok))
