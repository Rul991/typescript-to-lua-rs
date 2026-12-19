//! TypeScript AST -> Lua AST transformation.

mod builtins;
mod decls;
mod expr;
mod scan;
mod stmt;

use std::collections::{HashMap, HashSet};

use oxc_ast::ast::*;
use oxc_span::GetSpan;

use crate::config::CompilerOptions;
use crate::lua_ast::*;
use crate::lualib::LuaLib;

pub use scan::collect_value_identifiers;

// ---------------------------------------------------------------------------
// Lightweight type representation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct FnSig {
    pub self_void: bool,
    pub params: Vec<Ty>,
    pub ret: Box<Ty>,
}

#[derive(Debug, Clone, Default)]
pub enum Ty {
    #[default]
    Unknown,
    Any,
    Number,
    String,
    Boolean,
    Void,
    Null,
    Undefined,
    Array(Box<Ty>),
    Tuple(Vec<Ty>),
    Object,
    ObjectProps(std::collections::HashMap<String, Ty>),
    Map(Box<Ty>, Box<Ty>),
    Set(Box<Ty>),
    Promise(Box<Ty>),
    MultiReturn(Vec<Ty>),
    Extension(String, Vec<Ty>),
    RegExp,
    Function(FnSig),
    Union(Vec<Ty>),
}

impl Ty {
    pub fn strip_nullish(&self) -> Ty {
        match self {
            Ty::Union(types) => {
                let filtered: Vec<Ty> = types
                    .iter()
                    .filter(|t| !matches!(t, Ty::Null | Ty::Undefined))
                    .cloned()
                    .collect();
                match filtered.len() {
                    0 => Ty::Undefined,
                    1 => filtered[0].strip_nullish(),
                    _ => Ty::Union(filtered),
                }
            }
            Ty::Null | Ty::Undefined => Ty::Unknown,
            other => other.clone(),
        }
    }

    pub fn is_string(&self) -> bool {
        match self.strip_nullish() {
            Ty::String => true,
            Ty::Union(types) => !types.is_empty() && types.iter().all(|t| t.is_string()),
            _ => false,
        }
    }

    pub fn is_number(&self) -> bool {
        match self.strip_nullish() {
            Ty::Number => true,
            Ty::Union(types) => !types.is_empty() && types.iter().all(|t| t.is_number()),
            _ => false,
        }
    }

    pub fn is_array(&self) -> bool {
        match self.strip_nullish() {
            Ty::Array(_) | Ty::Tuple(_) => true,
            Ty::Union(types) => !types.is_empty() && types.iter().all(|t| t.is_array()),
            _ => false,
        }
    }

    pub fn is_function(&self) -> bool {
        matches!(self.strip_nullish(), Ty::Function(_))
    }

    pub fn function_self_void(&self) -> Option<bool> {
        match self.strip_nullish() {
            Ty::Function(sig) => Some(sig.self_void),
            _ => None,
        }
    }

    pub fn function_params(&self) -> Option<Vec<Ty>> {
        match self.strip_nullish() {
            Ty::Function(sig) => Some(sig.params),
            _ => None,
        }
    }

    pub fn mark_no_self(self) -> Ty {
        match self {
            Ty::Function(mut sig) => {
                sig.self_void = true;
                Ty::Function(sig)
            }
            Ty::Union(types) => Ty::Union(types.into_iter().map(Ty::mark_no_self).collect()),
            other => other,
        }
    }

    pub fn element_type(&self) -> Ty {
        match self.strip_nullish() {
            Ty::Array(inner) => *inner,
            Ty::Tuple(types) => types.first().cloned().unwrap_or(Ty::Unknown),
            Ty::Union(types) => {
                let mut elems = Vec::new();
                for t in types {
                    if let Ty::Array(inner) = t.strip_nullish() {
                        elems.push(*inner);
                    }
                }
                if elems.is_empty() {
                    Ty::Unknown
                } else {
                    elems.remove(0)
                }
            }
            _ => Ty::Unknown,
        }
    }
}

/// Merges two inferred types, combining object properties recursively.
pub fn merge_ty(a: &Ty, b: &Ty) -> Ty {
    if let (Ty::ObjectProps(pa), Ty::ObjectProps(pb)) = (a, b) {
        let mut merged = pa.clone();
        for (key, ty) in pb {
            merged
                .entry(key.clone())
                .and_modify(|existing| *existing = merge_ty(existing, ty))
                .or_insert_with(|| ty.clone());
        }
        Ty::ObjectProps(merged)
    } else {
        b.clone()
    }
}

// ---------------------------------------------------------------------------
// Scopes and bindings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ExportRef {
    /// Table expression; `None` means the top-level module `____exports` table.
    pub table: Option<Expr>,
    pub key: String,
}

impl ExportRef {
    pub fn top(key: impl Into<String>) -> Self {
        Self {
            table: None,
            key: key.into(),
        }
    }

    pub fn to_expr(&self) -> Expr {
        let table = self
            .table
            .clone()
            .unwrap_or_else(|| Expr::ident("____exports"));
        Expr::index(table, Expr::String(self.key.clone()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct VarInfo {
    pub ty: Ty,
    pub export_ref: Option<ExportRef>,
    pub is_const: bool,
    pub lua_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    File,
    Namespace,
    Function,
    Block,
    Catch,
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub kind: ScopeKind,
    pub vars: HashMap<String, VarInfo>,
    pub predeclared: HashSet<String>,
}

impl Scope {
    fn new(kind: ScopeKind) -> Self {
        Self {
            kind,
            vars: HashMap::new(),
            predeclared: HashSet::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnCtx {
    pub return_ty: Ty,
    pub is_async: bool,
    pub is_generator: bool,
    pub is_arrow: bool,
    /// Set when the function body contains a try/catch with return statements.
    pub has_try: bool,
}

#[derive(Debug, Clone)]
pub struct ClassCtx {
    pub local_name: String,
    pub super_expr: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct EnumCtx {
    pub name: String,
    pub table: Expr,
    pub members: Vec<(String, Option<Expr>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EnumValue {
    Number(f64),
    String(String),
}

#[derive(Debug, Clone, Default)]
pub struct ModuleInfo {
    pub values: HashMap<String, Ty>,
    pub custom_names: HashMap<String, String>,
    pub types: HashMap<String, Ty>,
    pub export_equals: Option<Ty>,
    pub const_enums: HashMap<String, HashMap<String, EnumValue>>,
    pub compile_members_only_enums: HashSet<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedModule {
    pub require_path: String,
    pub exports: Option<ModuleInfo>,
}

pub struct CommentInfo {
    pub start: u32,
    pub end: u32,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Annotations {
    pub no_self: bool,
    pub no_self_in_file: bool,
    pub custom_name: Option<String>,
    pub compile_members_only: bool,
    pub no_resolution: bool,
}

// ---------------------------------------------------------------------------
// Transformation context
// ---------------------------------------------------------------------------

pub struct Transform<'a> {
    pub source: &'a str,
    pub filename: String,
    pub options: &'a CompilerOptions,
    pub lualib: LuaLib,
    pub comments: Vec<CommentInfo>,
    pub errors: Vec<String>,

    pub is_module: bool,
    pub file_no_self: bool,
    pub export_equals: bool,

    pub scopes: Vec<Scope>,
    pub preceding: Vec<Stmt>,
    pub temp_counter: u32,
    pub loop_counter: u32,

    /// Top-level export aliases created by `export { local as exported }`.
    pub alias_exports: HashMap<String, Vec<ExportRef>>,
    /// Names of direct top-level exported declarations.
    pub direct_exports: HashSet<String>,
    /// Direct exported declaration name -> export key (usually the same name,
    /// "default" for named default exports).
    pub direct_export_keys: HashMap<String, String>,
    pub namespace_stack: Vec<Expr>,
    pub class_stack: Vec<ClassCtx>,
    pub function_stack: Vec<FnCtx>,
    pub enum_stack: Vec<EnumCtx>,
    pub enum_member_refs: Vec<HashMap<String, Expr>>,
    pub const_enums: HashMap<String, HashMap<String, EnumValue>>,
    pub compile_members_only_enums: HashSet<String>,
    pub class_accessors: HashMap<String, HashSet<String>>,
    pub type_aliases: HashMap<String, Ty>,
    /// Depth of closures created by try/catch. Used to bubble return values.
    pub try_closure_depth: usize,
    /// Loop ids currently containing try closure (for break/continue flags).
    pub loop_stack: Vec<LoopCtx>,
    pub break_targets: Vec<BreakTarget>,
    pub static_method_stack: Vec<bool>,
    pub arrow_concise_flags: Vec<bool>,
    pub async_try_flags: Vec<(String, String)>,
    pub pending_param_types: Option<Vec<Ty>>,
    /// Names that are guaranteed to have a void self context (e.g. noSelfInFile).
    pub used_import_names: HashSet<String>,
    pub module_map: HashMap<String, ResolvedModule>,
    pub custom_ident_names: HashMap<String, String>,
    pub custom_property_names: HashMap<String, String>,
    pub ambient_globals: HashMap<String, (Ty, Option<String>)>,
    pub namespace_types: HashMap<String, Ty>,
}

#[derive(Debug, Clone)]
pub struct LoopCtx {
    pub id: u32,
    pub use_continue_label: Option<String>,
    pub continue_flag: Option<String>,
    pub break_flag: Option<String>,
    pub in_try: bool,
    pub used_continue: bool,
    pub try_depth: usize,
    pub bubble_continue_flag: String,
    pub bubble_break_flag: String,
}

#[derive(Debug, Clone)]
pub struct BreakTarget {
    pub flag: String,
    pub is_loop: bool,
    pub loop_id: Option<u32>,
    pub try_depth: usize,
}

impl<'a> Transform<'a> {
    pub fn new(
        source: &'a str,
        filename: impl Into<String>,
        options: &'a CompilerOptions,
        comments: Vec<CommentInfo>,
    ) -> Self {
        let file_no_self = Self::detect_no_self_in_file(&comments, source);
        Self {
            source,
            filename: filename.into(),
            options,
            lualib: LuaLib::new(),
            comments,
            errors: Vec::new(),
            is_module: false,
            file_no_self,
            export_equals: false,
            scopes: Vec::new(),
            preceding: Vec::new(),
            temp_counter: 0,
            loop_counter: 0,
            alias_exports: HashMap::new(),
            direct_exports: HashSet::new(),
            direct_export_keys: HashMap::new(),
            namespace_stack: Vec::new(),
            class_stack: Vec::new(),
            function_stack: Vec::new(),
            enum_stack: Vec::new(),
            enum_member_refs: Vec::new(),
            const_enums: HashMap::new(),
            compile_members_only_enums: HashSet::new(),
            class_accessors: HashMap::new(),
            type_aliases: HashMap::new(),
            try_closure_depth: 0,
            loop_stack: Vec::new(),
            break_targets: Vec::new(),
            static_method_stack: Vec::new(),
            arrow_concise_flags: Vec::new(),
            async_try_flags: Vec::new(),
            pending_param_types: None,
            used_import_names: HashSet::new(),
            module_map: HashMap::new(),
            custom_ident_names: HashMap::new(),
            custom_property_names: HashMap::new(),
            ambient_globals: HashMap::new(),
            namespace_types: HashMap::new(),
        }
    }

    fn detect_no_self_in_file(comments: &[CommentInfo], _source: &str) -> bool {
        comments
            .iter()
            .any(|comment| parse_annotations(&comment.text).no_self_in_file)
    }

    // ----- scopes -----

    pub fn push_scope(&mut self, kind: ScopeKind) -> usize {
        self.scopes.push(Scope::new(kind));
        self.scopes.len()
    }

    pub fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    pub fn declare_var(&mut self, name: &str, info: VarInfo) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.vars.insert(name.to_string(), info);
        }
    }

    pub fn lookup_var(&self, name: &str) -> Option<&VarInfo> {
        for scope in self.scopes.iter().rev() {
            if let Some(info) = scope.vars.get(name) {
                return Some(info);
            }
        }
        None
    }

    pub fn lookup_type(&self, name: &str) -> Ty {
        if let Some(info) = self.lookup_var(name) {
            if !matches!(info.ty, Ty::Unknown) {
                return info.ty.clone();
            }
        }
        if let Some(ty) = self.type_aliases.get(name) {
            return ty.clone();
        }
        if let Some(ty) = self.namespace_types.get(name) {
            return ty.clone();
        }
        Ty::Unknown
    }

    pub fn set_var_type_force(&mut self, name: &str, ty: Ty) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(info) = scope.vars.get_mut(name) {
                info.ty = ty;
                return;
            }
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.vars.insert(
                name.to_string(),
                VarInfo {
                    ty,
                    ..Default::default()
                },
            );
        }
    }

    pub fn set_var_type(&mut self, name: &str, ty: Ty) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(info) = scope.vars.get_mut(name) {
                if matches!(info.ty, Ty::Unknown) {
                    info.ty = ty;
                }
                return;
            }
        }
        // Not declared yet: add to current scope (useful for function parameters of
        // loop bindings).
        if let Some(scope) = self.scopes.last_mut() {
            scope.vars.insert(
                name.to_string(),
                VarInfo {
                    ty,
                    ..Default::default()
                },
            );
        }
    }

    // ----- temporaries and preceding statements -----

    pub fn temp_name(&mut self, hint: &str) -> String {
        let n = self.temp_counter;
        self.temp_counter += 1;
        let hint = sanitize_hint(hint);
        format!("____{hint}_{n}")
    }

    pub fn add_preceding(&mut self, stmt: Stmt) {
        self.preceding.push(stmt);
    }

    pub fn add_preceding_all(&mut self, stmts: impl IntoIterator<Item = Stmt>) {
        self.preceding.extend(stmts);
    }

    /// Runs `f` with a fresh preceding-statements buffer, returning the captured
    /// statements and the result.
    pub fn capture<F, R>(&mut self, f: F) -> (Vec<Stmt>, R)
    where
        F: FnOnce(&mut Self) -> R,
    {
        let saved = std::mem::take(&mut self.preceding);
        let result = f(self);
        let captured = std::mem::replace(&mut self.preceding, saved);
        (captured, result)
    }

    pub fn flush_preceding(&mut self, target: &mut Vec<Stmt>) {
        target.append(&mut self.preceding);
    }

    pub fn take_into(&mut self, stmts: &mut Vec<Stmt>) {
        stmts.extend(std::mem::take(&mut self.preceding));
    }

    // ----- annotations -----

    pub fn annotations_before(&self, pos: u32) -> Annotations {
        let mut text = String::new();
        let mut cursor = pos;
        loop {
            let mut found = None;
            for comment in &self.comments {
                if comment.end <= cursor && comment.start < pos {
                    let between = &self.source[comment.end as usize..cursor as usize];
                    if is_modifier_whitespace(between) {
                        found = Some(comment);
                    }
                }
            }
            // Choose the last matching comment (closest to the node).
            let chosen = found.filter(|c| {
                !self.comments.iter().any(|other| {
                    other.start >= c.end && other.end <= cursor && other.start > c.start
                })
            });
            let Some(comment) = chosen else { break };
            text.push('\n');
            text.push_str(&comment.text);
            cursor = comment.start;
        }
        parse_annotations(&text)
    }

    pub fn node_annotations(&self, node: &impl GetSpan) -> Annotations {
        self.annotations_before(node.span().start)
    }

    pub fn jsdoc_comment_before(&self, pos: u32) -> Option<Stmt> {
        if self.options.remove_comments {
            return None;
        }
        let mut chosen_comments: Vec<&CommentInfo> = Vec::new();
        let mut cursor = pos;
        loop {
            let mut found: Option<&CommentInfo> = None;
            for comment in &self.comments {
                if comment.end <= cursor && comment.start < pos {
                    let between = &self.source[comment.end as usize..cursor as usize];
                    if is_modifier_whitespace(between) {
                        found = Some(comment);
                    }
                }
            }
            let chosen = found.filter(|c| {
                !self.comments.iter().any(|other| {
                    other.start >= c.end && other.end <= cursor && other.start > c.start
                })
            });
            let Some(comment) = chosen else { break };
            if self
                .source
                .get(comment.start as usize..comment.end as usize)
                .is_some_and(|raw| raw.starts_with("/**"))
            {
                chosen_comments.push(comment);
            }
            cursor = comment.start;
        }
        if chosen_comments.is_empty() {
            return None;
        }
        chosen_comments.reverse();
        let mut lines: Vec<String> = Vec::new();
        for comment in chosen_comments {
            let raw = self
                .source
                .get(comment.start as usize..comment.end as usize)
                .unwrap_or("");
            let inner = raw
                .strip_prefix("/**")
                .unwrap_or(raw)
                .strip_suffix("*/")
                .unwrap_or(raw);
            let mut block_lines: Vec<String> = Vec::new();
            for line in inner.lines() {
                let trimmed = line.trim();
                let cleaned = if let Some(rest) = trimmed.strip_prefix('*') {
                    rest.strip_prefix(' ').unwrap_or(rest).trim_end()
                } else {
                    trimmed
                };
                block_lines.push(cleaned.to_string());
            }
            while block_lines
                .first()
                .is_some_and(|line| line.trim().is_empty())
            {
                block_lines.remove(0);
            }
            while block_lines
                .last()
                .is_some_and(|line| line.trim().is_empty())
            {
                block_lines.pop();
            }
            lines.extend(block_lines);
        }
        if lines.is_empty() {
            return None;
        }
        let mut rendered: Vec<String> = Vec::new();
        if let Some(first) = lines.first() {
            if first.trim_start().starts_with('@') {
                rendered.push("---".to_string());
                for line in &lines {
                    if line.trim().is_empty() {
                        rendered.push("--".to_string());
                    } else {
                        rendered.push(format!("-- {}", line.trim()));
                    }
                }
            } else {
                rendered.push(format!("--- {}", first.trim()));
                for line in lines.iter().skip(1) {
                    if line.trim().is_empty() {
                        rendered.push("--".to_string());
                    } else {
                        rendered.push(format!("-- {}", line.trim()));
                    }
                }
            }
        }
        Some(Stmt::Comment(rendered.join("\n")))
    }

    // ----- lualib -----

    pub fn use_feature(&mut self, feature: &str) {
        self.lualib.use_feature(feature);
    }

    pub fn lualib_call(&mut self, feature: &str, args: Vec<Expr>) -> Expr {
        self.use_feature(feature);
        Expr::call_name(&format!("__TS__{feature}"), args)
    }

    pub fn lualib_call_named(&mut self, feature: &str, name: &str, args: Vec<Expr>) -> Expr {
        self.use_feature(feature);
        Expr::call_name(name, args)
    }

    // ----- identifiers -----

    pub fn safe_name(&self, name: &str) -> String {
        safe_identifier(name)
    }

    pub fn custom_name(&self, name: &str) -> Option<&String> {
        self.custom_ident_names.get(name)
    }

    pub fn lua_decl_name(&self, name: &str) -> String {
        if let Some(custom) = self.custom_ident_names.get(name) {
            custom.clone()
        } else {
            self.safe_name(name)
        }
    }

    pub fn identifier_expr(&self, name: &str) -> Expr {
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
        Expr::ident(self.safe_name(name))
    }

    /// Records writes to a local variable that is re-exported through an
    /// `export { local as alias }` specifier.
    pub fn emit_alias_updates(&mut self, local_name: &str, out: &mut Vec<Stmt>) {
        if let Some(aliases) = self.alias_exports.get(local_name).cloned() {
            let value = Expr::ident(self.safe_name(local_name));
            for alias in aliases {
                out.push(Stmt::Assign {
                    targets: vec![alias.to_expr()],
                    values: vec![value.clone()],
                });
            }
        }
    }

    pub fn export_table(&self) -> Expr {
        Expr::ident("____exports")
    }

    pub fn resolve_module_specifier(&self, spec: &str) -> (String, Option<ModuleInfo>) {
        if let Some(resolved) = self.module_map.get(spec) {
            (resolved.require_path.clone(), resolved.exports.clone())
        } else {
            (fallback_normalize_specifier(spec), None)
        }
    }

    /// The current table for declarations with an `export` modifier.
    pub fn current_export_target(&self) -> Option<Expr> {
        if let Some(ns) = self.namespace_stack.last() {
            Some(ns.clone())
        } else if self.is_module {
            Some(self.export_table())
        } else {
            None
        }
    }

    pub fn is_top_file_scope(&self) -> bool {
        self.scopes.len() == 1 && self.namespace_stack.is_empty()
    }

    pub fn is_global_scope(&self) -> bool {
        self.namespace_stack.is_empty()
            && !self.is_module
            && !self.options.no_implicit_global_variables
            && self.scopes.len() == 1
    }

    // ----- type helpers -----

    pub fn parse_type_annotation(
        &self,
        annotation: &Option<oxc_allocator::Box<'a, TSTypeAnnotation<'a>>>,
    ) -> Ty {
        match annotation {
            Some(ann) => self.parse_ts_type(&ann.type_annotation, 0),
            None => Ty::Unknown,
        }
    }

    pub fn parse_ts_type(&self, ty: &TSType<'a>, depth: usize) -> Ty {
        if depth > 16 {
            return Ty::Unknown;
        }
        match ty {
            TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_) | TSType::TSNeverKeyword(_) => {
                Ty::Any
            }
            TSType::TSNumberKeyword(_) | TSType::TSBigIntKeyword(_) => Ty::Number,
            TSType::TSStringKeyword(_) => Ty::String,
            TSType::TSBooleanKeyword(_) => Ty::Boolean,
            TSType::TSVoidKeyword(_) => Ty::Void,
            TSType::TSNullKeyword(_) => Ty::Null,
            TSType::TSUndefinedKeyword(_) => Ty::Undefined,
            TSType::TSObjectKeyword(_) => Ty::Object,
            TSType::TSSymbolKeyword(_) => Ty::Unknown,
            TSType::TSArrayType(array) => {
                Ty::Array(Box::new(self.parse_ts_type(&array.element_type, depth + 1)))
            }
            TSType::TSTupleType(tuple) => {
                let elems: Vec<Ty> = tuple
                    .element_types
                    .iter()
                    .map(|item| {
                        ts_tuple_element_as_type(item)
                            .map(|t| self.parse_ts_type(t, depth + 1))
                            .unwrap_or(Ty::Unknown)
                    })
                    .collect();
                Ty::Tuple(elems)
            }
            TSType::TSUnionType(union) => {
                let mut types: Vec<Ty> = Vec::new();
                for t in &union.types {
                    let parsed = self.parse_ts_type(t, depth + 1);
                    match parsed {
                        Ty::Union(inner) => types.extend(inner),
                        other => types.push(other),
                    }
                }
                let has_nullish = types.iter().any(|t| matches!(t, Ty::Null | Ty::Undefined));
                types.retain(|t| !matches!(t, Ty::Null | Ty::Undefined));
                if types.len() == 1 {
                    if has_nullish {
                        return Ty::Union(vec![types.remove(0), Ty::Undefined]);
                    }
                    return types.remove(0);
                }
                if types.iter().all(|t| t.is_array()) && !types.is_empty() {
                    if let Some(Ty::Array(first)) = types.first() {
                        return Ty::Array(first.clone());
                    }
                    return Ty::Array(Box::new(Ty::Unknown));
                }
                if types.is_empty() {
                    Ty::Unknown
                } else {
                    Ty::Union(types)
                }
            }
            TSType::TSIntersectionType(intersection) => {
                let mut merged: Option<Ty> = None;
                for t in &intersection.types {
                    let parsed = self.parse_ts_type(t, depth + 1);
                    if matches!(parsed, Ty::Unknown | Ty::Any | Ty::Object) {
                        continue;
                    }
                    merged = Some(match merged {
                        Some(prev) => merge_ty(&prev, &parsed),
                        None => parsed,
                    });
                }
                merged.unwrap_or(Ty::Object)
            }
            TSType::TSTypeReference(reference) => {
                let name = match &reference.type_name {
                    TSTypeName::IdentifierReference(id) => id.name.as_str().to_string(),
                    TSTypeName::QualifiedName(q) => q.right.name.as_str().to_string(),
                    TSTypeName::ThisExpression(_) => "this".to_string(),
                };
                let args: Vec<Ty> = reference
                    .type_arguments
                    .as_ref()
                    .map(|args| {
                        args.params
                            .iter()
                            .map(|p| self.parse_ts_type(p, depth + 1))
                            .collect()
                    })
                    .unwrap_or_default();
                match name.as_str() {
                    "string" | "String" | "ReadonlyString" => Ty::String,
                    "number" | "Number" => Ty::Number,
                    "boolean" | "Boolean" => Ty::Boolean,
                    "void" => Ty::Void,
                    "undefined" => Ty::Undefined,
                    "null" => Ty::Null,
                    "any" | "unknown" | "never" => Ty::Any,
                    "Array" | "ReadonlyArray" => {
                        Ty::Array(Box::new(args.into_iter().next().unwrap_or(Ty::Unknown)))
                    }
                    "Map" | "ReadonlyMap" | "WeakMap" => Ty::Map(
                        Box::new(args.first().cloned().unwrap_or(Ty::Unknown)),
                        Box::new(args.get(1).cloned().unwrap_or(Ty::Unknown)),
                    ),
                    "Set" | "ReadonlySet" | "WeakSet" => {
                        Ty::Set(Box::new(args.first().cloned().unwrap_or(Ty::Unknown)))
                    }
                    "Promise" | "PromiseLike" => {
                        Ty::Promise(Box::new(args.first().cloned().unwrap_or(Ty::Unknown)))
                    }
                    "TemplateStringsArray" => Ty::Array(Box::new(Ty::String)),
                    "LuaMultiReturn" => {
                        let elems = match args.first() {
                            Some(Ty::Tuple(v)) => v.clone(),
                            Some(Ty::Array(inner)) => vec![(**inner).clone()],
                            _ => vec![],
                        };
                        Ty::MultiReturn(elems)
                    }
                    "LuaTable" => Ty::ObjectProps(lua_table_props(false, false)),
                    "LuaMap" => Ty::ObjectProps(lua_table_props(false, true)),
                    "LuaSet" => Ty::ObjectProps(lua_table_props(true, true)),
                    _ if is_lua_extension_type(&name) => Ty::Extension(name.clone(), args),
                    "Readonly" | "Partial" | "Required" => args
                        .first()
                        .cloned()
                        .unwrap_or(Ty::Unknown),
                    "RegExp" => Ty::RegExp,
                    "Object" => Ty::Object,
                    "Function" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Unknown),
                    }),
                    _ => {
                        if let Some(alias) = self.type_aliases.get(&name) {
                            return alias.clone();
                        }
                        if let Some(info) = self.lookup_var(&name) {
                            if let Ty::Function(_) = &info.ty {
                                return info.ty.clone();
                            }
                        }
                        Ty::Unknown
                    }
                }
            }
            TSType::TSFunctionType(f) => {
                let self_void = f
                    .this_param
                    .as_ref()
                    .is_some_and(|p| self.type_is_void(&p.type_annotation))
                    || self.annotations_before(f.span.start).no_self
                    || self.file_no_self
                    || self.options.no_implicit_self;
                let params = f
                    .params
                    .items
                    .iter()
                    .map(|p| self.parse_type_annotation(&p.pattern.type_annotation))
                    .collect();
                let ret = self.parse_ts_type(&f.return_type.type_annotation, depth + 1);
                Ty::Function(FnSig {
                    self_void,
                    params,
                    ret: Box::new(ret),
                })
            }
            TSType::TSConstructorType(c) => {
                let params = c
                    .params
                    .items
                    .iter()
                    .map(|p| self.parse_type_annotation(&p.pattern.type_annotation))
                    .collect();
                let ret = self.parse_ts_type(&c.return_type.type_annotation, depth + 1);
                Ty::Function(FnSig {
                    self_void: false,
                    params,
                    ret: Box::new(ret),
                })
            }
            TSType::TSTypeLiteral(lit) => {
                let mut props = std::collections::HashMap::new();
                let mut dynamic = false;
                for member in &lit.members {
                    match member {
                        TSSignature::TSPropertySignature(p) => {
                            let name = match &p.key {
                                PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
                                PropertyKey::StringLiteral(s) => Some(s.value.to_string()),
                                PropertyKey::NumericLiteral(n) => Some(format!("{}", n.value)),
                                _ => None,
                            };
                            if let Some(name) = name {
                                let mut ty = p
                                    .type_annotation
                                    .as_ref()
                                    .map(|a| self.parse_ts_type(&a.type_annotation, depth + 1))
                                    .unwrap_or(Ty::Unknown);
                                if self.annotations_before(p.span.start).no_self {
                                    ty = ty.mark_no_self();
                                }
                                props.insert(name, ty);
                            } else {
                                dynamic = true;
                            }
                        }
                        TSSignature::TSMethodSignature(m) => {
                            let name = match &m.key {
                                PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
                                PropertyKey::StringLiteral(s) => Some(s.value.to_string()),
                                PropertyKey::NumericLiteral(n) => Some(format!("{}", n.value)),
                                _ => None,
                            };
                            if let Some(name) = name {
                                props.insert(name, self.method_signature_ty(m));
                            } else {
                                dynamic = true;
                            }
                        }
                        TSSignature::TSIndexSignature(_) => dynamic = true,
                        _ => {}
                    }
                }
                if dynamic || props.is_empty() {
                    Ty::Object
                } else {
                    Ty::ObjectProps(props)
                }
            }
            TSType::TSLiteralType(lit) => match &lit.literal {
                TSLiteral::StringLiteral(_) | TSLiteral::TemplateLiteral(_) => Ty::String,
                TSLiteral::NumericLiteral(_) | TSLiteral::BigIntLiteral(_) => Ty::Number,
                TSLiteral::BooleanLiteral(_) => Ty::Boolean,
                TSLiteral::UnaryExpression(_) => Ty::Number,
            },
            TSType::TSParenthesizedType(p) => self.parse_ts_type(&p.type_annotation, depth + 1),
            TSType::TSTypeOperatorType(op) => self.parse_ts_type(&op.type_annotation, depth + 1),
            TSType::TSNamedTupleMember(member) => member
                .element_type
                .as_ts_type()
                .map(|t| self.parse_ts_type(t, depth + 1))
                .unwrap_or(Ty::Unknown),
            TSType::TSTypeQuery(query) => match &query.expr_name {
                TSTypeQueryExprName::IdentifierReference(id) => {
                    self.lookup_type(id.name.as_str())
                }
                TSTypeQueryExprName::QualifiedName(q) => {
                    let base = self.resolve_type_query_ty(&q.left);
                    let key = q.right.name.as_str();
                    match base.strip_nullish() {
                        Ty::ObjectProps(props) => {
                            props.get(key).cloned().unwrap_or(Ty::Unknown)
                        }
                        _ => Ty::Unknown,
                    }
                }
                _ => Ty::Unknown,
            },
            TSType::TSIndexedAccessType(indexed) => {
                let obj = self.parse_ts_type(&indexed.object_type, depth + 1);
                if obj.is_array() {
                    obj.element_type()
                } else {
                    Ty::Unknown
                }
            }
            TSType::TSConditionalType(cond) => {
                let _ = cond;
                Ty::Unknown
            }
            TSType::TSMappedType(_) => Ty::Object,
            TSType::TSImportType(_) => Ty::Unknown,
            TSType::TSInferType(_) => Ty::Unknown,
            TSType::TSTemplateLiteralType(_) => Ty::String,
            TSType::TSThisType(_) => Ty::Unknown,
            TSType::TSTypePredicate(_) => Ty::Boolean,
            TSType::JSDocNullableType(t) => self.parse_ts_type(&t.type_annotation, depth + 1),
            TSType::JSDocNonNullableType(t) => self.parse_ts_type(&t.type_annotation, depth + 1),
            TSType::JSDocUnknownType(_) => Ty::Any,
            TSType::TSIntrinsicKeyword(_) => Ty::Unknown,
        }
    }

    pub fn method_signature_ty(&self, m: &TSMethodSignature<'a>) -> Ty {
        match m.kind {
            TSMethodSignatureKind::Get => m
                .return_type
                .as_ref()
                .map(|a| self.parse_ts_type(&a.type_annotation, 0))
                .unwrap_or(Ty::Unknown),
            TSMethodSignatureKind::Set => m
                .params
                .items
                .first()
                .map(|p| self.parse_type_annotation(&p.pattern.type_annotation))
                .unwrap_or(Ty::Unknown),
            TSMethodSignatureKind::Method => {
                let self_void = m
                    .this_param
                    .as_ref()
                    .is_some_and(|p| self.type_is_void(&p.type_annotation))
                    || self.annotations_before(m.span.start).no_self;
                let params = m
                    .params
                    .items
                    .iter()
                    .map(|p| self.parse_type_annotation(&p.pattern.type_annotation))
                    .collect();
                let ret = m
                    .return_type
                    .as_ref()
                    .map(|a| self.parse_ts_type(&a.type_annotation, 0))
                    .unwrap_or(Ty::Unknown);
                Ty::Function(FnSig {
                    self_void,
                    params,
                    ret: Box::new(ret),
                })
            }
        }
    }

    fn resolve_type_query_ty(&self, name: &TSTypeName<'a>) -> Ty {
        match name {
            TSTypeName::IdentifierReference(id) => self.lookup_type(id.name.as_str()),
            TSTypeName::QualifiedName(q) => {
                let base = self.resolve_type_query_ty(&q.left);
                let key = q.right.name.as_str();
                match base.strip_nullish() {
                    Ty::ObjectProps(props) => props.get(key).cloned().unwrap_or(Ty::Unknown),
                    _ => Ty::Unknown,
                }
            }
            TSTypeName::ThisExpression(_) => Ty::Unknown,
        }
    }

    pub fn type_is_void(
        &self,
        annotation: &Option<oxc_allocator::Box<'a, TSTypeAnnotation<'a>>>,
    ) -> bool {
        matches!(
            annotation.as_ref().map(|a| &a.type_annotation),
            Some(TSType::TSVoidKeyword(_))
        )
    }

    pub fn function_context_from_params(&self, params: &FormalParameters<'a>) -> FnSig {
        let param_types = params
            .items
            .iter()
            .map(|p| self.parse_type_annotation(&p.pattern.type_annotation))
            .collect();
        let self_void = self.file_no_self || self.options.no_implicit_self;
        FnSig {
            self_void,
            params: param_types,
            ret: Box::new(Ty::Unknown),
        }
    }

    // ----- type inference for expressions (best effort) -----

    pub fn infer_expr_ty(&self, expr: &Expression<'a>) -> Ty {
        match expr {
            Expression::NumericLiteral(_) => Ty::Number,
            Expression::StringLiteral(_) | Expression::TemplateLiteral(_) => Ty::String,
            Expression::BooleanLiteral(_) => Ty::Boolean,
            Expression::NullLiteral(_) => Ty::Null,
            Expression::ArrayExpression(arr) => {
                let mut elem = Ty::Unknown;
                for el in &arr.elements {
                    if let Some(expr) = el.as_expression() {
                        let t = self.infer_expr_ty(expr);
                        if matches!(elem, Ty::Unknown) && !matches!(t, Ty::Unknown) {
                            elem = t;
                        }
                    } else if let ArrayExpressionElement::SpreadElement(sp) = el {
                        let t = self.infer_expr_ty(&sp.argument);
                        if t.is_array() {
                            let et = t.element_type();
                            if matches!(elem, Ty::Unknown) && !matches!(et, Ty::Unknown) {
                                elem = et;
                            }
                        }
                    }
                }
                Ty::Array(Box::new(elem))
            }
            Expression::ObjectExpression(obj) => {
                let mut props = std::collections::HashMap::new();
                let mut has_dynamic = false;
                for prop in &obj.properties {
                    match prop {
                        ObjectPropertyKind::ObjectProperty(p) => {
                            if p.computed {
                                has_dynamic = true;
                                continue;
                            }
                            if let Some(name) = static_prop_name(&p.key) {
                                let ty = if p.shorthand {
                                    if let Expression::Identifier(id) = &p.value {
                                        self.lookup_type(&id.name)
                                    } else {
                                        self.infer_expr_ty(&p.value)
                                    }
                                } else {
                                    self.infer_expr_ty(&p.value)
                                };
                                props.insert(name, ty);
                            }
                        }
                        ObjectPropertyKind::SpreadProperty(_) => has_dynamic = true,
                    }
                }
                if has_dynamic {
                    Ty::Object
                } else {
                    Ty::ObjectProps(props)
                }
            }
            Expression::ArrowFunctionExpression(f) => {
                let mut sig = self.function_context_from_params(&f.params);
                let mut ret = self.parse_type_annotation(&f.return_type);
                if matches!(ret, Ty::Unknown) {
                    let ret2 = self.infer_callback_return_ty(expr);
                    if !matches!(ret2, Ty::Unknown) {
                        ret = ret2;
                    }
                }
                sig.ret = Box::new(ret);
                Ty::Function(sig)
            }
            Expression::FunctionExpression(f) => {
                let mut ty = self.function_ty_from_decl(f);
                if let Ty::Function(sig) = &mut ty {
                    if matches!(*sig.ret, Ty::Unknown) {
                        if let Some(body) = &f.body {
                            if let Some(ret) = find_return_ty(self, &body.statements) {
                                sig.ret = Box::new(ret);
                            }
                        }
                    }
                }
                ty
            }
            Expression::ParenthesizedExpression(p) => self.infer_expr_ty(&p.expression),
            Expression::TSAsExpression(e) => {
                let parsed = self.parse_ts_type(&e.type_annotation, 0);
                if matches!(parsed, Ty::Unknown | Ty::Any) {
                    self.infer_expr_ty(&e.expression)
                } else {
                    parsed
                }
            }
            Expression::TSSatisfiesExpression(e) => self.infer_expr_ty(&e.expression),
            Expression::TSNonNullExpression(e) => self.infer_expr_ty(&e.expression),
            Expression::TSTypeAssertion(e) => self.infer_expr_ty(&e.expression),
            Expression::Identifier(id) => self.lookup_type(&id.name),
            Expression::NewExpression(new) => self.infer_new_ty(new),
            Expression::CallExpression(call) => self.infer_call_ty(call),
            Expression::BinaryExpression(bin) => {
                use oxc_syntax::operator::BinaryOperator::*;
                match bin.operator {
                    Addition => {
                        let l = self.infer_expr_ty(&bin.left);
                        let r = self.infer_expr_ty(&bin.right);
                        if l.is_string() || r.is_string() {
                            Ty::String
                        } else {
                            Ty::Number
                        }
                    }
                    Subtraction | Multiplication | Division | Remainder | Exponential => Ty::Number,
                    Equality | Inequality | StrictEquality | StrictInequality | LessThan
                    | LessEqualThan | GreaterThan | GreaterEqualThan | In | Instanceof => {
                        Ty::Boolean
                    }
                    _ => Ty::Number,
                }
            }
            Expression::LogicalExpression(l) => {
                let left = self.infer_expr_ty(&l.left);
                let right = self.infer_expr_ty(&l.right);
                if !matches!(left, Ty::Unknown) {
                    left
                } else {
                    right
                }
            }
            Expression::UnaryExpression(u) => {
                use oxc_syntax::operator::UnaryOperator::*;
                match u.operator {
                    LogicalNot | Delete | Typeof => {
                        if matches!(u.operator, Typeof) {
                            Ty::String
                        } else {
                            Ty::Boolean
                        }
                    }
                    Void => Ty::Undefined,
                    _ => Ty::Number,
                }
            }
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::CallExpression(call) => self.infer_call_ty(call),
                ChainElement::ComputedMemberExpression(m) => {
                    let obj = self.infer_expr_ty(&m.object);
                    if obj.is_array() || obj.is_string() {
                        if obj.is_string() {
                            Ty::String
                        } else {
                            obj.element_type()
                        }
                    } else {
                        Ty::Unknown
                    }
                }
                ChainElement::StaticMemberExpression(m) => {
                    self.infer_member_ty(&m.object, m.property.name.as_str())
                }
                ChainElement::PrivateFieldExpression(_) | ChainElement::TSNonNullExpression(_) => {
                    Ty::Unknown
                }
            },
            Expression::StaticMemberExpression(m) => {
                self.infer_member_ty(&m.object, m.property.name.as_str())
            }
            Expression::ComputedMemberExpression(m) => {
                let obj = self.infer_expr_ty(&m.object);
                if let Ty::Tuple(elems) = obj.strip_nullish() {
                    if let Expression::NumericLiteral(n) = &m.expression {
                        return elems.get(n.value as usize).cloned().unwrap_or(Ty::Unknown);
                    }
                    return elems.first().cloned().unwrap_or(Ty::Unknown);
                }
                if obj.is_array() {
                    obj.element_type()
                } else if obj.is_string() {
                    Ty::String
                } else if let Ty::ObjectProps(props) = obj.strip_nullish() {
                    if let Expression::StringLiteral(s) = &m.expression {
                        props.get(s.value.as_str()).cloned().unwrap_or(Ty::Unknown)
                    } else {
                        Ty::Unknown
                    }
                } else {
                    Ty::Unknown
                }
            }
            Expression::AssignmentExpression(a) => {
                if let AssignmentTarget::AssignmentTargetIdentifier(id) = &a.left {
                    self.lookup_type(&id.name)
                } else {
                    self.infer_expr_ty(&a.right)
                }
            }
            Expression::SequenceExpression(seq) => seq
                .expressions
                .last()
                .map(|e| self.infer_expr_ty(e))
                .unwrap_or(Ty::Unknown),
            Expression::AwaitExpression(a) => match self.infer_expr_ty(&a.argument).strip_nullish()
            {
                Ty::Promise(inner) => *inner,
                other => other,
            },
            Expression::ConditionalExpression(c) => {
                let a = self.infer_expr_ty(&c.consequent);
                let b = self.infer_expr_ty(&c.alternate);
                if matches!(a, Ty::Unknown) {
                    b
                } else {
                    a
                }
            }
            Expression::ClassExpression(c) => self.infer_new_ty_from_class(c).unwrap_or(Ty::Object),
            _ => Ty::Unknown,
        }
    }

    fn infer_new_ty(&self, new: &NewExpression<'a>) -> Ty {
        match &new.callee {
            Expression::Identifier(id) => match id.name.as_str() {
                "Array" => Ty::Array(Box::new(Ty::Unknown)),
                "Map" | "WeakMap" => {
                    let mut key = Ty::Unknown;
                    let mut val = Ty::Unknown;
                    if let Some(args) = &new.type_arguments {
                        key = args
                            .params
                            .first()
                            .map(|t| self.parse_ts_type(t, 0))
                            .unwrap_or(Ty::Unknown);
                        val = args
                            .params
                            .get(1)
                            .map(|t| self.parse_ts_type(t, 0))
                            .unwrap_or(Ty::Unknown);
                    }
                    if (matches!(key, Ty::Unknown) || matches!(val, Ty::Unknown))
                        && new
                            .arguments
                            .first()
                            .and_then(|a| a.as_expression())
                            .is_some_and(|e| matches!(e, Expression::ArrayExpression(_)))
                    {
                        if let Some(Expression::ArrayExpression(arr)) =
                            new.arguments.first().and_then(|a| a.as_expression())
                        {
                            for el in &arr.elements {
                                if let Some(Expression::ArrayExpression(pair)) =
                                    el.as_expression()
                                {
                                    if matches!(key, Ty::Unknown) {
                                        if let Some(first) =
                                            pair.elements.first().and_then(|e| e.as_expression())
                                        {
                                            let t = self.infer_expr_ty(first);
                                            if !matches!(t, Ty::Unknown) {
                                                key = t;
                                            }
                                        }
                                    }
                                    if matches!(val, Ty::Unknown) {
                                        if let Some(second) =
                                            pair.elements.get(1).and_then(|e| e.as_expression())
                                        {
                                            let t = self.infer_expr_ty(second);
                                            if !matches!(t, Ty::Unknown) {
                                                val = t;
                                            }
                                        }
                                    }
                                    if !matches!(key, Ty::Unknown)
                                        && !matches!(val, Ty::Unknown)
                                    {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Ty::Map(Box::new(key), Box::new(val))
                }
                "Set" | "WeakSet" => {
                    let elem = if let Some(args) = &new.type_arguments {
                        args.params
                            .first()
                            .map(|t| self.parse_ts_type(t, 0))
                            .unwrap_or(Ty::Unknown)
                    } else if let Some(arg) = new.arguments.first().and_then(|a| a.as_expression())
                    {
                        let t = self.infer_expr_ty(arg);
                        if t.is_array() {
                            t.element_type()
                        } else {
                            Ty::Unknown
                        }
                    } else {
                        Ty::Unknown
                    };
                    Ty::Set(Box::new(elem))
                }
                "Promise" => {
                    let inner = new
                        .type_arguments
                        .as_ref()
                        .and_then(|a| a.params.first())
                        .map(|t| self.parse_ts_type(t, 0))
                        .unwrap_or(Ty::Unknown);
                    Ty::Promise(Box::new(inner))
                }
                "LuaTable" => Ty::ObjectProps(lua_table_props(false, false)),
                "LuaMap" => Ty::ObjectProps(lua_table_props(false, true)),
                "LuaSet" => Ty::ObjectProps(lua_table_props(true, true)),
                "RegExp" => Ty::RegExp,
                "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError"
                | "URIError" => Ty::Object,
                _ => {
                    if let Some(ty) = self.type_aliases.get(id.name.as_str()) {
                        if !matches!(ty, Ty::Unknown) {
                            return ty.clone();
                        }
                    }
                    if let Some(info) = self.lookup_var(id.name.as_str()) {
                        if matches!(info.ty, Ty::ObjectProps(_)) {
                            return info.ty.clone();
                        }
                    }
                    Ty::Object
                }
            },
            Expression::StaticMemberExpression(m) => {
                self.infer_member_ty(&m.object, m.property.name.as_str())
            }
            _ => Ty::Unknown,
        }
    }

    fn infer_new_ty_from_class(&self, _class: &Class<'a>) -> Option<Ty> {
        Some(Ty::Object)
    }

    fn infer_member_ty(&self, object: &Expression<'a>, property: &str) -> Ty {
        // Builtin static properties.
        if let Expression::Identifier(id) = object {
            match (id.name.as_str(), property) {
                (
                    "Math",
                    "PI" | "E" | "LN10" | "LN2" | "LOG10E" | "LOG2E" | "SQRT1_2" | "SQRT2",
                ) => return Ty::Number,
                (
                    "Number",
                    "POSITIVE_INFINITY" | "NEGATIVE_INFINITY" | "NaN" | "EPSILON" | "MIN_VALUE"
                    | "MAX_VALUE" | "MIN_SAFE_INTEGER" | "MAX_SAFE_INTEGER",
                ) => return Ty::Number,
                ("Array", "isArray") => {
                    return Ty::Function(FnSig {
                        self_void: true,
                        params: vec![Ty::Any],
                        ret: Box::new(Ty::Boolean),
                    })
                }
                (_, "length") => {
                    let obj_ty = self.lookup_type(id.name.as_str());
                    if obj_ty.is_array() || obj_ty.is_string() {
                        return Ty::Number;
                    }
                }
                ("Promise", "resolve" | "reject" | "all" | "race" | "allSettled" | "any") => {
                    return Ty::Function(FnSig {
                        self_void: true,
                        params: vec![],
                        ret: Box::new(Ty::Promise(Box::new(Ty::Unknown))),
                    })
                }
                _ => {}
            }
        }
        let obj = self.infer_expr_ty(object);
        if let Ty::ObjectProps(props) = obj.strip_nullish() {
            if let Some(t) = props.get(property) {
                return t.clone();
            }
        }
        if property == "length" {
            if obj.is_array() || obj.is_string() {
                return Ty::Number;
            }
        }
        if property == "raw" && obj.is_array() {
            return Ty::Array(Box::new(Ty::String));
        }
        if obj.is_string() {
            return match property {
                "toLowerCase" | "toUpperCase" | "trim" | "trimStart" | "trimEnd" | "trimLeft"
                | "trimRight" | "slice" | "substring" | "substr" | "charAt" | "repeat"
                | "padStart" | "padEnd" | "replace" | "replaceAll" | "concat" => {
                    Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::String),
                    })
                }
                "split" => Ty::Function(FnSig {
                    self_void: false,
                    params: vec![],
                    ret: Box::new(Ty::Array(Box::new(Ty::String))),
                }),
                "charCodeAt" | "indexOf" | "lastIndexOf" => Ty::Function(FnSig {
                    self_void: false,
                    params: vec![],
                    ret: Box::new(Ty::Number),
                }),
                "startsWith" | "endsWith" | "includes" => Ty::Function(FnSig {
                    self_void: false,
                    params: vec![],
                    ret: Box::new(Ty::Boolean),
                }),
                _ => Ty::Unknown,
            };
        }
        if obj.is_array() {
            let elem = obj.element_type();
            return match property {
                "push" | "unshift" | "indexOf" | "lastIndexOf" | "findIndex" => {
                    Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Number),
                    })
                }
                "pop" | "shift" | "at" | "find" => Ty::Function(FnSig {
                    self_void: false,
                    params: vec![],
                    ret: Box::new(elem),
                }),
                "map" | "filter" | "slice" | "concat" | "flat" | "flatMap" | "reverse" | "sort"
                | "splice" | "fill" | "toReversed" | "toSorted" | "toSpliced" | "with" => {
                    Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Array(Box::new(Ty::Unknown))),
                    })
                }
                "some" | "every" | "includes" => Ty::Function(FnSig {
                    self_void: false,
                    params: vec![],
                    ret: Box::new(Ty::Boolean),
                }),
                "join" => Ty::Function(FnSig {
                    self_void: false,
                    params: vec![],
                    ret: Box::new(Ty::String),
                }),
                "forEach" => Ty::Function(FnSig {
                    self_void: false,
                    params: vec![],
                    ret: Box::new(Ty::Void),
                }),
                _ => Ty::Unknown,
            };
        }
        match obj.strip_nullish() {
            Ty::Map(key, val) => {
                return match property {
                    "size" => Ty::Number,
                    "has" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Boolean),
                    }),
                    "entries" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Array(Box::new(Ty::Tuple(vec![
                            (*key).clone(),
                            (*val).clone(),
                        ])))),
                    }),
                    "keys" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Array(key)),
                    }),
                    "values" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Array(val)),
                    }),
                    "get" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: val,
                    }),
                    "set" | "delete" | "clear" | "forEach" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Unknown),
                    }),
                    _ => Ty::Unknown,
                };
            }
            Ty::Set(elem) => {
                return match property {
                    "size" => Ty::Number,
                    "has" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Boolean),
                    }),
                    "entries" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Array(Box::new(Ty::Tuple(vec![
                            (*elem).clone(),
                            (*elem).clone(),
                        ])))),
                    }),
                    "keys" | "values" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Array(elem)),
                    }),
                    "add" | "delete" | "clear" | "forEach" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Unknown),
                    }),
                    _ => Ty::Unknown,
                };
            }
            Ty::Promise(inner) => {
                return match property {
                    "then" | "catch" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Promise(inner)),
                    }),
                    "finally" => Ty::Function(FnSig {
                        self_void: false,
                        params: vec![],
                        ret: Box::new(Ty::Promise(inner)),
                    }),
                    _ => Ty::Unknown,
                };
            }
            _ => {}
        }
        Ty::Unknown
    }

    pub fn function_ty_from_decl(&self, f: &Function<'a>) -> Ty {
        let self_void = self.function_decl_self_void(f);
        let params = f
            .params
            .items
            .iter()
            .map(|p| self.parse_type_annotation(&p.pattern.type_annotation))
            .collect();
        let mut ret = self.parse_type_annotation(&f.return_type);
        if matches!(ret, Ty::Unknown) {
            if let Some(body) = &f.body {
                if let Some(inferred) = find_return_ty(self, &body.statements) {
                    ret = inferred;
                }
            }
        }
        Ty::Function(FnSig {
            self_void,
            params,
            ret: Box::new(ret),
        })
    }

    pub fn function_decl_self_void(&self, f: &Function<'a>) -> bool {
        if let Some(this_param) = &f.this_param {
            if self.type_is_void(&this_param.type_annotation) {
                return true;
            }
        }
        let annotations = self.annotations_before(f.span.start);
        annotations.no_self || self.file_no_self || self.options.no_implicit_self
    }

    fn infer_callback_return_ty(&self, expr: &Expression<'a>) -> Ty {
        match expr {
            Expression::ArrowFunctionExpression(arrow) => {
                let declared = arrow
                    .return_type
                    .as_ref()
                    .map(|t| self.parse_ts_type(&t.type_annotation, 0))
                    .unwrap_or(Ty::Unknown);
                if !matches!(declared, Ty::Unknown) {
                    return declared;
                }
                if arrow.expression {
                    if let Some(Statement::ExpressionStatement(es)) = arrow.body.statements.first()
                    {
                        return self.infer_expr_ty(&es.expression);
                    }
                }
                find_return_ty(self, &arrow.body.statements).unwrap_or(Ty::Unknown)
            }
            Expression::FunctionExpression(f) => {
                let declared = f
                    .return_type
                    .as_ref()
                    .map(|t| self.parse_ts_type(&t.type_annotation, 0))
                    .unwrap_or(Ty::Unknown);
                if !matches!(declared, Ty::Unknown) {
                    return declared;
                }
                f.body
                    .as_ref()
                    .and_then(|b| find_return_ty(self, &b.statements))
                    .unwrap_or(Ty::Unknown)
            }
            Expression::ParenthesizedExpression(p) => self.infer_callback_return_ty(&p.expression),
            _ => Ty::Unknown,
        }
    }

    fn infer_call_ty(&self, call: &CallExpression<'a>) -> Ty {
        let callee_ty = self.infer_expr_ty(&call.callee);
        if let Ty::Extension(kind, params) = callee_ty.strip_nullish() {
            return extension_return_ty(&kind, &params);
        }
        if let Expression::Identifier(id) = &call.callee {
            if id.name == "$multi" {
                let elems = call
                    .arguments
                    .iter()
                    .filter_map(|a| a.as_expression())
                    .map(|e| self.infer_expr_ty(e))
                    .collect();
                return Ty::MultiReturn(elems);
            }
        }
        if let Expression::StaticMemberExpression(m) = &call.callee {
            let obj_ty = self.infer_expr_ty(&m.object);
            if obj_ty.is_array() {
                return match m.property.name.as_str() {
                    "map" | "filter" | "slice" | "concat" | "flat" | "flatMap" | "reverse"
                    | "sort" | "splice" | "fill" | "toReversed" | "toSorted" | "toSpliced"
                    | "with" => Ty::Array(Box::new(Ty::Unknown)),
                    "join" => Ty::String,
                    "push" | "unshift" | "indexOf" | "findIndex" => Ty::Number,
                    "some" | "every" | "includes" => Ty::Boolean,
                    "pop" | "shift" | "at" | "find" => obj_ty.element_type(),
                    _ => Ty::Unknown,
                };
            }
            if obj_ty.is_string() {
                return match m.property.name.as_str() {
                    "toLowerCase" | "toUpperCase" | "trim" | "trimStart" | "trimEnd"
                    | "trimLeft" | "trimRight" | "slice" | "substring" | "substr" | "charAt"
                    | "repeat" | "padStart" | "padEnd" | "replace" | "replaceAll" | "concat" => {
                        Ty::String
                    }
                    "split" => Ty::Array(Box::new(Ty::String)),
                    "charCodeAt" | "indexOf" | "lastIndexOf" => Ty::Number,
                    "startsWith" | "endsWith" | "includes" => Ty::Boolean,
                    _ => Ty::Unknown,
                };
            }
            match obj_ty.strip_nullish() {
                Ty::Map(key, val) => {
                    return match m.property.name.as_str() {
                        "entries" => Ty::Array(Box::new(Ty::Tuple(vec![*key, *val]))),
                        "keys" => Ty::Array(key),
                        "values" => Ty::Array(val),
                        "get" => *val,
                        "has" => Ty::Boolean,
                        _ => Ty::Unknown,
                    };
                }
                Ty::Set(elem) => {
                    return match m.property.name.as_str() {
                        "entries" => Ty::Array(Box::new(Ty::Tuple(vec![(*elem).clone(), *elem]))),
                        "keys" | "values" => Ty::Array(elem),
                        "has" => Ty::Boolean,
                        _ => Ty::Unknown,
                    };
                }
                Ty::Promise(inner) => {
                    let callback_ret = call
                        .arguments
                        .first()
                        .and_then(|a| a.as_expression())
                        .map(|e| self.infer_callback_return_ty(e))
                        .unwrap_or(Ty::Unknown);
                    return match m.property.name.as_str() {
                        "then" | "catch" => {
                            let unwrapped = match callback_ret.strip_nullish() {
                                Ty::Promise(inner_ret) => *inner_ret,
                                Ty::Unknown => *inner,
                                other => other,
                            };
                            Ty::Promise(Box::new(unwrapped))
                        }
                        "finally" => Ty::Promise(inner),
                        _ => Ty::Unknown,
                    };
                }
                _ => {}
            }
            if let Expression::Identifier(id) = &m.object {
                match (id.name.as_str(), m.property.name.as_str()) {
                    (
                        "Math",
                        "max" | "min" | "abs" | "floor" | "ceil" | "round" | "sqrt" | "pow" | "sin"
                        | "cos" | "tan" | "random" | "log" | "exp" | "trunc" | "sign" | "atan2"
                        | "log2" | "log10" | "log1p",
                    ) => return Ty::Number,
                    ("JSON", "stringify") => return Ty::String,
                    ("Promise", "resolve") => {
                        let arg_ty = call
                            .arguments
                            .first()
                            .and_then(|a| a.as_expression())
                            .map(|e| self.infer_expr_ty(e))
                            .unwrap_or(Ty::Unknown);
                        return Ty::Promise(Box::new(arg_ty));
                    }
                    ("Promise", "reject") => {
                        return Ty::Promise(Box::new(Ty::Unknown));
                    }
                    ("Promise", "all" | "race" | "any") => {
                        let arg_ty = call
                            .arguments
                            .first()
                            .and_then(|a| a.as_expression())
                            .map(|e| self.infer_expr_ty(e))
                            .unwrap_or(Ty::Unknown);
                        let mut elem = if arg_ty.is_array() {
                            arg_ty.element_type()
                        } else {
                            Ty::Unknown
                        };
                        if let Ty::Promise(inner) = elem.strip_nullish() {
                            elem = *inner;
                        }
                        if matches!(m.property.name.as_str(), "race" | "any") {
                            return Ty::Promise(Box::new(elem));
                        }
                        return Ty::Promise(Box::new(Ty::Array(Box::new(elem))));
                    }
                    ("Promise", "allSettled") => {
                        return Ty::Promise(Box::new(Ty::Array(Box::new(Ty::Object))));
                    }
                    ("Object", "keys") => return Ty::Array(Box::new(Ty::String)),
                    ("Object", "values") => {
                        let arg_ty = call
                            .arguments
                            .first()
                            .and_then(|a| a.as_expression())
                            .map(|e| self.infer_expr_ty(e))
                            .unwrap_or(Ty::Unknown);
                        let value_ty = object_value_ty(&arg_ty);
                        return Ty::Array(Box::new(value_ty));
                    }
                    ("Object", "entries") => {
                        let arg_ty = call
                            .arguments
                            .first()
                            .and_then(|a| a.as_expression())
                            .map(|e| self.infer_expr_ty(e))
                            .unwrap_or(Ty::Unknown);
                        let value_ty = object_value_ty(&arg_ty);
                        return Ty::Array(Box::new(Ty::Tuple(vec![
                            Ty::String,
                            value_ty,
                        ])));
                    }
                    ("Array", "from" | "of") => return Ty::Array(Box::new(Ty::Unknown)),
                    _ => {}
                }
            }
        }
        if let Ty::Function(sig) = callee_ty.strip_nullish() {
            return *sig.ret;
        }
        Ty::Unknown
    }
}

impl<'a> Transform<'a> {
    pub fn class_accessor_has(&self, class_name: &str, prop: &str) -> bool {
        self.class_accessors
            .get(class_name)
            .is_some_and(|set| set.contains(prop))
    }
}

impl<'a> Transform<'a> {
    pub fn parse_ts_type_direct(&self, ty: &TSType<'a>) -> Ty {
        self.parse_ts_type(ty, 0)
    }
}

fn ts_tuple_element_as_type<'a>(element: &'a TSTupleElement<'a>) -> Option<&'a TSType<'a>> {
    if let Some(t) = element.as_ts_type() {
        return Some(t);
    }
    match element {
        TSTupleElement::TSOptionalType(t) => Some(&t.type_annotation),
        TSTupleElement::TSRestType(t) => Some(&t.type_annotation),
        _ => None,
    }
}

fn is_modifier_whitespace(text: &str) -> bool {
    const MODIFIERS: &[&str] = &[
        "export",
        "default",
        "declare",
        "abstract",
        "async",
        "public",
        "private",
        "protected",
        "static",
        "readonly",
        "override",
        "const",
    ];
    let mut rest = text;
    loop {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return true;
        }
        if let Some(after) = trimmed.strip_prefix('*') {
            rest = after;
            continue;
        }
        let mut matched = false;
        for modifier in MODIFIERS {
            if let Some(after) = trimmed.strip_prefix(modifier) {
                if after.is_empty()
                    || after
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_whitespace() || c == '(')
                {
                    rest = after;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            return false;
        }
    }
}

pub fn parse_annotations(text: &str) -> Annotations {
    let mut out = Annotations::default();
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
            {
                end += 1;
            }
            let tag = &lower[start..end];
            match tag {
                "noself" => out.no_self = true,
                "noselfinfile" => out.no_self_in_file = true,
                "compilemembersonly" => out.compile_members_only = true,
                "noresolution" => out.no_resolution = true,
                "customname" => {
                    let rest = &text[end..];
                    let trimmed = rest.trim_start();
                    let candidate = if let Some(after_paren) = trimmed.strip_prefix('(') {
                        after_paren.trim_start()
                    } else {
                        trimmed
                    };
                    if let Some(q @ ('"' | '\'')) = candidate.chars().next() {
                        let content = &candidate[1..];
                        if let Some(close) = content.find(q) {
                            out.custom_name = Some(content[..close].to_string());
                        }
                    } else {
                        let token: String = candidate
                            .chars()
                            .take_while(|c| {
                                !c.is_whitespace() && *c != '*' && *c != ')' && *c != '/'
                            })
                            .collect();
                        if !token.is_empty() {
                            out.custom_name = Some(token);
                        }
                    }
                }
                _ => {}
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

pub fn safe_identifier(name: &str) -> String {
    if name == "this" {
        return "self".to_string();
    }
    let is_kw = crate::printer::is_lua_keyword(name);
    let is_builtin = matches!(
        name,
        "_G" | "assert"
            | "arg"
            | "bit"
            | "bit32"
            | "collectgarbage"
            | "coroutine"
            | "debug"
            | "dofile"
            | "error"
            | "getmetatable"
            | "io"
            | "ipairs"
            | "load"
            | "loadstring"
            | "math"
            | "next"
            | "os"
            | "package"
            | "pairs"
            | "pcall"
            | "print"
            | "rawequal"
            | "rawget"
            | "rawlen"
            | "rawset"
            | "require"
            | "select"
            | "self"
            | "setmetatable"
            | "string"
            | "table"
            | "tonumber"
            | "tostring"
            | "type"
            | "unpack"
            | "xpcall"
    );
    let valid = !is_kw && !is_builtin && crate::printer::is_valid_lua_ident(name);
    if valid {
        return name.to_string();
    }
    let mut out = String::from("____");
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
            out.push_str(&format!("{:X}", ch as u32));
        }
    }
    out
}

pub fn fallback_normalize_specifier(spec: &str) -> String {
    let mut s = spec.to_string();
    for ext in [".d.ts", ".tsx", ".ts", ".mts", ".cts"] {
        if let Some(stripped) = s.strip_suffix(ext) {
            s = stripped.to_string();
            break;
        }
    }
    if let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_string();
    }
    s
}

fn sanitize_hint(hint: &str) -> String {
    let mut out = String::new();
    for ch in hint.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if out.is_empty() || !out.ends_with('_') {
            out.push('_');
        }
        if out.len() > 16 {
            break;
        }
    }
    if out.is_empty() {
        "tmp".to_string()
    } else {
        out
    }
}

fn object_value_ty(ty: &Ty) -> Ty {
    match ty.strip_nullish() {
        Ty::ObjectProps(props) => {
            let mut merged: Option<Ty> = None;
            for value in props.values() {
                if matches!(value, Ty::Unknown) {
                    continue;
                }
                merged = Some(match merged {
                    Some(existing) => merge_ty(&existing, value),
                    None => value.clone(),
                });
            }
            merged.unwrap_or(Ty::Unknown)
        }
        _ => Ty::Unknown,
    }
}

fn find_return_ty<'a>(ctx: &Transform<'a>, stmts: &[Statement<'a>]) -> Option<Ty> {
    fn walk<'a>(ctx: &Transform<'a>, stmt: &Statement<'a>) -> Option<Ty> {
        match stmt {
            Statement::ReturnStatement(r) => {
                let ty = r
                    .argument
                    .as_ref()
                    .map(|e| ctx.infer_expr_ty(e))
                    .unwrap_or(Ty::Undefined);
                Some(ty)
            }
            Statement::BlockStatement(b) => {
                for s in &b.body {
                    if let Some(t) = walk(ctx, s) {
                        return Some(t);
                    }
                }
                None
            }
            Statement::IfStatement(i) => {
                walk(ctx, &i.consequent).or_else(|| i.alternate.as_ref().and_then(|a| walk(ctx, a)))
            }
            Statement::TryStatement(t) => {
                for s in &t.block.body {
                    if let Some(x) = walk(ctx, s) {
                        return Some(x);
                    }
                }
                None
            }
            _ => None,
        }
    }
    for stmt in stmts {
        if let Some(t) = walk(ctx, stmt) {
            return Some(t);
        }
    }
    None
}

fn static_prop_name<'a>(key: &PropertyKey<'a>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StringLiteral(s) => Some(s.value.to_string()),
        PropertyKey::NumericLiteral(n) => Some(format!("{}", n.value)),
        _ => None,
    }
}

pub fn is_lua_extension_type(name: &str) -> bool {
    if !name.starts_with("Lua") {
        return false;
    }
    matches!(
        name,
        "LuaTableConstructor"
            | "LuaAddition"
            | "LuaAdditionMethod"
            | "LuaSubtraction"
            | "LuaSubtractionMethod"
            | "LuaMultiplication"
            | "LuaMultiplicationMethod"
            | "LuaDivision"
            | "LuaDivisionMethod"
            | "LuaModulo"
            | "LuaModuloMethod"
            | "LuaPower"
            | "LuaPowerMethod"
            | "LuaFloorDivision"
            | "LuaFloorDivisionMethod"
            | "LuaBitwiseAnd"
            | "LuaBitwiseAndMethod"
            | "LuaBitwiseOr"
            | "LuaBitwiseOrMethod"
            | "LuaBitwiseExclusiveOr"
            | "LuaBitwiseExclusiveOrMethod"
            | "LuaBitwiseLeftShift"
            | "LuaBitwiseLeftShiftMethod"
            | "LuaBitwiseRightShift"
            | "LuaBitwiseRightShiftMethod"
            | "LuaConcat"
            | "LuaConcatMethod"
            | "LuaLessThan"
            | "LuaLessThanMethod"
            | "LuaGreaterThan"
            | "LuaGreaterThanMethod"
            | "LuaNegation"
            | "LuaNegationMethod"
            | "LuaBitwiseNot"
            | "LuaBitwiseNotMethod"
            | "LuaLength"
            | "LuaLengthMethod"
            | "LuaTableGet"
            | "LuaTableGetMethod"
            | "LuaTableSet"
            | "LuaTableSetMethod"
            | "LuaTableAddKey"
            | "LuaTableAddKeyMethod"
            | "LuaTableHas"
            | "LuaTableHasMethod"
            | "LuaTableDelete"
            | "LuaTableDeleteMethod"
            | "LuaTableIsEmpty"
            | "LuaTableIsEmptyMethod"
    )
}

fn lua_table_props(is_set_only: bool, is_map: bool) -> std::collections::HashMap<String, Ty> {
    let mut props = std::collections::HashMap::new();
    if is_set_only {
        props.insert(
            "add".to_string(),
            Ty::Extension("LuaTableAddKeyMethod".to_string(), vec![]),
        );
        props.insert(
            "has".to_string(),
            Ty::Extension("LuaTableHasMethod".to_string(), vec![]),
        );
        props.insert(
            "delete".to_string(),
            Ty::Extension("LuaTableDeleteMethod".to_string(), vec![]),
        );
    } else {
        props.insert(
            "get".to_string(),
            Ty::Extension("LuaTableGetMethod".to_string(), vec![]),
        );
        props.insert(
            "set".to_string(),
            Ty::Extension("LuaTableSetMethod".to_string(), vec![]),
        );
        props.insert(
            "has".to_string(),
            Ty::Extension("LuaTableHasMethod".to_string(), vec![]),
        );
        props.insert(
            "delete".to_string(),
            Ty::Extension("LuaTableDeleteMethod".to_string(), vec![]),
        );
    }
    let _ = is_map;
    props.insert(
        "isEmpty".to_string(),
        Ty::Extension("LuaTableIsEmptyMethod".to_string(), vec![]),
    );
    props
}

pub fn extension_return_ty(kind: &str, params: &[Ty]) -> Ty {
    let base = kind.strip_suffix("Method").unwrap_or(kind);
    match base {
        "LuaTableSet" | "LuaTableAddKey" => Ty::Void,
        "LuaTableHas" | "LuaTableDelete" | "LuaTableIsEmpty" => Ty::Boolean,
        "LuaTableGet" => params.last().cloned().unwrap_or(Ty::Unknown),
        _ => {
            // Operator extensions carry TReturn as their final type argument.
            params.last().cloned().unwrap_or(Ty::Unknown)
        }
    }
}
