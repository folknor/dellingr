-- brokkr verdict workload derived from examples/calls/entity_tick.lua (see
-- that file for what it measures). Same kernel, repeated K times per _bench
-- call so one call is ~100ms and the standalone run takes a few seconds in a
-- release build.

local Ship = {}
Ship.__index = Ship
function Ship:step() return self.hp end

local Rock = {}
Rock.__index = Rock
function Rock:step() return self.mass end

local Drone = {}
Drone.__index = Drone
function Drone:step() return self.fuel end

local Turret = {}
Turret.__index = Turret
function Turret:step() return self.ammo end

local entities = {}
for i = 1, 1024 do
    local k = i % 4
    local e
    if k == 0 then
        e = setmetatable({ x = i, y = 1, vx = 1, vy = 2, hp = 10, team = 1 }, Ship)
    elseif k == 1 then
        e = setmetatable({ mass = 3, spin = 0, vy = 1, vx = 2, y = 2, x = i }, Rock)
    elseif k == 2 then
        e = setmetatable({ fuel = 5, vx = 0, x = i, team = 2, vy = 1, y = 3 }, Drone)
    else
        e = setmetatable({ ammo = 7, team = 1, range = 4, y = 4, x = i, vx = 0, vy = 0 }, Turret)
    end
    entities[i] = e
end
local count = #entities

local function kernel()
    local es, n = entities, count
    local sum = 0
    local i = 1
    while i <= n do
        local e = es[i]
        e.x = e.x + e.vx
        e.y = e.y + e.vy
        sum = sum + e:step() + e.x
        i = i + 1
    end
    return sum
end

local K = 700

function _bench()
    local acc = 0
    for _ = 1, K do
        acc = acc + kernel()
    end
    return acc
end

for i = 1, 30 do _bench() end
print("bench/entity_tick: true")
