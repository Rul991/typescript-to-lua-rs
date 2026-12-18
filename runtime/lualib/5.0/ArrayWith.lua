local function __TS__ArrayWith(self, index, value)
    local len = table.getn(self)
    local relativeIndex = index
    if relativeIndex ~= relativeIndex then
        relativeIndex = 0
    elseif relativeIndex < 0 then
        relativeIndex = math.ceil(relativeIndex)
    else
        relativeIndex = math.floor(relativeIndex)
    end
    local actualIndex = relativeIndex < 0 and len + relativeIndex or relativeIndex
    if actualIndex >= len or actualIndex < 0 then
        error(
            __TS__New(
                RangeError,
                "Invalid index : " .. tostring(index)
            ),
            0
        )
    end
    local copy = {unpack(self)}
    copy[actualIndex + 1] = value
    return copy
end
