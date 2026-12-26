-- Probe: same keys as string_sort with 64 common bytes before each suffix.

local strings = {}
local seed = 12345
for i = 1, 2000 do
    seed = (seed * 16807) % 2147483647
    strings[i] = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdefs" .. (seed % 7919)
end

function _bench()
    local t = {}
    for i = 1, #strings do t[i] = strings[i] end
    table.sort(t)
    return #t[1] + #t[#t]
end

local ok = _bench() == 134
print("tables/prefix_sort: " .. tostring(_bench()) .. ": " .. tostring(ok))
