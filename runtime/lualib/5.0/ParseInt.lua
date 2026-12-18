local __TS__ParseInt
do
    local parseIntBasePattern = "0123456789aAbBcCdDeEfFgGhHiIjJkKlLmMnNoOpPqQrRsStTuUvVwWxXyYzZ"
    function __TS__ParseInt(numberString, base)
        local sign, digits = __TS__Match(numberString, "^%s*([+-]?)(.*)")
        if digits == nil then
            return 0 / 0
        end
        if base == nil or base == 0 then
            base = 10
            if (__TS__Match(digits, "^0[xX]")) ~= nil then
                base = 16
                digits = __TS__StringSubstring(digits, 2)
            end
        elseif base == 16 and (__TS__Match(digits, "^0[xX]")) ~= nil then
            digits = __TS__StringSubstring(digits, 2)
        end
        if base < 2 or base > 36 then
            return 0 / 0
        end
        local allowedDigits = base <= 10 and __TS__StringSubstring(parseIntBasePattern, 0, base) or __TS__StringSubstring(parseIntBasePattern, 0, 10 + 2 * (base - 10))
        local pattern = ("^([" .. allowedDigits) .. "]*)"
        local number = tonumber((__TS__Match(digits, pattern)), base)
        if number == nil then
            return 0 / 0
        end
        local result = math.floor(number)
        return sign == "-" and -result or result
    end
end
