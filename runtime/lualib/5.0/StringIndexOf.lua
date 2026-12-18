local function __TS__StringIndexOf(self, searchString, position)
    if position == nil or position ~= position or position < 0 then
        position = 0
    elseif position > string.len(self) then
        position = string.len(self)
    else
        position = math.floor(position)
    end
    local index = string.find(self, searchString, position + 1, true)
    return index == nil and -1 or index - 1
end
