//! Transformation of standard library constructors, methods and properties.

use oxc_ast::ast::*;

use crate::config::LuaTarget;
use crate::lua_ast::*;

use super::Ty;

impl<'a> super::Transform<'a> {
    pub fn try_transform_builtin_call(&mut self, call: &'a CallExpression<'a>) -> Option<Expr> {
        let callee = &call.callee;
        if let Expression::Identifier(id) = callee {
            return self.transform_builtin_global_call(call, id.name.as_str());
        }
        let Expression::StaticMemberExpression(member) = callee else {
            return None;
        };
        let name = member.property.name.as_str();
        if let Expression::Identifier(obj) = &member.object {
            match obj.name.as_str() {
                "console" => return self.transform_console_call(call, name),
                "Math" => return self.transform_math_call(call, name),
                "Object" => return self.transform_object_call(call, name),
                "Array" => return self.transform_array_static_call(call, name),
                "Number" => return self.transform_number_static_call(call, name),
                "String" => return self.transform_string_static_call(call, name),
                "Symbol" => return self.transform_symbol_call(call, name),
                "Promise" => return self.transform_promise_static_call(call, name),
                _ => {}
            }
        }
        // Prototype/instance builtin methods based on inferred receiver type.
        let obj_ty = self.infer_expr_ty(&member.object);
        if obj_ty.is_string() {
            return self.transform_string_method_call(call, member, name);
        }
        if obj_ty.is_array() {
            return self.transform_array_method_call(call, member, name);
        }
        if obj_ty.is_number() {
            return self.transform_number_method_call(call, member, name);
        }
        if obj_ty.is_function() {
            return self.transform_function_method_call(call, member, name);
        }
        if let Ty::Promise(inner) = obj_ty.strip_nullish() {
            return self.transform_promise_method_call(call, member, name, &inner);
        }
        match obj_ty.strip_nullish() {
            Ty::Map(key, val) => {
                if name == "forEach" {
                    let map_ty = Ty::Map(key, val);
                    let hints = vec![self_call_hints_for_map(&map_ty)];
                    return self.transform_collection_method_call(call, member, name, &hints);
                }
            }
            Ty::Set(elem) => {
                if name == "forEach" {
                    let set_ty = Ty::Set(elem);
                    let hints = vec![self_call_hints_for_set(&set_ty)];
                    return self.transform_collection_method_call(call, member, name, &hints);
                }
            }
            _ => {}
        }
        if matches!(
            obj_ty.strip_nullish(),
            Ty::Object | Ty::ObjectProps(_) | Ty::Unknown
        ) {
            if name == "hasOwnProperty" {
                let (recv, args) = self.transform_receiver_args(&member.object, &call.arguments);
                let mut raw_args = vec![recv];
                raw_args.extend(args);
                let raw = Expr::call_name("rawget", raw_args);
                return Some(Expr::binary(raw, BinaryOp::Neq, Expr::Nil));
            }
            if name == "toString" && call.arguments.is_empty() {
                let recv = self.transform_expression(&member.object);
                return Some(Expr::call_name("tostring", vec![recv]));
            }
        }
        None
    }

    pub fn try_transform_builtin_member_call(
        &mut self,
        _call: &'a CallExpression<'a>,
        _member: &'a StaticMemberExpression<'a>,
    ) -> Option<Expr> {
        None
    }

    pub fn try_transform_global_call(
        &mut self,
        _call: &'a CallExpression<'a>,
        _name: &str,
    ) -> Option<Expr> {
        None
    }

    fn transform_builtin_global_call(
        &mut self,
        call: &'a CallExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        match name {
            "Number" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("Number", args))
            }
            "String" => {
                let args = self.transform_arguments(&call.arguments);
                let arg = args
                    .into_iter()
                    .next()
                    .unwrap_or(Expr::String(String::new()));
                Some(Expr::call_name("tostring", vec![arg]))
            }
            "Boolean" => {
                if call.arguments.is_empty() {
                    return Some(Expr::False);
                }
                let args = self.transform_arguments(&call.arguments);
                let arg = args.into_iter().next().unwrap_or(Expr::False);
                let arg_ty = call
                    .arguments
                    .first()
                    .and_then(|a| a.as_expression())
                    .map(|e| self.infer_expr_ty(e))
                    .unwrap_or(Ty::Unknown);
                if matches!(arg_ty.strip_nullish(), Ty::Boolean) {
                    return Some(Expr::unary(
                        UnaryOp::Not,
                        Expr::unary(UnaryOp::Not, arg),
                    ));
                }
                let arg = self.move_to_temp(arg, "bool", true);
                let falsy_parts = vec![
                    Expr::binary(arg.clone(), BinaryOp::Eq, Expr::Nil),
                    Expr::binary(arg.clone(), BinaryOp::Eq, Expr::False),
                    Expr::binary(arg.clone(), BinaryOp::Eq, Expr::Number(0.0)),
                    Expr::binary(arg.clone(), BinaryOp::Eq, Expr::String(String::new())),
                    Expr::binary(arg.clone(), BinaryOp::Neq, arg),
                ];
                let falsy = falsy_parts
                    .into_iter()
                    .reduce(|left, right| Expr::binary(left, BinaryOp::Or, right))
                    .unwrap();
                Some(Expr::unary(
                    UnaryOp::Not,
                    Expr::Paren(Box::new(falsy)),
                ))
            }
            "Symbol" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call_named("Symbol", "__TS__Symbol", args))
            }
            "parseInt" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("ParseInt", args))
            }
            "parseFloat" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("ParseFloat", args))
            }
            "isNaN" => {
                let args = self.transform_arguments(&call.arguments);
                let arg_ty = call
                    .arguments
                    .first()
                    .and_then(|a| a.as_expression())
                    .map(|e| self.infer_expr_ty(e));
                let mut args = args;
                if args.len() == 1 && !arg_ty.as_ref().is_some_and(|t| t.is_number()) {
                    let v = std::mem::replace(&mut args[0], Expr::Nil);
                    args[0] = self.lualib_call("Number", vec![v]);
                }
                Some(self.lualib_call("NumberIsNaN", args))
            }
            "isFinite" => {
                let args = self.transform_arguments(&call.arguments);
                let arg_ty = call
                    .arguments
                    .first()
                    .and_then(|a| a.as_expression())
                    .map(|e| self.infer_expr_ty(e));
                let mut args = args;
                if args.len() == 1 && !arg_ty.as_ref().is_some_and(|t| t.is_number()) {
                    let v = std::mem::replace(&mut args[0], Expr::Nil);
                    args[0] = self.lualib_call("Number", vec![v]);
                }
                Some(self.lualib_call("NumberIsFinite", args))
            }
            "Object" => Some(Expr::table(vec![])),
            "Array" => {
                if call.arguments.is_empty() {
                    Some(Expr::table(vec![]))
                } else {
                    let args = self.transform_arguments(&call.arguments);
                    Some(Expr::positional(args))
                }
            }
            _ => None,
        }
    }

    fn transform_console_call(&mut self, call: &'a CallExpression<'a>, name: &str) -> Option<Expr> {
        if !matches!(name, "log" | "info" | "warn" | "error" | "assert" | "trace") {
            return None;
        }
        // Check for printf-style format argument (condition is first for assert).
        let format_index = if name == "assert" { 1 } else { 0 };
        let has_format = call
            .arguments
            .get(format_index)
            .and_then(|a| a.as_expression())
            .is_some_and(|e| matches!(e, Expression::StringLiteral(s) if s.value.contains('%')));
        let args = self.transform_arguments(&call.arguments);
        match name {
            "log" | "info" | "warn" | "error" => {
                if has_format {
                    let fmt = Expr::call(Expr::field(Expr::ident("string"), "format"), args);
                    Some(Expr::call_name("print", vec![fmt]))
                } else {
                    Some(Expr::call_name("print", args))
                }
            }
            "assert" => {
                if args.len() > 1 && has_format {
                    let mut it = args.into_iter();
                    let cond = it.next().unwrap();
                    let fmt =
                        Expr::call(Expr::field(Expr::ident("string"), "format"), it.collect());
                    Some(Expr::call_name("assert", vec![cond, fmt]))
                } else {
                    Some(Expr::call_name("assert", args))
                }
            }
            "trace" => {
                let trace_args = if has_format {
                    vec![Expr::call(
                        Expr::field(Expr::ident("string"), "format"),
                        args,
                    )]
                } else {
                    args
                };
                let trace = Expr::call(Expr::field(Expr::ident("debug"), "traceback"), trace_args);
                Some(Expr::call_name("print", vec![trace]))
            }
            _ => None,
        }
    }

    fn transform_math_call(&mut self, call: &'a CallExpression<'a>, name: &str) -> Option<Expr> {
        let math = || Expr::ident("math");
        match name {
            "atan2" => {
                let args = self.transform_arguments(&call.arguments);
                if self.options.lua_target == LuaTarget::Universal {
                    return Some(self.lualib_call("MathAtan2", args));
                }
                let use_atan2 = matches!(
                    self.options.lua_target,
                    LuaTarget::Lua50
                        | LuaTarget::Lua51
                        | LuaTarget::Lua52
                        | LuaTarget::LuaJit
                        | LuaTarget::Luau
                );
                let method = if use_atan2 { "atan2" } else { "atan" };
                Some(Expr::call(Expr::field(math(), method), args))
            }
            "log10" | "log2" => {
                let args = self.transform_arguments(&call.arguments);
                let log_call = Expr::call(Expr::field(math(), "log"), args);
                let divisor = if name == "log10" { 10.0 } else { 2.0 };
                Some(Expr::binary(
                    log_call,
                    BinaryOp::Div,
                    Expr::call(Expr::field(math(), "log"), vec![Expr::Number(divisor)]),
                ))
            }
            "log1p" => {
                let args = self.transform_arguments(&call.arguments);
                let x = args.into_iter().next().unwrap_or(Expr::Nil);
                Some(Expr::call(
                    Expr::field(math(), "log"),
                    vec![Expr::binary(Expr::Number(1.0), BinaryOp::Add, x)],
                ))
            }
            "pow" => {
                let args = self.transform_arguments(&call.arguments);
                let mut it = args.into_iter();
                let a = it.next().unwrap_or(Expr::Nil);
                let b = it.next().unwrap_or(Expr::Nil);
                Some(Expr::binary(a, BinaryOp::Pow, b))
            }
            "round" => {
                let args = self.transform_arguments(&call.arguments);
                let x = args.into_iter().next().unwrap_or(Expr::Nil);
                Some(Expr::call(
                    Expr::field(math(), "floor"),
                    vec![Expr::binary(x, BinaryOp::Add, Expr::Number(0.5))],
                ))
            }
            "sign" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("MathSign", args))
            }
            "trunc" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("MathTrunc", args))
            }
            "abs" | "acos" | "asin" | "atan" | "ceil" | "cos" | "exp" | "floor" | "log" | "max"
            | "min" | "random" | "sin" | "sqrt" | "tan" => {
                let args = self.transform_arguments(&call.arguments);
                Some(Expr::call(Expr::field(math(), name), args))
            }
            _ => None,
        }
    }

    fn transform_object_call(&mut self, call: &'a CallExpression<'a>, name: &str) -> Option<Expr> {
        let feature = match name {
            "assign" => "ObjectAssign",
            "defineProperty" => "ObjectDefineProperty",
            "entries" => "ObjectEntries",
            "fromEntries" => "ObjectFromEntries",
            "getOwnPropertyDescriptor" => "ObjectGetOwnPropertyDescriptor",
            "getOwnPropertyDescriptors" => "ObjectGetOwnPropertyDescriptors",
            "groupBy" => "ObjectGroupBy",
            "keys" => "ObjectKeys",
            "values" => "ObjectValues",
            _ => return None,
        };
        let args = self.transform_arguments(&call.arguments);
        Some(self.lualib_call(feature, args))
    }

    fn transform_array_static_call(
        &mut self,
        call: &'a CallExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        match name {
            "from" => {
                let elem_ty = call
                    .arguments
                    .first()
                    .and_then(|a| a.as_expression())
                    .map(|e| self.infer_expr_ty(e))
                    .map(|ty| match ty.strip_nullish() {
                        Ty::Array(inner) => *inner,
                        Ty::Tuple(elems) => elems.first().cloned().unwrap_or(Ty::Unknown),
                        Ty::Set(inner) => *inner,
                        Ty::String => Ty::String,
                        _ => Ty::Unknown,
                    })
                    .unwrap_or(Ty::Unknown);
                let hints = vec![(1, vec![elem_ty, Ty::Number])];
                let args =
                    self.transform_custom_args_with_hints(&call.arguments, &hints);
                Some(self.lualib_call("ArrayFrom", args))
            }
            "isArray" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("ArrayIsArray", args))
            }
            "of" => {
                let args = self.transform_arguments(&call.arguments);
                Some(Expr::positional(args))
            }
            _ => None,
        }
    }

    fn transform_number_static_call(
        &mut self,
        call: &'a CallExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        let feature = match name {
            "isInteger" => "NumberIsInteger",
            "isNaN" => "NumberIsNaN",
            "isFinite" => "NumberIsFinite",
            "parseInt" => "ParseInt",
            "parseFloat" => "ParseFloat",
            _ => return None,
        };
        let args = self.transform_arguments(&call.arguments);
        Some(self.lualib_call(feature, args))
    }

    fn transform_string_static_call(
        &mut self,
        call: &'a CallExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        match name {
            "fromCharCode" => {
                let args = self.transform_arguments(&call.arguments);
                Some(Expr::call(Expr::field(Expr::ident("string"), "char"), args))
            }
            _ => None,
        }
    }

    fn transform_symbol_call(&mut self, call: &'a CallExpression<'a>, name: &str) -> Option<Expr> {
        match name {
            "for" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call_named("SymbolRegistry", "__TS__SymbolRegistryFor", args))
            }
            "keyFor" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call_named("SymbolRegistry", "__TS__SymbolRegistryKeyFor", args))
            }
            _ => None,
        }
    }

    fn transform_promise_static_call(
        &mut self,
        call: &'a CallExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        match name {
            "all" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("PromiseAll", args))
            }
            "allSettled" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("PromiseAllSettled", args))
            }
            "any" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("PromiseAny", args))
            }
            "race" => {
                let args = self.transform_arguments(&call.arguments);
                Some(self.lualib_call("PromiseRace", args))
            }
            "resolve" | "reject" => {
                self.use_feature("Promise");
                let args = self.transform_arguments(&call.arguments);
                Some(Expr::call(
                    Expr::field(Expr::ident("__TS__Promise"), name),
                    args,
                ))
            }
            _ => None,
        }
    }

    pub fn extension_kind_of_callee(&self, callee: &Expression<'a>) -> Option<(String, Vec<Ty>)> {
        if let Ty::Extension(kind, params) = self.infer_expr_ty(callee).strip_nullish() {
            Some((kind, params))
        } else {
            None
        }
    }

    pub fn transform_extension_call(
        &mut self,
        call: &'a CallExpression<'a>,
        kind: &str,
    ) -> Option<Expr> {
        let is_method = kind.ends_with("Method");
        let base = kind.strip_suffix("Method").unwrap_or(kind);
        let mut expr_refs: Vec<&'a Expression<'a>> = Vec::new();
        if is_method {
            if let Expression::StaticMemberExpression(m) = &call.callee {
                expr_refs.push(&m.object);
            } else {
                return None;
            }
        }
        for arg in &call.arguments {
            let e = arg.as_expression()?;
            expr_refs.push(e);
        }
        let mut computed: Vec<Expr> = Vec::new();
        let mut pres: Vec<Vec<Stmt>> = Vec::new();
        for e in expr_refs {
            let (pre, value) = self.capture(|ctx| ctx.transform_expression(e));
            pres.push(pre);
            computed.push(value);
        }
        let last_pre = pres.iter().rposition(|p| !p.is_empty());
        for i in 0..computed.len() {
            self.add_preceding_all(std::mem::take(&mut pres[i]));
            if let Some(last) = last_pre {
                if i < last {
                    let old = computed[i].clone();
                    computed[i] = self.move_to_temp(old, "arg", false);
                }
            }
        }
        let mut args = computed;
        let binary = |op: BinaryOp, args: &mut Vec<Expr>| -> Option<Expr> {
            if args.len() < 2 {
                return None;
            }
            let right = args.pop().unwrap();
            let left = args.pop().unwrap();
            Some(Expr::binary(left, op, right))
        };
        let unary = |op: UnaryOp, args: &mut Vec<Expr>| -> Option<Expr> {
            let arg = args.pop()?;
            Some(Expr::unary(op, arg))
        };
        match base {
            "LuaTableGet" => {
                if args.len() < 2 {
                    return Some(Expr::Nil);
                }
                let key = args.pop().unwrap();
                let table = args.pop().unwrap();
                Some(Expr::index(table, key))
            }
            "LuaTableSet" => {
                if args.len() < 3 {
                    return Some(Expr::Nil);
                }
                let value = args.pop().unwrap();
                let key = args.pop().unwrap();
                let table = args.pop().unwrap();
                self.add_preceding(stmt_assign(Expr::index(table, key), value));
                Some(Expr::Nil)
            }
            "LuaTableAddKey" => {
                if args.len() < 2 {
                    return Some(Expr::Nil);
                }
                let key = args.pop().unwrap();
                let table = args.pop().unwrap();
                self.add_preceding(stmt_assign(Expr::index(table, key), Expr::True));
                Some(Expr::Nil)
            }
            "LuaTableHas" => {
                if args.len() < 2 {
                    return Some(Expr::Nil);
                }
                let key = args.pop().unwrap();
                let table = args.pop().unwrap();
                Some(Expr::binary(
                    Expr::index(table, key),
                    BinaryOp::Neq,
                    Expr::Nil,
                ))
            }
            "LuaTableDelete" => {
                if args.len() < 2 {
                    return Some(Expr::Nil);
                }
                let key = args.pop().unwrap();
                let table = args.pop().unwrap();
                self.add_preceding(stmt_assign(Expr::index(table, key), Expr::Nil));
                Some(Expr::True)
            }
            "LuaTableIsEmpty" => {
                let table = args.pop().unwrap_or(Expr::Nil);
                Some(Expr::binary(
                    Expr::call_name("next", vec![table]),
                    BinaryOp::Eq,
                    Expr::Nil,
                ))
            }
            "LuaAddition" => binary(BinaryOp::Add, &mut args),
            "LuaSubtraction" => binary(BinaryOp::Sub, &mut args),
            "LuaMultiplication" => binary(BinaryOp::Mul, &mut args),
            "LuaDivision" => binary(BinaryOp::Div, &mut args),
            "LuaModulo" => binary(BinaryOp::Mod, &mut args),
            "LuaPower" => binary(BinaryOp::Pow, &mut args),
            "LuaFloorDivision" => binary(BinaryOp::FloorDiv, &mut args),
            "LuaBitwiseAnd" => binary(BinaryOp::BitAnd, &mut args),
            "LuaBitwiseOr" => binary(BinaryOp::BitOr, &mut args),
            "LuaBitwiseExclusiveOr" => binary(BinaryOp::BitXor, &mut args),
            "LuaBitwiseLeftShift" => binary(BinaryOp::Shl, &mut args),
            "LuaBitwiseRightShift" => binary(BinaryOp::Shr, &mut args),
            "LuaConcat" => binary(BinaryOp::Concat, &mut args),
            "LuaLessThan" => binary(BinaryOp::Lt, &mut args),
            "LuaGreaterThan" => binary(BinaryOp::Gt, &mut args),
            "LuaNegation" => unary(UnaryOp::Neg, &mut args),
            "LuaBitwiseNot" => unary(UnaryOp::BitNot, &mut args),
            "LuaLength" => unary(UnaryOp::Len, &mut args),
            _ => None,
        }
    }

    fn transform_collection_method_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a StaticMemberExpression<'a>,
        name: &str,
        hints: &[(usize, Vec<Ty>)],
    ) -> Option<Expr> {
        let (recv_pre, receiver) = self.capture(|ctx| ctx.transform_expression(&member.object));
        let (arg_pre, args) =
            self.capture(|ctx| ctx.transform_custom_args_with_hints(&call.arguments, hints));
        self.add_preceding_all(recv_pre);
        let valid_ident =
            crate::printer::is_valid_lua_ident(name) && !crate::printer::is_lua_keyword(name);
        let receiver = if arg_pre.is_empty() && valid_ident {
            receiver
        } else {
            self.move_to_temp(receiver, "recv", false)
        };
        self.add_preceding_all(arg_pre);
        if valid_ident {
            Some(Expr::method_call(receiver, name, args))
        } else {
            let method = Expr::index(receiver.clone(), Expr::String(name.to_string()));
            let mut full = vec![receiver];
            full.extend(args);
            Some(Expr::call(method, full))
        }
    }

    fn transform_promise_method_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a StaticMemberExpression<'a>,
        name: &str,
        inner: &Ty,
    ) -> Option<Expr> {
        let hints: Vec<(usize, Vec<Ty>)> = match name {
            "then" => vec![(0, vec![inner.clone()]), (1, vec![Ty::Unknown])],
            "catch" => vec![(0, vec![Ty::Unknown])],
            "finally" => vec![],
            "toString" | "valueOf" => return None,
            _ => return None,
        };
        let (recv_pre, receiver) = self.capture(|ctx| ctx.transform_expression(&member.object));
        let (arg_pre, args) =
            self.capture(|ctx| ctx.transform_custom_args_with_hints(&call.arguments, &hints));
        self.add_preceding_all(recv_pre);
        let valid_ident =
            crate::printer::is_valid_lua_ident(name) && !crate::printer::is_lua_keyword(name);
        let receiver = if arg_pre.is_empty() && valid_ident {
            receiver
        } else {
            self.move_to_temp(receiver, "promise", false)
        };
        self.add_preceding_all(arg_pre);
        if valid_ident {
            Some(Expr::method_call(receiver, name, args))
        } else {
            let method = Expr::index(receiver.clone(), Expr::String(name.to_string()));
            let mut full = vec![receiver];
            full.extend(args);
            Some(Expr::call(method, full))
        }
    }

    pub fn transform_builtin_method_values(
        &mut self,
        ty: &Ty,
        name: &str,
        caller: Expr,
        params: Vec<Expr>,
    ) -> Option<Expr> {
        match ty.strip_nullish() {
            Ty::String => {
                let mut with_caller = |feature: &str, params: Vec<Expr>| {
                    let mut a = vec![caller.clone()];
                    a.extend(params);
                    self.lualib_call(feature, a)
                };
                match name {
                    "replace" => Some(with_caller("StringReplace", params)),
                    "replaceAll" => Some(with_caller("StringReplaceAll", params)),
                    "concat" => Some(Expr::call(
                        Expr::field(Expr::ident("table"), "concat"),
                        vec![Expr::positional({
                            let mut a = vec![caller];
                            a.extend(params);
                            a
                        })],
                    )),
                    "indexOf" => Some(with_caller("StringIndexOf", params)),
                    "substr" => Some(with_caller("StringSubstr", params)),
                    "substring" => Some(with_caller("StringSubstring", params)),
                    "slice" => Some(with_caller("StringSlice", params)),
                    "toLowerCase" => Some(call_str("lower", vec![caller])),
                    "toUpperCase" => Some(call_str("upper", vec![caller])),
                    "trim" => Some(with_caller("StringTrim", vec![])),
                    "trimEnd" | "trimRight" => Some(with_caller("StringTrimEnd", vec![])),
                    "trimStart" | "trimLeft" => Some(with_caller("StringTrimStart", vec![])),
                    "split" => Some(with_caller("StringSplit", params)),
                    "charAt" => Some(with_caller("StringCharAt", params)),
                    "charCodeAt" => Some(with_caller("StringCharCodeAt", params)),
                    "startsWith" => Some(with_caller("StringStartsWith", params)),
                    "endsWith" => Some(with_caller("StringEndsWith", params)),
                    "includes" => Some(with_caller("StringIncludes", params)),
                    "repeat" => {
                        let count = params.into_iter().next().unwrap_or(Expr::Nil);
                        let floor =
                            Expr::call(Expr::field(Expr::ident("math"), "floor"), vec![count]);
                        Some(call_str("rep", vec![caller, floor]))
                    }
                    "padStart" => Some(with_caller("StringPadStart", params)),
                    "padEnd" => Some(with_caller("StringPadEnd", params)),
                    "toString" | "valueOf" => Some(caller),
                    _ => None,
                }
            }
            Ty::Array(_) | Ty::Tuple(_) => {
                let mut with_caller = |feature: &str, params: Vec<Expr>| {
                    let mut a = vec![caller.clone()];
                    a.extend(params);
                    self.lualib_call(feature, a)
                };
                match name {
                    "at" => Some(with_caller("ArrayAt", params)),
                    "concat" => Some(with_caller("ArrayConcat", params)),
                    "entries" => Some(with_caller("ArrayEntries", params)),
                    "fill" => Some(with_caller("ArrayFill", params)),
                    "push" => Some(with_caller("ArrayPush", params)),
                    "reverse" => Some(with_caller("ArrayReverse", params)),
                    "shift" => Some(Expr::call(
                        Expr::field(Expr::ident("table"), "remove"),
                        vec![caller, Expr::Number(1.0)],
                    )),
                    "unshift" => Some(with_caller("ArrayUnshift", params)),
                    "sort" => Some(with_caller("ArraySort", params)),
                    "pop" => Some(Expr::call(
                        Expr::field(Expr::ident("table"), "remove"),
                        vec![caller],
                    )),
                    "forEach" => Some(with_caller("ArrayForEach", params)),
                    "find" => Some(with_caller("ArrayFind", params)),
                    "findIndex" => Some(with_caller("ArrayFindIndex", params)),
                    "includes" => Some(with_caller("ArrayIncludes", params)),
                    "indexOf" => Some(with_caller("ArrayIndexOf", params)),
                    "map" => Some(with_caller("ArrayMap", params)),
                    "filter" => Some(with_caller("ArrayFilter", params)),
                    "reduce" => Some(with_caller("ArrayReduce", params)),
                    "reduceRight" => Some(with_caller("ArrayReduceRight", params)),
                    "some" => Some(with_caller("ArraySome", params)),
                    "every" => Some(with_caller("ArrayEvery", params)),
                    "slice" => Some(with_caller("ArraySlice", params)),
                    "splice" => Some(with_caller("ArraySplice", params)),
                    "join" => Some(with_caller("ArrayJoin", params)),
                    "flat" => Some(with_caller("ArrayFlat", params)),
                    "flatMap" => Some(with_caller("ArrayFlatMap", params)),
                    "toReversed" => Some(with_caller("ArrayToReversed", params)),
                    "toSorted" => Some(with_caller("ArrayToSorted", params)),
                    "toSpliced" => Some(with_caller("ArrayToSpliced", params)),
                    "with" => Some(with_caller("ArrayWith", params)),
                    "toString" => Some(with_caller(
                        "ArrayJoin",
                        vec![Expr::String(",".to_string())],
                    )),
                    "valueOf" => Some(caller),
                    _ => None,
                }
            }
            Ty::Number => match name {
                "toString" => {
                    if params.is_empty() {
                        Some(Expr::call_name("tostring", vec![caller]))
                    } else {
                        let mut a = vec![caller];
                        a.extend(params);
                        Some(self.lualib_call("NumberToString", a))
                    }
                }
                "toFixed" => {
                    let mut a = vec![caller];
                    a.extend(params);
                    Some(self.lualib_call("NumberToFixed", a))
                }
                "valueOf" => Some(caller),
                _ => None,
            },
            Ty::Function(_) => match name {
                "call" => Some(Expr::call(caller, params)),
                "apply" => {
                    if params.len() > 1 {
                        let this_arg = params[0].clone();
                        let apply_args = self.lualib_call("Unpack", vec![params[1].clone()]);
                        Some(Expr::call(caller, vec![this_arg, apply_args]))
                    } else {
                        Some(Expr::call(caller, params))
                    }
                }
                "bind" => {
                    let mut args = vec![caller];
                    args.extend(params);
                    Some(self.lualib_call("FunctionBind", args))
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub fn builtin_method_return_ty(&self, ty: &Ty, name: &str) -> Ty {
        match ty.strip_nullish() {
            Ty::String => match name {
                "toLowerCase" | "toUpperCase" | "trim" | "trimStart" | "trimEnd" | "trimLeft"
                | "trimRight" | "slice" | "substring" | "substr" | "charAt" | "repeat"
                | "padStart" | "padEnd" | "replace" | "replaceAll" | "concat" | "toString"
                | "valueOf" => Ty::String,
                "split" => Ty::Array(Box::new(Ty::String)),
                "charCodeAt" | "indexOf" | "lastIndexOf" => Ty::Number,
                "startsWith" | "endsWith" | "includes" => Ty::Boolean,
                _ => Ty::Unknown,
            },
            Ty::Array(elem) => match name {
                "map" | "filter" | "slice" | "concat" | "flat" | "flatMap" | "reverse" | "sort"
                | "splice" | "fill" | "toReversed" | "toSorted" | "toSpliced" | "with" => {
                    Ty::Array(Box::new(Ty::Unknown))
                }
                "join" | "toString" => Ty::String,
                "push" | "unshift" | "indexOf" | "findIndex" | "lastIndexOf" => Ty::Number,
                "some" | "every" | "includes" => Ty::Boolean,
                "pop" | "shift" | "at" | "find" => elem.as_ref().clone(),
                "valueOf" => Ty::Array(elem.clone()),
                _ => Ty::Unknown,
            },
            Ty::Tuple(elems) => self.builtin_method_return_ty(
                &Ty::Array(Box::new(elems.first().cloned().unwrap_or(Ty::Unknown))),
                name,
            ),
            Ty::Number => match name {
                "toString" | "toFixed" => Ty::String,
                "valueOf" => Ty::Number,
                _ => Ty::Unknown,
            },
            Ty::Promise(inner) => match name {
                "then" | "catch" | "finally" => Ty::Promise(inner),
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    pub fn transform_custom_args_with_hints(
        &mut self,
        args: &'a [Argument<'a>],
        hints_for: &[(usize, Vec<Ty>)],
    ) -> Vec<Expr> {
        let mut results: Vec<Expr> = Vec::new();
        let mut pres: Vec<Vec<Stmt>> = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let Some(expr) = arg.as_expression() else {
                if let Argument::SpreadElement(_) = arg {
                    // Fall back to generic transform for spread arguments.
                    return self.transform_arguments(args);
                }
                continue;
            };
            let is_callback = matches!(
                expr,
                Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)
            );
            let hints = hints_for
                .iter()
                .find(|(idx, _)| *idx == i)
                .map(|(_, h)| h.clone());
            if is_callback {
                if let Some(h) = hints {
                    self.pending_param_types = Some(h);
                }
            }
            let (pre, value) = self.capture(|ctx| ctx.transform_expression(expr));
            self.pending_param_types = None;
            pres.push(pre);
            results.push(value);
        }
        let last_pre = pres.iter().rposition(|p| !p.is_empty());
        for i in 0..results.len() {
            self.add_preceding_all(std::mem::take(&mut pres[i]));
            if let Some(last) = last_pre {
                if i < last {
                    let old = results[i].clone();
                    results[i] = self.move_to_temp(old, "arg", false);
                }
            }
        }
        results
    }

    fn transform_array_receiver_and_args(
        &mut self,
        member: &'a StaticMemberExpression<'a>,
        args_ast: &'a [Argument<'a>],
        method: &str,
    ) -> (Expr, Vec<Expr>) {
        let (recv_pre, receiver) = self.capture(|ctx| ctx.transform_expression(&member.object));
        let elem_ty = self.infer_expr_ty(&member.object).element_type();
        let array_ty = Ty::Array(Box::new(elem_ty.clone()));
        let mut hints: Vec<(usize, Vec<Ty>)> = Vec::new();
        match method {
            "map" | "filter" | "forEach" | "find" | "findIndex" | "some" | "every" | "flatMap" => {
                hints.push((0, vec![elem_ty.clone(), Ty::Number, array_ty.clone()]));
            }
            "sort" => {
                hints.push((0, vec![elem_ty.clone(), elem_ty.clone()]));
            }
            "reduce" | "reduceRight" => {
                let acc_ty = args_ast
                    .get(1)
                    .and_then(|a| a.as_expression())
                    .map(|e| self.infer_expr_ty(e))
                    .filter(|t| !matches!(t, Ty::Unknown))
                    .unwrap_or_else(|| elem_ty.clone());
                hints.push((
                    0,
                    vec![acc_ty, elem_ty.clone(), Ty::Number, array_ty.clone()],
                ));
            }
            _ => {}
        }
        let (arg_pre, args) =
            self.capture(|ctx| ctx.transform_custom_args_with_hints(args_ast, &hints));
        self.add_preceding_all(recv_pre);
        let receiver = if arg_pre.is_empty() {
            receiver
        } else {
            self.move_to_temp(receiver, "recv", false)
        };
        self.add_preceding_all(arg_pre);
        (receiver, args)
    }

    // ----- prototype methods -----

    fn transform_string_method_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a StaticMemberExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        let (caller, params) = self.transform_receiver_args(&member.object, &call.arguments);
        let string_call = |function: &str, args: Vec<Expr>| {
            Expr::call(Expr::field(Expr::ident("string"), function), args)
        };
        match name {
            "replace" => Some(self.lualib_call("StringReplace", {
                let mut a = vec![caller];
                a.extend(params);
                a
            })),
            "replaceAll" => Some(self.lualib_call("StringReplaceAll", {
                let mut a = vec![caller];
                a.extend(params);
                a
            })),
            "concat" => Some(Expr::call(
                Expr::field(Expr::ident("table"), "concat"),
                vec![Expr::positional({
                    let mut a = vec![caller];
                    a.extend(params);
                    a
                })],
            )),
            "indexOf" => {
                if params.len() > 1 {
                    let mut a = vec![caller];
                    a.extend(params);
                    Some(self.lualib_call("StringIndexOf", a))
                } else {
                    let needle = params.into_iter().next().unwrap_or(Expr::Nil);
                    let find = call_str("find", vec![caller, needle, Expr::Nil, Expr::True]);
                    Some(Expr::binary(
                        Expr::binary(find, BinaryOp::Or, Expr::Number(0.0)),
                        BinaryOp::Sub,
                        Expr::Number(1.0),
                    ))
                }
            }
            "substr" => Some(self.lualib_call("StringSubstr", {
                let mut a = vec![caller];
                a.extend(params);
                a
            })),
            "substring" => Some(self.lualib_call("StringSubstring", {
                let mut a = vec![caller];
                a.extend(params);
                a
            })),
            "slice" => {
                if let Some(first) = params.first() {
                    if let Some(n) = number_literal_value(first) {
                        if n.fract() == 0.0 {
                            let start = add_num(first.clone(), if n < 0.0 { 0.0 } else { 1.0 });
                            let mut args = vec![caller.clone(), start];
                            let mut ok = true;
                            if let Some(second) = params.get(1) {
                                if let Some(m) = number_literal_value(second) {
                                    if m.fract() == 0.0 {
                                        args.push(add_num(
                                            second.clone(),
                                            if m < 0.0 { -1.0 } else { 0.0 },
                                        ));
                                    } else {
                                        ok = false;
                                    }
                                } else {
                                    ok = false;
                                }
                            }
                            if ok {
                                return Some(call_str("sub", args));
                            }
                        }
                    }
                }
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringSlice", a))
            }
            "toLowerCase" => Some(call_str("lower", vec![caller])),
            "toUpperCase" => Some(call_str("upper", vec![caller])),
            "trim" => Some(self.lualib_call("StringTrim", vec![caller])),
            "trimEnd" | "trimRight" => Some(self.lualib_call("StringTrimEnd", vec![caller])),
            "trimStart" | "trimLeft" => Some(self.lualib_call("StringTrimStart", vec![caller])),
            "split" => {
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringSplit", a))
            }
            "charAt" => {
                if let Some(first) = params.first() {
                    if let Some(n) = number_literal_value(first) {
                        if n.fract() == 0.0 && n >= 0.0 {
                            let p = add_num(first.clone(), 1.0);
                            return Some(call_str("sub", vec![caller, p.clone(), p]));
                        }
                    }
                }
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringCharAt", a))
            }
            "charCodeAt" => {
                if let Some(first) = params.first() {
                    if let Some(n) = number_literal_value(first) {
                        if n.fract() == 0.0 && n >= 0.0 {
                            let byte = call_str("byte", vec![caller, add_num(first.clone(), 1.0)]);
                            return Some(Expr::binary(
                                byte,
                                BinaryOp::Or,
                                Expr::binary(Expr::Number(0.0), BinaryOp::Div, Expr::Number(0.0)),
                            ));
                        }
                    }
                }
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringCharCodeAt", a))
            }
            "startsWith" => {
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringStartsWith", a))
            }
            "endsWith" => {
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringEndsWith", a))
            }
            "includes" => {
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringIncludes", a))
            }
            "repeat" => {
                let count = params.into_iter().next().unwrap_or(Expr::Nil);
                let floor = Expr::call(Expr::field(Expr::ident("math"), "floor"), vec![count]);
                Some(call_str("rep", vec![caller, floor]))
            }
            "padStart" => {
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringPadStart", a))
            }
            "padEnd" => {
                let mut a = vec![caller];
                a.extend(params);
                Some(self.lualib_call("StringPadEnd", a))
            }
            "toString" => Some(caller),
            "valueOf" => Some(caller),
            _ => {
                let _ = string_call;
                None
            }
        }
    }

    fn transform_array_method_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a StaticMemberExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        let (caller, params) =
            self.transform_array_receiver_and_args(member, &call.arguments, name);
        let with_caller = |this: &mut Self, feature: &str, params: Vec<Expr>, caller: Expr| {
            let mut a = vec![caller];
            a.extend(params);
            this.lualib_call(feature, a)
        };
        match name {
            "at" => Some(with_caller(self, "ArrayAt", params, caller)),
            "concat" => Some(with_caller(self, "ArrayConcat", params, caller)),
            "entries" => Some(with_caller(self, "ArrayEntries", params, caller)),
            "fill" => Some(with_caller(self, "ArrayFill", params, caller)),
            "push" => Some(with_caller(self, "ArrayPush", params, caller)),
            "reverse" => Some(with_caller(self, "ArrayReverse", params, caller)),
            "shift" => Some(Expr::call(
                Expr::field(Expr::ident("table"), "remove"),
                vec![caller, Expr::Number(1.0)],
            )),
            "unshift" => Some(with_caller(self, "ArrayUnshift", params, caller)),
            "sort" => Some(with_caller(self, "ArraySort", params, caller)),
            "pop" => Some(Expr::call(
                Expr::field(Expr::ident("table"), "remove"),
                vec![caller],
            )),
            "forEach" => Some(with_caller(self, "ArrayForEach", params, caller)),
            "find" => Some(with_caller(self, "ArrayFind", params, caller)),
            "findIndex" => Some(with_caller(self, "ArrayFindIndex", params, caller)),
            "includes" => Some(with_caller(self, "ArrayIncludes", params, caller)),
            "indexOf" => Some(with_caller(self, "ArrayIndexOf", params, caller)),
            "map" => Some(with_caller(self, "ArrayMap", params, caller)),
            "filter" => Some(with_caller(self, "ArrayFilter", params, caller)),
            "reduce" => Some(with_caller(self, "ArrayReduce", params, caller)),
            "reduceRight" => Some(with_caller(self, "ArrayReduceRight", params, caller)),
            "some" => Some(with_caller(self, "ArraySome", params, caller)),
            "every" => Some(with_caller(self, "ArrayEvery", params, caller)),
            "slice" => Some(with_caller(self, "ArraySlice", params, caller)),
            "splice" => Some(with_caller(self, "ArraySplice", params, caller)),
            "join" => Some(with_caller(self, "ArrayJoin", params, caller)),
            "flat" => Some(with_caller(self, "ArrayFlat", params, caller)),
            "flatMap" => Some(with_caller(self, "ArrayFlatMap", params, caller)),
            "toReversed" => Some(with_caller(self, "ArrayToReversed", params, caller)),
            "toSorted" => Some(with_caller(self, "ArrayToSorted", params, caller)),
            "toSpliced" => Some(with_caller(self, "ArrayToSpliced", params, caller)),
            "with" => Some(with_caller(self, "ArrayWith", params, caller)),
            "toString" => Some(with_caller(
                self,
                "ArrayJoin",
                vec![Expr::String(",".to_string())],
                caller,
            )),
            "valueOf" => Some(caller),
            _ => None,
        }
    }

    fn transform_number_method_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a StaticMemberExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        let (caller, params) = self.transform_receiver_args(&member.object, &call.arguments);
        match name {
            "toString" => {
                if params.is_empty() {
                    Some(Expr::call_name("tostring", vec![caller]))
                } else {
                    let mut args = vec![caller];
                    args.extend(params);
                    Some(self.lualib_call("NumberToString", args))
                }
            }
            "toFixed" => {
                let mut args = vec![caller];
                args.extend(params);
                Some(self.lualib_call("NumberToFixed", args))
            }
            "valueOf" => Some(caller),
            _ => None,
        }
    }

    fn transform_function_method_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a StaticMemberExpression<'a>,
        name: &str,
    ) -> Option<Expr> {
        match name {
            "call" | "apply" | "bind" => {
                let (caller, params) =
                    self.transform_receiver_args(&member.object, &call.arguments);
                match name {
                    "call" => Some(Expr::call(caller, params)),
                    "apply" => {
                        if params.len() > 1 {
                            let this_arg = params[0].clone();
                            let apply_args = self.lualib_call("Unpack", vec![params[1].clone()]);
                            Some(Expr::call(caller, vec![this_arg, apply_args]))
                        } else {
                            Some(Expr::call(caller, params))
                        }
                    }
                    "bind" => {
                        let mut args = vec![caller];
                        args.extend(params);
                        Some(self.lualib_call("FunctionBind", args))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    // ----- property access -----

    pub fn try_transform_builtin_property(
        &mut self,
        member: &'a StaticMemberExpression<'a>,
    ) -> Option<Expr> {
        let Expression::Identifier(obj) = &member.object else {
            return None;
        };
        let name = member.property.name.as_str();
        match obj.name.as_str() {
            "Math" => match name {
                "PI" => Some(Expr::field(Expr::ident("math"), "pi")),
                "E" => Some(Expr::Number(std::f64::consts::E)),
                "LN10" => Some(Expr::Number(std::f64::consts::LN_10)),
                "LN2" => Some(Expr::Number(std::f64::consts::LN_2)),
                "LOG10E" => Some(Expr::Number(std::f64::consts::LOG10_E)),
                "LOG2E" => Some(Expr::Number(std::f64::consts::LOG2_E)),
                "SQRT1_2" => Some(Expr::Number(std::f64::consts::FRAC_1_SQRT_2)),
                "SQRT2" => Some(Expr::Number(std::f64::consts::SQRT_2)),
                _ => None,
            },
            "Number" => match name {
                "POSITIVE_INFINITY" => Some(Expr::field(Expr::ident("math"), "huge")),
                "NEGATIVE_INFINITY" => Some(Expr::unary(
                    UnaryOp::Neg,
                    Expr::field(Expr::ident("math"), "huge"),
                )),
                "NaN" => Some(Expr::binary(
                    Expr::Number(0.0),
                    BinaryOp::Div,
                    Expr::Number(0.0),
                )),
                "EPSILON" => Some(Expr::binary(
                    Expr::Number(2.0),
                    BinaryOp::Pow,
                    Expr::Number(-52.0),
                )),
                "MIN_VALUE" => Some(Expr::binary(
                    Expr::Number(2.0),
                    BinaryOp::Pow,
                    Expr::Number(-1074.0),
                )),
                "MAX_SAFE_INTEGER" => Some(Expr::binary(
                    Expr::binary(Expr::Number(2.0), BinaryOp::Pow, Expr::Number(53.0)),
                    BinaryOp::Sub,
                    Expr::Number(1.0),
                )),
                "MIN_SAFE_INTEGER" => Some(Expr::unary(
                    UnaryOp::Neg,
                    Expr::Paren(Box::new(Expr::binary(
                        Expr::binary(Expr::Number(2.0), BinaryOp::Pow, Expr::Number(53.0)),
                        BinaryOp::Sub,
                        Expr::Number(1.0),
                    ))),
                )),
                "MAX_VALUE" => Some(Expr::binary(
                    Expr::Paren(Box::new(Expr::binary(
                        Expr::Number(2.0),
                        BinaryOp::Sub,
                        Expr::binary(Expr::Number(2.0), BinaryOp::Pow, Expr::Number(-52.0)),
                    ))),
                    BinaryOp::Mul,
                    Expr::binary(Expr::Number(2.0), BinaryOp::Pow, Expr::Number(1023.0)),
                )),
                _ => None,
            },
            "Symbol" => match name {
                "iterator" | "asyncIterator" | "hasInstance" | "species" | "toPrimitive"
                | "toStringTag" | "dispose" | "asyncDispose" => {
                    self.use_feature("Symbol");
                    Some(Expr::field(Expr::ident("Symbol"), name))
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub fn try_transform_typed_property(
        &mut self,
        object: &'a Expression<'a>,
        name: &str,
        ty: &Ty,
    ) -> Option<Expr> {
        if name == "length" && (ty.is_string() || ty.is_array()) {
            let obj = self.transform_expression(object);
            return Some(Expr::unary(UnaryOp::Len, obj));
        }
        if name == "toString" {
            // Only when used as a property read (not call); leave normal index.
            return None;
        }
        None
    }

    fn transform_receiver_args(
        &mut self,
        receiver_ast: &'a Expression<'a>,
        args_ast: &'a [Argument<'a>],
    ) -> (Expr, Vec<Expr>) {
        let (recv_pre, receiver) = self.capture(|ctx| ctx.transform_expression(receiver_ast));
        let (arg_pre, args) = self.capture(|ctx| ctx.transform_arguments(args_ast));
        self.add_preceding_all(recv_pre);
        let receiver = if arg_pre.is_empty() {
            receiver
        } else {
            self.move_to_temp(receiver, "recv", false)
        };
        self.add_preceding_all(arg_pre);
        (receiver, args)
    }
}

fn self_call_hints_for_map(map_ty: &Ty) -> (usize, Vec<Ty>) {
    match map_ty.strip_nullish() {
        Ty::Map(key, val) => (
            0,
            vec![(*val).clone(), (*key).clone(), map_ty.clone()],
        ),
        _ => (0, vec![]),
    }
}

fn self_call_hints_for_set(set_ty: &Ty) -> (usize, Vec<Ty>) {
    match set_ty.strip_nullish() {
        Ty::Set(elem) => (
            0,
            vec![(*elem).clone(), (*elem).clone(), set_ty.clone()],
        ),
        _ => (0, vec![]),
    }
}

fn call_str(function: &str, args: Vec<Expr>) -> Expr {
    Expr::call(Expr::field(Expr::ident("string"), function), args)
}

fn number_literal_value(expr: &Expr) -> Option<f64> {
    match expr {
        Expr::Number(n) => Some(*n),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => match expr.as_ref() {
            Expr::Number(n) => Some(-n),
            _ => None,
        },
        _ => None,
    }
}

fn add_num(expr: Expr, delta: f64) -> Expr {
    if delta == 0.0 {
        return expr;
    }
    if let Expr::Number(n) = expr {
        return Expr::Number(n + delta);
    }
    if delta > 0.0 {
        Expr::binary(expr, BinaryOp::Add, Expr::Number(delta))
    } else {
        Expr::binary(expr, BinaryOp::Sub, Expr::Number(-delta))
    }
}
