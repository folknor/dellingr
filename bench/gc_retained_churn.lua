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

local function kernel()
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

local K = 1600

function _bench()
    local acc = 0
    for _ = 1, K do
        acc = acc + kernel()
    end
    return acc
end

for i = 1, 30 do _bench() end
print("bench/gc_retained_churn: true")
