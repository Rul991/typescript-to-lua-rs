local function __TS__StringCharCodeAt(self, index)
    index = __TS__StringPosition(
        index,
        string.len(self)
    )
    if index < 0 then
        return 0 / 0
    end
    return string.byte(self, index + 1) or 0 / 0
end
