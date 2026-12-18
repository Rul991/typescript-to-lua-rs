local function __TS__StringCharAt(self, pos)
    pos = __TS__StringPosition(
        pos,
        string.len(self)
    )
    if pos < 0 then
        return ""
    end
    return string.sub(self, pos + 1, pos + 1)
end
