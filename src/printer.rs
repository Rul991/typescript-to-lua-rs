//! Pretty-printer for the Lua AST.

use crate::lua_ast::*;

pub struct LuaPrinter {
    out: String,
    indent: usize,
}

impl Default for LuaPrinter {
    fn default() -> Self {
        Self::new()
    }
}

impl LuaPrinter {
    pub fn new() -> Self {
        Self {
            out: String::new(),
            indent: 0,
        }
    }

    pub fn print_file(mut self, statements: &[Stmt]) -> String {
        self.print_statements(statements);
        self.out
    }

    fn line(&mut self) {
        self.out.push('\n');
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    fn print_statements(&mut self, statements: &[Stmt]) {
        // In Lua, `return` (and in Lua 5.1 `break`) must be the last statement
        // of a block. Statements generated after them are unreachable, so prune.
        let mut effective_len = statements.len();
        for (i, stmt) in statements.iter().enumerate() {
            if matches!(stmt, Stmt::Return(_) | Stmt::Break) {
                effective_len = i + 1;
                break;
            }
        }
        let statements = &statements[..effective_len];
        let mut prev_may_need_semi = false;
        for (i, stmt) in statements.iter().enumerate() {
            let before_len = self.out.len();
            self.print_stmt(stmt);

            // Lua is ambiguous when a statement starting with `(` follows an expression.
            let rendered = &self.out[before_len..];
            let trimmed = rendered.trim_start();
            if prev_may_need_semi && trimmed.starts_with('(') {
                // Insert semicolon at end of the previous statement, i.e. before the current indentation.
                // The previous statement was followed by a newline; put ';' right before it.
                if self.out[..before_len].ends_with('\n') {
                    let pos = before_len - 1;
                    self.out.insert(pos, ';');
                } else {
                    self.out.push(';');
                }
            }

            if i + 1 < statements.len() {
                self.line();
            }
            if !matches!(stmt, Stmt::Comment(_)) {
                prev_may_need_semi = matches!(
                    stmt,
                    Stmt::Local { .. } | Stmt::Assign { .. } | Stmt::Expr(_)
                );
            }
        }
    }

    fn print_block(&mut self, statements: &[Stmt]) {
        self.indent += 1;
        let start_len = self.out.len();
        self.print_statements(statements);
        if self.out.len() > start_len {
            self.line();
        }
        self.indent -= 1;
    }

    fn print_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Do(body) => {
                self.write_indent();
                self.out.push_str("do\n");
                self.print_block(body);
                self.write_indent();
                self.out.push_str("end");
            }
            Stmt::Local { names, values } => {
                self.write_indent();
                if names.len() == 1 && values.len() == 1 {
                    if let Expr::Function(func) = &values[0] {
                        if func.declaration && is_valid_lua_ident(&names[0]) {
                            self.out.push_str("local function ");
                            self.out.push_str(&names[0]);
                            self.print_function_tail(func);
                            return;
                        }
                    }
                }
                self.out.push_str("local ");
                self.out.push_str(&names.join(", "));
                if !values.is_empty() {
                    self.out.push_str(" = ");
                    self.print_expr_list(values);
                }
            }
            Stmt::LocalFunction { name, func } => {
                self.write_indent();
                self.out.push_str("local function ");
                self.out.push_str(name);
                self.print_function_tail(func);
            }
            Stmt::Assign { targets, values } => {
                self.write_indent();
                if targets.len() == 1 && values.len() == 1 {
                    if let Expr::Function(func) = &values[0] {
                        if func.declaration && is_valid_function_decl_name(&targets[0]) {
                            self.out.push_str("function ");
                            self.print_expr(&targets[0]);
                            self.print_function_tail(func);
                            return;
                        }
                    }
                }
                for (i, target) in targets.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.print_expr(target);
                }
                self.out.push_str(" = ");
                self.print_expr_list(values);
            }
            Stmt::If {
                cond,
                then_body,
                else_body,
            } => {
                self.write_indent();
                self.out.push_str("if ");
                self.print_expr(cond);
                self.out.push_str(" then\n");
                self.print_block(then_body);
                self.print_else_tail(else_body.as_deref());
            }
            Stmt::While { cond, body } => {
                self.write_indent();
                self.out.push_str("while ");
                self.print_expr(cond);
                self.out.push_str(" do\n");
                self.print_block(body);
                self.write_indent();
                self.out.push_str("end");
            }
            Stmt::Repeat { body, cond } => {
                self.write_indent();
                self.out.push_str("repeat\n");
                self.print_block(body);
                self.write_indent();
                self.out.push_str("until ");
                self.print_expr(cond);
            }
            Stmt::NumericFor {
                var,
                start,
                limit,
                step,
                body,
            } => {
                self.write_indent();
                self.out.push_str("for ");
                self.out.push_str(var);
                self.out.push_str(" = ");
                self.print_expr(start);
                self.out.push_str(", ");
                self.print_expr(limit);
                if let Some(step) = step {
                    self.out.push_str(", ");
                    self.print_expr(step);
                }
                self.out.push_str(" do\n");
                self.print_block(body);
                self.write_indent();
                self.out.push_str("end");
            }
            Stmt::GenericFor { names, exprs, body } => {
                self.write_indent();
                self.out.push_str("for ");
                self.out.push_str(&names.join(", "));
                self.out.push_str(" in ");
                self.print_expr_list(exprs);
                self.out.push_str(" do\n");
                self.print_block(body);
                self.write_indent();
                self.out.push_str("end");
            }
            Stmt::Goto(label) => {
                self.write_indent();
                self.out.push_str("goto ");
                self.out.push_str(label);
            }
            Stmt::Label(label) => {
                self.write_indent();
                self.out.push_str("::");
                self.out.push_str(label);
                self.out.push_str("::");
            }
            Stmt::Return(values) => {
                self.write_indent();
                if values.is_empty() {
                    self.out.push_str("return");
                } else {
                    self.out.push_str("return ");
                    self.print_expr_list(values);
                }
            }
            Stmt::Break => {
                self.write_indent();
                self.out.push_str("break");
            }
            Stmt::Continue => {
                self.write_indent();
                self.out.push_str("continue");
            }
            Stmt::Expr(expr) => {
                self.write_indent();
                self.print_expr(expr);
            }
            Stmt::Comment(text) => {
                for (i, text_line) in text.split('\n').enumerate() {
                    if i > 0 {
                        self.line();
                    }
                    self.write_indent();
                    self.out.push_str(text_line);
                }
            }
        }
    }

    fn print_else_tail(&mut self, branch: Option<&ElseBranch>) {
        match branch {
            None => {
                self.write_indent();
                self.out.push_str("end");
            }
            Some(ElseBranch::Block(stmts)) => {
                self.write_indent();
                self.out.push_str("else\n");
                self.print_block(stmts);
                self.write_indent();
                self.out.push_str("end");
            }
            Some(ElseBranch::If(if_stmt)) => {
                // Print elseif inline.
                let Stmt::If {
                    cond,
                    then_body,
                    else_body,
                } = if_stmt.as_ref()
                else {
                    unreachable!()
                };
                self.write_indent();
                self.out.push_str("elseif ");
                self.print_expr(cond);
                self.out.push_str(" then\n");
                self.print_block(then_body);
                self.print_else_tail(else_body.as_deref());
            }
        }
    }

    fn print_function_tail(&mut self, func: &FunctionExpr) {
        self.out.push('(');
        for (i, param) in func.params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.out.push_str(param);
        }
        if func.vararg {
            if !func.params.is_empty() {
                self.out.push_str(", ");
            }
            self.out.push_str("...");
        }
        self.out.push(')');
        if func.inline && func.body.len() == 1 {
            if let Stmt::Return(values) = &func.body[0] {
                self.out.push(' ');
                if values.is_empty() {
                    self.out.push_str("return");
                } else {
                    self.out.push_str("return ");
                    self.print_expr_list(values);
                }
                self.out.push_str(" end");
                return;
            }
        }
        self.line();
        self.print_block(&func.body);
        self.write_indent();
        self.out.push_str("end");
    }

    fn print_expr_list(&mut self, exprs: &[Expr]) {
        let simple = exprs.len() <= 1 || (exprs.len() <= 4 && exprs.iter().all(|e| e.is_simple()));
        if simple {
            for (i, expr) in exprs.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.print_expr(expr);
            }
        } else {
            self.out.push('\n');
            self.indent += 1;
            for (i, expr) in exprs.iter().enumerate() {
                self.write_indent();
                self.print_expr(expr);
                if i + 1 < exprs.len() {
                    self.out.push(',');
                }
                self.line();
            }
            self.indent -= 1;
            self.write_indent();
        }
    }

    fn needs_parens(expr: &Expr, min_precedence: Option<u8>) -> bool {
        match expr {
            Expr::Binary { op, .. } => min_precedence.is_none_or(|min| op.precedence() < min),
            Expr::Unary { op, .. } => min_precedence.is_none_or(|min| op.precedence() < min),
            Expr::Function(_) | Expr::Table(_) => true,
            _ => false,
        }
    }

    fn print_in_parens_if_needed(&mut self, expr: &Expr, min_precedence: Option<u8>) {
        if Self::needs_parens(expr, min_precedence) {
            self.out.push('(');
            self.print_expr(expr);
            self.out.push(')');
        } else {
            self.print_expr(expr);
        }
    }

    fn print_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Nil => self.out.push_str("nil"),
            Expr::True => self.out.push_str("true"),
            Expr::False => self.out.push_str("false"),
            Expr::Vararg => self.out.push_str("..."),
            Expr::Number(value) => self.out.push_str(&format_lua_number(*value)),
            Expr::String(value) => self.out.push_str(&escape_lua_string(value)),
            Expr::Ident(name) => self.out.push_str(name),
            Expr::Function(func) => {
                self.out.push_str("function");
                self.print_function_tail(func);
            }
            Expr::Table(fields) => {
                self.out.push('{');
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    if let Some(key) = &field.key {
                        match key {
                            Expr::String(s) if is_valid_lua_ident(s) => {
                                self.out.push_str(s);
                                self.out.push_str(" = ");
                            }
                            _ => {
                                self.out.push('[');
                                self.print_expr(key);
                                self.out.push_str("] = ");
                            }
                        }
                    }
                    self.print_expr(&field.value);
                }
                self.out.push('}');
            }
            Expr::Unary { op, expr } => {
                self.out.push_str(op.symbol());
                let needs_paren = Self::needs_parens(expr, Some(op.precedence()));
                let negative_operand = *op == UnaryOp::Neg
                    && match expr.as_ref() {
                        Expr::Unary {
                            op: UnaryOp::Neg, ..
                        } => true,
                        Expr::Number(n) => *n < 0.0,
                        _ => false,
                    };
                if needs_paren {
                    self.out.push('(');
                    self.print_expr(expr);
                    self.out.push(')');
                } else {
                    if negative_operand {
                        self.out.push(' ');
                    }
                    self.print_expr(expr);
                }
            }
            Expr::Binary { left, op, right } => {
                let prec = op.precedence();
                let (left_min, right_min) = if op.is_right_associative() {
                    (Some(prec + 1), Some(prec))
                } else {
                    (Some(prec), Some(prec + 1))
                };
                self.print_in_parens_if_needed(left, left_min);
                self.out.push(' ');
                self.out.push_str(op.symbol());
                self.out.push(' ');
                self.print_in_parens_if_needed(right, right_min);
            }
            Expr::Call { func, args } => {
                let needs = Self::needs_parens(func, None);
                if needs {
                    self.out.push('(');
                    self.print_expr(func);
                    self.out.push(')');
                } else {
                    self.print_expr(func);
                }
                self.out.push('(');
                self.print_expr_list(args);
                self.out.push(')');
            }
            Expr::MethodCall {
                object,
                method,
                args,
            } => {
                let needs =
                    Self::needs_parens(object, None) || matches!(object.as_ref(), Expr::String(_));
                if needs {
                    self.out.push('(');
                    self.print_expr(object);
                    self.out.push(')');
                } else {
                    self.print_expr(object);
                }
                self.out.push(':');
                self.out.push_str(method);
                self.out.push('(');
                self.print_expr_list(args);
                self.out.push(')');
            }
            Expr::Index { object, index } => {
                let needs = Self::needs_parens(object, None);
                if needs {
                    self.out.push('(');
                    self.print_expr(object);
                    self.out.push(')');
                } else {
                    self.print_expr(object);
                }
                if let Expr::String(key) = index.as_ref() {
                    if is_valid_lua_ident(key) {
                        self.out.push('.');
                        self.out.push_str(key);
                        return;
                    }
                }
                self.out.push('[');
                self.print_expr(index);
                self.out.push(']');
            }
            Expr::Paren(inner) => {
                self.out.push('(');
                self.print_expr(inner);
                self.out.push(')');
            }
        }
    }
}

pub fn format_lua_number(value: f64) -> String {
    if value.is_nan() {
        return "(0 / 0)".to_string();
    }
    if value == f64::INFINITY {
        return "math.huge".to_string();
    }
    if value == f64::NEG_INFINITY {
        return "-math.huge".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 {
        return format!("{}", value as i64);
    }
    let mut s = format!("{value}");
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        s.push_str(".0");
    }
    s
}

pub fn escape_lua_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\0' => out.push_str("\\000"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn is_valid_lua_ident(name: &str) -> bool {
    if name.is_empty() || is_lua_keyword(name) {
        return false;
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn is_lua_keyword(name: &str) -> bool {
    matches!(
        name,
        "and"
            | "break"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "false"
            | "for"
            | "function"
            | "goto"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
    )
}

fn is_valid_function_decl_name(expr: &Expr) -> bool {
    match expr {
        Expr::Ident(name) => is_valid_lua_ident(name),
        Expr::Index { object, index } => {
            is_valid_function_decl_name(object)
                && matches!(index.as_ref(), Expr::String(s) if is_valid_lua_ident(s))
        }
        _ => false,
    }
}

pub fn print_lua(statements: &[Stmt]) -> String {
    LuaPrinter::new().print_file(statements)
}
