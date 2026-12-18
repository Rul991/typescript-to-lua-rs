local function __TS__StringEndsWith(self, searchString, endPosition)
    endPosition = endPosition == nil and string.len(self) or __TS__StringPosition(
        endPosition,
        string.len(self)
    )
    if endPosition < 0 then
        endPosition = 0
    end
    return string.sub(
        self,
        endPosition - string.len(searchString) + 1,
        endPosition
    ) == searchString
end
