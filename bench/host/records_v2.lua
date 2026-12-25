-- Harness scenario: records_v2
-- One typed call per entity. The Rust callback reads eight fields in one
-- batch, increments x in place and returns the sum before the write.
count = 12800000
local entities = {}
for i = 1, 64 do
    entities[i] = {x = i, y = i * 2, vx = 1, vy = -1, hp = 100,
                   player = i % 4, kind = "unit", alive = i % 2 == 0}
end

function step(i)
    return _update(entities[i % 64 + 1])
end

local rounds = count / 64
-- First round: 3 * sum(1..64) + 64 * (100 + 4) + 96 players + 32 alive.
local expected = rounds * 13024 + 32 * rounds * (rounds - 1)
function verify()
    if result ~= expected then error("wrong record sum") end
    local checksum = 0
    for i = 1, 64 do
        checksum = checksum + i * entities[i].x
    end
    -- sum(i^2) + rounds * sum(i)
    if checksum ~= 89440 + rounds * 2080 then error("wrong record writeback") end
end
