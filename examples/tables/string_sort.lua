-- Probe: default string comparisons on a fresh permutation each call.

local strings = {}
local seed = 12345
for i = 1, 2000 do
    seed = (seed * 16807) % 2147483647
    strings[i] = "s" .. (seed % 7919)
end

function _bench()
    local t = {}
    for i = 1, #strings do t[i] = strings[i] end
    table.sort(t)
    return #t[1] + #t[#t]
end

local ok = _bench() == 6
print("tables/string_sort: " .. tostring(_bench()) .. ": " .. tostring(ok))
