//! Expression transformation.

use oxc_ast::ast::*;

use crate::config::LuaTarget;
use crate::lua_ast::*;

use super::{EnumValue, Ty};

impl<'a> super::Transform<'a> {
    pub fn transform_expression(&mut self, expr: &'a Expression<'a>) -> Expr {
        match expr {
            Expression::BooleanLiteral(lit) => {
                if lit.value {
                    Expr::True
                } else {
                    Expr::False
                }
            }
            Expression::NullLiteral(_) => Expr::Nil,
            Expression::NumericLiteral(lit) => Expr::Number(lit.value),
            Expression::BigIntLiteral(lit) => {
                let raw = lit.raw.as_deref().unwrap_or(lit.value.as_str());
                let digits = raw.trim_end_matches(['n', 'N']);
                if let Some(hex) = digits
                    .strip_prefix("0x")
                    .or_else(|| digits.strip_prefix("0X"))
                {
                    u64::from_str_radix(hex, 16)
                        .map(|v| Expr::Number(v as f64))
                        .unwrap_or_else(|_| Expr::str(digits))
                } else {
                    digits
                        .parse::<f64>()
                        .map(Expr::Number)
                        .unwrap_or_else(|_| Expr::str(digits))
                }
            }
            Expression::RegExpLiteral(lit) => Expr::String(lit.regex.pattern.text.to_string()),
            Expression::StringLiteral(lit) => Expr::String(lit.value.to_string()),
            Expression::TemplateLiteral(tpl) => self.transform_template_literal(tpl),
            Expression::Identifier(id) => {
                if id.name == "$vararg" {
                    return Expr::Vararg;
                }
                self.register_feature_for_builtin_identifier(id.name.as_str());
                self.transform_identifier(&id.name)
            }
            Expression::ThisExpression(_) => Expr::ident("self"),
            Expression::Super(_) => self.transform_super_expr(),
            Expression::ArrayExpression(array) => self.transform_array_literal(array),
            Expression::ObjectExpression(obj) => self.transform_object_literal(obj),
            Expression::FunctionExpression(func) => self.transform_function_expression(func, false),
            Expression::ArrowFunctionExpression(arrow) => self.transform_arrow_function(arrow),
            Expression::ClassExpression(class) => self.transform_class_as_expression(class),
            Expression::ParenthesizedExpression(paren) => {
                let inner = self.transform_expression(&paren.expression);
                match inner {
                    Expr::Call { .. } | Expr::MethodCall { .. } => Expr::Paren(Box::new(inner)),
                    other => other,
                }
            }
            Expression::SequenceExpression(seq) => self.transform_sequence(seq),
            Expression::BinaryExpression(bin) => self.transform_binary(bin),
            Expression::LogicalExpression(logical) => self.transform_logical(logical, false),
            Expression::UnaryExpression(unary) => self.transform_unary(unary),
            Expression::UpdateExpression(update) => self.transform_update_expression(update),
            Expression::AssignmentExpression(assign) => {
                self.transform_assignment_expression(assign)
            }
            Expression::ConditionalExpression(cond) => self.transform_conditional(cond),
            Expression::CallExpression(call) => self.transform_call(call),
            Expression::NewExpression(new) => self.transform_new(new),
            Expression::ChainExpression(chain) => self.transform_chain(chain),
            Expression::TaggedTemplateExpression(tagged) => self.transform_tagged_template(tagged),
            Expression::AwaitExpression(await_expr) => {
                let value = self.transform_expression(&await_expr.argument);
                self.lualib_call("Await", vec![value])
            }
            Expression::YieldExpression(yield_expr) => {
                let arg = yield_expr
                    .argument
                    .as_ref()
                    .map(|a| self.transform_expression(a));
                if yield_expr.delegate {
                    self.lualib_call_named(
                        "DelegatedYield",
                        "__TS__DelegatedYield",
                        arg.into_iter().collect(),
                    )
                } else {
                    let mut args = Vec::new();
                    if let Some(arg) = arg {
                        args.push(arg);
                    }
                    Expr::call(Expr::field(Expr::ident("coroutine"), "yield"), args)
                }
            }
            Expression::StaticMemberExpression(member) => {
                self.transform_static_member(member, None).0
            }
            Expression::ComputedMemberExpression(member) => {
                self.transform_computed_member(member, None).0
            }
            Expression::PrivateFieldExpression(member) => {
                let object = self.transform_expression(&member.object);
                let key = format!("____private_{}", member.field.name);
                Expr::index(object, Expr::String(key))
            }
            Expression::TSAsExpression(e) => self.transform_expression(&e.expression),
            Expression::TSSatisfiesExpression(e) => self.transform_expression(&e.expression),
            Expression::TSTypeAssertion(e) => self.transform_expression(&e.expression),
            Expression::TSNonNullExpression(e) => self.transform_expression(&e.expression),
            Expression::TSInstantiationExpression(e) => self.transform_expression(&e.expression),
            Expression::ImportExpression(import) => {
                self.use_feature("Promise");
                let path = if let Expression::StringLiteral(s) = &import.source {
                    let (spec, _) = self.resolve_module_specifier(s.value.as_str());
                    Expr::String(spec)
                } else {
                    self.transform_expression(&import.source)
                };
                let require = Expr::call_name("require", vec![path]);
                Expr::call(
                    Expr::field(Expr::ident("__TS__Promise"), "resolve"),
                    vec![require],
                )
            }
            Expression::MetaProperty(_) => Expr::Nil,
            Expression::PrivateInExpression(pin) => {
                let key = format!("____private_{}", pin.left.name);
                let rhs = self.transform_expression(&pin.right);
                Expr::binary(
                    Expr::index(rhs, Expr::String(key)),
                    BinaryOp::Neq,
                    Expr::Nil,
                )
            }
            Expression::V8IntrinsicExpression(_) => Expr::Nil,
            Expression::JSXElement(_) | Expression::JSXFragment(_) => Expr::Nil,
        }
    }

    /// Transforms an expression with a contextual `this: void` type, if known.
    /// This only affects function expressions and arrow functions, which inherit
    /// their `this` context from the surrounding type (e.g. an assignment to a
    /// variable declared with `(this: void, ...) => ...`).
    pub fn transform_expression_with_self_void(
        &mut self,
        expr: &'a Expression<'a>,
        self_void: Option<bool>,
    ) -> Expr {
        self.transform_expression_with_context(expr, self_void, None)
    }

    pub fn transform_expression_with_context(
        &mut self,
        expr: &'a Expression<'a>,
        self_void: Option<bool>,
        expected_ty: Option<&Ty>,
    ) -> Expr {
        let resolved_self_void =
            self_void.or_else(|| expected_ty.and_then(|ty| ty.function_self_void()));
        match expr {
            Expression::ArrowFunctionExpression(arrow) => {
                self.transform_arrow_function_with_self_void(arrow, resolved_self_void)
            }
            Expression::FunctionExpression(func) => self.transform_function_expression_with_self_void(
                func,
                false,
                resolved_self_void,
            ),
            Expression::ObjectExpression(obj) => {
                self.transform_object_literal_with_context(obj, expected_ty)
            }
            Expression::ParenthesizedExpression(paren) => {
                let inner = self.transform_expression_with_context(
                    &paren.expression,
                    resolved_self_void,
                    expected_ty,
                );
                match inner {
                    Expr::Call { .. } | Expr::MethodCall { .. } => Expr::Paren(Box::new(inner)),
                    other => other,
                }
            }
            Expression::TSAsExpression(e) => self.transform_expression_with_context(
                &e.expression,
                resolved_self_void,
                expected_ty,
            ),
            Expression::TSSatisfiesExpression(e) => self.transform_expression_with_context(
                &e.expression,
                resolved_self_void,
                expected_ty,
            ),
            Expression::TSTypeAssertion(e) => self.transform_expression_with_context(
                &e.expression,
                resolved_self_void,
                expected_ty,
            ),
            Expression::TSNonNullExpression(e) => self.transform_expression_with_context(
                &e.expression,
                resolved_self_void,
                expected_ty,
            ),
            _ => self.transform_expression(expr),
        }
    }

    pub fn transform_identifier(&mut self, name: &str) -> Expr {
        // Enum member initializers may reference earlier members by bare name.
        if let Some(members) = self.enum_member_refs.last() {
            if let Some(expr) = members.get(name) {
                return expr.clone();
            }
        }
        if let Some(info) = self.lookup_var(name).cloned() {
            if let Some(export_ref) = info.export_ref {
                // Const enums are erased; the identifier itself is only a namespace.
                if let Some(values) = self.const_enums.get(name) {
                    let _ = values;
                }
                return export_ref.to_expr();
            }
        }
        if name == "Promise" {
            self.use_feature("Promise");
            return Expr::ident("__TS__Promise");
        }
        self.identifier_expr_public(name)
    }

    pub fn identifier_expr_public(&self, name: &str) -> Expr {
        // Reuse the context helper without needing it to be public; it is in mod.rs.
        if name == "undefined" {
            return Expr::Nil;
        }
        if name == "NaN" {
            return Expr::binary(Expr::num(0.0), BinaryOp::Div, Expr::num(0.0));
        }
        if name == "Infinity" {
            return Expr::field(Expr::ident("math"), "huge");
        }
        if name == "globalThis" {
            return Expr::ident("_G");
        }
        if let Some(info) = self.lookup_var(name) {
            if let Some(export_ref) = &info.export_ref {
                return export_ref.to_expr();
            }
            if let Some(lua_name) = &info.lua_name {
                return Expr::ident(lua_name.clone());
            }
        }
        // Builtin constructors that are provided by lualib when referenced.
        match name {
            "Map" | "WeakMap"
                if self.lualib_has_feature("Map") || self.lualib_has_feature("WeakMap") =>
            {
                return Expr::ident(name);
            }
            "Set" | "WeakSet"
                if self.lualib_has_feature("Set") || self.lualib_has_feature("WeakSet") =>
            {
                return Expr::ident(name);
            }
            "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError"
            | "URIError"
                if self.lualib_has_feature("Error") =>
            {
                return Expr::ident(name);
            }
            _ => {}
        }
        if name == "Promise" {
            return Expr::ident("__TS__Promise");
        }
        Expr::ident(self.safe_name(name))
    }

    pub fn register_feature_for_builtin_identifier(&mut self, name: &str) {
        if self.lookup_var(name).is_some() {
            return;
        }
        match name {
            "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError"
            | "URIError" => {
                self.use_feature("Error");
            }
            "Map" => {
                self.use_feature("Map");
            }
            "WeakMap" => {
                self.use_feature("WeakMap");
            }
            "Set" => {
                self.use_feature("Set");
            }
            "WeakSet" => {
                self.use_feature("WeakSet");
            }
            "Promise" => {
                self.use_feature("Promise");
            }
            "Symbol" => {
                self.use_feature("Symbol");
            }
            _ => {}
        }
    }

    pub fn lualib_has_feature(&self, feature: &str) -> bool {
        self.lualib.has_feature(feature)
    }

    fn transform_super_expr(&mut self) -> Expr {
        // In an instance method/member, `super` refers to the base prototype.
        let Some(class) = self.class_stack.last().cloned() else {
            return Expr::ident("self");
        };
        let Some(base) = class.super_expr.clone() else {
            return Expr::ident("self");
        };
        let is_static = self.static_method_stack.last().copied().unwrap_or(false);
        if is_static {
            base
        } else {
            Expr::field(base, "prototype")
        }
    }

    // -----------------------------------------------------------------------
    // Literals
    // -----------------------------------------------------------------------

    fn transform_template_literal(&mut self, tpl: &'a TemplateLiteral<'a>) -> Expr {
        let mut parts: Vec<Expr> = Vec::new();
        let first = tpl
            .quasis
            .first()
            .and_then(|q| q.value.cooked.as_ref())
            .map(|c| c.to_string())
            .unwrap_or_default();
        if !first.is_empty() {
            parts.push(Expr::String(first));
        }
        for (i, expr) in tpl.expressions.iter().enumerate() {
            let ty = self.infer_expr_ty(expr);
            let (pre, value) = self.capture(|ctx| ctx.transform_expression(expr));
            self.add_preceding_all(pre);
            if ty.is_string() {
                parts.push(value);
            } else {
                parts.push(self.wrap_tostring(value));
            }
            if let Some(quasi) = tpl.quasis.get(i + 1) {
                let text = quasi
                    .value
                    .cooked
                    .as_ref()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| quasi.value.raw.to_string());
                if !text.is_empty() {
                    parts.push(Expr::String(text));
                }
            }
        }
        match parts.len() {
            0 => Expr::String(String::new()),
            1 => parts.remove(0),
            _ => parts
                .into_iter()
                .reduce(|left, right| Expr::binary(left, BinaryOp::Concat, right))
                .unwrap(),
        }
    }

    pub fn wrap_tostring(&mut self, expr: Expr) -> Expr {
        match &expr {
            Expr::String(_) | Expr::Number(_) => expr,
            Expr::Binary {
                op: BinaryOp::Concat,
                ..
            } => expr,
            _ => Expr::call_name("tostring", vec![expr]),
        }
    }

    fn transform_array_literal(&mut self, array: &'a ArrayExpression<'a>) -> Expr {
        let has_spread = array
            .elements
            .iter()
            .any(|e| matches!(e, ArrayExpressionElement::SpreadElement(_)));
        if !has_spread {
            let mut fields = Vec::new();
            for elem in &array.elements {
                match elem {
                    ArrayExpressionElement::Elision(_) => fields.push(TableField {
                        key: None,
                        value: Expr::Nil,
                    }),
                    other => {
                        if let Some(expr) = other.as_expression() {
                            let (pre, value) = self.capture(|ctx| ctx.transform_expression(expr));
                            self.add_preceding_all(pre);
                            fields.push(TableField { key: None, value });
                        }
                    }
                }
            }
            return Expr::table(fields);
        }

        // Spread: build a sparse array to preserve nil holes and evaluation order.
        self.use_feature("SparseArrayNew");
        self.use_feature("SparseArrayPush");
        self.use_feature("SparseArraySpread");
        let temp = self.temp_name("array");
        self.add_preceding(stmt_local(
            temp.clone(),
            Some(Expr::call_name("__TS__SparseArrayNew", vec![])),
        ));
        for elem in &array.elements {
            match elem {
                ArrayExpressionElement::Elision(_) => {
                    self.add_preceding(stmt_expr(Expr::call_name(
                        "__TS__SparseArrayPush",
                        vec![Expr::ident(temp.clone()), Expr::Nil],
                    )));
                }
                ArrayExpressionElement::SpreadElement(spread) => {
                    let (pre, value) =
                        self.capture(|ctx| ctx.transform_expression(&spread.argument));
                    self.add_preceding_all(pre);
                    let spread_value = self.spread_expr(value);
                    self.add_preceding(stmt_expr(Expr::call_name(
                        "__TS__SparseArrayPush",
                        vec![Expr::ident(temp.clone()), spread_value],
                    )));
                }
                other => {
                    if let Some(expr) = other.as_expression() {
                        let (pre, value) = self.capture(|ctx| ctx.transform_expression(expr));
                        self.add_preceding_all(pre);
                        self.add_preceding(stmt_expr(Expr::call_name(
                            "__TS__SparseArrayPush",
                            vec![Expr::ident(temp.clone()), value],
                        )));
                    }
                }
            }
        }
        Expr::positional(vec![Expr::call_name(
            "__TS__SparseArraySpread",
            vec![Expr::ident(temp)],
        )])
    }

    fn spread_expr(&mut self, value: Expr) -> Expr {
        if matches!(value, Expr::Vararg) {
            return Expr::Vararg;
        }
        self.use_feature("Spread");
        Expr::call_name("__TS__Spread", vec![value])
    }

    fn transform_object_literal(&mut self, obj: &'a ObjectExpression<'a>) -> Expr {
        self.transform_object_literal_with_context(obj, None)
    }

    fn transform_object_literal_with_context(
        &mut self,
        obj: &'a ObjectExpression<'a>,
        context: Option<&Ty>,
    ) -> Expr {
        enum FieldItem {
            Field(Option<Expr>, Expr),
            Spread(Expr),
        }

        let mut items: Vec<FieldItem> = Vec::new();
        let mut key_pre: Vec<Vec<Stmt>> = Vec::new();
        let mut val_pre: Vec<Vec<Stmt>> = Vec::new();
        let mut last_pre_index: Option<usize> = None;

        for (i, prop) in obj.properties.iter().enumerate() {
            match prop {
                ObjectPropertyKind::SpreadProperty(spread) => {
                    key_pre.push(Vec::new());
                    let (pre, value) =
                        self.capture(|ctx| ctx.transform_expression(&spread.argument));
                    val_pre.push(pre);
                    items.push(FieldItem::Spread(value));
                }
                ObjectPropertyKind::ObjectProperty(p) => {
                    if p.kind != PropertyKind::Init {
                        self.errors
                            .push("Accessors in object literal are not supported.".to_string());
                    }
                    let (kpre, key) = if p.computed {
                        if let Some(expr) = p.key.as_expression() {
                            let (pre, value) = self.capture(|ctx| ctx.transform_expression(expr));
                            (pre, Some(value))
                        } else {
                            (Vec::new(), None)
                        }
                    } else {
                        (Vec::new(), Some(self.static_property_key(&p.key)))
                    };
                    key_pre.push(kpre);
                    if !key_pre[i].is_empty() {
                        last_pre_index = Some(i);
                    }
                    let expected_prop = if p.computed {
                        None
                    } else {
                        let key_name = match &p.key {
                            PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
                            PropertyKey::StringLiteral(s) => Some(s.value.to_string()),
                            PropertyKey::NumericLiteral(n) => Some(format!("{}", n.value)),
                            _ => None,
                        };
                        key_name.and_then(|key| {
                            context.and_then(|ty| ty_property_ty(ty, &key))
                        })
                    };
                    let (vpre, value) = self.capture(|ctx| {
                        if p.shorthand {
                            if let Some(expr) = p.key.as_expression() {
                                if let Expression::Identifier(id) = expr {
                                    return ctx.transform_identifier(&id.name);
                                }
                            }
                        }
                        ctx.transform_expression_with_context(
                            &p.value,
                            None,
                            expected_prop.as_ref(),
                        )
                    });
                    val_pre.push(vpre);
                    if !val_pre[i].is_empty() {
                        last_pre_index = Some(i);
                    }
                    items.push(FieldItem::Field(key, value));
                }
            }
        }

        if let Some(last) = last_pre_index {
            for i in 0..items.len() {
                self.add_preceding_all(std::mem::take(&mut key_pre[i]));
                if i <= last {
                    if let FieldItem::Field(Some(key), _) = &mut items[i] {
                        if !matches!(key, Expr::String(_)) {
                            let old = key.clone();
                            let temp = self.move_to_temp(old, "key", true);
                            *key = temp;
                        }
                    }
                }
                self.add_preceding_all(std::mem::take(&mut val_pre[i]));
                if i < last {
                    match &mut items[i] {
                        FieldItem::Field(_, value) => {
                            let old = value.clone();
                            *value = self.move_to_temp(old, "value", true);
                        }
                        FieldItem::Spread(expr) => {
                            let old = expr.clone();
                            *expr = self.move_to_temp(old, "spread", true);
                        }
                    }
                }
            }
        }

        let has_spread = items.iter().any(|i| matches!(i, FieldItem::Spread(_)));
        if !has_spread {
            let fields = items
                .into_iter()
                .filter_map(|item| match item {
                    FieldItem::Field(key, value) => Some(TableField { key, value }),
                    FieldItem::Spread(_) => None,
                })
                .collect();
            return Expr::table(fields);
        }

        // Mix of object fields and spreads: use __TS__ObjectAssign.
        self.use_feature("ObjectAssign");
        let mut args: Vec<Expr> = Vec::new();
        let mut fields: Vec<TableField> = Vec::new();
        for item in items {
            match item {
                FieldItem::Field(key, value) => fields.push(TableField { key, value }),
                FieldItem::Spread(expr) => {
                    if !fields.is_empty() || args.is_empty() {
                        args.push(Expr::table(std::mem::take(&mut fields)));
                    }
                    args.push(expr);
                }
            }
        }
        if !fields.is_empty() {
            args.push(Expr::table(fields));
        }
        if args.is_empty() {
            args.push(Expr::table(vec![]));
        }
        // If the first argument is a spread, assign into a new table.
        if matches!(args.first(), Some(Expr::Table(t)) if t.is_empty()) && args.len() == 1 {
            return Expr::table(vec![]);
        }
        if !matches!(args.first(), Some(Expr::Table(_))) {
            args.insert(0, Expr::table(vec![]));
        }
        Expr::call_name("__TS__ObjectAssign", args)
    }

    fn static_property_key(&self, key: &'a PropertyKey<'a>) -> Expr {
        match key {
            PropertyKey::StaticIdentifier(id) => Expr::String(id.name.to_string()),
            PropertyKey::PrivateIdentifier(id) => Expr::String(format!("____private_{}", id.name)),
            other => {
                if let Some(expr) = other.as_expression() {
                    match expr {
                        Expression::StringLiteral(s) => Expr::String(s.value.to_string()),
                        Expression::NumericLiteral(n) => Expr::Number(n.value),
                        Expression::BooleanLiteral(b) => Expr::String(b.value.to_string()),
                        Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
                            let text = t
                                .quasis
                                .first()
                                .and_then(|q| q.value.cooked.as_ref())
                                .map(|c| c.to_string())
                                .unwrap_or_default();
                            Expr::String(text)
                        }
                        _ => Expr::Nil,
                    }
                } else {
                    Expr::Nil
                }
            }
        }
    }

    pub fn transform_property_key(&mut self, key: &'a PropertyKey<'a>, computed: bool) -> Expr {
        if computed {
            if let Some(expr) = key.as_expression() {
                return self.transform_expression(expr);
            }
            return Expr::Nil;
        }
        self.static_property_key(key)
    }

    // -----------------------------------------------------------------------
    // Binary, unary, logical, conditional
    // -----------------------------------------------------------------------

    fn transform_binary(&mut self, bin: &'a BinaryExpression<'a>) -> Expr {
        // typeof x === "string" shortcut.
        if matches!(
            bin.operator,
            BinaryOperator::Equality
                | BinaryOperator::StrictEquality
                | BinaryOperator::Inequality
                | BinaryOperator::StrictInequality
        ) {
            if let Some(result) = self.try_transform_typeof_comparison(bin) {
                return result;
            }
        }

        let (left_pre, left) = self.capture(|ctx| ctx.transform_expression(&bin.left));
        let (right_pre, right) = self.capture(|ctx| ctx.transform_expression(&bin.right));
        self.add_preceding_all(left_pre);
        let left = if !right_pre.is_empty() {
            self.move_to_temp(left, "lhs", false)
        } else {
            left
        };
        self.add_preceding_all(right_pre);

        use BinaryOperator::*;
        match bin.operator {
            In => {
                let index = Expr::index(right, left);
                Expr::binary(index, BinaryOp::Neq, Expr::Nil)
            }
            Instanceof => {
                if matches!(&bin.right, Expression::Identifier(id) if id.name == "Object") {
                    self.lualib_call("InstanceOfObject", vec![left])
                } else {
                    self.lualib_call("InstanceOf", vec![left, right])
                }
            }
            bit @ (ShiftLeft | ShiftRight | ShiftRightZeroFill | BitwiseOR | BitwiseXOR
            | BitwiseAnd) => self.transform_bit_binary(bit, left, right),
            Addition => {
                let lt = self.infer_expr_ty(&bin.left);
                let rt = self.infer_expr_ty(&bin.right);
                if lt.is_string() || rt.is_string() {
                    let left = if lt.is_string() {
                        left
                    } else {
                        self.wrap_tostring(left)
                    };
                    let right = if rt.is_string() {
                        right
                    } else {
                        self.wrap_tostring(right)
                    };
                    Expr::binary(left, BinaryOp::Concat, right)
                } else {
                    Expr::binary(left, BinaryOp::Add, right)
                }
            }
            Subtraction => Expr::binary(left, BinaryOp::Sub, right),
            Multiplication => Expr::binary(left, BinaryOp::Mul, right),
            Division => Expr::binary(left, BinaryOp::Div, right),
            Remainder => {
                if self.options.lua_target == LuaTarget::Lua50 {
                    Expr::call(Expr::field(Expr::ident("math"), "mod"), vec![left, right])
                } else {
                    Expr::binary(left, BinaryOp::Mod, right)
                }
            }
            Exponential => Expr::binary(left, BinaryOp::Pow, right),
            Equality | StrictEquality => Expr::binary(left, BinaryOp::Eq, right),
            Inequality | StrictInequality => Expr::binary(left, BinaryOp::Neq, right),
            LessThan => Expr::binary(left, BinaryOp::Lt, right),
            LessEqualThan => Expr::binary(left, BinaryOp::Le, right),
            GreaterThan => Expr::binary(left, BinaryOp::Gt, right),
            GreaterEqualThan => Expr::binary(left, BinaryOp::Ge, right),
        }
    }

    fn transform_bit_binary(&mut self, op: BinaryOperator, left: Expr, right: Expr) -> Expr {
        let target = self.options.lua_target;
        if target.has_native_bitwise() {
            let bop = match op {
                BinaryOperator::BitwiseAnd => BinaryOp::BitAnd,
                BinaryOperator::BitwiseOR => BinaryOp::BitOr,
                BinaryOperator::BitwiseXOR => BinaryOp::BitXor,
                BinaryOperator::ShiftLeft => BinaryOp::Shl,
                BinaryOperator::ShiftRight => BinaryOp::Shr,
                BinaryOperator::ShiftRightZeroFill => {
                    let masked = Expr::binary(
                        Expr::Paren(Box::new(left)),
                        BinaryOp::BitAnd,
                        Expr::Number(0xffff_ffffu32 as f64),
                    );
                    return Expr::binary(masked, BinaryOp::Shr, right);
                }
                _ => unreachable!(),
            };
            return Expr::binary(left, bop, right);
        }
        if target == LuaTarget::Lua52 {
            let lib_op = match op {
                BinaryOperator::ShiftRightZeroFill => "rshift",
                other => bit_lib_name(other),
            };
            return Expr::call(Expr::field(Expr::ident("bit32"), lib_op), vec![left, right]);
        }
        if target == LuaTarget::LuaJit {
            let lib_op = match op {
                BinaryOperator::ShiftRight => "arshift",
                BinaryOperator::ShiftRightZeroFill => "rshift",
                other => bit_lib_name(other),
            };
            return Expr::call(Expr::field(Expr::ident("bit"), lib_op), vec![left, right]);
        }
        let name = match op {
            BinaryOperator::BitwiseAnd => "__TS__BitwiseAnd",
            BinaryOperator::BitwiseOR => "__TS__BitwiseOr",
            BinaryOperator::BitwiseXOR => "__TS__BitwiseXor",
            BinaryOperator::ShiftLeft => "__TS__BitwiseLeftShift",
            BinaryOperator::ShiftRight => "__TS__BitwiseArithmeticShift",
            BinaryOperator::ShiftRightZeroFill => "__TS__BitwiseRightShift",
            _ => "__TS__BitwiseAnd",
        };
        self.lualib_call_named("Bitwise", name, vec![left, right])
    }

    fn try_transform_typeof_comparison(&mut self, bin: &'a BinaryExpression<'a>) -> Option<Expr> {
        let (typeof_expr, literal_expr, negate) = match (&bin.left, &bin.right) {
            (Expression::UnaryExpression(u), Expression::StringLiteral(s))
                if u.operator == UnaryOperator::Typeof =>
            {
                (u, s, false)
            }
            (Expression::StringLiteral(s), Expression::UnaryExpression(u))
                if u.operator == UnaryOperator::Typeof =>
            {
                (u, s, false)
            }
            _ => return None,
        };
        let _ = negate;
        let mapped = match literal_expr.value.as_str() {
            "object" => "table",
            "undefined" => "nil",
            other => other,
        };
        let inner = self.transform_expression(&typeof_expr.argument);
        let mut left = Expr::call_name("type", vec![inner]);
        let mut right = Expr::String(mapped.to_string());
        if matches!(
            bin.operator,
            BinaryOperator::Inequality | BinaryOperator::StrictInequality
        ) {
            std::mem::swap(&mut left, &mut right);
        }
        let op = match bin.operator {
            BinaryOperator::Equality | BinaryOperator::StrictEquality => BinaryOp::Eq,
            _ => BinaryOp::Neq,
        };
        Some(Expr::binary(left, op, right))
    }

    fn transform_logical(
        &mut self,
        logical: &'a LogicalExpression<'a>,
        _is_statement: bool,
    ) -> Expr {
        let operator = logical.operator;
        let (left_pre, left) = self.capture(|ctx| ctx.transform_expression(&logical.left));
        let (right_pre, right) = self.capture(|ctx| ctx.transform_expression(&logical.right));
        self.add_preceding_all(left_pre);

        if operator == LogicalOperator::Coalesce {
            // left ?? right: only nil checks, preserving false.
            let left = if right_pre.is_empty() {
                match left {
                    Expr::Nil => return right,
                    other => {
                        if matches!(
                            self.infer_expr_ty(&logical.left).strip_nullish(),
                            Ty::Object | Ty::Array(_)
                        ) {
                            return Expr::binary(other, BinaryOp::Or, right);
                        }
                        other
                    }
                }
            } else {
                left
            };
            let temp = self.temp_name("nullish");
            self.add_preceding(stmt_local(temp.clone(), Some(left)));
            let check = Expr::binary(Expr::ident(temp.clone()), BinaryOp::Eq, Expr::Nil);
            self.add_preceding(Stmt::If {
                cond: check,
                then_body: {
                    let mut body = right_pre;
                    body.push(stmt_assign(Expr::ident(temp.clone()), right));
                    body
                },
                else_body: None,
            });
            return Expr::ident(temp);
        }

        let lua_op = match operator {
            LogicalOperator::And => BinaryOp::And,
            LogicalOperator::Or => BinaryOp::Or,
            LogicalOperator::Coalesce => unreachable!(),
        };
        if right_pre.is_empty() {
            return Expr::binary(left, lua_op, right);
        }
        // Right side has preceding statements: short-circuit them.
        let temp = self.temp_name("logic");
        self.add_preceding(stmt_local(temp.clone(), Some(left)));
        let cond = match operator {
            LogicalOperator::And => Expr::ident(temp.clone()),
            LogicalOperator::Or => Expr::unary(UnaryOp::Not, Expr::ident(temp.clone())),
            LogicalOperator::Coalesce => unreachable!(),
        };
        let mut body = right_pre;
        body.push(stmt_assign(Expr::ident(temp.clone()), right));
        self.add_preceding(Stmt::If {
            cond,
            then_body: body,
            else_body: None,
        });
        Expr::ident(temp)
    }

    fn transform_unary(&mut self, unary: &'a UnaryExpression<'a>) -> Expr {
        match unary.operator {
            UnaryOperator::LogicalNot => {
                let operand = self.transform_expression(&unary.argument);
                Expr::unary(UnaryOp::Not, operand)
            }
            UnaryOperator::UnaryNegation => {
                let operand = self.transform_expression(&unary.argument);
                let ty = self.infer_expr_ty(&unary.argument);
                let neg = Expr::unary(UnaryOp::Neg, operand);
                if ty.is_number() || matches!(ty, Ty::Unknown) {
                    neg
                } else {
                    self.lualib_call("Number", vec![neg])
                }
            }
            UnaryOperator::UnaryPlus => {
                let operand = self.transform_expression(&unary.argument);
                let ty = self.infer_expr_ty(&unary.argument);
                if ty.is_number() {
                    operand
                } else {
                    self.lualib_call("Number", vec![operand])
                }
            }
            UnaryOperator::BitwiseNot => {
                let operand = self.transform_expression(&unary.argument);
                let target = self.options.lua_target;
                if target.has_native_bitwise() {
                    Expr::unary(UnaryOp::BitNot, operand)
                } else if target == LuaTarget::Lua52 {
                    Expr::call(Expr::field(Expr::ident("bit32"), "bnot"), vec![operand])
                } else if target == LuaTarget::LuaJit {
                    Expr::call(Expr::field(Expr::ident("bit"), "bnot"), vec![operand])
                } else {
                    self.lualib_call_named("Bitwise", "__TS__BitwiseNot", vec![operand])
                }
            }
            UnaryOperator::Typeof => {
                let operand = self.transform_expression(&unary.argument);
                self.lualib_call("TypeOf", vec![operand])
            }
            UnaryOperator::Void => {
                let (pre, value) = self.capture(|ctx| ctx.transform_expression(&unary.argument));
                if !matches!(
                    value,
                    Expr::Nil | Expr::Ident(_) | Expr::Number(_) | Expr::String(_)
                ) || !pre.is_empty()
                {
                    self.add_preceding_all(pre);
                    if !matches!(
                        value,
                        Expr::Ident(_)
                            | Expr::Number(_)
                            | Expr::String(_)
                            | Expr::True
                            | Expr::False
                    ) {
                        // Evaluate for side effects.
                        self.add_preceding(stmt_expr_side_effect(value));
                    }
                }
                Expr::Nil
            }
            UnaryOperator::Delete => self.transform_delete(&unary.argument),
        }
    }

    fn transform_delete(&mut self, target: &'a Expression<'a>) -> Expr {
        if let Expression::ChainExpression(chain) = target {
            // delete a?.b
            let _ = self.transform_chain_inner(chain, true);
            return Expr::True;
        }
        match target {
            Expression::StaticMemberExpression(member) => {
                let object = self.transform_expression(&member.object);
                let key = Expr::String(if member.property.name == "length" {
                    "length".to_string()
                } else {
                    member.property.name.to_string()
                });
                self.lualib_call("Delete", vec![object, key])
            }
            Expression::PrivateFieldExpression(member) => {
                let object = self.transform_expression(&member.object);
                let key = Expr::String(format!("____private_{}", member.field.name));
                self.lualib_call("Delete", vec![object, key])
            }
            Expression::ComputedMemberExpression(member) => {
                let object = self.transform_expression(&member.object);
                let obj_ty = self.infer_expr_ty(&member.object);
                let mut key = self.transform_expression(&member.expression);
                if self.is_array_index(&obj_ty, &member.expression) {
                    key = self.add_one(key);
                }
                self.lualib_call("Delete", vec![object, key])
            }
            _ => Expr::Nil,
        }
    }

    pub fn is_array_index(&self, obj_ty: &Ty, index_ast: &Expression<'a>) -> bool {
        obj_ty.is_array() && self.infer_expr_ty(index_ast).is_number()
    }

    pub fn add_one(&self, expr: Expr) -> Expr {
        match expr {
            Expr::Number(n) => Expr::Number(n + 1.0),
            Expr::Binary {
                left,
                op: BinaryOp::Sub,
                right,
            } if matches!(right.as_ref(), Expr::Number(n) if *n == 1.0) => *left,
            other => Expr::binary(other, BinaryOp::Add, Expr::Number(1.0)),
        }
    }

    pub fn add_to_number(&self, expr: Expr, delta: f64) -> Expr {
        if delta == 0.0 {
            return expr;
        }
        if delta > 0.0 {
            Expr::binary(expr, BinaryOp::Add, Expr::Number(delta))
        } else {
            Expr::binary(expr, BinaryOp::Sub, Expr::Number(-delta))
        }
    }

    fn transform_conditional(&mut self, cond: &'a ConditionalExpression<'a>) -> Expr {
        let (cond_pre, cond_expr) = self.capture(|ctx| ctx.transform_expression(&cond.test));
        let (t_pre, t_expr) = self.capture(|ctx| ctx.transform_expression(&cond.consequent));
        let (f_pre, f_expr) = self.capture(|ctx| ctx.transform_expression(&cond.alternate));
        self.add_preceding_all(cond_pre);

        let true_ty = self.infer_expr_ty(&cond.consequent);
        let true_truthy = matches!(
            true_ty,
            Ty::String
                | Ty::Number
                | Ty::Object
                | Ty::ObjectProps(_)
                | Ty::Array(_)
                | Ty::Tuple(_)
                | Ty::Map(_, _)
                | Ty::Set(_)
                | Ty::Promise(_)
                | Ty::Function(_)
        ) || matches!(
            t_expr,
            Expr::String(_) | Expr::Number(_) | Expr::Table(_) | Expr::Function(_) | Expr::True
        );
        if t_pre.is_empty()
            && f_pre.is_empty()
            && true_truthy
            && !matches!(t_expr, Expr::String(ref s) if s.is_empty())
            && !matches!(t_expr, Expr::Number(n) if n == 0.0)
        {
            let and = Expr::binary(cond_expr, BinaryOp::And, t_expr);
            return Expr::binary(and, BinaryOp::Or, f_expr);
        }

        let temp = self.temp_name("cond");
        self.add_preceding(stmt_local(temp.clone(), None));
        self.add_preceding(Stmt::If {
            cond: cond_expr,
            then_body: {
                let mut body = t_pre;
                body.push(stmt_assign(Expr::ident(temp.clone()), t_expr));
                body
            },
            else_body: Some(Box::new(ElseBranch::Block({
                let mut body = f_pre;
                body.push(stmt_assign(Expr::ident(temp.clone()), f_expr));
                body
            }))),
        });
        Expr::ident(temp)
    }

    fn transform_sequence(&mut self, seq: &'a SequenceExpression<'a>) -> Expr {
        if seq.expressions.is_empty() {
            return Expr::Nil;
        }
        let last = seq.expressions.len() - 1;
        for (i, expr) in seq.expressions.iter().enumerate() {
            if i == last {
                return self.transform_expression(expr);
            }
            let (pre, value) = self.capture(|ctx| ctx.transform_expression(expr));
            self.add_preceding_all(pre);
            if !matches!(
                value,
                Expr::Nil
                    | Expr::True
                    | Expr::False
                    | Expr::Number(_)
                    | Expr::String(_)
                    | Expr::Ident(_)
            ) {
                self.add_preceding(stmt_expr_side_effect(value));
            }
        }
        Expr::Nil
    }

    // -----------------------------------------------------------------------
    // Calls and member access
    // -----------------------------------------------------------------------

    fn transform_call(&mut self, call: &'a CallExpression<'a>) -> Expr {
        if call.optional {
            // `fn?.(...)` without ChainExpression wrapper (defensive).
            return self.transform_optional_call_direct(call);
        }
        if let Expression::Identifier(id) = &call.callee {
            if id.name == "import" {
                self.use_feature("Promise");
            }
        }

        // Language extension calls (LuaTableGet, LuaAddition, ...).
        if let Some((kind, _)) = self.extension_kind_of_callee(&call.callee) {
            if let Some(expr) = self.transform_extension_call(call, &kind) {
                return expr;
            }
        }

        // User-defined or builtin builtins first.
        if let Some(expr) = self.try_transform_builtin_call(call) {
            return expr;
        }

        match &call.callee {
            Expression::StaticMemberExpression(member) => {
                if let Some(expr) = self.try_transform_builtin_member_call(call, member) {
                    return expr;
                }
                if matches!(member.object, Expression::Super(_)) {
                    // super.method(args) -> Base.prototype.method(self, args)
                    let base = self.transform_super_expr();
                    let args = self.transform_arguments_with_prefix(
                        vec![Expr::ident("self")],
                        &call.arguments,
                    );
                    let raw = member.property.name.to_string();
                    let name = self.custom_property_names.get(&raw).cloned().unwrap_or(raw);
                    let func = Expr::field(base, &name);
                    return Expr::call(func, args);
                }
                self.transform_method_or_property_call(call, member, false, None)
            }
            Expression::ComputedMemberExpression(member) => {
                if matches!(member.object, Expression::Super(_)) {
                    let base = self.transform_super_expr();
                    let key = self.transform_expression(&member.expression);
                    let args = self.transform_arguments_with_prefix(
                        vec![Expr::ident("self")],
                        &call.arguments,
                    );
                    let func = Expr::index(base, key);
                    return Expr::call(func, args);
                }
                // Check const enum element access not callable; generic.
                self.transform_element_call(call, member)
            }
            Expression::Super(_) => {
                // super(args) constructor call.
                let base = self.transform_super_expr();
                let ctor = Expr::field(base, "____constructor");
                let args = self
                    .transform_arguments_with_prefix(vec![Expr::ident("self")], &call.arguments);
                Expr::call(ctor, args)
            }
            Expression::Identifier(id) => {
                let name = id.name.as_str();
                // Builtin globals.
                if let Some(expr) = self.try_transform_global_call(call, name) {
                    return expr;
                }
                let ty = self.lookup_type(name);
                let self_void = ty
                    .function_self_void()
                    .unwrap_or(self.default_call_is_void());
                let params = ty.function_params();
                let args =
                    self.transform_arguments_with_expected(&call.arguments, params.as_deref());
                let mut full_args = Vec::new();
                if !self_void {
                    full_args.push(self.call_context_expr());
                }
                full_args.extend(args);
                let func = self.transform_identifier(name);
                Expr::call(func, full_args)
            }
            _ => {
                let (callee_pre, callee) =
                    self.capture(|ctx| ctx.transform_expression(&call.callee));
                let callee_ty = self.infer_expr_ty(&call.callee);
                let callee_void = callee_ty
                    .function_self_void()
                    .unwrap_or(self.default_call_is_void());
                let params = callee_ty.function_params();
                let args =
                    self.transform_arguments_with_expected(&call.arguments, params.as_deref());
                self.add_preceding_all(callee_pre);
                let mut full_args = Vec::new();
                if !callee_void {
                    full_args.push(self.call_context_expr());
                }
                full_args.extend(args);
                Expr::call(callee, full_args)
            }
        }
    }

    fn default_call_is_void(&self) -> bool {
        self.file_no_self || self.options.no_implicit_self
    }

    pub fn call_context_expr(&self) -> Expr {
        if self.options.strict {
            Expr::Nil
        } else {
            Expr::ident("_G")
        }
    }

    fn transform_optional_call_direct(&mut self, call: &'a CallExpression<'a>) -> Expr {
        // Wrap into an optional call step manually.
        let callee_ty = self.infer_expr_ty(&call.callee);
        let callee_self_void = callee_ty
            .function_self_void()
            .unwrap_or(self.default_call_is_void());
        let callee = self.transform_expression(&call.callee);
        let callee = self.move_to_temp(callee, "fn", false);
        let result = self.temp_name("opt_result");
        self.add_preceding(stmt_local(result.clone(), None));
        let (body, call_expr) = self.capture(|ctx| {
            let args = ctx.transform_arguments(&call.arguments);
            let mut full = Vec::new();
            if !callee_self_void {
                full.push(ctx.call_context_expr());
            }
            full.extend(args);
            Expr::call(callee.clone(), full)
        });
        let mut then_body = body;
        then_body.push(stmt_assign(Expr::ident(result.clone()), call_expr));
        self.add_preceding(Stmt::If {
            cond: Expr::binary(callee, BinaryOp::Neq, Expr::Nil),
            then_body,
            else_body: None,
        });
        Expr::ident(result)
    }

    fn transform_method_or_property_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a StaticMemberExpression<'a>,
        _optional: bool,
        context: Option<Expr>,
    ) -> Expr {
        let raw_name = member.property.name.to_string();
        let name = self
            .custom_property_names
            .get(&raw_name)
            .cloned()
            .unwrap_or(raw_name);
        let is_static = self
            .infer_expr_ty(&call.callee)
            .function_self_void()
            == Some(true);
        if is_static && context.is_none() {
            let (arg_pre, args) = self.capture(|ctx| ctx.transform_arguments(&call.arguments));
            let (recv_pre, receiver) =
                self.capture(|ctx| ctx.transform_expression(&member.object));
            self.add_preceding_all(recv_pre);
            self.add_preceding_all(arg_pre);
            let func = Expr::index(receiver, Expr::String(name));
            return Expr::call(func, args);
        }
        // If receiver is evaluated multiple times or args have preceding statements,
        // cache the receiver in a temp.
        let args_pre_result = self.capture(|ctx| ctx.transform_arguments(&call.arguments));
        let (arg_pre, args) = args_pre_result;

        if self.is_valid_lua_identifier_for_call(&name) && arg_pre.is_empty() {
            let (recv_pre, receiver) = self.capture(|ctx| ctx.transform_expression(&member.object));
            self.add_preceding_all(recv_pre);
            if let Some(ctx_expr) = context {
                let mut full = vec![ctx_expr];
                full.extend(args);
                let _ = receiver;
                // Unreachable in current usage.
                return Expr::Nil;
            }
            return Expr::method_call(receiver, &name, args);
        }

        // Element-like call: cache receiver into temp.
        let (recv_pre, receiver) = self.capture(|ctx| ctx.transform_expression(&member.object));
        self.add_preceding_all(recv_pre);
        let receiver_temp = self.move_to_temp(receiver, "self", false);
        let index = Expr::index(receiver_temp.clone(), Expr::String(name));
        self.add_preceding_all(arg_pre);
        let index = if args.is_empty() {
            index
        } else {
            self.move_to_temp(index, "method", false)
        };
        let mut full = vec![receiver_temp];
        full.extend(args);
        Expr::call(index, full)
    }

    fn transform_element_call(
        &mut self,
        call: &'a CallExpression<'a>,
        member: &'a ComputedMemberExpression<'a>,
    ) -> Expr {
        let is_static = self
            .infer_expr_ty(&call.callee)
            .function_self_void()
            == Some(true);
        if is_static {
            let (recv_pre, receiver) =
                self.capture(|ctx| ctx.transform_expression(&member.object));
            let (key_pre, mut key) =
                self.capture(|ctx| ctx.transform_expression(&member.expression));
            let obj_ty = self.infer_expr_ty(&member.object);
            if self.is_array_index(&obj_ty, &member.expression) {
                key = self.add_one(key);
            }
            let (arg_pre, args) = self.capture(|ctx| ctx.transform_arguments(&call.arguments));
            self.add_preceding_all(recv_pre);
            self.add_preceding_all(key_pre);
            self.add_preceding_all(arg_pre);
            return Expr::call(Expr::index(receiver, key), args);
        }
        let (recv_pre, receiver) = self.capture(|ctx| ctx.transform_expression(&member.object));
        let (key_pre, mut key) = self.capture(|ctx| ctx.transform_expression(&member.expression));
        let obj_ty = self.infer_expr_ty(&member.object);
        if self.is_array_index(&obj_ty, &member.expression) {
            key = self.add_one(key);
        }
        let (arg_pre, args) = self.capture(|ctx| ctx.transform_arguments(&call.arguments));
        self.add_preceding_all(recv_pre);
        let receiver_temp = self.move_to_temp(receiver, "self", false);
        self.add_preceding_all(key_pre);
        self.add_preceding_all(arg_pre);
        let index = Expr::index(receiver_temp.clone(), key);
        let mut full = vec![receiver_temp];
        full.extend(args);
        Expr::call(index, full)
    }

    fn is_valid_lua_identifier_for_call(&self, name: &str) -> bool {
        crate::printer::is_valid_lua_ident(name) && !crate::printer::is_lua_keyword(name)
    }

    pub fn transform_arguments(&mut self, args: &'a [Argument<'a>]) -> Vec<Expr> {
        self.transform_arguments_with_expected(args, None)
    }

    pub fn transform_arguments_with_expected(
        &mut self,
        args: &'a [Argument<'a>],
        expected_params: Option<&[Ty]>,
    ) -> Vec<Expr> {
        let has_spread = args.iter().any(|a| matches!(a, Argument::SpreadElement(_)));
        if !has_spread {
            let mut results = Vec::new();
            let mut pres: Vec<Vec<Stmt>> = Vec::new();
            for (index, arg) in args.iter().enumerate() {
                let expr = arg.as_expression().unwrap();
                let expected_ty = expected_params.and_then(|params| params.get(index));
                let self_void = expected_ty.and_then(|ty| ty.function_self_void());
                let (pre, value) = self.capture(|ctx| {
                    ctx.transform_expression_with_context(expr, self_void, expected_ty)
                });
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
            return results;
        }

        // Spreads: build a sparse array and expand it at the call site.
        self.use_feature("SparseArrayNew");
        self.use_feature("SparseArrayPush");
        self.use_feature("SparseArraySpread");
        let temp = self.temp_name("args");
        self.add_preceding(stmt_local(
            temp.clone(),
            Some(Expr::call_name("__TS__SparseArrayNew", vec![])),
        ));
        for (index, arg) in args.iter().enumerate() {
            match arg {
                Argument::SpreadElement(spread) => {
                    let (pre, value) =
                        self.capture(|ctx| ctx.transform_expression(&spread.argument));
                    self.add_preceding_all(pre);
                    let value = self.spread_expr(value);
                    self.add_preceding(stmt_expr(Expr::call_name(
                        "__TS__SparseArrayPush",
                        vec![Expr::ident(temp.clone()), value],
                    )));
                }
                other => {
                    if let Some(expr) = other.as_expression() {
                        let expected_ty = expected_params.and_then(|params| params.get(index));
                        let self_void = expected_ty.and_then(|ty| ty.function_self_void());
                        let (pre, value) = self.capture(|ctx| {
                            ctx.transform_expression_with_context(expr, self_void, expected_ty)
                        });
                        self.add_preceding_all(pre);
                        self.add_preceding(stmt_expr(Expr::call_name(
                            "__TS__SparseArrayPush",
                            vec![Expr::ident(temp.clone()), value],
                        )));
                    }
                }
            }
        }
        vec![Expr::call_name(
            "__TS__SparseArraySpread",
            vec![Expr::ident(temp)],
        )]
    }

    fn transform_arguments_with_prefix(
        &mut self,
        prefix: Vec<Expr>,
        args: &'a [Argument<'a>],
    ) -> Vec<Expr> {
        let mut values = prefix;
        values.extend(self.transform_arguments(args));
        values
    }

    fn transform_new(&mut self, new: &'a NewExpression<'a>) -> Expr {
        if let Expression::Identifier(id) = &new.callee {
            if matches!(id.name.as_str(), "LuaTable" | "LuaMap" | "LuaSet") {
                return Expr::table(vec![]);
            }
        }
        if let Some((kind, _)) = self.extension_kind_of_callee(&new.callee) {
            if kind == "LuaTableConstructor" {
                return Expr::table(vec![]);
            }
        }
        // Builtin constructors.
        if let Expression::Identifier(id) = &new.callee {
            match id.name.as_str() {
                "Array" => {
                    if new.arguments.is_empty() {
                        return Expr::table(vec![]);
                    }
                    if new.arguments.len() == 1 {
                        if let Some(arg) = new.arguments[0].as_expression() {
                            if matches!(self.infer_expr_ty(arg), Ty::Number) {
                                return Expr::table(vec![]);
                            }
                        }
                    }
                    let args = self.transform_arguments(&new.arguments);
                    return Expr::positional(args);
                }
                "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError"
                | "URIError" => {
                    self.use_feature("Error");
                    let callee = Expr::ident(id.name.to_string());
                    let args = self.transform_arguments(&new.arguments);
                    return self.lualib_call("New", {
                        let mut a = vec![callee];
                        a.extend(args);
                        a
                    });
                }
                "Map" | "WeakMap" => {
                    self.use_feature(if id.name == "Map" { "Map" } else { "WeakMap" });
                    let callee = Expr::ident(id.name.to_string());
                    let args = self.transform_arguments(&new.arguments);
                    return self.lualib_call("New", {
                        let mut a = vec![callee];
                        a.extend(args);
                        a
                    });
                }
                "Set" | "WeakSet" => {
                    self.use_feature(if id.name == "Set" { "Set" } else { "WeakSet" });
                    let callee = Expr::ident(id.name.to_string());
                    let args = self.transform_arguments(&new.arguments);
                    return self.lualib_call("New", {
                        let mut a = vec![callee];
                        a.extend(args);
                        a
                    });
                }
                "Promise" => {
                    self.use_feature("Promise");
                    let callee = Expr::ident("__TS__Promise");
                    let args = self.transform_arguments(&new.arguments);
                    return self.lualib_call("New", {
                        let mut a = vec![callee];
                        a.extend(args);
                        a
                    });
                }
                _ => {}
            }
        }

        let (callee_pre, callee) = self.capture(|ctx| ctx.transform_expression(&new.callee));
        let args = self.transform_arguments(&new.arguments);
        self.add_preceding_all(callee_pre);
        let mut full = vec![callee];
        full.extend(args);
        self.lualib_call("New", full)
    }

    // -----------------------------------------------------------------------
    // Member access
    // -----------------------------------------------------------------------

    fn transform_static_member(
        &mut self,
        member: &'a StaticMemberExpression<'a>,
        this_capture: Option<Expr>,
    ) -> (Expr, Option<Expr>) {
        let raw_name = member.property.name.to_string();
        let name = raw_name.clone();
        let access_name = self
            .custom_property_names
            .get(&raw_name)
            .cloned()
            .unwrap_or_else(|| raw_name.clone());
        // const enum inline access
        if let Expression::Identifier(id) = &member.object {
            if let Some(values) = self.const_enums.get(id.name.as_str()) {
                if let Some(value) = values.get(&name) {
                    return (enum_value_expr(value), None);
                }
            }
            if self.compile_members_only_enums.contains(id.name.as_str()) {
                return (self.transform_identifier(&name), None);
            }
            if let Some(expr) = self.try_transform_builtin_property(member) {
                return (expr, None);
            }
        }
        if matches!(member.object, Expression::Super(_)) {
            let base = self.transform_super_expr();
            let class_name = self.class_stack.last().map(|c| c.local_name.clone());
            let is_accessor = class_name
                .as_ref()
                .is_some_and(|c| self.class_accessor_has(c, &raw_name));
            if is_accessor {
                let get = self.lualib_call(
                    "DescriptorGet",
                    vec![Expr::ident("self"), base, Expr::String(access_name.clone())],
                );
                return (get, None);
            }
            let access = Expr::index(base, Expr::String(access_name));
            return (access, None);
        }
        let obj_ty = self.infer_expr_ty(&member.object);
        if let Some(expr) = self.try_transform_typed_property(&member.object, &name, &obj_ty) {
            return (expr, None);
        }
        let table = self.transform_expression(&member.object);
        if let Some(capture) = this_capture {
            let this_value = self.capture_this_value(table, capture);
            let expression = Expr::index(this_value.clone(), Expr::String(access_name));
            return (expression, Some(this_value));
        }
        (Expr::index(table, Expr::String(access_name)), None)
    }

    fn transform_computed_member(
        &mut self,
        member: &'a ComputedMemberExpression<'a>,
        this_capture: Option<Expr>,
    ) -> (Expr, Option<Expr>) {
        // const enum element access
        if let Expression::Identifier(id) = &member.object {
            if let Some(values) = self.const_enums.get(id.name.as_str()) {
                if let Expression::StringLiteral(key) = &member.expression {
                    if let Some(value) = values.get(key.value.as_str()) {
                        return (enum_value_expr(value), None);
                    }
                }
            }
        }
        let obj_ty = self.infer_expr_ty(&member.object);
        let index_is_num = self.infer_expr_ty(&member.expression).is_number();
        let (table_pre, table) = self.capture(|ctx| ctx.transform_expression(&member.object));
        let (key_pre, mut key) = self.capture(|ctx| ctx.transform_expression(&member.expression));
        self.add_preceding_all(table_pre);
        if !key_pre.is_empty() {
            // preserve evaluation order
            let table = self.move_to_temp(table, "obj", false);
            self.add_preceding_all(key_pre);
            if self.is_array_index(&obj_ty, &member.expression) {
                key = self.add_one(key);
            }
            if obj_ty.is_string() && index_is_num {
                let access = self.lualib_call("StringAccess", vec![table, key]);
                return (access, None);
            }
            if let Some(capture) = this_capture {
                let table = self.capture_this_value(table, capture);
                let expression = Expr::index(table.clone(), key);
                return (expression, Some(table));
            }
            return (Expr::index(table, key), None);
        }
        if self.is_array_index(&obj_ty, &member.expression) {
            key = self.add_one(key);
        }
        if obj_ty.is_string() && index_is_num {
            let access = self.lualib_call("StringAccess", vec![table, key]);
            return (access, None);
        }
        if let Some(capture) = this_capture {
            let this_value = self.capture_this_value(table, capture);
            let expression = Expr::index(this_value.clone(), key);
            return (expression, Some(this_value));
        }
        (Expr::index(table, key), None)
    }

    fn capture_this_value(&mut self, table: Expr, capture: Expr) -> Expr {
        if matches!(table, Expr::Ident(_) | Expr::Table(_) | Expr::Function(_)) {
            table
        } else {
            let temp = capture;
            self.add_preceding(stmt_assign(temp.clone(), table));
            temp
        }
    }

    pub fn move_to_temp(&mut self, expr: Expr, hint: &str, force: bool) -> Expr {
        if !force && is_stable_expr(&expr) {
            return expr;
        }
        let temp = self.temp_name(hint);
        self.add_preceding(stmt_local(temp.clone(), Some(expr)));
        Expr::ident(temp)
    }

    pub fn is_stable(expr: &Expr) -> bool {
        is_stable_expr(expr)
    }

    // -----------------------------------------------------------------------
    // Chain / optional chaining
    // -----------------------------------------------------------------------

    fn transform_chain(&mut self, chain: &'a ChainExpression<'a>) -> Expr {
        self.transform_chain_inner(chain, false)
    }

    fn transform_chain_inner(&mut self, chain: &'a ChainExpression<'a>, is_delete: bool) -> Expr {
        fn collect_expr<'a>(
            node: &'a Expression<'a>,
            steps: &mut Vec<ChainStep<'a>>,
        ) -> &'a Expression<'a> {
            match node {
                Expression::CallExpression(call) => {
                    let base = collect_expr(&call.callee, steps);
                    if call.optional {
                        steps.push(ChainStep::OptionalCall {
                            args: &call.arguments,
                        });
                    } else {
                        steps.push(ChainStep::Call {
                            args: &call.arguments,
                        });
                    }
                    base
                }
                Expression::StaticMemberExpression(m) => {
                    let base = collect_expr(&m.object, steps);
                    steps.push(ChainStep::Prop {
                        name: m.property.name.to_string(),
                        optional: m.optional,
                        private: false,
                    });
                    base
                }
                Expression::PrivateFieldExpression(m) => {
                    let base = collect_expr(&m.object, steps);
                    steps.push(ChainStep::Prop {
                        name: format!("____private_{}", m.field.name),
                        optional: m.optional,
                        private: true,
                    });
                    base
                }
                Expression::ComputedMemberExpression(m) => {
                    let base = collect_expr(&m.object, steps);
                    steps.push(ChainStep::Elem {
                        index: &m.expression,
                        optional: m.optional,
                    });
                    base
                }
                Expression::TSNonNullExpression(e) => collect_expr(&e.expression, steps),
                Expression::ParenthesizedExpression(_) => node,
                _ => node,
            }
        }

        let mut steps: Vec<ChainStep<'a>> = Vec::new();
        let base = match &chain.expression {
            ChainElement::CallExpression(call) => {
                let base = collect_expr(&call.callee, &mut steps);
                if call.optional {
                    steps.push(ChainStep::OptionalCall {
                        args: &call.arguments,
                    });
                } else {
                    steps.push(ChainStep::Call {
                        args: &call.arguments,
                    });
                }
                base
            }
            ChainElement::StaticMemberExpression(m) => {
                let base = collect_expr(&m.object, &mut steps);
                steps.push(ChainStep::Prop {
                    name: m.property.name.to_string(),
                    optional: m.optional,
                    private: false,
                });
                base
            }
            ChainElement::PrivateFieldExpression(m) => {
                let base = collect_expr(&m.object, &mut steps);
                steps.push(ChainStep::Prop {
                    name: format!("____private_{}", m.field.name),
                    optional: m.optional,
                    private: true,
                });
                base
            }
            ChainElement::ComputedMemberExpression(m) => {
                let base = collect_expr(&m.object, &mut steps);
                steps.push(ChainStep::Elem {
                    index: &m.expression,
                    optional: m.optional,
                });
                base
            }
            ChainElement::TSNonNullExpression(e) => collect_expr(&e.expression, &mut steps),
        };

        let base_ty = self.infer_expr_ty(base);
        let (base_pre, base_expr) = self.capture(|ctx| ctx.transform_expression(base));
        self.add_preceding_all(base_pre);
        let state = ChainState {
            value: base_expr,
            receiver: None,
            method: None,
            value_ty: base_ty,
            receiver_ty: Ty::Unknown,
            delete_key: None,
        };
        self.lower_chain(state, &steps, is_delete)
    }

    fn chain_property_access(
        &mut self,
        object: Expr,
        object_ty: &Ty,
        raw_name: &str,
    ) -> (Expr, Ty, String) {
        let access_name = self
            .custom_property_names
            .get(raw_name)
            .cloned()
            .unwrap_or_else(|| raw_name.to_string());
        if raw_name == "length" && (object_ty.is_string() || object_ty.is_array()) {
            return (Expr::unary(UnaryOp::Len, object), Ty::Number, access_name);
        }
        let ty = match object_ty.strip_nullish() {
            Ty::Map(_, _) | Ty::Set(_) if raw_name == "size" => Ty::Number,
            Ty::ObjectProps(props) => props.get(raw_name).cloned().unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        };
        (
            Expr::index(object, Expr::String(access_name.clone())),
            ty,
            access_name,
        )
    }

    fn chain_elem_access(
        &mut self,
        object: Expr,
        key: Expr,
        object_ty: &Ty,
        index_ast: &'a Expression<'a>,
    ) -> (Expr, Ty, Expr) {
        let mut key = key;
        let index_is_num = self.infer_expr_ty(index_ast).is_number();
        if object_ty.is_array() && index_is_num {
            key = self.add_one(key);
        }
        let ty = if let Ty::Tuple(elems) = object_ty.strip_nullish() {
            if let Expression::NumericLiteral(n) = index_ast {
                elems.get(n.value as usize).cloned().unwrap_or(Ty::Unknown)
            } else {
                elems.first().cloned().unwrap_or(Ty::Unknown)
            }
        } else if object_ty.is_array() {
            object_ty.element_type()
        } else if object_ty.is_string() {
            Ty::String
        } else if let Ty::ObjectProps(props) = object_ty.strip_nullish() {
            if let Expression::StringLiteral(s) = index_ast {
                props.get(s.value.as_str()).cloned().unwrap_or(Ty::Unknown)
            } else {
                Ty::Unknown
            }
        } else {
            Ty::Unknown
        };
        let access = if object_ty.is_string() && index_is_num {
            let access = self.lualib_call("StringAccess", vec![object, key.clone()]);
            return (access, ty, key);
        } else {
            Expr::index(object, key.clone())
        };
        (access, ty, key)
    }

    fn lower_chain(
        &mut self,
        mut state: ChainState,
        steps: &[ChainStep<'a>],
        is_delete: bool,
    ) -> Expr {
        if steps.is_empty() {
            if is_delete {
                if let Some(recv) = state.receiver.clone() {
                    let key = if let Some(method) = state.method.clone() {
                        Some(Expr::String(method))
                    } else {
                        state.delete_key.clone()
                    };
                    if let Some(key) = key {
                        let call = self.lualib_call("Delete", vec![recv, key]);
                        self.add_preceding(stmt_expr(call));
                    }
                }
                return Expr::True;
            }
            return state.value;
        }
        match &steps[0] {
            ChainStep::Prop {
                name,
                optional,
                private: _,
            } => {
                if *optional {
                    let cur = self.move_to_temp(state.value, "opt", false);
                    let result = self.temp_name("opt_result");
                    self.add_preceding(stmt_local(result.clone(), None));
                    let value_ty = state.value_ty.clone();
                    let (mut body, tail) = self.capture(|ctx| {
                        let (next, next_ty, method_name) =
                            ctx.chain_property_access(cur.clone(), &value_ty, name);
                        let new_state = ChainState {
                            value: next,
                            receiver: Some(cur.clone()),
                            method: Some(method_name),
                            value_ty: next_ty,
                            receiver_ty: value_ty,
                            delete_key: None,
                        };
                        ctx.lower_chain(new_state, &steps[1..], is_delete)
                    });
                    body.push(stmt_assign(Expr::ident(result.clone()), tail));
                    self.add_preceding(Stmt::If {
                        cond: Expr::binary(cur, BinaryOp::Neq, Expr::Nil),
                        then_body: body,
                        else_body: None,
                    });
                    Expr::ident(result)
                } else {
                    let old_value = state.value;
                    let old_ty = state.value_ty;
                    let old_value = if matches!(
                        old_value,
                        Expr::Ident(_) | Expr::Table(_) | Expr::Function(_)
                    ) {
                        old_value
                    } else {
                        self.move_to_temp(old_value, "opt_obj", false)
                    };
                    let (next, next_ty, method_name) =
                        self.chain_property_access(old_value.clone(), &old_ty, name);
                    state.value = next;
                    state.value_ty = next_ty;
                    state.receiver = Some(old_value);
                    state.receiver_ty = old_ty;
                    state.method = Some(method_name);
                    state.delete_key = None;
                    self.lower_chain(state, &steps[1..], is_delete)
                }
            }
            ChainStep::Elem { index, optional } => {
                if *optional {
                    let cur = self.move_to_temp(state.value, "opt", false);
                    let result = self.temp_name("opt_result");
                    self.add_preceding(stmt_local(result.clone(), None));
                    let value_ty = state.value_ty.clone();
                    let (mut body, tail) = self.capture(|ctx| {
                        let key = ctx.transform_expression(index);
                        let (next, next_ty, key) =
                            ctx.chain_elem_access(cur.clone(), key, &value_ty, index);
                        let new_state = ChainState {
                            value: next,
                            receiver: Some(cur.clone()),
                            method: None,
                            value_ty: next_ty,
                            receiver_ty: value_ty,
                            delete_key: Some(key),
                        };
                        ctx.lower_chain(new_state, &steps[1..], is_delete)
                    });
                    body.push(stmt_assign(Expr::ident(result.clone()), tail));
                    self.add_preceding(Stmt::If {
                        cond: Expr::binary(cur, BinaryOp::Neq, Expr::Nil),
                        then_body: body,
                        else_body: None,
                    });
                    Expr::ident(result)
                } else {
                    let old_value = state.value;
                    let old_ty = state.value_ty;
                    let old_value = if matches!(
                        old_value,
                        Expr::Ident(_) | Expr::Table(_) | Expr::Function(_)
                    ) {
                        old_value
                    } else {
                        self.move_to_temp(old_value, "opt_obj", false)
                    };
                    let key = self.transform_expression(index);
                    let (next, next_ty, key) =
                        self.chain_elem_access(old_value.clone(), key, &old_ty, index);
                    state.value = next;
                    state.value_ty = next_ty;
                    state.receiver = Some(old_value);
                    state.receiver_ty = old_ty;
                    state.method = None;
                    state.delete_key = Some(key);
                    self.lower_chain(state, &steps[1..], is_delete)
                }
            }
            ChainStep::Call { args } => {
                let call = self.build_chain_call_with_args(&state, args);
                let new_ty = call.1;
                state = ChainState {
                    value: call.0,
                    receiver: None,
                    method: None,
                    value_ty: new_ty,
                    receiver_ty: Ty::Unknown,
                    delete_key: None,
                };
                self.lower_chain(state, &steps[1..], is_delete)
            }
            ChainStep::OptionalCall { args } => {
                // Known builtin methods on primitives/arrays always exist, so they
                // can be lowered directly without a nil check.
                if let (Some(method), Some(_receiver)) = (&state.method, &state.receiver) {
                    let rty = state.receiver_ty.strip_nullish();
                    if matches!(
                        rty,
                        Ty::String | Ty::Array(_) | Ty::Tuple(_) | Ty::Number | Ty::Function(_)
                    ) && is_supported_builtin_method(&rty, method)
                    {
                        let call = self.build_chain_call_with_args(&state, args);
                        let new_ty = call.1;
                        state = ChainState {
                            value: call.0,
                            receiver: None,
                            method: None,
                            value_ty: new_ty,
                            receiver_ty: Ty::Unknown,
                            delete_key: None,
                        };
                        return self.lower_chain(state, &steps[1..], is_delete);
                    }
                }
                let callee = self.move_to_temp(state.value.clone(), "opt_fn", false);
                let result = self.temp_name("opt_result");
                self.add_preceding(stmt_local(result.clone(), None));
                let receiver = state.receiver.take();
                let method = state.method.take();
                let receiver_ty = state.receiver_ty.clone();
                let value_ty = state.value_ty.clone();
                let (mut body, tail) = self.capture(|ctx| {
                    let args_exprs = ctx.transform_arguments(args);
                    let call_state = ChainState {
                        value: callee.clone(),
                        receiver,
                        method,
                        value_ty,
                        receiver_ty,
                        delete_key: None,
                    };
                    let (call, call_ty) = ctx.build_chain_call_and_ty(&call_state, args_exprs);
                    let new_state = ChainState {
                        value: call,
                        receiver: None,
                        method: None,
                        value_ty: call_ty,
                        receiver_ty: Ty::Unknown,
                        delete_key: None,
                    };
                    ctx.lower_chain(new_state, &steps[1..], is_delete)
                });
                body.push(stmt_assign(Expr::ident(result.clone()), tail));
                self.add_preceding(Stmt::If {
                    cond: Expr::binary(callee.clone(), BinaryOp::Neq, Expr::Nil),
                    then_body: body,
                    else_body: None,
                });
                Expr::ident(result)
            }
        }
    }

    fn build_chain_call_with_args(
        &mut self,
        state: &ChainState,
        args: &'a [Argument<'a>],
    ) -> (Expr, Ty) {
        // Builtin methods on primitive/collection values.
        if let (Some(method), Some(receiver)) = (&state.method, &state.receiver) {
            let rty = state.receiver_ty.clone();
            if matches!(
                rty.strip_nullish(),
                Ty::String | Ty::Array(_) | Ty::Tuple(_) | Ty::Number | Ty::Function(_)
            ) {
                let mut hints: Vec<(usize, Vec<Ty>)> = Vec::new();
                if rty.is_array() {
                    let elem_ty = rty.element_type();
                    let array_ty = Ty::Array(Box::new(elem_ty.clone()));
                    match method.as_str() {
                        "map" | "filter" | "forEach" | "find" | "findIndex" | "some" | "every"
                        | "flatMap" => {
                            hints.push((0, vec![elem_ty.clone(), Ty::Number, array_ty.clone()]));
                        }
                        "sort" => hints.push((0, vec![elem_ty.clone(), elem_ty])),
                        "reduce" | "reduceRight" => {
                            let acc_ty = args
                                .get(1)
                                .and_then(|a| a.as_expression())
                                .map(|e| self.infer_expr_ty(e))
                                .filter(|t| !matches!(t, Ty::Unknown))
                                .unwrap_or_else(|| rty.element_type());
                            hints.push((0, vec![acc_ty, rty.element_type(), Ty::Number, array_ty]));
                        }
                        _ => {}
                    }
                }
                let (arg_pre, args_exprs) =
                    self.capture(|ctx| ctx.transform_custom_args_with_hints(args, &hints));
                self.add_preceding_all(arg_pre);
                if let Some(expr) = self.transform_builtin_method_values(
                    &rty,
                    method,
                    receiver.clone(),
                    args_exprs.clone(),
                ) {
                    let ret = self.builtin_method_return_ty(&rty, method);
                    return (expr, ret);
                }
                // Fall through to generic call with already transformed args.
                let call = self.build_generic_chain_call(state, args_exprs);
                return (call, Ty::Unknown);
            }
            if let Ty::Promise(inner) = rty.strip_nullish() {
                let hints: Vec<(usize, Vec<Ty>)> = match method.as_str() {
                    "then" => vec![(0, vec![inner.as_ref().clone()]), (1, vec![Ty::Unknown])],
                    "catch" => vec![(0, vec![Ty::Unknown])],
                    _ => vec![],
                };
                let (arg_pre, args_exprs) =
                    self.capture(|ctx| ctx.transform_custom_args_with_hints(args, &hints));
                self.add_preceding_all(arg_pre);
                let call = self.build_generic_chain_call(state, args_exprs);
                let ret = self.builtin_method_return_ty(&rty, method);
                return (call, ret);
            }
        }
        let args_exprs = self.transform_arguments(args);
        let call = self.build_generic_chain_call(state, args_exprs);
        (call, Ty::Unknown)
    }

    fn build_chain_call_and_ty(&mut self, state: &ChainState, args: Vec<Expr>) -> (Expr, Ty) {
        if let (Some(method), Some(receiver)) = (&state.method, &state.receiver) {
            let rty = state.receiver_ty.clone();
            if matches!(
                rty.strip_nullish(),
                Ty::String | Ty::Array(_) | Ty::Tuple(_) | Ty::Number | Ty::Function(_)
            ) {
                if let Some(expr) = self.transform_builtin_method_values(
                    &rty,
                    method,
                    receiver.clone(),
                    args.clone(),
                ) {
                    let ret = self.builtin_method_return_ty(&rty, method);
                    return (expr, ret);
                }
            }
            if let Ty::Promise(_) = rty.strip_nullish() {
                let call = self.build_generic_chain_call(state, args);
                let ret = self.builtin_method_return_ty(&rty, method);
                return (call, ret);
            }
            let call = self.build_generic_chain_call(state, args);
            return (call, Ty::Unknown);
        }
        let call = self.build_generic_chain_call(state, args);
        (call, Ty::Unknown)
    }

    fn build_generic_chain_call(&self, state: &ChainState, args: Vec<Expr>) -> Expr {
        if let Some(method) = &state.method {
            if let Some(receiver) = &state.receiver {
                if state.value_ty.function_self_void() == Some(true) {
                    return Expr::call(state.value.clone(), args);
                }
                if self.is_valid_lua_identifier_for_call(method) {
                    return Expr::method_call(receiver.clone(), method, args);
                }
                let mut full = vec![receiver.clone()];
                full.extend(args);
                return Expr::call(state.value.clone(), full);
            }
        }
        if let Some(receiver) = &state.receiver {
            let mut full = vec![receiver.clone()];
            full.extend(args);
            return Expr::call(state.value.clone(), full);
        }
        let self_void = state
            .value_ty
            .function_self_void()
            .unwrap_or(self.default_call_is_void());
        let mut full = Vec::new();
        if !self_void {
            full.push(self.call_context_expr());
        }
        full.extend(args);
        Expr::call(state.value.clone(), full)
    }

    fn transform_tagged_template(&mut self, tagged: &'a TaggedTemplateExpression<'a>) -> Expr {
        let quasis = &tagged.quasi.quasis;
        let mut fields = Vec::new();
        for (i, quasi) in quasis.iter().enumerate() {
            let cooked = quasi
                .value
                .cooked
                .as_ref()
                .map(|c| c.to_string())
                .unwrap_or_else(|| quasi.value.raw.to_string());
            fields.push(TableField {
                key: Some(Expr::Number((i + 1) as f64)),
                value: Expr::String(cooked),
            });
        }
        let raw_fields = quasis
            .iter()
            .map(|q| TableField {
                key: None,
                value: Expr::String(q.value.raw.to_string()),
            })
            .collect();
        fields.push(TableField {
            key: Some(Expr::String("raw".to_string())),
            value: Expr::table(raw_fields),
        });
        let strings_obj = Expr::table(fields);
        let is_fn_literal = matches!(
            tagged.tag,
            Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)
        );
        if is_fn_literal {
            self.pending_param_types =
                Some(vec![Ty::Array(Box::new(Ty::String))]);
        }
        let (tag_pre, tag) = self.capture(|ctx| ctx.transform_expression(&tagged.tag));
        self.pending_param_types = None;
        self.add_preceding_all(tag_pre);
        let exprs = self.transform_expression_list(&tagged.quasi.expressions);
        let mut args = vec![strings_obj];
        args.extend(exprs);
        let use_self = self
            .infer_expr_ty(&tagged.tag)
            .function_self_void()
            .map(|v| !v)
            .unwrap_or(!self.default_call_is_void());
        if use_self {
            args.insert(0, self.call_context_expr());
        }
        Expr::call(tag, args)
    }

    pub fn transform_expression_list(&mut self, exprs: &'a [Expression<'a>]) -> Vec<Expr> {
        let mut results = Vec::new();
        let mut pres = Vec::new();
        for expr in exprs {
            let (pre, value) = self.capture(|ctx| ctx.transform_expression(expr));
            pres.push(pre);
            results.push(value);
        }
        let last_pre = pres.iter().rposition(|p| !p.is_empty());
        for i in 0..results.len() {
            self.add_preceding_all(std::mem::take(&mut pres[i]));
            if let Some(last) = last_pre {
                if i < last {
                    let old = results[i].clone();
                    results[i] = self.move_to_temp(old, "expr", false);
                }
            }
        }
        results
    }

    // -----------------------------------------------------------------------
    // Assignment / update expressions
    // -----------------------------------------------------------------------

    fn transform_assignment_expression(&mut self, assign: &'a AssignmentExpression<'a>) -> Expr {
        self.transform_assignment(assign, true).1
    }

    pub fn transform_assignment(
        &mut self,
        assign: &'a AssignmentExpression<'a>,
        expression_result: bool,
    ) -> (Vec<Stmt>, Expr) {
        // Destructuring assignment patterns.
        if matches!(
            &assign.left,
            AssignmentTarget::ArrayAssignmentTarget(_)
                | AssignmentTarget::ObjectAssignmentTarget(_)
        ) {
            let (pre, right) = self.capture(|ctx| ctx.transform_expression(&assign.right));
            self.add_preceding_all(pre);
            let right_temp = self.move_to_temp(right.clone(), "temp", true);
            let mut stmts = Vec::new();
            self.transform_destructuring_assignment_target(
                &assign.left,
                right_temp.clone(),
                &mut stmts,
            );
            self.add_preceding_all(stmts);
            return (Vec::new(), right_temp);
        }

        let target_ast = match &assign.left {
            AssignmentTarget::AssignmentTargetIdentifier(id) => {
                LeftTarget::Identifier(id.name.as_str())
            }
            AssignmentTarget::StaticMemberExpression(m) => LeftTarget::StaticMember {
                object: &m.object,
                name: m.property.name.as_str(),
            },
            AssignmentTarget::ComputedMemberExpression(m) => LeftTarget::ComputedMember {
                object: &m.object,
                index: &m.expression,
            },
            AssignmentTarget::PrivateFieldExpression(m) => LeftTarget::PrivateField {
                object: &m.object,
                name: m.field.name.as_str(),
            },
            AssignmentTarget::TSAsExpression(e) => {
                // Wrapped assignment target - fallback using expression conversion
                let _ = e;
                return (Vec::new(), self.transform_expression(&assign.right));
            }
            _ => return (Vec::new(), self.transform_expression(&assign.right)),
        };

        if assign.operator == AssignmentOperator::Assign {
            return self.transform_simple_assignment(target_ast, &assign.right, expression_result);
        }
        // Compound assignment.
        let binary_op = assign.operator.to_binary_operator();
        let logical = assign.operator.to_logical_operator();
        self.transform_compound_assignment(
            target_ast,
            &assign.right,
            binary_op,
            logical,
            false,
            expression_result,
        )
    }

    pub fn transform_assignment_statement(
        &mut self,
        assign: &'a AssignmentExpression<'a>,
    ) -> Vec<Stmt> {
        let (stmts, _) = self.transform_assignment(assign, false);
        stmts
    }

    fn transform_simple_assignment(
        &mut self,
        target: LeftTarget<'a>,
        right: &'a Expression<'a>,
        expression_result: bool,
    ) -> (Vec<Stmt>, Expr) {
        let expected_self_void = self.target_expected_self_void(&target);
        let expected_target_ty = self.target_expected_ty(&target);
        // Evaluate target reference components first (matching JS order).
        let mut target_parts = match &target {
            LeftTarget::Identifier(name) => TargetParts {
                pre: Vec::new(),
                target: TargetKind::Identifier(self.identifier_target_expr(name)),
            },
            LeftTarget::StaticMember { object, name } => {
                let ty = self.infer_expr_ty(object);
                if let Some(builtin) = self.try_assignment_builtin(object, name, ty.clone()) {
                    let (pre, right_val) = self.capture(|ctx| {
                        ctx.transform_expression_with_self_void(right, expected_self_void)
                    });
                    self.add_preceding_all(pre);
                    self.add_preceding(stmt_expr(Expr::call(builtin, vec![right_val.clone()])));
                    return (Vec::new(), right_val);
                }
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(object));
                TargetParts {
                    pre,
                    target: TargetKind::Member {
                        object: obj,
                        key: Expr::String(name.to_string()),
                        key_pre: Vec::new(),
                        is_array_length: ty.is_array() && *name == "length",
                        object_ast_ty: ty,
                    },
                }
            }
            LeftTarget::ComputedMember { object, index } => {
                let obj_ty = self.infer_expr_ty(object);
                let (opre, obj) = self.capture(|ctx| ctx.transform_expression(object));
                let (kpre, mut key) = self.capture(|ctx| ctx.transform_expression(index));
                if self.is_array_index(&obj_ty, index) {
                    key = self.add_one(key);
                }
                let is_len = obj_ty.is_array()
                    && matches!(index, Expression::StringLiteral(s) if s.value == "length");
                TargetParts {
                    pre: opre,
                    target: TargetKind::Member {
                        object: obj,
                        key,
                        key_pre: kpre,
                        is_array_length: is_len,
                        object_ast_ty: obj_ty,
                    },
                }
            }
            LeftTarget::PrivateField { object, name } => {
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(object));
                TargetParts {
                    pre,
                    target: TargetKind::Member {
                        object: obj,
                        key: Expr::String(format!("____private_{name}")),
                        key_pre: Vec::new(),
                        is_array_length: false,
                        object_ast_ty: Ty::Unknown,
                    },
                }
            }
        };

        // Super property assignment with accessor.
        if let LeftTarget::StaticMember { object, name } = &target {
            if matches!(object, Expression::Super(_)) {
                let class_name = self.class_stack.last().map(|c| c.local_name.clone());
                if class_name
                    .as_ref()
                    .is_some_and(|c| self.class_accessor_has(c, name))
                {
                    let base = self.transform_super_expr();
                    let (mut pre, mut right_val) = self.capture(|ctx| {
                        ctx.transform_expression_with_self_void(right, expected_self_void)
                    });
                    self.add_preceding_all(std::mem::take(&mut pre));
                    if expression_result && !is_stable_expr(&right_val) {
                        right_val = self.move_to_temp(right_val, "assigned", false);
                    }
                    let call = self.lualib_call(
                        "DescriptorSet",
                        vec![
                            Expr::ident("self"),
                            base,
                            Expr::String(name.to_string()),
                            right_val.clone(),
                        ],
                    );
                    self.add_preceding(stmt_expr(call));
                    return (
                        Vec::new(),
                        if expression_result {
                            right_val
                        } else {
                            Expr::Nil
                        },
                    );
                }
            }
        }

        self.add_preceding_all(std::mem::take(&mut target_parts.pre));

        // Transform right side, preserving order for member targets.
        let (mut right_pre, mut right_val) = self.capture(|ctx| {
            ctx.transform_expression_with_context(
                right,
                expected_self_void,
                expected_target_ty.as_ref(),
            )
        });
        let target_expr = match &mut target_parts.target {
            TargetKind::Identifier(expr) => {
                self.add_preceding_all(right_pre);
                expr.clone()
            }
            TargetKind::Member {
                object,
                key,
                key_pre,
                is_array_length,
                object_ast_ty,
            } => {
                if *is_array_length {
                    self.use_feature("ArraySetLength");
                    if !right_pre.is_empty() && !is_stable_expr(object) {
                        let old_obj = object.clone();
                        *object = self.move_to_temp(old_obj, "obj", false);
                    }
                    self.add_preceding_all(right_pre);
                    if expression_result && !is_stable_expr(&right_val) {
                        right_val = self.move_to_temp(right_val, "assigned", false);
                    }
                    let call = Expr::call_name(
                        "__TS__ArraySetLength",
                        vec![object.clone(), right_val.clone()],
                    );
                    self.add_preceding(stmt_expr(call));
                    return (
                        Vec::new(),
                        if expression_result {
                            right_val
                        } else {
                            Expr::Nil
                        },
                    );
                }
                let need_cache = !right_pre.is_empty() || !key_pre.is_empty();
                if need_cache {
                    let force = !is_stable_expr(object);
                    let old_obj = object.clone();
                    *object = self.move_to_temp(old_obj, "obj", force);
                }
                let kpre = std::mem::take(key_pre);
                self.add_preceding_all(kpre);
                if need_cache && !matches!(key, Expr::String(_)) {
                    let old_key = key.clone();
                    let key_force = !is_stable_expr(&old_key);
                    *key = self.move_to_temp(old_key, "key", key_force);
                }
                self.add_preceding_all(std::mem::take(&mut right_pre));
                let _ = object_ast_ty;
                Expr::index(object.clone(), key.clone())
            }
        };

        let result_value = if expression_result {
            match target_parts.target {
                TargetKind::Identifier(_) => target_expr.clone(),
                TargetKind::Member { .. } => {
                    if !is_stable_expr(&right_val) {
                        right_val = self.move_to_temp(right_val, "assigned", false);
                    }
                    right_val.clone()
                }
            }
        } else {
            Expr::Nil
        };

        self.add_preceding(stmt_assign(target_expr, right_val));
        // Update any export aliases for identifier assignments.
        if let LeftTarget::Identifier(name) = &target {
            let mut alias_updates = Vec::new();
            self.emit_alias_updates(name, &mut alias_updates);
            self.add_preceding_all(alias_updates);
        }
        (Vec::new(), result_value)
    }

    pub fn replace_assignment_statement(
        &mut self,
        assign: &'a AssignmentExpression<'a>,
    ) -> Vec<Stmt> {
        let before = std::mem::take(&mut self.preceding);
        let (stmts, _) = self.transform_assignment(assign, false);
        let mut all = before;
        all.extend(stmts);
        all.extend(std::mem::take(&mut self.preceding));
        all
    }

    fn target_expected_ty(&self, target: &LeftTarget<'a>) -> Option<Ty> {
        match target {
            LeftTarget::Identifier(name) => {
                let ty = self.lookup_type(name);
                if matches!(ty, Ty::Unknown | Ty::Any) {
                    None
                } else {
                    Some(ty)
                }
            }
            LeftTarget::StaticMember { object, name } => {
                ty_property_ty(&self.infer_expr_ty(object), name)
            }
            LeftTarget::ComputedMember { object, index } => {
                if let Expression::StringLiteral(s) = index {
                    ty_property_ty(&self.infer_expr_ty(object), s.value.as_str())
                } else {
                    None
                }
            }
            LeftTarget::PrivateField { .. } => None,
        }
    }

    fn target_expected_self_void(&self, target: &LeftTarget<'a>) -> Option<bool> {
        fn props_self_void(obj_ty: &Ty, name: &str) -> Option<bool> {
            match obj_ty.strip_nullish() {
                Ty::ObjectProps(props) => props.get(name).and_then(|ty| ty.function_self_void()),
                Ty::Union(types) => types
                    .iter()
                    .find_map(|ty| props_self_void(ty, name)),
                _ => None,
            }
        }
        match target {
            LeftTarget::Identifier(name) => self.lookup_type(name).function_self_void(),
            LeftTarget::StaticMember { object, name } => {
                props_self_void(&self.infer_expr_ty(object), name)
            }
            LeftTarget::ComputedMember { object, index } => {
                if let Expression::StringLiteral(s) = index {
                    props_self_void(&self.infer_expr_ty(object), s.value.as_str())
                } else {
                    None
                }
            }
            LeftTarget::PrivateField { .. } => None,
        }
    }

    fn identifier_target_expr(&self, name: &str) -> Expr {
        if let Some(info) = self.lookup_var(name) {
            if let Some(export_ref) = &info.export_ref {
                return export_ref.to_expr();
            }
            if let Some(lua_name) = &info.lua_name {
                return Expr::ident(lua_name.clone());
            }
        }
        Expr::ident(self.safe_name(name))
    }

    fn try_assignment_builtin(
        &mut self,
        _object: &'a Expression<'a>,
        _name: &str,
        _ty: Ty,
    ) -> Option<Expr> {
        None
    }

    fn transform_compound_assignment(
        &mut self,
        target: LeftTarget<'a>,
        right: &'a Expression<'a>,
        binary_op: Option<BinaryOperator>,
        logical_op: Option<LogicalOperator>,
        is_postfix_update: bool,
        expression_result: bool,
    ) -> (Vec<Stmt>, Expr) {
        // Materialize target object/key once, preserving evaluation order.
        let target_expr = match &target {
            LeftTarget::Identifier(name) => self.identifier_target_expr(name),
            LeftTarget::StaticMember { object, name } => {
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(object));
                self.add_preceding_all(pre);
                let force = !is_stable_expr(&obj);
                let obj = self.move_to_temp(obj, "obj", force);
                Expr::index(obj, Expr::String(name.to_string()))
            }
            LeftTarget::ComputedMember { object, index } => {
                let obj_ty = self.infer_expr_ty(object);
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(object));
                let (kpre, mut key) = self.capture(|ctx| ctx.transform_expression(index));
                self.add_preceding_all(pre);
                let obj_temp = self.move_to_temp(obj, "obj", true);
                self.add_preceding_all(kpre);
                if self.is_array_index(&obj_ty, index) {
                    key = self.add_one(key);
                }
                let key = self.move_to_temp(key, "key", true);
                Expr::index(obj_temp, key)
            }
            LeftTarget::PrivateField { object, name } => {
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(object));
                self.add_preceding_all(pre);
                let obj = self.move_to_temp(obj, "obj", true);
                Expr::index(obj, Expr::String(format!("____private_{name}")))
            }
        };

        let (right_pre, right_val) = self.capture(|ctx| ctx.transform_expression(right));

        if let Some(logical) = logical_op {
            let old_temp = self.temp_name("old");
            self.add_preceding(stmt_local(old_temp.clone(), Some(target_expr.clone())));
            let cond = match logical {
                LogicalOperator::Or => Expr::unary(UnaryOp::Not, Expr::ident(old_temp.clone())),
                LogicalOperator::And => Expr::ident(old_temp.clone()),
                LogicalOperator::Coalesce => {
                    Expr::binary(Expr::ident(old_temp.clone()), BinaryOp::Eq, Expr::Nil)
                }
            };
            let mut body = right_pre;
            body.push(stmt_assign(target_expr.clone(), right_val.clone()));
            self.add_preceding(Stmt::If {
                cond,
                then_body: body,
                else_body: None,
            });
            if let LeftTarget::Identifier(name) = &target {
                let mut alias_updates = Vec::new();
                self.emit_alias_updates(name, &mut alias_updates);
                self.add_preceding_all(alias_updates);
            }
            let result = if expression_result {
                if logical == LogicalOperator::Coalesce
                    || logical == LogicalOperator::Or
                    || logical == LogicalOperator::And
                {
                    // The result is the new value of the target.
                    target_expr
                } else {
                    Expr::ident(old_temp)
                }
            } else {
                Expr::Nil
            };
            return (Vec::new(), result);
        }

        let op = binary_op.unwrap_or(BinaryOperator::Addition);
        let left_ty = self.infer_expr_ty_from_target(&target);
        let old_temp = self.temp_name("old");
        self.add_preceding(stmt_local(old_temp.clone(), Some(target_expr.clone())));
        let left_for_op = Expr::ident(old_temp.clone());

        let operands = self.build_binary_values(left_for_op, op, left_ty, right_val, &right);
        self.add_preceding_all(right_pre);
        let new_temp = self.temp_name("new");
        self.add_preceding(stmt_local(new_temp.clone(), Some(operands)));
        self.add_preceding(stmt_assign(
            target_expr.clone(),
            Expr::ident(new_temp.clone()),
        ));
        if let LeftTarget::Identifier(name) = &target {
            let mut alias_updates = Vec::new();
            self.emit_alias_updates(name, &mut alias_updates);
            self.add_preceding_all(alias_updates);
        }
        let result = if !expression_result {
            Expr::Nil
        } else if is_postfix_update {
            Expr::ident(old_temp)
        } else {
            Expr::ident(new_temp)
        };
        (Vec::new(), result)
    }

    fn infer_expr_ty_from_target(&self, target: &'a LeftTarget<'a>) -> Ty {
        match target {
            LeftTarget::Identifier(name) => self.lookup_type(name),
            LeftTarget::StaticMember { object, name } => {
                let obj_ty = self.infer_expr_ty(object);
                if *name == "length" && (obj_ty.is_array() || obj_ty.is_string()) {
                    Ty::Number
                } else {
                    Ty::Unknown
                }
            }
            _ => Ty::Unknown,
        }
    }

    fn build_binary_values(
        &mut self,
        left: Expr,
        op: BinaryOperator,
        left_ty: Ty,
        right: Expr,
        right_ast: &'a Expression<'a>,
    ) -> Expr {
        if matches!(op, BinaryOperator::Addition) {
            let rt = self.infer_expr_ty(right_ast);
            if left_ty.is_string() || rt.is_string() {
                let l = if left_ty.is_string() {
                    left
                } else {
                    self.wrap_tostring(left)
                };
                let r = if rt.is_string() {
                    right
                } else {
                    self.wrap_tostring(right)
                };
                return Expr::binary(l, BinaryOp::Concat, r);
            }
        }
        // Bitwise operators need helper conversion.
        if matches!(
            op,
            BinaryOperator::ShiftLeft
                | BinaryOperator::ShiftRight
                | BinaryOperator::ShiftRightZeroFill
                | BinaryOperator::BitwiseOR
                | BinaryOperator::BitwiseXOR
                | BinaryOperator::BitwiseAnd
        ) {
            return self.transform_bit_binary(op, left, right);
        }
        Expr::binary(left, binary_operator_to_lua(op), right)
    }

    pub fn transform_update_expression_impl(&mut self, update: &'a UpdateExpression<'a>) -> Expr {
        self.transform_update_expression(update)
    }

    fn transform_update_expression(&mut self, update: &'a UpdateExpression<'a>) -> Expr {
        let delta = match update.operator {
            UpdateOperator::Increment => 1.0,
            UpdateOperator::Decrement => -1.0,
        };
        let is_postfix = !update.prefix;
        // Build a synthetic target from the simple assignment target.
        let target_expr = match &update.argument {
            SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                self.identifier_target_expr(&id.name)
            }
            SimpleAssignmentTarget::StaticMemberExpression(m) => {
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(&m.object));
                self.add_preceding_all(pre);
                let force = !is_stable_expr(&obj);
                let obj = self.move_to_temp(obj, "obj", force);
                Expr::index(obj, Expr::String(m.property.name.to_string()))
            }
            SimpleAssignmentTarget::ComputedMemberExpression(m) => {
                let obj_ty = self.infer_expr_ty(&m.object);
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(&m.object));
                let (kpre, mut key) = self.capture(|ctx| ctx.transform_expression(&m.expression));
                self.add_preceding_all(pre);
                let obj = self.move_to_temp(obj, "obj", true);
                self.add_preceding_all(kpre);
                if self.is_array_index(&obj_ty, &m.expression) {
                    key = self.add_one(key);
                }
                let key = self.move_to_temp(key, "key", true);
                Expr::index(obj, key)
            }
            SimpleAssignmentTarget::PrivateFieldExpression(m) => {
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(&m.object));
                self.add_preceding_all(pre);
                let obj = self.move_to_temp(obj, "obj", true);
                Expr::index(obj, Expr::String(format!("____private_{}", m.field.name)))
            }
            other => {
                // Fallback: unwrap TS wrappers
                let _ = other;
                return Expr::Nil;
            }
        };

        if is_postfix {
            let old = self.temp_name("old");
            self.add_preceding(stmt_local(old.clone(), Some(target_expr.clone())));
            let new_val =
                Expr::binary(Expr::ident(old.clone()), BinaryOp::Add, Expr::Number(delta));
            self.add_preceding(stmt_assign(target_expr, new_val));
            if let SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = &update.argument {
                let mut alias_updates = Vec::new();
                self.emit_alias_updates(&id.name, &mut alias_updates);
                self.add_preceding_all(alias_updates);
            }
            Expr::ident(old)
        } else {
            let new_val = Expr::binary(target_expr.clone(), BinaryOp::Add, Expr::Number(delta));
            let new_temp = self.temp_name("new");
            self.add_preceding(stmt_local(new_temp.clone(), Some(new_val)));
            self.add_preceding(stmt_assign(target_expr, Expr::ident(new_temp.clone())));
            if let SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = &update.argument {
                let mut alias_updates = Vec::new();
                self.emit_alias_updates(&id.name, &mut alias_updates);
                self.add_preceding_all(alias_updates);
            }
            Expr::ident(new_temp)
        }
    }

    pub fn transform_update_statement(&mut self, update: &'a UpdateExpression<'a>) -> Vec<Stmt> {
        // Use transform expression but discard result expression statement.
        let _before = std::mem::take(&mut self.preceding);
        let before = _before;
        let value = self.transform_update_expression(update);
        let mut stmts = before;
        stmts.extend(std::mem::take(&mut self.preceding));
        if !matches!(
            value,
            Expr::Ident(_) | Expr::Nil | Expr::Number(_) | Expr::String(_)
        ) {
            stmts.push(stmt_expr_side_effect(value));
        }
        stmts
    }

    // -----------------------------------------------------------------------
    // Destructuring assignment (to existing targets)
    // -----------------------------------------------------------------------

    fn temp_into(
        &mut self,
        out: &mut Vec<Stmt>,
        expr: Expr,
        hint: &str,
        force: bool,
    ) -> Expr {
        if !force && is_stable_expr(&expr) {
            return expr;
        }
        let temp = self.temp_name(hint);
        out.push(stmt_local(temp.clone(), Some(expr)));
        Expr::ident(temp)
    }

    pub fn transform_destructuring_assignment_target(
        &mut self,
        target: &'a AssignmentTarget<'a>,
        root: Expr,
        out: &mut Vec<Stmt>,
    ) {
        match target {
            AssignmentTarget::ArrayAssignmentTarget(arr) => {
                for (i, elem) in arr.elements.iter().enumerate() {
                    if let Some(elem) = elem {
                        let value = Expr::index(root.clone(), Expr::Number((i + 1) as f64));
                        self.assign_destructure_elem(elem, value, out);
                    }
                }
                if let Some(rest) = &arr.rest {
                    self.use_feature("ArraySlice");
                    let slice = Expr::call_name(
                        "__TS__ArraySlice",
                        vec![root.clone(), Expr::Number(arr.elements.len() as f64)],
                    );
                    let stmts = self.assign_target_value(&rest.target, slice);
                    out.extend(stmts);
                }
            }
            AssignmentTarget::ObjectAssignmentTarget(obj) => {
                let mut excluded: Vec<TableField> = Vec::new();
                for prop in &obj.properties {
                    match prop {
                        AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
                            let name = p.binding.name.as_str();
                            excluded.push(TableField {
                                key: Some(Expr::String(name.to_string())),
                                value: Expr::True,
                            });
                            let value = Expr::index(root.clone(), Expr::String(name.to_string()));
                            let value = if let Some(init) = &p.init {
                                self.default_value_if_nil_into(value, init, out)
                            } else {
                                value
                            };
                            let target_name = p.binding.name.to_string();
                            let lhs = self.identifier_target_expr(&target_name);
                            out.push(stmt_assign(lhs, value));
                            let mut aliases = Vec::new();
                            self.emit_alias_updates(&target_name, &mut aliases);
                            out.extend(aliases);
                        }
                        AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                            let key_expr = if p.computed {
                                if let Some(expr) = p.name.as_expression() {
                                    let (pre, key) =
                                        self.capture(|ctx| ctx.transform_expression(expr));
                                    out.extend(pre);
                                    key
                                } else {
                                    Expr::Nil
                                }
                            } else {
                                self.static_property_key(&p.name)
                            };
                            if let Expr::String(s) = &key_expr {
                                excluded.push(TableField {
                                    key: Some(Expr::String(s.clone())),
                                    value: Expr::True,
                                });
                            }
                            let value = Expr::index(root.clone(), key_expr);
                            self.assign_destructure_maybe_default(&p.binding, value, out);
                        }
                    }
                }
                if let Some(rest) = &obj.rest {
                    self.use_feature("ObjectRest");
                    let excluded_table = Expr::table(excluded);
                    let rest_value =
                        Expr::call_name("__TS__ObjectRest", vec![root.clone(), excluded_table]);
                    out.extend(self.assign_target_value(&rest.target, rest_value));
                }
            }
            other => {
                let _ = other;
            }
        }
    }

    fn assign_destructure_elem(
        &mut self,
        elem: &'a AssignmentTargetMaybeDefault<'a>,
        value: Expr,
        out: &mut Vec<Stmt>,
    ) {
        match elem {
            AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
                let value = self.default_value_if_nil_into(value, &d.init, out);
                let stmts = self.assign_target_value(&d.binding, value);
                out.extend(stmts);
            }
            other => {
                if let Some(target) = other.as_assignment_target() {
                    let stmts = self.assign_target_value(target, value);
                    out.extend(stmts);
                }
            }
        }
    }

    fn assign_destructure_maybe_default(
        &mut self,
        elem: &'a AssignmentTargetMaybeDefault<'a>,
        value: Expr,
        out: &mut Vec<Stmt>,
    ) {
        self.assign_destructure_elem(elem, value, out);
    }

    fn default_value_if_nil_into(
        &mut self,
        value: Expr,
        init: &'a Expression<'a>,
        out: &mut Vec<Stmt>,
    ) -> Expr {
        let temp = self.temp_name("default");
        out.push(stmt_local(temp.clone(), Some(value)));
        let (pre, default_val) = self.capture(|ctx| ctx.transform_expression(init));
        let mut body = pre;
        body.push(stmt_assign(Expr::ident(temp.clone()), default_val));
        out.push(Stmt::If {
            cond: Expr::binary(Expr::ident(temp.clone()), BinaryOp::Eq, Expr::Nil),
            then_body: body,
            else_body: None,
        });
        Expr::ident(temp)
    }

    pub fn assign_target_value(
        &mut self,
        target: &'a AssignmentTarget<'a>,
        value: Expr,
    ) -> Vec<Stmt> {
        match target {
            AssignmentTarget::AssignmentTargetIdentifier(id) => {
                let lhs = self.identifier_target_expr(&id.name);
                let mut stmts = vec![stmt_assign(lhs, value)];
                self.emit_alias_updates(&id.name, &mut stmts);
                stmts
            }
            AssignmentTarget::StaticMemberExpression(m) => {
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(&m.object));
                let mut stmts = pre;
                let force = !is_stable_expr(&obj);
                let obj = self.temp_into(&mut stmts, obj, "obj", force);
                stmts.push(stmt_assign(
                    Expr::index(obj, Expr::String(m.property.name.to_string())),
                    value,
                ));
                stmts
            }
            AssignmentTarget::ComputedMemberExpression(m) => {
                let obj_ty = self.infer_expr_ty(&m.object);
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(&m.object));
                let (kpre, mut key) = self.capture(|ctx| ctx.transform_expression(&m.expression));
                let mut stmts = pre;
                let obj = self.temp_into(&mut stmts, obj, "obj", true);
                stmts.extend(kpre);
                if self.is_array_index(&obj_ty, &m.expression) {
                    key = self.add_one(key);
                }
                let key = self.temp_into(&mut stmts, key, "key", true);
                stmts.push(stmt_assign(Expr::index(obj, key), value));
                stmts
            }
            AssignmentTarget::PrivateFieldExpression(m) => {
                let (pre, obj) = self.capture(|ctx| ctx.transform_expression(&m.object));
                let mut stmts = pre;
                let obj = self.temp_into(&mut stmts, obj, "obj", true);
                stmts.push(stmt_assign(
                    Expr::index(obj, Expr::String(format!("____private_{}", m.field.name))),
                    value,
                ));
                stmts
            }
            AssignmentTarget::ArrayAssignmentTarget(_)
            | AssignmentTarget::ObjectAssignmentTarget(_) => {
                let temp = self.temp_name("temp");
                let mut stmts = vec![stmt_local(temp.clone(), Some(value))];
                self.transform_destructuring_assignment_target(
                    target,
                    Expr::ident(temp),
                    &mut stmts,
                );
                stmts
            }
            _ => Vec::new(),
        }
    }
}

// Helper types and impls that need access to Transform internals.

#[derive(Debug, Clone)]
pub struct ChainState {
    pub value: Expr,
    pub receiver: Option<Expr>,
    pub method: Option<String>,
    pub value_ty: Ty,
    pub receiver_ty: Ty,
    pub delete_key: Option<Expr>,
}

pub enum ChainStep<'a> {
    Prop {
        name: String,
        optional: bool,
        #[allow(dead_code)]
        private: bool,
    },
    Elem {
        index: &'a Expression<'a>,
        optional: bool,
    },
    Call {
        args: &'a [Argument<'a>],
    },
    OptionalCall {
        args: &'a [Argument<'a>],
    },
}

pub enum LeftTarget<'a> {
    Identifier(&'a str),
    StaticMember {
        object: &'a Expression<'a>,
        name: &'a str,
    },
    ComputedMember {
        object: &'a Expression<'a>,
        index: &'a Expression<'a>,
    },
    PrivateField {
        object: &'a Expression<'a>,
        name: &'a str,
    },
}

struct TargetParts {
    pre: Vec<Stmt>,
    target: TargetKind,
}

enum TargetKind {
    Identifier(Expr),
    Member {
        object: Expr,
        key: Expr,
        key_pre: Vec<Stmt>,
        is_array_length: bool,
        object_ast_ty: Ty,
    },
}

fn binary_operator_to_lua(op: BinaryOperator) -> BinaryOp {
    use BinaryOperator::*;
    match op {
        Addition => BinaryOp::Add,
        Subtraction => BinaryOp::Sub,
        Multiplication => BinaryOp::Mul,
        Division => BinaryOp::Div,
        Remainder => BinaryOp::Mod,
        Exponential => BinaryOp::Pow,
        Equality | StrictEquality => BinaryOp::Eq,
        Inequality | StrictInequality => BinaryOp::Neq,
        LessThan => BinaryOp::Lt,
        LessEqualThan => BinaryOp::Le,
        GreaterThan => BinaryOp::Gt,
        GreaterEqualThan => BinaryOp::Ge,
        BitwiseAnd => BinaryOp::BitAnd,
        BitwiseOR => BinaryOp::BitOr,
        BitwiseXOR => BinaryOp::BitXor,
        ShiftLeft => BinaryOp::Shl,
        ShiftRight | ShiftRightZeroFill => BinaryOp::Shr,
        In | Instanceof => BinaryOp::Eq,
    }
}

fn bit_lib_name(op: BinaryOperator) -> &'static str {
    match op {
        BinaryOperator::BitwiseAnd => "band",
        BinaryOperator::BitwiseOR => "bor",
        BinaryOperator::BitwiseXOR => "bxor",
        BinaryOperator::ShiftLeft => "lshift",
        BinaryOperator::ShiftRight => "arshift",
        BinaryOperator::ShiftRightZeroFill => "rshift",
        _ => "band",
    }
}

fn is_supported_builtin_method(ty: &Ty, name: &str) -> bool {
    match ty {
        Ty::String => matches!(
            name,
            "replace"
                | "replaceAll"
                | "concat"
                | "indexOf"
                | "substr"
                | "substring"
                | "slice"
                | "toLowerCase"
                | "toUpperCase"
                | "trim"
                | "trimEnd"
                | "trimRight"
                | "trimStart"
                | "trimLeft"
                | "split"
                | "charAt"
                | "charCodeAt"
                | "startsWith"
                | "endsWith"
                | "includes"
                | "repeat"
                | "padStart"
                | "padEnd"
                | "toString"
                | "valueOf"
        ),
        Ty::Array(_) | Ty::Tuple(_) => matches!(
            name,
            "at" | "concat"
                | "entries"
                | "fill"
                | "push"
                | "reverse"
                | "shift"
                | "unshift"
                | "sort"
                | "pop"
                | "forEach"
                | "find"
                | "findIndex"
                | "includes"
                | "indexOf"
                | "map"
                | "filter"
                | "reduce"
                | "reduceRight"
                | "some"
                | "every"
                | "slice"
                | "splice"
                | "join"
                | "flat"
                | "flatMap"
                | "toReversed"
                | "toSorted"
                | "toSpliced"
                | "with"
                | "toString"
                | "valueOf"
        ),
        Ty::Number => matches!(name, "toString" | "toFixed" | "valueOf"),
        Ty::Function(_) => matches!(name, "call" | "apply" | "bind"),
        _ => false,
    }
}

fn ty_property_ty(ty: &Ty, name: &str) -> Option<Ty> {
    match ty.strip_nullish() {
        Ty::ObjectProps(props) => props.get(name).cloned(),
        Ty::Union(types) => types.iter().find_map(|t| ty_property_ty(t, name)),
        _ => None,
    }
}

fn is_stable_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::String(_) => true,
        Expr::Ident(name) => name.starts_with("____") || name.starts_with("__TS__"),
        Expr::Table(_) | Expr::Function(_) => true,
        _ => false,
    }
}

pub fn enum_value_expr(value: &EnumValue) -> Expr {
    match value {
        EnumValue::Number(n) => Expr::Number(*n),
        EnumValue::String(s) => Expr::String(s.clone()),
    }
}

pub fn stmt_expr_side_effect(expr: Expr) -> Stmt {
    match expr {
        Expr::Call { .. } | Expr::MethodCall { .. } => Stmt::Expr(expr),
        other => Stmt::Local {
            names: vec!["____".to_string()],
            values: vec![other],
        },
    }
}
