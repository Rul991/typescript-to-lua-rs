local function __TS__StringStartsWith(self, searchString, position)
    position = position == nil and 0 or __TS__StringPosition(
        position,
        string.len(self)
    )
    if position < 0 then
        position = 0
    end
    return string.sub(
        self,
        position + 1,
        string.len(searchString) + position
    ) == searchString
end
