local __TS__StringGetSubstitution
do
    local sub = string.sub
    local find = string.find
    function __TS__StringGetSubstitution(matched, source, position, replacement)
        if not ({find(replacement, "$", nil, true)}) then
            return replacement
        end
        local parts = {}
        local partsIndex = 1
        local literalStart = 1
        local searchFrom = 1
        while true do
            local dollar = find(replacement, "$", searchFrom, true)
            if not dollar then
                break
            end
            local next = sub(replacement, dollar + 1, dollar + 1)
            local expansion
            if next == "$" then
                expansion = "$"
            elseif next == "&" then
                expansion = matched
            elseif next == "`" then
                expansion = sub(source, 1, position - 1)
            elseif next == "'" then
                expansion = sub(
                    source,
                    position + string.len(matched)
                )
            end
            if expansion == nil then
                searchFrom = dollar + 1
            else
                parts[partsIndex] = sub(replacement, literalStart, dollar - 1)
                parts[partsIndex + 1] = expansion
                partsIndex = partsIndex + 2
                literalStart = dollar + 2
                searchFrom = dollar + 2
            end
        end
        parts[partsIndex] = sub(replacement, literalStart)
        return table.concat(parts)
    end
end
