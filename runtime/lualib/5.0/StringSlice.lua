local function __TS__StringSlice(self, start, ____end)
    start = start == nil and 0 or __TS__StringPosition(
        start,
        string.len(self)
    )
    if ____end ~= nil then
        ____end = __TS__StringPosition(
            ____end,
            string.len(self)
        )
    end
    if start >= 0 then
        start = start + 1
    end
    if ____end ~= nil and ____end < 0 then
        ____end = ____end - 1
    end
    return string.sub(self, start, ____end)
end
