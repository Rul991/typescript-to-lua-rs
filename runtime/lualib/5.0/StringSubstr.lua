local function __TS__StringSubstr(self, from, length)
    from = __TS__StringPosition(
        from,
        string.len(self)
    )
    if from < 0 then
        from = math.max(
            string.len(self) + from,
            0
        )
    end
    if length ~= nil then
        length = __TS__StringPosition(
            length,
            string.len(self)
        )
        if length <= 0 then
            return ""
        end
        length = length + from
    end
    return string.sub(self, from + 1, length)
end
