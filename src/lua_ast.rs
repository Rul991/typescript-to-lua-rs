//! A small Lua abstract syntax tree, modelled after TypeScriptToLua's LuaAST.

#[derive(Debug, Clone)]
pub enum Stmt {
    Do(Vec<Stmt>),
    Local {
        names: Vec<String>,
        values: Vec<Expr>,
    },
    LocalFunction {
        name: String,
        func: FunctionExpr,
    },
    Assign {
        targets: Vec<Expr>,
        values: Vec<Expr>,
    },
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Option<Box<ElseBranch>>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    Repeat {
        body: Vec<Stmt>,
        cond: Expr,
    },
    NumericFor {
        var: String,
        start: Expr,
        limit: Expr,
        step: Option<Expr>,
        body: Vec<Stmt>,
    },
    GenericFor {
        names: Vec<String>,
        exprs: Vec<Expr>,
        body: Vec<Stmt>,
    },
    Goto(String),
    Label(String),
    Return(Vec<Expr>),
    Break,
    Continue,
    Expr(Expr),
    /// A pre-rendered comment block (each line includes its `--` prefix).
    Comment(String),
}

#[derive(Debug, Clone)]
pub enum ElseBranch {
    Block(Vec<Stmt>),
    If(Box<Stmt>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    Len,
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Concat,
    Eq,
    Neq,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinaryOp {
    pub fn precedence(self) -> u8 {
        match self {
            BinaryOp::Or => 1,
            BinaryOp::And => 2,
            BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => 3,
            BinaryOp::BitOr => 4,
            BinaryOp::BitXor => 5,
            BinaryOp::BitAnd => 6,
            BinaryOp::Shl | BinaryOp::Shr => 7,
            BinaryOp::Concat => 8,
            BinaryOp::Add | BinaryOp::Sub => 9,
            BinaryOp::Mul | BinaryOp::Div | BinaryOp::FloorDiv | BinaryOp::Mod => 10,
            BinaryOp::Pow => 12,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::FloorDiv => "//",
            BinaryOp::Mod => "%",
            BinaryOp::Pow => "^",
            BinaryOp::Concat => "..",
            BinaryOp::Eq => "==",
            BinaryOp::Neq => "~=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "and",
            BinaryOp::Or => "or",
            BinaryOp::BitAnd => "&",
            BinaryOp::BitOr => "|",
            BinaryOp::BitXor => "~",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
        }
    }

    pub fn is_right_associative(self) -> bool {
        matches!(self, BinaryOp::Concat | BinaryOp::Pow)
    }
}

impl UnaryOp {
    pub fn precedence(self) -> u8 {
        match self {
            UnaryOp::Neg | UnaryOp::Not | UnaryOp::Len | UnaryOp::BitNot => 11,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "not ",
            UnaryOp::Len => "#",
            UnaryOp::BitNot => "~",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Expr {
    Nil,
    True,
    False,
    Number(f64),
    String(String),
    Vararg,
    Ident(String),
    Function(FunctionExpr),
    Table(Vec<TableField>),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
    },
    Call {
        func: Box<Expr>,
        args: Vec<Expr>,
    },
    MethodCall {
        object: Box<Expr>,
        method: String,
        args: Vec<Expr>,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    Paren(Box<Expr>),
}

#[derive(Debug, Clone)]
pub struct TableField {
    pub key: Option<Expr>,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub struct FunctionExpr {
    pub params: Vec<String>,
    pub vararg: bool,
    pub body: Vec<Stmt>,
    /// Print this single-return concise function on one line when possible.
    pub inline: bool,
    /// Allow `function foo(...)` / `local function foo(...)` printing.
    pub declaration: bool,
}

impl Expr {
    pub fn ident(name: impl Into<String>) -> Expr {
        Expr::Ident(name.into())
    }

    pub fn str(value: impl Into<String>) -> Expr {
        Expr::String(value.into())
    }

    pub fn num(value: f64) -> Expr {
        Expr::Number(value)
    }

    pub fn index(object: Expr, index: Expr) -> Expr {
        Expr::Index {
            object: Box::new(object),
            index: Box::new(index),
        }
    }

    pub fn field(object: Expr, name: &str) -> Expr {
        Expr::index(object, Expr::String(name.to_string()))
    }

    pub fn call(func: Expr, args: Vec<Expr>) -> Expr {
        Expr::Call {
            func: Box::new(func),
            args,
        }
    }

    pub fn call_name(name: &str, args: Vec<Expr>) -> Expr {
        Expr::call(Expr::ident(name), args)
    }

    pub fn method_call(object: Expr, method: &str, args: Vec<Expr>) -> Expr {
        Expr::MethodCall {
            object: Box::new(object),
            method: method.to_string(),
            args,
        }
    }

    pub fn binary(left: Expr, op: BinaryOp, right: Expr) -> Expr {
        Expr::Binary {
            left: Box::new(left),
            op,
            right: Box::new(right),
        }
    }

    pub fn unary(op: UnaryOp, expr: Expr) -> Expr {
        Expr::Unary {
            op,
            expr: Box::new(expr),
        }
    }

    pub fn paren(expr: Expr) -> Expr {
        Expr::Paren(Box::new(expr))
    }

    pub fn table(fields: Vec<TableField>) -> Expr {
        Expr::Table(fields)
    }

    pub fn positional(values: impl IntoIterator<Item = Expr>) -> Expr {
        Expr::Table(
            values
                .into_iter()
                .map(|value| TableField { key: None, value })
                .collect(),
        )
    }

    pub fn is_literal(&self) -> bool {
        matches!(
            self,
            Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::String(_)
        )
    }

    pub fn is_simple(&self) -> bool {
        match self {
            Expr::Nil
            | Expr::True
            | Expr::False
            | Expr::Number(_)
            | Expr::String(_)
            | Expr::Ident(_) => true,
            Expr::Unary { expr, .. } => expr.is_simple(),
            Expr::Binary { left, right, .. } => left.is_simple() && right.is_simple(),
            Expr::Index { object, index } => object.is_simple() && index.is_simple(),
            Expr::Paren(expr) => expr.is_simple(),
            Expr::Table(fields) => fields
                .iter()
                .all(|f| f.key.as_ref().is_none_or(|k| k.is_simple()) && f.value.is_simple()),
            _ => false,
        }
    }
}

pub fn stmt_local(name: impl Into<String>, value: Option<Expr>) -> Stmt {
    Stmt::Local {
        names: vec![name.into()],
        values: value.into_iter().collect(),
    }
}

pub fn stmt_assign(target: Expr, value: Expr) -> Stmt {
    Stmt::Assign {
        targets: vec![target],
        values: vec![value],
    }
}

pub fn stmt_expr(expr: Expr) -> Stmt {
    Stmt::Expr(expr)
}

pub fn stmt_return(exprs: Vec<Expr>) -> Stmt {
    Stmt::Return(exprs)
}
