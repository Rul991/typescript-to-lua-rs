local function __TS__StringSubstring(self, start, ____end)
    start = __TS__StringPosition(
        start,
        string.len(self)
    )
    if ____end ~= nil then
        ____end = __TS__StringPosition(
            ____end,
            string.len(self)
        )
    end
    if ____end ~= nil and start > ____end then
        start, ____end = ____end, start
    end
    if start >= 0 then
        start = start + 1
    else
        start = 1
    end
    if ____end ~= nil and ____end < 0 then
        ____end = 0
    end
    return string.sub(self, start, ____end)
end
