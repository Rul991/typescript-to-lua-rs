local function __TS__ParseFloat(numberString)
    local infinityMatch = __TS__Match(numberString, "^%s*([+-]?Infinity)")
    if infinityMatch ~= nil then
        return __TS__StringAccess(infinityMatch, 0) == "-" and -math.huge or math.huge
    end
    local sign, mantissa, exponent = __TS__Match(numberString, "^%s*([+-]?)(%d*%.?%d*)([eE]?[+-]?%d*)")
    if mantissa == nil or (__TS__Match(mantissa, "%d")) == nil then
        return 0 / 0
    end
    local exponentPart = (__TS__Match(exponent, "^[eE][+-]?%d+$")) ~= nil and exponent or ""
    local number = tonumber(((sign == "-" and "-" or "") .. mantissa) .. exponentPart)
    return number or 0 / 0
end
