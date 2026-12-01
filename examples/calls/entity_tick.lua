-- Workload: one shared tick over a mixed entity list, the shape of a game
-- update that a host drives per entity. Four classes, each with its own
-- metatable (`Class.__index = Class`) and its own constructor, and each
-- constructor names the fields in a different order, so the records are map
-- storage (more than four hash entries) with `x`, `y`, `vx` and `vy` at a
-- different position in every class. The list cycles the classes, so every
-- field site and the `e:step()` site see a different layout and receiver
-- metatable on each step: four metatables at one method site, four positions
-- at one field site. The `while` loop keeps the tick off the typed numeric
-- regions, which start at a numeric `for`, so every site is an ordinary
-- canonical GET_FIELD, SET_FIELD or SELF.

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

function _bench()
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

for i = 1, 300 do _bench() end
print("calls/entity_tick: " .. tostring(_bench()) .. ": true")
