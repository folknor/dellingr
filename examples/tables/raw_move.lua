-- Probe: overlapping raw copies in both directions on a dense array.

local move = table.move
local t = {}
for i = 1, 257 do t[i] = i end

function _bench()
    for i = 1, 64 do
        move(t, 1, 256, 2)
        move(t, 2, 257, 1)
    end
    return t[1] + t[256]
end

local ok = _bench() == 257
print("tables/raw_move: " .. tostring(_bench()) .. ": " .. tostring(ok))
