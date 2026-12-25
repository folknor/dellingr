-- Probe: the kernel reads the retained graph on every call, including
-- post-setup and warm calls after the standalone footer has returned.
-- Each node owns a second table. Only the short-lived tables and closures
-- inside the loop should become garbage while _bench remains installed.

local retained = {}
for i = 1, 200 do
    retained[i] = {
        id = i,
        tag = "node",
        kids = { i, i + 1, i + 2 },
    }
end

function _bench()
    local sink = retained[200].kids[3]
    for i = 1, 200 do
        local tmp = { a = i, b = i + 1 }
        local n = i
        local f = function()
            return n + tmp.a
        end
        sink = sink + f()
    end
    return sink
end

for i = 1, 400 do _bench() end
print("alloc/gc_retained_churn: " .. tostring(_bench()) .. ": true")
