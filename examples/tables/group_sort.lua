-- Probe: two interleaved name groups with distinct prefixes and string_sort suffixes.

local strings = {}
local seed = 12345
for i = 1, 2000 do
    seed = (seed * 16807) % 2147483647
    local prefix = seed % 2 == 0 and "enemy_" or "player_"
    strings[i] = prefix .. (seed % 7919)
end

function _bench()
    local t = {}
    for i = 1, #strings do t[i] = strings[i] end
    table.sort(t)
    return #t[1] + #t[#t]
end

local ok = _bench() == 18
print("tables/group_sort: " .. tostring(_bench()) .. ": " .. tostring(ok))
