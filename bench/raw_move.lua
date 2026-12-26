-- Verdict scale for examples/tables/raw_move.lua.

local move = table.move
local t = {}
for i = 1, 257 do t[i] = i end

local function kernel()
    for i = 1, 64 do
        move(t, 1, 256, 2)
        move(t, 2, 257, 1)
    end
    return t[1] + t[256]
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
print("bench/raw_move: true")
