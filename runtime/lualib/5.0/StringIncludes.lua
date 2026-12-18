local function __TS__StringIncludes(self, searchString, position)
    position = position == nil and 0 or __TS__StringPosition(
        position,
        string.len(self)
    )
    if position < 0 then
        position = 0
    end
    local index = string.find(self, searchString, position + 1, true)
    return index ~= nil
end
