local __TS__BitwiseAnd, __TS__BitwiseOr, __TS__BitwiseXor, __TS__BitwiseNot, __TS__BitwiseLeftShift, __TS__BitwiseRightShift, __TS__BitwiseArithmeticShift
do
    local function to_uint32(x)
        if x ~= x or x == math.huge or x == -math.huge then
            return 0
        end
        local n = math.floor(x) % 4294967296
        if n < 0 then
            n = n + 4294967296
        end
        return n
    end
    local function to_int32(x)
        local n = to_uint32(x)
        if n >= 2147483648 then
            n = n - 4294967296
        end
        return n
    end
    local function bit_op(a, b, mode)
        a = to_uint32(a)
        b = to_uint32(b)
        local result = 0
        local bit = 1
        for _ = 1, 32 do
            local ab = a % 2
            local bb = b % 2
            local out
            if mode == "and" then
                out = ab * bb
            elseif mode == "or" then
                out = (ab + bb > 0) and 1 or 0
            else
                out = (ab ~= bb) and 1 or 0
            end
            result = result + out * bit
            a = (a - ab) / 2
            b = (b - bb) / 2
            bit = bit * 2
        end
        return to_int32(result)
    end
    function __TS__BitwiseAnd(a, b)
        return bit_op(a, b, "and")
    end
    function __TS__BitwiseOr(a, b)
        return bit_op(a, b, "or")
    end
    function __TS__BitwiseXor(a, b)
        return bit_op(a, b, "xor")
    end
    function __TS__BitwiseNot(a)
        return to_int32(4294967295 - to_uint32(a))
    end
    function __TS__BitwiseLeftShift(a, b)
        local shift = to_uint32(b) % 32
        return to_int32(to_uint32(a) * (2 ^ shift))
    end
    function __TS__BitwiseRightShift(a, b)
        local shift = to_uint32(b) % 32
        return to_int32(math.floor(to_uint32(a) / (2 ^ shift)))
    end
    function __TS__BitwiseArithmeticShift(a, b)
        local shift = to_uint32(b) % 32
        return to_int32(math.floor(to_int32(a) / (2 ^ shift)))
    end
end
