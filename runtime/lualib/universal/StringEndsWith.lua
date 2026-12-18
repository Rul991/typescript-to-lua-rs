local function __TS__StringEndsWith(self, searchString, endPosition)
    endPosition = endPosition == nil and #self or __TS__StringPosition(endPosition, #self)
    if endPosition < 0 then
        endPosition = 0
    end
    return string.sub(self, endPosition - #searchString + 1, endPosition) == searchString
end
