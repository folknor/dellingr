-- Probe: short positional shifts to expose admission per call.

local insert, remove = table.insert, table.remove
local t = { 1, 2, 3, 4, 5, 6, 7 }

function _bench()
    local sum = 0
    for i = 1, 5000 do
        insert(t, 2, i)
        sum = sum + remove(t, 2)
    end
    return sum + t[7]
end

local ok = _bench() == 12502507
print("tables/raw_shift: " .. tostring(_bench()) .. ": " .. tostring(ok))
