-- Probe: nine interleaved name groups, one beyond the cached group limit.

local groups = { "enemy_", "player_", "guard_", "medic_", "scout_", "drone_", "turret_", "pilot_", "trader_" }
local strings = {}
local seed = 12345
for i = 1, 2000 do
    seed = (seed * 16807) % 2147483647
    local prefix = groups[seed % #groups + 1]
    strings[i] = prefix .. (seed % 7919)
end

function _bench()
    local t = {}
    for i = 1, #strings do t[i] = strings[i] end
    table.sort(t)
    return #t[1] + #t[#t]
end

local ok = _bench() == 17
print("tables/nine_sort: " .. tostring(_bench()) .. ": " .. tostring(ok))
