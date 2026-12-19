//! Statement, declaration, class, module and control-flow transformation.

use std::collections::{HashMap, HashSet};

use oxc_ast::ast::*;
use oxc_span::GetSpan;
use oxc_syntax::operator::{BinaryOperator, UnaryOperator};

use crate::config::LuaTarget;
use crate::lua_ast::*;

use super::expr::stmt_expr_side_effect;
use super::scan::module_export_name_ident;
use super::{merge_ty, Annotations, EnumValue, ExportRef, FnCtx, ScopeKind, Ty, VarInfo};

impl<'a> super::Transform<'a> {
    // -----------------------------------------------------------------------
    // Program entry
    // -----------------------------------------------------------------------

    pub fn scan_external_modules(
        &mut self,
        program: &'a Program<'a>,
    ) -> Vec<(String, super::ModuleInfo)> {
        self.collect_type_info(&program.body);
        let mut out = Vec::new();
        for stmt in &program.body {
            let Statement::TSModuleDeclaration(m) = stmt else {
                continue;
            };
            if m.declare == false && m.kind != TSModuleDeclarationKind::Module {
                continue;
            }
            let TSModuleDeclarationName::StringLiteral(name_lit) = &m.id else {
                continue;
            };
            let Some(TSModuleDeclarationBody::TSModuleBlock(block)) = &m.body else {
                continue;
            };
            self.collect_custom_names(&block.body, true);
            let saved_module = self.is_module;
            self.is_module = true;
            self.push_scope(ScopeKind::File);
            let _ = self.predeclare_block_locals(&block.body);
            let mut info = super::ModuleInfo::default();
            for st in &block.body {
                match st {
                    Statement::ExportNamedDeclaration(export) => {
                        if let Some(decl) = &export.declaration {
                            self.record_export_info_from_decl(decl, &mut info);
                        }
                    }
                    Statement::ExportDefaultDeclaration(export) => {
                        if let ExportDefaultDeclarationKind::FunctionDeclaration(f) =
                            &export.declaration
                        {
                            let ty = self.function_ty_from_decl(f);
                            info.values.insert("default".to_string(), ty);
                        } else if let ExportDefaultDeclarationKind::ClassDeclaration(_) =
                            &export.declaration
                        {
                            info.values.insert("default".to_string(), Ty::Object);
                        }
                    }
                    Statement::FunctionDeclaration(f) => {
                        if let Some(id) = &f.id {
                            let name = id.name.to_string();
                            let ty = self.function_ty_from_decl(f);
                            let ty = self.lookup_type(&name).or_unknown_fallback(ty);
                            info.values.insert(name, ty);
                        }
                    }
                    Statement::VariableDeclaration(v) => {
                        for d in &v.declarations {
                            let ty = self
                                .parse_type_annotation(&d.id.type_annotation)
                                .or_else_infer(|| d.init.as_ref().map(|i| self.infer_expr_ty(i)));
                            for name in binding_pattern_names(&d.id) {
                                info.values.insert(name, ty.clone());
                            }
                        }
                    }
                    Statement::ClassDeclaration(c) => {
                        if let Some(id) = &c.id {
                            let name = id.name.to_string();
                            let class_ty = self
                                .type_aliases
                                .get(&name)
                                .cloned()
                                .unwrap_or(Ty::Object);
                            info.values.insert(name, class_ty);
                        }
                    }
                    Statement::TSEnumDeclaration(e) => {
                        info.values.insert(e.id.name.to_string(), Ty::Object);
                    }
                    _ => {}
                }
            }
            self.pop_scope();
            self.is_module = saved_module;
            info.types = self.type_aliases.clone();
            out.push((name_lit.value.to_string(), info));
        }
        out
    }

    fn record_export_info_from_decl(
        &mut self,
        decl: &'a Declaration<'a>,
        info: &mut super::ModuleInfo,
    ) {
        match decl {
            Declaration::VariableDeclaration(v) => {
                for d in &v.declarations {
                    let ty = self
                        .parse_type_annotation(&d.id.type_annotation)
                        .or_else_infer(|| d.init.as_ref().map(|i| self.infer_expr_ty(i)));
                    for (name, binding_ty) in binding_pattern_type_entries(&d.id, ty) {
                        let custom = self.custom_ident_names.get(&name).cloned();
                        if let Some(c) = &custom {
                            info.custom_names.insert(name.clone(), c.clone());
                        }
                        info.values.insert(name, binding_ty);
                    }
                }
            }
            Declaration::FunctionDeclaration(f) => {
                if let Some(id) = &f.id {
                    let name = id.name.to_string();
                    let custom = self.custom_ident_names.get(&name).cloned();
                    let ty = if let Some(info_var) = self.lookup_var(&name) {
                        info_var.ty.clone()
                    } else {
                        self.function_ty_from_decl(f)
                    };
                    if let Some(c) = custom {
                        info.custom_names.insert(name.clone(), c);
                    }
                    info.values.insert(name, ty);
                }
            }
            Declaration::ClassDeclaration(c) => {
                if let Some(id) = &c.id {
                    let name = id.name.to_string();
                    let custom = self.custom_ident_names.get(&name).cloned();
                    if let Some(c) = custom {
                        info.custom_names.insert(name.clone(), c);
                    }
                    let class_ty = self
                        .type_aliases
                        .get(&name)
                        .cloned()
                        .unwrap_or(Ty::Object);
                    info.values.insert(name, class_ty);
                }
            }
            Declaration::TSEnumDeclaration(e) => {
                let name = e.id.name.to_string();
                info.values.insert(name, Ty::Object);
            }
            Declaration::TSModuleDeclaration(m) => {
                if let TSModuleDeclarationName::Identifier(id) = &m.id {
                    let name = id.name.to_string();
                    info.values.insert(name, Ty::Object);
                }
            }
            _ => {}
        }
    }

    pub fn scan_global_ambients(
        &mut self,
        program: &'a Program<'a>,
    ) -> HashMap<String, (Ty, Option<String>)> {
        self.collect_type_info(&program.body);
        let mut out: HashMap<String, (Ty, Option<String>)> = HashMap::new();
        self.scan_global_ambient_stmts(&program.body, false, &mut out);
        out
    }

    fn scan_global_ambient_stmts(
        &self,
        stmts: &'a [Statement<'a>],
        ambient_block: bool,
        out: &mut HashMap<String, (Ty, Option<String>)>,
    ) {
        for stmt in stmts {
            match stmt {
                Statement::FunctionDeclaration(f)
                    if ambient_block || f.declare || f.body.is_none() =>
                {
                    if let Some(id) = &f.id {
                        let name = id.name.to_string();
                        let ty = self.function_ty_from_decl(f);
                        let custom = self.annotations_before(f.span.start).custom_name;
                        insert_global_entry(out, name, ty, custom);
                    }
                }
                Statement::VariableDeclaration(v) if ambient_block || v.declare => {
                    for d in &v.declarations {
                        let ty = self.parse_type_annotation(&d.id.type_annotation);
                        let custom = self.annotations_before(v.span.start).custom_name;
                        for (name, binding_ty) in binding_pattern_type_entries(&d.id, ty) {
                            insert_global_entry(out, name, binding_ty, custom.clone());
                        }
                    }
                }
                Statement::ClassDeclaration(c) if ambient_block || c.declare => {
                    if let Some(id) = &c.id {
                        let name = id.name.to_string();
                        let custom = self.annotations_before(c.span.start).custom_name;
                        insert_global_entry(out, name, Ty::Object, custom);
                    }
                }
                Statement::TSEnumDeclaration(e) if ambient_block || e.declare => {
                    insert_global_entry(out, e.id.name.to_string(), Ty::Object, None);
                }
                Statement::TSModuleDeclaration(m) => {
                    let is_global = m.kind == TSModuleDeclarationKind::Global
                        || matches!(&m.id, TSModuleDeclarationName::Identifier(id) if id.name == "global");
                    if is_global {
                        if let Some(TSModuleDeclarationBody::TSModuleBlock(block)) = &m.body {
                            self.scan_global_ambient_stmts(&block.body, true, out);
                        }
                    } else if let Some((name, ty)) = self.collect_tsmodule_type(m) {
                        let custom = self.annotations_before(m.span.start).custom_name;
                        insert_global_entry(out, name, ty, custom);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn scan_exports(&mut self, program: &'a Program<'a>) -> super::ModuleInfo {
        self.prescan_program(program);
        self.push_scope(ScopeKind::File);
        let _ = self.predeclare_block_locals(&program.body);
        let mut info = super::ModuleInfo::default();
        let direct_keys = self.direct_export_keys.clone();
        for (name, key) in direct_keys {
            if let Some(var) = self.lookup_var(&name) {
                let ty = var.ty.clone();
                info.values.insert(name.clone(), ty.clone());
                info.values.insert(key.clone(), ty);
                if key != name {
                    info.custom_names.insert(name, key);
                }
            }
        }
        // export default expression
        for stmt in &program.body {
            if let Statement::ExportDefaultDeclaration(export) = stmt {
                match &export.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        if f.id.is_none() {
                            info.values
                                .insert("default".to_string(), self.function_ty_from_decl(f));
                        }
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(_) => {
                        info.values
                            .entry("default".to_string())
                            .or_insert(Ty::Object);
                    }
                    ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => {}
                    other => {
                        if let Some(expr) = other.as_expression() {
                            let ty = self.infer_expr_ty(expr);
                            info.values.entry("default".to_string()).or_insert(ty);
                        }
                    }
                }
            }
        }
        for (local, aliases) in self.alias_exports.clone() {
            let ty = self.lookup_type(&local);
            for alias in aliases {
                info.values
                    .entry(alias.key.clone())
                    .or_insert_with(|| ty.clone());
                info.values.insert(local.clone(), ty.clone());
            }
        }
        for stmt in &program.body {
            if let Statement::TSExportAssignment(export) = stmt {
                let ty = self.infer_expr_ty(&export.expression);
                info.export_equals = Some(ty);
            }
        }
        self.pop_scope();
        info.types = self.type_aliases.clone();
        info.const_enums = self.const_enums.clone();
        info.compile_members_only_enums = self.compile_members_only_enums.clone();
        info
    }

    pub fn transform_program(&mut self, program: &'a Program<'a>) -> Vec<Stmt> {
        self.prescan_program(program);

        let mut out: Vec<Stmt> = Vec::new();
        if self.is_module && !self.export_equals {
            out.push(Stmt::Local {
                names: vec!["____exports".to_string()],
                values: vec![Expr::table(vec![])],
            });
        }

        let loop_flags = collect_loop_flags(&program.body);
        self.push_scope(ScopeKind::File);
        for (name, (ty, lua_name)) in self.ambient_globals.clone() {
            self.declare_var(
                &name,
                VarInfo {
                    ty,
                    lua_name,
                    ..Default::default()
                },
            );
        }
        let body = self.transform_block_statements(&program.body);
        self.pop_scope();

        if !loop_flags.is_empty() {
            out.push(Stmt::Local {
                names: loop_flags,
                values: Vec::new(),
            });
        }
        out.extend(body);
        if self.is_module {
            out.push(Stmt::Return(vec![Expr::ident("____exports")]));
        }
        out
    }

    fn prescan_program(&mut self, program: &'a Program<'a>) {
        self.collect_type_info(&program.body);
        self.collect_custom_names(&program.body, false);
        // Module-ness and export =.
        for stmt in &program.body {
            match stmt {
                Statement::ImportDeclaration(_)
                | Statement::ExportAllDeclaration(_)
                | Statement::ExportDefaultDeclaration(_)
                | Statement::ExportNamedDeclaration(_)
                | Statement::TSExportAssignment(_) => {
                    self.is_module = true;
                }
                _ => {}
            }
            if matches!(stmt, Statement::TSExportAssignment(_)) {
                self.export_equals = true;
            }
        }

        // First pass: direct exported names and export specifier aliases.
        for stmt in &program.body {
            match stmt {
                Statement::ExportNamedDeclaration(export) => {
                    if let Some(decl) = &export.declaration {
                        let names = declaration_binding_names(decl);
                        let exported = !matches!(
                            decl,
                            Declaration::TSTypeAliasDeclaration(_)
                                | Declaration::TSInterfaceDeclaration(_)
                        );
                        if exported {
                            for name in names {
                                let key = self
                                    .custom_ident_names
                                    .get(&name)
                                    .cloned()
                                    .unwrap_or_else(|| name.clone());
                                self.direct_exports.insert(name.clone());
                                self.direct_export_keys.insert(name, key);
                            }
                        }
                    } else if export.source.is_none() {
                        for spec in &export.specifiers {
                            if spec.export_kind == ImportOrExportKind::Type
                                || export.export_kind == ImportOrExportKind::Type
                            {
                                continue;
                            }
                            if let (Some(local), Some(exported)) = (
                                module_export_name_ident(&spec.local),
                                module_export_name_ident(&spec.exported),
                            ) {
                                self.alias_exports
                                    .entry(local.to_string())
                                    .or_default()
                                    .push(ExportRef::top(exported));
                            }
                        }
                    }
                }
                Statement::ExportDefaultDeclaration(export) => match &export.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        if let Some(id) = &f.id {
                            let name = id.name.to_string();
                            self.direct_exports.insert(name.clone());
                            self.direct_export_keys.insert(name, "default".to_string());
                        }
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                        if let Some(id) = &c.id {
                            let name = id.name.to_string();
                            self.direct_exports.insert(name.clone());
                            self.direct_export_keys.insert(name, "default".to_string());
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // Imported const enums from other project files.
        let imported_const_enums: Vec<(String, HashMap<String, EnumValue>)> = self
            .module_map
            .values()
            .filter_map(|module| module.exports.as_ref())
            .flat_map(|exports| {
                exports
                    .const_enums
                    .iter()
                    .map(|(name, values)| (name.clone(), values.clone()))
            })
            .collect();
        let imported_members_only: Vec<String> = self
            .module_map
            .values()
            .filter_map(|module| module.exports.as_ref())
            .flat_map(|exports| exports.compile_members_only_enums.iter().cloned())
            .collect();
        for (name, values) in imported_const_enums {
            self.const_enums.entry(name).or_insert(values);
        }
        for name in imported_members_only {
            self.compile_members_only_enums.insert(name);
        }

        // Annotations on enums (compileMembersOnly / const enums).
        self.collect_enum_info(&program.body);

        // Class accessor names (for super property get/set).
        self.collect_class_accessors(&program.body);
    }

    /// Makes types exported by imported modules available to local declarations.
    fn seed_imported_types(&mut self) {
        let mut imported: Vec<(String, Ty)> = Vec::new();
        for module in self.module_map.values() {
            if let Some(exports) = &module.exports {
                for (name, ty) in &exports.types {
                    imported.push((name.clone(), ty.clone()));
                }
            }
        }
        for (name, ty) in imported {
            self.type_aliases.entry(name).or_insert(ty);
        }
    }

    /// Collects interface, type alias and namespace types so that later type
    /// inference can resolve member signatures and ambient declarations.
    pub fn collect_type_info(&mut self, stmts: &'a [Statement<'a>]) {
        self.seed_imported_types();
        let mut alias_types: Vec<(String, &'a TSType<'a>)> = Vec::new();
        let mut interface_decls: Vec<&'a TSInterfaceDeclaration<'a>> = Vec::new();
        let mut class_decls: Vec<&'a Class<'a>> = Vec::new();
        collect_type_decls(
            stmts,
            &mut alias_types,
            &mut interface_decls,
            &mut class_decls,
        );
        let mut interface_groups: Vec<(String, Vec<&'a TSInterfaceDeclaration<'a>>)> = Vec::new();
        for iface in interface_decls {
            let name = iface.id.name.to_string();
            if let Some((_, group)) = interface_groups.iter_mut().find(|(n, _)| *n == name) {
                group.push(iface);
            } else {
                interface_groups.push((name, vec![iface]));
            }
        }
        self.resolve_named_type_decls(
            &alias_types,
            &interface_groups,
            &class_decls,
            8,
        );
        self.collect_namespace_types(stmts);
        self.resolve_named_type_decls(
            &alias_types,
            &interface_groups,
            &class_decls,
            2,
        );
    }

    fn resolve_named_type_decls(
        &mut self,
        alias_types: &[(String, &'a TSType<'a>)],
        interface_groups: &[(String, Vec<&'a TSInterfaceDeclaration<'a>>)],
        class_decls: &[&'a Class<'a>],
        rounds: usize,
    ) {
        for _ in 0..rounds {
            let snapshot = self.type_aliases.clone();
            let mut changed = false;
            for (name, group) in interface_groups {
                let mut merged: Option<Ty> = None;
                for iface in group {
                    if let Some(ty) = self.parse_interface_type(iface) {
                        merged = Some(match merged {
                            Some(prev) => merge_ty(&prev, &ty),
                            None => ty,
                        });
                    }
                }
                if let Some(ty) = merged {
                    let old = snapshot.get(name).unwrap_or(&Ty::Unknown);
                    if format!("{ty:?}") != format!("{old:?}") {
                        changed = true;
                    }
                    self.type_aliases.insert(name.clone(), ty);
                }
            }
            for class in class_decls.iter().copied() {
                if let Some(cname) = &class.id {
                    let name = cname.name.to_string();
                    if let Some(ty) = self.parse_class_type(class) {
                        let old = snapshot.get(&name).unwrap_or(&Ty::Unknown);
                        if format!("{ty:?}") != format!("{old:?}") {
                            changed = true;
                        }
                        self.type_aliases.insert(name, ty);
                    }
                }
            }
            for (name, ty) in alias_types {
                let parsed = self.parse_ts_type(ty, 0);
                if format!("{parsed:?}")
                    != format!("{:?}", snapshot.get(name).unwrap_or(&Ty::Unknown))
                {
                    changed = true;
                }
                self.type_aliases.insert(name.clone(), parsed);
            }
            if !changed {
                break;
            }
        }
    }

    fn parse_interface_type(&self, iface: &'a TSInterfaceDeclaration<'a>) -> Option<Ty> {
        let mut props: HashMap<String, Ty> = HashMap::new();
        for member in &iface.body.body {
            match member {
                TSSignature::TSPropertySignature(p) => {
                    if let Some(name) = static_prop_name_public(&p.key) {
                        let mut ty = p
                            .type_annotation
                            .as_ref()
                            .map(|a| self.parse_ts_type(&a.type_annotation, 0))
                            .unwrap_or(Ty::Unknown);
                        if self.annotations_before(p.span.start).no_self {
                            ty = ty.mark_no_self();
                        }
                        props.insert(name, ty);
                    }
                }
                TSSignature::TSMethodSignature(m) => {
                    if let Some(name) = static_prop_name_public(&m.key) {
                        props.insert(name, self.method_signature_ty(m));
                    }
                }
                _ => {}
            }
        }
        for heritage in &iface.extends {
            if let Expression::Identifier(id) = &heritage.expression {
                if let Some(Ty::ObjectProps(parent_props)) = self.type_aliases.get(id.name.as_str())
                {
                    for (key, ty) in parent_props {
                        props.entry(key.clone()).or_insert_with(|| ty.clone());
                    }
                }
            }
        }
        if props.is_empty() {
            None
        } else {
            Some(Ty::ObjectProps(props))
        }
    }

    fn parse_class_type(&self, class: &'a Class<'a>) -> Option<Ty> {
        let mut props: HashMap<String, Ty> = HashMap::new();
        for elem in &class.body.body {
            match elem {
                ClassElement::MethodDefinition(m) => {
                    if m.kind == MethodDefinitionKind::Constructor {
                        continue;
                    }
                    if let Some(name) = static_prop_name_public(&m.key) {
                        let mut ty = match m.kind {
                            MethodDefinitionKind::Get => m
                                .value
                                .return_type
                                .as_ref()
                                .map(|a| self.parse_ts_type(&a.type_annotation, 0))
                                .unwrap_or(Ty::Unknown),
                            MethodDefinitionKind::Set => m
                                .value
                                .params
                                .items
                                .first()
                                .map(|p| self.parse_type_annotation(&p.pattern.type_annotation))
                                .unwrap_or(Ty::Unknown),
                            _ => self.function_ty_from_decl(&m.value),
                        };
                        let explicit_this_void = m
                            .value
                            .this_param
                            .as_ref()
                            .is_some_and(|p| self.type_is_void(&p.type_annotation));
                        let method_no_self = self.annotations_before(m.span.start).no_self
                            || self.annotations_before(m.value.span.start).no_self;
                        if let Ty::Function(sig) = &mut ty {
                            sig.self_void = explicit_this_void || method_no_self;
                        }
                        if m.r#static {
                            props.entry(name).or_insert(ty);
                        } else {
                            props.insert(name, ty);
                        }
                    }
                }
                ClassElement::PropertyDefinition(p) => {
                    if let Some(name) = static_prop_name_public(&p.key) {
                        let ty = p
                            .type_annotation
                            .as_ref()
                            .map(|a| self.parse_ts_type(&a.type_annotation, 0))
                            .or_else(|| p.value.as_ref().map(|v| self.infer_expr_ty(v)))
                            .unwrap_or(Ty::Unknown);
                        if p.r#static {
                            props.entry(name).or_insert(ty);
                        } else {
                            props.insert(name, ty);
                        }
                    }
                }
                _ => {}
            }
        }
        if props.is_empty() {
            None
        } else {
            Some(Ty::ObjectProps(props))
        }
    }

    fn collect_namespace_types(&mut self, stmts: &'a [Statement<'a>]) {
        for stmt in stmts {
            match stmt {
                Statement::TSModuleDeclaration(m) => {
                    let is_container = m.kind == TSModuleDeclarationKind::Global
                        || matches!(&m.id, TSModuleDeclarationName::StringLiteral(_))
                        || matches!(&m.id, TSModuleDeclarationName::Identifier(id) if id.name == "global");
                    if is_container {
                        if let Some(TSModuleDeclarationBody::TSModuleBlock(block)) = &m.body {
                            self.collect_namespace_types(&block.body);
                        }
                    } else if let Some((name, ty)) = self.collect_tsmodule_type(m) {
                        self.namespace_types
                            .entry(name)
                            .and_modify(|existing| *existing = merge_ty(existing, &ty))
                            .or_insert(ty);
                    }
                }
                Statement::ExportNamedDeclaration(e) => {
                    if let Some(Declaration::TSModuleDeclaration(m)) = &e.declaration {
                        if let Some((name, ty)) = self.collect_tsmodule_type(m) {
                            self.namespace_types
                                .entry(name)
                                .and_modify(|existing| *existing = merge_ty(existing, &ty))
                                .or_insert(ty);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_tsmodule_type(&self, m: &'a TSModuleDeclaration<'a>) -> Option<(String, Ty)> {
        let TSModuleDeclarationName::Identifier(id) = &m.id else {
            return None;
        };
        let name = id.name.to_string();
        let ty = match &m.body {
            Some(TSModuleDeclarationBody::TSModuleBlock(block)) => {
                let props = self.collect_namespace_props(block);
                if props.is_empty() {
                    Ty::Object
                } else {
                    Ty::ObjectProps(props)
                }
            }
            Some(TSModuleDeclarationBody::TSModuleDeclaration(inner)) => {
                let (inner_name, inner_ty) = self.collect_tsmodule_type(inner)?;
                let mut props = HashMap::new();
                props.insert(inner_name, inner_ty);
                Ty::ObjectProps(props)
            }
            None => Ty::Object,
        };
        Some((name, ty))
    }

    fn collect_namespace_props(&self, block: &'a TSModuleBlock<'a>) -> HashMap<String, Ty> {
        let mut props: HashMap<String, Ty> = HashMap::new();
        for st in &block.body {
            match st {
                Statement::ExportNamedDeclaration(e) => {
                    if let Some(decl) = &e.declaration {
                        self.add_decl_to_props(decl, &mut props);
                    }
                }
                Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        let mut p = HashMap::new();
                        self.add_function_to_props(f, &mut p);
                        if let Some(v) = p.remove("default") {
                            props.insert("default".to_string(), v);
                        }
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(_) => {
                        props.insert("default".to_string(), Ty::Object);
                    }
                    _ => {}
                },
                Statement::VariableDeclaration(v) => {
                    self.add_var_decl_to_props(v, &mut props);
                }
                Statement::FunctionDeclaration(f) => {
                    self.add_function_to_props(f, &mut props);
                }
                Statement::ClassDeclaration(c) => {
                    if let Some(cid) = &c.id {
                        props.insert(cid.name.to_string(), Ty::Object);
                    }
                }
                Statement::TSEnumDeclaration(e) => {
                    props.insert(e.id.name.to_string(), Ty::Object);
                }
                Statement::TSModuleDeclaration(m) => {
                    if let Some((name, ty)) = self.collect_tsmodule_type(m) {
                        props
                            .entry(name)
                            .and_modify(|existing| *existing = merge_ty(existing, &ty))
                            .or_insert(ty);
                    }
                }
                _ => {}
            }
        }
        props
    }

    fn add_var_decl_to_props(
        &self,
        v: &'a VariableDeclaration<'a>,
        props: &mut HashMap<String, Ty>,
    ) {
        for d in &v.declarations {
            let ty = self.parse_type_annotation(&d.id.type_annotation);
            for name in binding_pattern_names(&d.id) {
                props.insert(name, ty.clone());
            }
        }
    }

    fn add_function_to_props(&self, f: &'a Function<'a>, props: &mut HashMap<String, Ty>) {
        if let Some(fid) = &f.id {
            props.insert(fid.name.to_string(), self.function_ty_from_decl(f));
        }
    }

    fn add_decl_to_props(&self, decl: &'a Declaration<'a>, props: &mut HashMap<String, Ty>) {
        match decl {
            Declaration::VariableDeclaration(v) => self.add_var_decl_to_props(v, props),
            Declaration::FunctionDeclaration(f) => self.add_function_to_props(f, props),
            Declaration::ClassDeclaration(c) => {
                if let Some(cid) = &c.id {
                    props.insert(cid.name.to_string(), Ty::Object);
                }
            }
            Declaration::TSEnumDeclaration(e) => {
                props.insert(e.id.name.to_string(), Ty::Object);
            }
            Declaration::TSModuleDeclaration(m) => {
                if let Some((name, ty)) = self.collect_tsmodule_type(m) {
                    props
                        .entry(name)
                        .and_modify(|existing| *existing = merge_ty(existing, &ty))
                        .or_insert(ty);
                }
            }
            _ => {}
        }
    }

    fn collect_custom_names(&mut self, stmts: &'a [Statement<'a>], in_namespace: bool) {
        for stmt in stmts {
            match stmt {
                Statement::ExportNamedDeclaration(export) => {
                    if let Some(decl) = &export.declaration {
                        let ann_export = self.annotations_before(export.span.start);
                        let ann_decl = self.annotations_before(decl.span().start);
                        let custom = ann_export.custom_name.or(ann_decl.custom_name);
                        self.record_custom_decl(decl, custom.clone(), in_namespace);
                    }
                }
                Statement::ExportDefaultDeclaration(export) => match &export.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        if let Some(id) = &f.id {
                            let ann = self.annotations_before(f.span.start);
                            if let Some(custom) = ann.custom_name {
                                self.custom_ident_names.insert(id.name.to_string(), custom);
                            }
                        }
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                        if let Some(id) = &c.id {
                            let ann = self.annotations_before(c.span.start);
                            if let Some(custom) = ann.custom_name {
                                self.custom_ident_names.insert(id.name.to_string(), custom);
                            }
                            self.collect_class_member_custom_names(c);
                        }
                    }
                    _ => {}
                },
                Statement::FunctionDeclaration(f) => {
                    let ann = self.annotations_before(f.span.start);
                    if let Some(custom) = ann.custom_name {
                        if let Some(id) = &f.id {
                            self.custom_ident_names.insert(id.name.to_string(), custom);
                        }
                    }
                }
                Statement::ClassDeclaration(c) => {
                    let ann = self.annotations_before(c.span.start);
                    if let Some(custom) = ann.custom_name {
                        if let Some(id) = &c.id {
                            self.custom_ident_names.insert(id.name.to_string(), custom);
                        }
                    }
                    self.collect_class_member_custom_names(c);
                }
                Statement::VariableDeclaration(v) => {
                    let ann = self.annotations_before(v.span.start);
                    if let Some(custom) = ann.custom_name {
                        for d in &v.declarations {
                            let names = binding_pattern_names(&d.id);
                            if names.len() == 1 {
                                self.custom_ident_names
                                    .insert(names[0].clone(), custom.clone());
                            }
                        }
                    }
                }
                Statement::TSEnumDeclaration(e) => {
                    let ann = self.annotations_before(e.span.start);
                    if let Some(custom) = ann.custom_name {
                        self.custom_ident_names
                            .insert(e.id.name.to_string(), custom);
                    }
                }
                Statement::TSModuleDeclaration(m) => {
                    let ann = self.annotations_before(m.span.start);
                    let mut custom = ann.custom_name;
                    if let TSModuleDeclarationName::Identifier(id) = &m.id {
                        if let Some(c) = &custom {
                            self.custom_ident_names
                                .insert(id.name.to_string(), c.clone());
                        }
                    }
                    if let Some(TSModuleDeclarationBody::TSModuleBlock(block)) = &m.body {
                        self.collect_custom_names(&block.body, true);
                    } else if let Some(TSModuleDeclarationBody::TSModuleDeclaration(inner)) =
                        &m.body
                    {
                        self.collect_custom_names_tsmodule(inner, true);
                    }
                    let _ = &mut custom;
                }
                _ => {}
            }
        }
    }

    fn collect_custom_names_tsmodule(
        &mut self,
        m: &'a TSModuleDeclaration<'a>,
        in_namespace: bool,
    ) {
        if let TSModuleDeclarationName::Identifier(id) = &m.id {
            let ann = self.annotations_before(m.span.start);
            if let Some(custom) = ann.custom_name {
                self.custom_ident_names.insert(id.name.to_string(), custom);
            }
        }
        match &m.body {
            Some(TSModuleDeclarationBody::TSModuleBlock(block)) => {
                self.collect_custom_names(&block.body, true);
            }
            Some(TSModuleDeclarationBody::TSModuleDeclaration(inner)) => {
                self.collect_custom_names_tsmodule(inner, in_namespace);
            }
            None => {}
        }
    }

    fn record_custom_decl(
        &mut self,
        decl: &'a Declaration<'a>,
        custom: Option<String>,
        _in_namespace: bool,
    ) {
        let Some(custom) = custom else {
            return;
        };
        let mut names = declaration_binding_names(decl);
        match decl {
            Declaration::ClassDeclaration(c) => self.collect_class_member_custom_names(c),
            Declaration::TSModuleDeclaration(m) => match &m.body {
                Some(TSModuleDeclarationBody::TSModuleBlock(block)) => {
                    self.collect_custom_names(&block.body, true);
                }
                Some(TSModuleDeclarationBody::TSModuleDeclaration(inner)) => {
                    self.collect_custom_names_tsmodule(inner, true);
                }
                None => {}
            },
            Declaration::TSEnumDeclaration(e) => {
                let _ = e;
            }
            _ => {}
        }
        for name in names.drain(..) {
            self.custom_ident_names.insert(name.clone(), custom.clone());
            self.custom_property_names.insert(name, custom.clone());
        }
    }

    fn collect_class_member_custom_names(&mut self, class: &'a Class<'a>) {
        for elem in &class.body.body {
            match elem {
                ClassElement::MethodDefinition(m) => {
                    let ann = self.annotations_before(m.span.start);
                    if let Some(custom) = ann.custom_name {
                        if let Some(name) = static_property_name_string(&m.key) {
                            self.custom_property_names.insert(name, custom);
                        }
                    }
                }
                ClassElement::PropertyDefinition(p) => {
                    let ann = self.annotations_before(p.span.start);
                    if let Some(custom) = ann.custom_name {
                        if let Some(name) = static_property_name_string(&p.key) {
                            self.custom_property_names.insert(name, custom);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_enum_info(&mut self, stmts: &'a [Statement<'a>]) {
        for stmt in stmts {
            let (decl, stmt_span_start) = match stmt {
                Statement::TSEnumDeclaration(e) => (Some(e.as_ref()), stmt.span().start),
                Statement::ExportNamedDeclaration(export) => match &export.declaration {
                    Some(Declaration::TSEnumDeclaration(e)) => {
                        (Some(e.as_ref()), export.span.start)
                    }
                    _ => (None, export.span.start),
                },
                _ => (None, 0),
            };
            let Some(decl) = decl else { continue };
            let ann = self.annotations_before(stmt_span_start);
            let ann2 = self.node_annotations(decl);
            let compile_members_only = ann.compile_members_only || ann2.compile_members_only;
            let name = decl.id.name.to_string();
            if compile_members_only {
                self.compile_members_only_enums.insert(name.clone());
            }
            if decl.r#const && !self.options.preserve_const_enums && !decl.declare {
                let values = self.evaluate_enum_members(decl);
                self.const_enums.insert(name, values);
            }
        }
    }

    fn evaluate_enum_members(&self, decl: &'a TSEnumDeclaration<'a>) -> HashMap<String, EnumValue> {
        let mut env: HashMap<String, EnumValue> = HashMap::new();
        let mut prev: Option<EnumValue> = None;
        for member in &decl.body.members {
            let member_name = enum_member_name_string(&member.id);
            let value = if let Some(init) = &member.initializer {
                self.eval_const_expr(init, &env, &decl.id.name)
            } else {
                match &prev {
                    Some(EnumValue::Number(n)) => Some(EnumValue::Number(n + 1.0)),
                    _ => Some(EnumValue::Number(0.0)),
                }
            };
            if let Some(v) = value {
                env.insert(member_name, v.clone());
                prev = Some(v);
            } else {
                prev = None;
            }
        }
        env
    }

    pub fn eval_const_expr(
        &self,
        expr: &'a Expression<'a>,
        env: &HashMap<String, EnumValue>,
        enum_name: &str,
    ) -> Option<EnumValue> {
        match expr {
            Expression::NumericLiteral(n) => Some(EnumValue::Number(n.value)),
            Expression::StringLiteral(s) => Some(EnumValue::String(s.value.to_string())),
            Expression::TemplateLiteral(t) if t.expressions.is_empty() => {
                let text = t
                    .quasis
                    .first()
                    .and_then(|q| q.value.cooked.as_ref())
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                Some(EnumValue::String(text))
            }
            Expression::ParenthesizedExpression(p) => {
                self.eval_const_expr(&p.expression, env, enum_name)
            }
            Expression::TSAsExpression(e) => self.eval_const_expr(&e.expression, env, enum_name),
            Expression::TSNonNullExpression(e) => {
                self.eval_const_expr(&e.expression, env, enum_name)
            }
            Expression::Identifier(id) => env.get(id.name.as_str()).cloned(),
            Expression::StaticMemberExpression(m) => {
                if let Expression::Identifier(obj) = &m.object {
                    if obj.name == enum_name {
                        return env.get(m.property.name.as_str()).cloned();
                    }
                }
                None
            }
            Expression::UnaryExpression(u) => {
                let value = self.eval_const_expr(&u.argument, env, enum_name)?;
                let EnumValue::Number(n) = value else {
                    return None;
                };
                match u.operator {
                    UnaryOperator::UnaryNegation => Some(EnumValue::Number(-n)),
                    UnaryOperator::UnaryPlus => Some(EnumValue::Number(n)),
                    UnaryOperator::BitwiseNot => Some(EnumValue::Number(!(n as i64) as f64)),
                    _ => None,
                }
            }
            Expression::BinaryExpression(b) => {
                let l = self.eval_const_expr(&b.left, env, enum_name)?;
                let r = self.eval_const_expr(&b.right, env, enum_name)?;
                if matches!(b.operator, BinaryOperator::Addition)
                    && (matches!(l, EnumValue::String(_)) || matches!(r, EnumValue::String(_)))
                {
                    let ls = enum_value_to_string(&l);
                    let rs = enum_value_to_string(&r);
                    return Some(EnumValue::String(format!("{ls}{rs}")));
                }
                let (EnumValue::Number(l), EnumValue::Number(r)) = (l, r) else {
                    return None;
                };
                let v = match b.operator {
                    BinaryOperator::Addition => l + r,
                    BinaryOperator::Subtraction => l - r,
                    BinaryOperator::Multiplication => l * r,
                    BinaryOperator::Division => l / r,
                    BinaryOperator::Remainder => l % r,
                    BinaryOperator::Exponential => l.powf(r),
                    BinaryOperator::ShiftLeft => ((l as i64) << (r as u32)) as f64,
                    BinaryOperator::ShiftRight => ((l as i64) >> (r as u32)) as f64,
                    BinaryOperator::ShiftRightZeroFill => ((l as u32) >> (r as u32)) as f64,
                    BinaryOperator::BitwiseOR => ((l as i64) | (r as i64)) as f64,
                    BinaryOperator::BitwiseXOR => ((l as i64) ^ (r as i64)) as f64,
                    BinaryOperator::BitwiseAnd => ((l as i64) & (r as i64)) as f64,
                    _ => return None,
                };
                Some(EnumValue::Number(v))
            }
            _ => None,
        }
    }

    fn collect_class_accessors(&mut self, stmts: &'a [Statement<'a>]) {
        let mut class_nodes: Vec<&'a Class<'a>> = Vec::new();
        collect_classes_in_stmts(stmts, &mut class_nodes);
        for class in class_nodes {
            let Some(id) = &class.id else { continue };
            let mut own = HashSet::new();
            for elem in &class.body.body {
                if let ClassElement::MethodDefinition(m) = elem {
                    if matches!(
                        m.kind,
                        MethodDefinitionKind::Get | MethodDefinitionKind::Set
                    ) {
                        if let Some(name) = static_property_name_string(&m.key) {
                            own.insert(name);
                        }
                    }
                }
            }
            self.class_accessors.insert(id.name.to_string(), own);
        }
        // Propagate inherited accessors (a few passes to handle chains).
        for _ in 0..8 {
            let snapshot = self.class_accessors.clone();
            let mut changed = false;
            for class in collect_classes_again(stmts) {
                let Some(id) = &class.id else { continue };
                if let Some(Expression::Identifier(base)) = &class.super_class {
                    let base_name = base.name.to_string();
                    if let Some(base_set) = snapshot.get(&base_name) {
                        let entry = self.class_accessors.entry(id.name.to_string()).or_default();
                        for item in base_set {
                            if entry.insert(item.clone()) {
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Block handling and hoisting
    // -----------------------------------------------------------------------

    pub fn predeclare_block_locals(&mut self, statements: &'a [Statement<'a>]) -> Vec<String> {
        let mut local_names: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let export_target = self.current_export_target();

        let add_local = |this: &mut Self,
                         name: String,
                         info: VarInfo,
                         local_names: &mut Vec<String>,
                         seen: &mut HashSet<String>| {
            if seen.insert(name.clone()) {
                local_names.push(name.clone());
            }
            let scope = this.scopes.last_mut().unwrap();
            scope.predeclared.insert(name.clone());
            scope.vars.insert(name, info);
            let _ = &export_target;
        };

        for stmt in statements {
            match stmt {
                Statement::VariableDeclaration(decl) => {
                    if self.is_global_scope() || decl.declare {
                        self.register_bindings_without_local(decl);
                        continue;
                    }
                    for dec in &decl.declarations {
                        let ty = self
                            .parse_type_annotation(&dec.id.type_annotation)
                            .or_else_infer(|| dec.init.as_ref().map(|i| self.infer_expr_ty(i)));
                        for (name, binding_ty) in binding_pattern_type_entries(&dec.id, ty) {
                            let lua_name = self.custom_ident_names.get(&name).cloned();
                            add_local(
                                self,
                                name,
                                VarInfo {
                                    ty: binding_ty,
                                    is_const: decl.kind == VariableDeclarationKind::Const,
                                    lua_name,
                                    ..Default::default()
                                },
                                &mut local_names,
                                &mut seen,
                            );
                        }
                    }
                }
                Statement::FunctionDeclaration(f) => {
                    let Some(id) = &f.id else { continue };
                    let name = id.name.to_string();
                    if f.body.is_none() || f.declare {
                        let info = VarInfo {
                            ty: self.function_ty_from_decl(f),
                            lua_name: self.custom_ident_names.get(&name).cloned(),
                            ..Default::default()
                        };
                        if self.lookup_var(&name).is_none() {
                            self.declare_var(&name, info);
                        }
                        continue;
                    }
                    let info = VarInfo {
                        ty: self.function_ty_from_decl(f),
                        lua_name: self.custom_ident_names.get(&name).cloned(),
                        ..Default::default()
                    };
                    if self.is_global_scope() {
                        self.declare_var(&name, info);
                    } else {
                        add_local(self, name, info, &mut local_names, &mut seen);
                    }
                }
                Statement::ClassDeclaration(c) => {
                    let Some(id) = &c.id else { continue };
                    let name = id.name.to_string();
                    let class_ty = self
                        .type_aliases
                        .get(&name)
                        .cloned()
                        .unwrap_or(Ty::Object);
                    let info = VarInfo {
                        ty: class_ty,
                        lua_name: self.custom_ident_names.get(&name).cloned(),
                        ..Default::default()
                    };
                    if c.declare {
                        self.declare_var(&name, info);
                        continue;
                    }
                    if self.is_global_scope() {
                        self.declare_var(&name, info);
                    } else {
                        add_local(self, name, info, &mut local_names, &mut seen);
                    }
                }
                Statement::TSEnumDeclaration(e) => {
                    if e.declare {
                        continue;
                    }
                    let name = e.id.name.to_string();
                    let info = VarInfo {
                        ty: Ty::Object,
                        lua_name: self.custom_ident_names.get(&name).cloned(),
                        ..Default::default()
                    };
                    if self.is_global_scope() {
                        self.declare_var(&name, info);
                    } else {
                        add_local(self, name, info, &mut local_names, &mut seen);
                    }
                }
                Statement::TSModuleDeclaration(m) => {
                    if matches!(m.id, TSModuleDeclarationName::StringLiteral(_)) {
                        continue;
                    }
                    if let TSModuleDeclarationName::Identifier(id) = &m.id {
                        let name = id.name.to_string();
                        let ty = self
                            .namespace_types
                            .get(&name)
                            .cloned()
                            .unwrap_or(Ty::Object);
                        let info = VarInfo {
                            ty,
                            lua_name: self.custom_ident_names.get(&name).cloned(),
                            ..Default::default()
                        };
                        if m.declare {
                            if self.lookup_var(&name).is_none() {
                                self.declare_var(&name, info);
                            }
                            continue;
                        }
                        if self.is_global_scope() {
                            self.declare_var(&name, info);
                        } else {
                            add_local(self, name, info, &mut local_names, &mut seen);
                        }
                    }
                }
                Statement::ExportNamedDeclaration(export) => {
                    if let Some(decl) = &export.declaration {
                        if let Some(target) = &export_target {
                            self.predeclare_exported_declaration(decl, target);
                        }
                    }
                }
                Statement::ExportDefaultDeclaration(export) => {
                    if let Some(target) = &export_target {
                        match &export.declaration {
                            ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                                if let Some(id) = &f.id {
                                    let name = id.name.to_string();
                                    let info = VarInfo {
                                        ty: self.function_ty_from_decl(f),
                                        export_ref: Some(ExportRef {
                                            table: Some(target.clone()),
                                            key: "default".to_string(),
                                        }),
                                        ..Default::default()
                                    };
                                    self.declare_var(&name, info);
                                }
                            }
                            ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                                if let Some(id) = &c.id {
                                    let name = id.name.to_string();
                                    let info = VarInfo {
                                        ty: Ty::Object,
                                        export_ref: Some(ExportRef {
                                            table: Some(target.clone()),
                                            key: "default".to_string(),
                                        }),
                                        ..Default::default()
                                    };
                                    self.declare_var(&name, info);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        // Also ensure direct exported declarations have scope entries even at top-level.
        if let Some(target) = export_target.clone() {
            for stmt in statements {
                if let Statement::ExportNamedDeclaration(export) = stmt {
                    if let Some(decl) = &export.declaration {
                        self.predeclare_exported_declaration(decl, &target);
                    }
                }
            }
        }

        local_names
    }

    fn register_bindings_without_local(&mut self, decl: &'a VariableDeclaration<'a>) {
        for dec in &decl.declarations {
            let ty = self
                .parse_type_annotation(&dec.id.type_annotation)
                .or_else_infer(|| dec.init.as_ref().map(|i| self.infer_expr_ty(i)));
            for (name, binding_ty) in binding_pattern_type_entries(&dec.id, ty) {
                let info = VarInfo {
                    ty: binding_ty,
                    is_const: decl.kind == VariableDeclarationKind::Const,
                    ..Default::default()
                };
                self.declare_var(&name, info);
            }
        }
    }

    fn predeclare_exported_declaration(&mut self, decl: &'a Declaration<'a>, target: &Expr) {
        match decl {
            Declaration::VariableDeclaration(v) => {
                for dec in &v.declarations {
                    let ty = self
                        .parse_type_annotation(&dec.id.type_annotation)
                        .or_else_infer(|| dec.init.as_ref().map(|i| self.infer_expr_ty(i)));
                    for name in binding_pattern_names(&dec.id) {
                        let key = self
                            .custom_ident_names
                            .get(&name)
                            .cloned()
                            .or_else(|| self.direct_export_keys.get(&name).cloned())
                            .unwrap_or_else(|| name.clone());
                        self.declare_var(
                            &name,
                            VarInfo {
                                ty: ty.clone(),
                                export_ref: Some(ExportRef {
                                    table: Some(target.clone()),
                                    key,
                                }),
                                is_const: v.kind == VariableDeclarationKind::Const,
                                ..Default::default()
                            },
                        );
                    }
                }
            }
            Declaration::FunctionDeclaration(f) => {
                if let Some(id) = &f.id {
                    let name = id.name.to_string();
                    let key = self
                        .custom_ident_names
                        .get(&name)
                        .cloned()
                        .or_else(|| self.direct_export_keys.get(&name).cloned())
                        .unwrap_or_else(|| name.clone());
                    let info = VarInfo {
                        ty: self.function_ty_from_decl(f),
                        export_ref: Some(ExportRef {
                            table: Some(target.clone()),
                            key,
                        }),
                        ..Default::default()
                    };
                    self.declare_var(&name, info);
                }
            }
            Declaration::ClassDeclaration(c) => {
                if let Some(id) = &c.id {
                    let name = id.name.to_string();
                    let key = self
                        .custom_ident_names
                        .get(&name)
                        .cloned()
                        .or_else(|| self.direct_export_keys.get(&name).cloned())
                        .unwrap_or_else(|| name.clone());
                    let class_ty = self
                        .type_aliases
                        .get(&name)
                        .cloned()
                        .unwrap_or(Ty::Object);
                    let info = VarInfo {
                        ty: class_ty,
                        export_ref: Some(ExportRef {
                            table: Some(target.clone()),
                            key,
                        }),
                        ..Default::default()
                    };
                    self.declare_var(&name, info);
                }
            }
            Declaration::TSEnumDeclaration(e) => {
                let name = e.id.name.to_string();
                let key = self
                    .direct_export_keys
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| name.clone());
                let info = VarInfo {
                    ty: Ty::Object,
                    export_ref: Some(ExportRef {
                        table: Some(target.clone()),
                        key,
                    }),
                    ..Default::default()
                };
                self.declare_var(&name, info);
            }
            Declaration::TSModuleDeclaration(m) => {
                if let TSModuleDeclarationName::Identifier(id) = &m.id {
                    let name = id.name.to_string();
                    let key = self
                        .custom_ident_names
                        .get(&name)
                        .cloned()
                        .or_else(|| self.direct_export_keys.get(&name).cloned())
                        .unwrap_or_else(|| name.clone());
                    let info = VarInfo {
                        ty: Ty::Object,
                        export_ref: Some(ExportRef {
                            table: Some(target.clone()),
                            key,
                        }),
                        ..Default::default()
                    };
                    self.declare_var(&name, info);
                }
            }
            _ => {}
        }
    }

    pub fn transform_block_statements(&mut self, statements: &'a [Statement<'a>]) -> Vec<Stmt> {
        let local_names = self.predeclare_block_locals(statements);
        let mut out = Vec::new();
        if !local_names.is_empty() {
            out.push(Stmt::Local {
                names: local_names.iter().map(|n| self.lua_decl_name(n)).collect(),
                values: Vec::new(),
            });
        }
        out.extend(self.transform_block_contents(statements));
        out
    }

    pub fn transform_block_contents(&mut self, statements: &'a [Statement<'a>]) -> Vec<Stmt> {
        let mut out: Vec<Stmt> = Vec::new();
        let mut skip: Vec<bool> = vec![false; statements.len()];

        // Hoist imports first.
        let mut import_stmts: Vec<Stmt> = Vec::new();
        for (i, stmt) in statements.iter().enumerate() {
            if let Statement::ImportDeclaration(import) = stmt {
                import_stmts.extend(self.transform_import_declaration(import));
                skip[i] = true;
            }
        }
        out.extend(import_stmts);

        // Hoist function declarations.
        let mut hoisted_fns: Vec<Stmt> = Vec::new();
        for (i, stmt) in statements.iter().enumerate() {
            let is_fn = match stmt {
                Statement::FunctionDeclaration(f) => f.body.is_some() && !f.declare,
                Statement::ExportNamedDeclaration(e) => matches!(
                    &e.declaration,
                    Some(Declaration::FunctionDeclaration(f)) if f.body.is_some() && !f.declare
                ),
                Statement::ExportDefaultDeclaration(e) => matches!(
                    &e.declaration,
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) if f.body.is_some() && !f.declare
                ),
                _ => false,
            };
            if is_fn {
                skip[i] = true;
                hoisted_fns.extend(self.transform_top_statement(stmt));
            }
        }
        out.extend(hoisted_fns);

        for (i, stmt) in statements.iter().enumerate() {
            if skip[i] {
                continue;
            }
            out.extend(self.transform_top_statement(stmt));
        }
        out
    }

    pub fn transform_top_statement(&mut self, stmt: &'a Statement<'a>) -> Vec<Stmt> {
        match stmt {
            Statement::ExportNamedDeclaration(export) => self.transform_export_named(export),
            Statement::ExportDefaultDeclaration(export) => self.transform_export_default(export),
            Statement::ExportAllDeclaration(export) => self.transform_export_all(export),
            Statement::ImportDeclaration(import) => self.transform_import_declaration(import),
            Statement::TSExportAssignment(export) => {
                let value = self.transform_expression(&export.expression);
                let mut out = std::mem::take(&mut self.preceding);
                out.push(Stmt::Local {
                    names: vec!["____exports".to_string()],
                    values: vec![value],
                });
                out
            }
            other => self.transform_statement(other),
        }
    }

    pub fn transform_statement(&mut self, stmt: &'a Statement<'a>) -> Vec<Stmt> {
        match stmt {
            Statement::BlockStatement(block) => {
                self.push_scope(ScopeKind::Block);
                let stmts = self.transform_block_statements(&block.body);
                self.pop_scope();
                if stmts.is_empty() {
                    Vec::new()
                } else {
                    vec![Stmt::Do(stmts)]
                }
            }
            Statement::EmptyStatement(_)
            | Statement::DebuggerStatement(_)
            | Statement::TSTypeAliasDeclaration(_)
            | Statement::TSInterfaceDeclaration(_)
            | Statement::TSNamespaceExportDeclaration(_) => Vec::new(),
            Statement::VariableDeclaration(decl) => {
                self.transform_variable_declaration_statement(decl)
            }
            Statement::FunctionDeclaration(f) => self.transform_function_declaration(f, None),
            Statement::ClassDeclaration(c) => self.transform_class_declaration(c, None),
            Statement::TSEnumDeclaration(e) => self.transform_enum_declaration(e, None),
            Statement::TSModuleDeclaration(m) => self.transform_namespace(m, None),
            Statement::TSImportEqualsDeclaration(imp) => self.transform_import_equals(imp),
            Statement::ExpressionStatement(expr_stmt) => {
                self.transform_expression_statement(expr_stmt)
            }
            Statement::IfStatement(if_stmt) => self.transform_if_statement(if_stmt),
            Statement::WhileStatement(while_stmt) => self.transform_while_statement(while_stmt),
            Statement::DoWhileStatement(do_stmt) => self.transform_do_while_statement(do_stmt),
            Statement::ForStatement(for_stmt) => self.transform_for_statement(for_stmt),
            Statement::ForOfStatement(for_of) => self.transform_for_of_statement(for_of),
            Statement::ForInStatement(for_in) => self.transform_for_in_statement(for_in),
            Statement::SwitchStatement(switch_stmt) => self.transform_switch_statement(switch_stmt),
            Statement::TryStatement(try_stmt) => self.transform_try_statement(try_stmt),
            Statement::ThrowStatement(throw_stmt) => {
                let value = self.transform_expression(&throw_stmt.argument);
                let mut out = std::mem::take(&mut self.preceding);
                out.push(stmt_expr(Expr::call_name(
                    "error",
                    vec![value, Expr::Number(0.0)],
                )));
                out
            }
            Statement::ReturnStatement(ret) => self.transform_return_statement(ret),
            Statement::BreakStatement(_) => self.transform_break_statement(),
            Statement::ContinueStatement(_) => self.transform_continue_statement(),
            Statement::LabeledStatement(labeled) => {
                // Basic support for labels on loops/statements is omitted; transform inner.
                self.transform_statement(&labeled.body)
            }
            Statement::WithStatement(with) => {
                let _ = with;
                Vec::new()
            }
            Statement::ImportDeclaration(import) => self.transform_import_declaration(import),
            Statement::ExportNamedDeclaration(export) => self.transform_export_named(export),
            Statement::ExportDefaultDeclaration(export) => self.transform_export_default(export),
            Statement::ExportAllDeclaration(export) => self.transform_export_all(export),
            Statement::TSExportAssignment(export) => {
                let value = self.transform_expression(&export.expression);
                let mut out = std::mem::take(&mut self.preceding);
                out.push(Stmt::Local {
                    names: vec!["____exports".to_string()],
                    values: vec![value],
                });
                out
            }
        }
    }

    fn transform_scoped_block_or_stmt(&mut self, stmt: &'a Statement<'a>) -> Vec<Stmt> {
        match stmt {
            Statement::BlockStatement(block) => {
                self.push_scope(ScopeKind::Block);
                let stmts = self.transform_block_statements(&block.body);
                self.pop_scope();
                stmts
            }
            other => self.transform_statement(other),
        }
    }

    // -----------------------------------------------------------------------
    // Expression statements
    // -----------------------------------------------------------------------

    fn transform_expression_statement(&mut self, stmt: &'a ExpressionStatement<'a>) -> Vec<Stmt> {
        match &stmt.expression {
            Expression::AssignmentExpression(assign) => {
                let before = std::mem::take(&mut self.preceding);
                let (_, _) = self.transform_assignment(assign, false);
                let mut out = before;
                out.extend(std::mem::take(&mut self.preceding));
                out
            }
            Expression::UpdateExpression(update) => {
                let before = std::mem::take(&mut self.preceding);
                let value = self.transform_update_expression_impl(update);
                let mut out = before;
                out.extend(std::mem::take(&mut self.preceding));
                if !matches!(
                    value,
                    Expr::Ident(_)
                        | Expr::Nil
                        | Expr::Number(_)
                        | Expr::String(_)
                        | Expr::True
                        | Expr::False
                ) {
                    out.push(stmt_expr_side_effect(value));
                }
                out
            }
            expr => {
                let value = self.transform_expression(expr);
                let mut out = std::mem::take(&mut self.preceding);
                match value {
                    Expr::Call { .. } | Expr::MethodCall { .. } => out.push(Stmt::Expr(value)),
                    Expr::Ident(_)
                    | Expr::Nil
                    | Expr::Number(_)
                    | Expr::String(_)
                    | Expr::True
                    | Expr::False => {}
                    other => out.push(stmt_expr_side_effect(other)),
                }
                out
            }
        }
    }

    // -----------------------------------------------------------------------
    // Variable declarations and binding patterns
    // -----------------------------------------------------------------------

    pub fn transform_variable_declaration_statement(
        &mut self,
        decl: &'a VariableDeclaration<'a>,
    ) -> Vec<Stmt> {
        if decl.declare {
            return Vec::new();
        }
        let mut out: Vec<Stmt> = Vec::new();
        if let Some(comment) = self.jsdoc_comment_before(decl.span.start) {
            out.push(comment);
        }
        for d in &decl.declarations {
            self.transform_variable_declarator(d, decl.kind, &mut out);
        }
        out
    }

    fn is_name_predeclared_or_special(&self, name: &str) -> bool {
        if self.is_global_scope() {
            return true;
        }
        if let Some(scope) = self.scopes.last() {
            if scope.predeclared.contains(name) {
                return true;
            }
        }
        self.lookup_var(name)
            .is_some_and(|info| info.export_ref.is_some())
    }

    fn transform_variable_declarator(
        &mut self,
        decl: &'a VariableDeclarator<'a>,
        kind: VariableDeclarationKind,
        out: &mut Vec<Stmt>,
    ) {
        let declared_ty = self.parse_type_annotation(&decl.id.type_annotation);
        let context_ty = if matches!(declared_ty, Ty::Unknown | Ty::Any) {
            None
        } else {
            Some(declared_ty.clone())
        };
        let expected_self_void = if decl.id.type_annotation.is_some() {
            declared_ty.function_self_void()
        } else {
            None
        };
        let ty = declared_ty.or_else_infer(|| decl.init.as_ref().map(|i| self.infer_expr_ty(i)));

        if let BindingPatternKind::BindingIdentifier(id) = &decl.id.kind {
            let name = id.name.to_string();
            // Register/update type info.
            if let Some(init) = &decl.init {
                let (pre, value) = self.capture(|ctx| {
                    ctx.transform_expression_with_context(
                        init,
                        expected_self_void,
                        context_ty.as_ref(),
                    )
                });
                out.extend(pre);
                if self.is_name_predeclared_or_special(&name) {
                    let target = self.identifier_expr_public(&name);
                    out.push(stmt_assign(target, value));
                } else {
                    // Should usually have been predeclared; fall back to local.
                    out.push(stmt_local(self.safe_name(&name), Some(value)));
                    self.declare_var(
                        &name,
                        VarInfo {
                            ty: ty.clone(),
                            is_const: kind == VariableDeclarationKind::Const,
                            ..Default::default()
                        },
                    );
                }
                if let Some(scope) = self.scopes.last_mut() {
                    if let Some(info) = scope.vars.get_mut(&name) {
                        if matches!(info.ty, Ty::Unknown) {
                            info.ty = ty;
                        }
                    }
                }
            } else if !self.is_name_predeclared_or_special(&name) && !self.is_global_scope() {
                out.push(Stmt::Local {
                    names: vec![self.safe_name(&name)],
                    values: Vec::new(),
                });
                self.declare_var(
                    &name,
                    VarInfo {
                        ty,
                        is_const: kind == VariableDeclarationKind::Const,
                        ..Default::default()
                    },
                );
            }
            return;
        }

        // Destructuring pattern.
        let all_predeclared = binding_pattern_names(&decl.id)
            .iter()
            .all(|n| self.is_name_predeclared_or_special(n));
        // LuaMultiReturn destructuring: unpack multiple return values directly.
        let init_is_multi = decl
            .init
            .as_ref()
            .is_some_and(|init| matches!(self.infer_expr_ty(init), Ty::MultiReturn(_)));
        let mut root_value = if let Some(init) = &decl.init {
            let (pre, value) = self.capture(|ctx| {
                ctx.transform_expression_with_context(
                    init,
                    expected_self_void,
                    context_ty.as_ref(),
                )
            });
            out.extend(pre);
            value
        } else {
            Expr::Nil
        };
        if init_is_multi {
            if let BindingPatternKind::ArrayPattern(arr) = &decl.id.kind {
                let can_direct = arr.rest.is_none()
                    && arr.elements.iter().all(|e| {
                        e.as_ref().is_some_and(|p| {
                            matches!(
                                p.kind,
                                BindingPatternKind::BindingIdentifier(_)
                                    | BindingPatternKind::AssignmentPattern(_)
                            )
                        })
                    });
                if can_direct {
                    let mut targets: Vec<Expr> = Vec::new();
                    let mut defaults: Vec<(&BindingPattern<'a>, Option<&'a Expression<'a>>)> =
                        Vec::new();
                    for elem in arr.elements.iter().flatten() {
                        match &elem.kind {
                            BindingPatternKind::BindingIdentifier(id) => {
                                targets.push(self.identifier_expr_public(id.name.as_str()));
                                defaults.push((elem, None));
                            }
                            BindingPatternKind::AssignmentPattern(assign) => {
                                if let BindingPatternKind::BindingIdentifier(id) = &assign.left.kind
                                {
                                    targets.push(self.identifier_expr_public(id.name.as_str()));
                                    defaults.push((&assign.left, Some(&assign.right)));
                                } else {
                                    targets.push(Expr::Nil);
                                    defaults.push((elem, None));
                                }
                            }
                            _ => {
                                targets.push(Expr::Nil);
                                defaults.push((elem, None));
                            }
                        }
                    }
                    if all_predeclared {
                        out.push(Stmt::Assign {
                            targets: targets.clone(),
                            values: vec![root_value],
                        });
                    } else {
                        let names: Vec<String> = arr
                            .elements
                            .iter()
                            .flatten()
                            .map(|p| match &p.kind {
                                BindingPatternKind::BindingIdentifier(id) => {
                                    self.lua_decl_name(id.name.as_str())
                                }
                                BindingPatternKind::AssignmentPattern(assign) => {
                                    match &assign.left.kind {
                                        BindingPatternKind::BindingIdentifier(id) => {
                                            self.lua_decl_name(id.name.as_str())
                                        }
                                        _ => self.temp_name("tmp"),
                                    }
                                }
                                _ => self.temp_name("tmp"),
                            })
                            .collect();
                        out.push(Stmt::Local {
                            names,
                            values: vec![root_value],
                        });
                    }
                    for (idx, (pat, default)) in defaults.iter().enumerate() {
                        if let Some(init) = default {
                            let target = targets[idx].clone();
                            let (pre, val) = self.capture(|ctx| ctx.transform_expression(init));
                            let mut body = pre;
                            body.push(stmt_assign(target.clone(), val));
                            out.push(Stmt::If {
                                cond: Expr::binary(target, BinaryOp::Eq, Expr::Nil),
                                then_body: body,
                                else_body: None,
                            });
                        }
                        let _ = pat;
                    }
                    return;
                } else {
                    root_value = Expr::positional(vec![root_value]);
                }
            }
        }
        let temp = self.temp_name("temp");
        out.push(stmt_local(temp.clone(), Some(root_value)));

        if all_predeclared {
            self.bind_pattern_assign(&decl.id, Expr::ident(temp), out);
        } else {
            self.bind_pattern_declare(&decl.id, Expr::ident(temp), out);
        }
    }

    fn bind_pattern_assign(
        &mut self,
        pattern: &'a BindingPattern<'a>,
        root: Expr,
        out: &mut Vec<Stmt>,
    ) {
        match &pattern.kind {
            BindingPatternKind::BindingIdentifier(id) => {
                let name = id.name.to_string();
                let target = self.identifier_expr_public(&name);
                out.push(stmt_assign(target, root));
                let mut aliases = Vec::new();
                self.emit_alias_updates(&name, &mut aliases);
                out.extend(aliases);
            }
            BindingPatternKind::AssignmentPattern(assign) => {
                let value = self.default_temp(root, &assign.right, out);
                self.bind_pattern_assign(&assign.left, value, out);
            }
            BindingPatternKind::ArrayPattern(arr) => {
                for (i, elem) in arr.elements.iter().enumerate() {
                    if let Some(elem) = elem {
                        let value = Expr::index(root.clone(), Expr::Number((i + 1) as f64));
                        self.bind_pattern_assign(elem, value, out);
                    }
                }
                if let Some(rest) = &arr.rest {
                    self.use_feature("ArraySlice");
                    let slice = Expr::call_name(
                        "__TS__ArraySlice",
                        vec![root.clone(), Expr::Number(arr.elements.len() as f64)],
                    );
                    self.bind_pattern_assign(&rest.argument, slice, out);
                }
            }
            BindingPatternKind::ObjectPattern(obj) => {
                let mut excluded: Vec<TableField> = Vec::new();
                for prop in &obj.properties {
                    let key = if prop.computed {
                        if let Some(expr) = prop.key.as_expression() {
                            let (pre, key) =
                                self.capture(|ctx| ctx.transform_expression(expr));
                            out.extend(pre);
                            key
                        } else {
                            Expr::Nil
                        }
                    } else {
                        self.static_property_key_public(&prop.key)
                    };
                    if let Expr::String(s) = &key {
                        excluded.push(TableField {
                            key: Some(Expr::String(s.clone())),
                            value: Expr::True,
                        });
                    }
                    let value = Expr::index(root.clone(), key);
                    self.bind_pattern_assign(&prop.value, value, out);
                }
                if let Some(rest) = &obj.rest {
                    self.use_feature("ObjectRest");
                    let rest_value = Expr::call_name(
                        "__TS__ObjectRest",
                        vec![root.clone(), Expr::table(excluded)],
                    );
                    self.bind_pattern_assign(&rest.argument, rest_value, out);
                }
            }
        }
    }

    fn bind_pattern_declare(
        &mut self,
        pattern: &'a BindingPattern<'a>,
        root: Expr,
        out: &mut Vec<Stmt>,
    ) {
        match &pattern.kind {
            BindingPatternKind::BindingIdentifier(id) => {
                let name = id.name.to_string();
                let ty = self.parse_type_annotation(&pattern.type_annotation);
                let lua_name = self.safe_name(&name);
                out.push(stmt_local(lua_name, Some(root)));
                self.declare_var(
                    &name,
                    VarInfo {
                        ty,
                        ..Default::default()
                    },
                );
            }
            BindingPatternKind::AssignmentPattern(assign) => {
                let temp = self.temp_name("default");
                out.push(stmt_local(temp.clone(), Some(root)));
                let (pre, init) = self.capture(|ctx| ctx.transform_expression(&assign.right));
                out.extend(pre);
                let mut body = vec![stmt_assign(Expr::ident(temp.clone()), init)];
                body.append(&mut Vec::new());
                out.push(Stmt::If {
                    cond: Expr::binary(Expr::ident(temp.clone()), BinaryOp::Eq, Expr::Nil),
                    then_body: body,
                    else_body: None,
                });
                self.bind_pattern_declare(&assign.left, Expr::ident(temp), out);
            }
            BindingPatternKind::ArrayPattern(arr) => {
                for (i, elem) in arr.elements.iter().enumerate() {
                    if let Some(elem) = elem {
                        let value = Expr::index(root.clone(), Expr::Number((i + 1) as f64));
                        self.bind_pattern_declare(elem, value, out);
                    }
                }
                if let Some(rest) = &arr.rest {
                    self.use_feature("ArraySlice");
                    let slice = Expr::call_name(
                        "__TS__ArraySlice",
                        vec![root.clone(), Expr::Number(arr.elements.len() as f64)],
                    );
                    self.bind_pattern_declare(&rest.argument, slice, out);
                }
            }
            BindingPatternKind::ObjectPattern(obj) => {
                let mut excluded: Vec<TableField> = Vec::new();
                for prop in &obj.properties {
                    let key = if prop.computed {
                        if let Some(expr) = prop.key.as_expression() {
                            let (pre, key) =
                                self.capture(|ctx| ctx.transform_expression(expr));
                            out.extend(pre);
                            key
                        } else {
                            Expr::Nil
                        }
                    } else {
                        self.static_property_key_public(&prop.key)
                    };
                    if let Expr::String(s) = &key {
                        excluded.push(TableField {
                            key: Some(Expr::String(s.clone())),
                            value: Expr::True,
                        });
                    }
                    let value = Expr::index(root.clone(), key);
                    self.bind_pattern_declare(&prop.value, value, out);
                }
                if let Some(rest) = &obj.rest {
                    self.use_feature("ObjectRest");
                    let rest_value = Expr::call_name(
                        "__TS__ObjectRest",
                        vec![root.clone(), Expr::table(excluded)],
                    );
                    self.bind_pattern_declare(&rest.argument, rest_value, out);
                }
            }
        }
    }

    fn default_temp(&mut self, value: Expr, init: &'a Expression<'a>, out: &mut Vec<Stmt>) -> Expr {
        let temp = self.temp_name("default");
        out.push(stmt_local(temp.clone(), Some(value)));
        let (pre, init_val) = self.capture(|ctx| ctx.transform_expression(init));
        let mut body = pre;
        body.push(stmt_assign(Expr::ident(temp.clone()), init_val));
        out.push(Stmt::If {
            cond: Expr::binary(Expr::ident(temp.clone()), BinaryOp::Eq, Expr::Nil),
            then_body: body,
            else_body: None,
        });
        Expr::ident(temp)
    }

    fn static_property_key_public(&mut self, key: &'a PropertyKey<'a>) -> Expr {
        self.transform_property_key(key, false)
    }

    // -----------------------------------------------------------------------
    // Function declarations and function transformation
    // -----------------------------------------------------------------------

    pub fn transform_function_declaration(
        &mut self,
        f: &'a Function<'a>,
        export_key: Option<&str>,
    ) -> Vec<Stmt> {
        let Some(body) = &f.body else {
            return Vec::new();
        };
        let annotations = self.annotations_before(f.span.start);
        let expr = self.transform_function_like(
            f.params.as_ref(),
            &body.statements,
            f.this_param.as_deref(),
            f.r#async,
            f.generator,
            false,
            None,
            f.return_type.as_deref(),
            &annotations,
            true,
            0,
            None,
        );

        let Some(id) = &f.id else {
            return Vec::new();
        };
        let name = id.name.to_string();
        let comment = self.jsdoc_comment_before(f.span.start);
        let target = if let Some(export) = export_key {
            let table = self
                .current_export_target()
                .unwrap_or_else(|| Expr::ident("____exports"));
            Expr::index(table, Expr::String(export.to_string()))
        } else if let Some(info) = self.lookup_var(&name) {
            if let Some(export_ref) = &info.export_ref {
                export_ref.to_expr()
            } else if let Some(lua_name) = &info.lua_name {
                Expr::Ident(lua_name.clone())
            } else {
                Expr::ident(self.safe_name(&name))
            }
        } else {
            Expr::ident(self.safe_name(&name))
        };
        let mut out = Vec::new();
        if let Some(comment) = comment {
            out.push(comment);
        }
        out.push(Stmt::Assign {
            targets: vec![target],
            values: vec![expr],
        });
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn transform_function_like(
        &mut self,
        params: &'a FormalParameters<'a>,
        body_stmts: &'a [Statement<'a>],
        this_param: Option<&'a TSThisParameter<'a>>,
        is_async: bool,
        is_generator: bool,
        is_arrow: bool,
        force_self: Option<bool>,
        return_type: Option<&'a TSTypeAnnotation<'a>>,
        annotations: &Annotations,
        declaration: bool,
        param_property_offset: usize,
        constructor_extra: Option<ConstructorExtra<'a>>,
    ) -> Expr {
        let param_hints = self.pending_param_types.take();
        let has_this_void = this_param.is_some_and(|p| self.type_is_void(&p.type_annotation));
        let is_void = has_this_void
            || annotations.no_self
            || match force_self {
                Some(v) => !v,
                None => self.file_no_self || self.options.no_implicit_self,
            };

        let mut lua_params: Vec<String> = Vec::new();
        let mut has_dummy_context = false;
        if !is_void {
            if is_arrow {
                if params.items.is_empty() && params.rest.is_none() {
                    // no dummy needed when no parameters
                } else {
                    lua_params.push("____".to_string());
                    has_dummy_context = true;
                }
            } else {
                lua_params.push("self".to_string());
            }
        }
        let _ = has_dummy_context;

        let return_ty = return_type
            .map(|t| self.parse_ts_type(&t.type_annotation, 0))
            .unwrap_or(Ty::Unknown);

        // Push function scope and declare parameters.
        self.push_scope(ScopeKind::Function);
        let saved_loop_stack = std::mem::take(&mut self.loop_stack);
        let saved_break_targets = std::mem::take(&mut self.break_targets);
        let saved_try_depth = std::mem::replace(&mut self.try_closure_depth, 0);
        let saved_async_try_flags = std::mem::take(&mut self.async_try_flags);
        self.function_stack.push(FnCtx {
            return_ty: return_ty.clone(),
            is_async,
            is_generator,
            is_arrow,
            has_try: function_contains_try(body_stmts),
        });
        self.static_method_stack
            .push(self.static_method_stack.last().copied().unwrap_or(false));

        let mut header: Vec<Stmt> = Vec::new();
        let mut binding_index = 0usize;
        let mut param_index = 0usize;
        for param in &params.items {
            let mut param_ty = self.parse_type_annotation(&param.pattern.type_annotation);
            if matches!(param_ty, Ty::Unknown) {
                if let BindingPatternKind::AssignmentPattern(assign) = &param.pattern.kind {
                    param_ty = self.parse_type_annotation(&assign.left.type_annotation);
                }
            }
            if matches!(param_ty, Ty::Unknown) {
                if let Some(hint) = param_hints
                    .as_ref()
                    .and_then(|h| h.get(param_index))
                    .cloned()
                {
                    param_ty = hint;
                }
            }
            // Unwrap `x = default` into the real identifier when possible.
            let (lua_name, default_init, pattern_to_bind, bind_ty) = match &param.pattern.kind {
                BindingPatternKind::BindingIdentifier(id) => {
                    let name = id.name.to_string();
                    self.declare_var(
                        &name,
                        VarInfo {
                            ty: param_ty.clone(),
                            ..Default::default()
                        },
                    );
                    (self.safe_name(&name), None, None, param_ty)
                }
                BindingPatternKind::AssignmentPattern(assign)
                    if matches!(assign.left.kind, BindingPatternKind::BindingIdentifier(_)) =>
                {
                    let BindingPatternKind::BindingIdentifier(id) = &assign.left.kind else {
                        unreachable!()
                    };
                    let name = id.name.to_string();
                    self.declare_var(
                        &name,
                        VarInfo {
                            ty: param_ty.clone(),
                            ..Default::default()
                        },
                    );
                    (self.safe_name(&name), Some(&assign.right), None, param_ty)
                }
                BindingPatternKind::AssignmentPattern(assign) => {
                    let temp = format!("____bindingPattern{binding_index}");
                    binding_index += 1;
                    (temp, Some(&assign.right), Some(&assign.left), param_ty)
                }
                _ => {
                    let temp = format!("____bindingPattern{binding_index}");
                    binding_index += 1;
                    (temp, None, Some(&param.pattern), param_ty)
                }
            };
            lua_params.push(lua_name.clone());

            if let Some(init) = default_init {
                self.emit_default_init(&lua_name, init, &mut header);
            }
            if let Some(pattern) = pattern_to_bind {
                self.bind_pattern_declare(pattern, Expr::ident(lua_name.clone()), &mut header);
                self.apply_pattern_types(pattern, bind_ty);
            }
            param_index += 1;
        }
        // Rest parameter.
        if let Some(rest) = &params.rest {
            lua_params.push("...".to_string());
            // The printer adds vararg separately; remove the explicit marker.
            lua_params.pop();
            let vararg = true;
            match &rest.argument.kind {
                BindingPatternKind::BindingIdentifier(id) => {
                    let name = id.name.to_string();
                    let lua_name = self.safe_name(&name);
                    self.declare_var(
                        &name,
                        VarInfo {
                            ty: Ty::Array(Box::new(Ty::Unknown)),
                            ..Default::default()
                        },
                    );
                    header.push(stmt_local(
                        lua_name.clone(),
                        Some(Expr::positional(vec![Expr::Vararg])),
                    ));
                }
                _ => {
                    let temp = self.temp_name("rest");
                    header.push(stmt_local(
                        temp.clone(),
                        Some(Expr::positional(vec![Expr::Vararg])),
                    ));
                    self.bind_pattern_declare(&rest.argument, Expr::ident(temp), &mut header);
                }
            }
            let _ = vararg;
            return self.finish_function(
                lua_params,
                true,
                header,
                body_stmts,
                is_async,
                is_generator,
                is_arrow,
                declaration,
                self_name_binding(is_arrow), // placeholder
                param_property_offset,
                constructor_extra,
                params,
                saved_loop_stack,
                saved_break_targets,
                saved_try_depth,
                saved_async_try_flags,
            );
        }

        self.finish_function(
            lua_params,
            false,
            header,
            body_stmts,
            is_async,
            is_generator,
            is_arrow,
            declaration,
            None,
            param_property_offset,
            constructor_extra,
            params,
            saved_loop_stack,
            saved_break_targets,
            saved_try_depth,
            saved_async_try_flags,
        )
    }

    fn emit_default_init(
        &mut self,
        param_name: &str,
        init: &'a Expression<'a>,
        out: &mut Vec<Stmt>,
    ) {
        let (pre, value) = self.capture(|ctx| ctx.transform_expression(init));
        if matches!(value, Expr::Nil) && pre.is_empty() {
            return;
        }
        let mut body = pre;
        if !matches!(value, Expr::Nil) {
            body.push(stmt_assign(Expr::ident(param_name.to_string()), value));
        }
        if body.is_empty() {
            return;
        }
        out.push(Stmt::If {
            cond: Expr::binary(Expr::ident(param_name.to_string()), BinaryOp::Eq, Expr::Nil),
            then_body: body,
            else_body: None,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_function(
        &mut self,
        lua_params: Vec<String>,
        vararg: bool,
        mut header: Vec<Stmt>,
        body_stmts: &'a [Statement<'a>],
        is_async: bool,
        is_generator: bool,
        is_arrow: bool,
        declaration: bool,
        _self_name: Option<String>,
        param_property_offset: usize,
        constructor_extra: Option<ConstructorExtra<'a>>,
        params: &'a FormalParameters<'a>,
        saved_loop_stack: Vec<super::LoopCtx>,
        saved_break_targets: Vec<super::BreakTarget>,
        saved_try_depth: usize,
        saved_async_try_flags: Vec<(String, String)>,
    ) -> Expr {
        let _ = param_property_offset;

        if let Some(extra) = constructor_extra {
            // Constructor body needs parameter properties and instance fields inserted
            // relative to the super() call.
            let body = self.transform_constructor_body(body_stmts, &mut header, params, extra);
            self.function_stack.pop();
            self.static_method_stack.pop();
            self.loop_stack = saved_loop_stack;
            self.break_targets = saved_break_targets;
            self.try_closure_depth = saved_try_depth;
            self.async_try_flags = saved_async_try_flags;
            self.pop_scope();
            let _ = (is_arrow, _self_name);
            return Expr::Function(FunctionExpr {
                params: lua_params,
                vararg,
                body: [header, body].concat(),
                inline: false,
                declaration,
            });
        }

        // Normal function: predeclare locals and transform body.
        let concise = is_arrow && self.arrow_concise_flags.last().copied().unwrap_or(false);
        let body = if concise && body_stmts.len() == 1 {
            if let Statement::ExpressionStatement(expr_stmt) = &body_stmts[0] {
                if let Some(call) = extract_multi_call(&expr_stmt.expression) {
                    let values = self.transform_arguments(&call.arguments);
                    let mut b = std::mem::take(&mut self.preceding);
                    b.push(Stmt::Return(values));
                    b
                } else {
                    let (pre, value) =
                        self.capture(|ctx| ctx.transform_expression(&expr_stmt.expression));
                    let mut b = pre;
                    if is_async {
                        self.use_feature("Await");
                        b.push(Stmt::Return(vec![Expr::call_name(
                            "____awaiter_resolve",
                            vec![Expr::Nil, value],
                        )]));
                    } else {
                        b.push(Stmt::Return(vec![value]));
                    }
                    b
                }
            } else {
                self.transform_block_statements(body_stmts)
            }
        } else {
            self.transform_block_statements(body_stmts)
        };

        let mut body = body;
        let loop_flags = collect_loop_flags(body_stmts);
        if !loop_flags.is_empty() {
            body.insert(
                0,
                Stmt::Local {
                    names: loop_flags,
                    values: Vec::new(),
                },
            );
        }
        let final_body = if is_async {
            self.use_feature("Await");
            // Body was transformed with the enclosing fnctx (is_async true), so returns
            // already call ____awaiter_resolve. Wrap it in an awaiter closure.
            let awaiter_param = "____awaiter_resolve".to_string();
            // Move body locals into the inner closure: re-transform? We already emitted
            // them in the outer scope; for simplicity, wrap the statements directly but
            // declare the awaiter param in a nested function scope.
            let inner = FunctionExpr {
                params: vec![awaiter_param],
                vararg: false,
                body: body.clone(),
                inline: false,
                declaration: false,
            };
            let call = Expr::call_name("__TS__AsyncAwaiter", vec![Expr::Function(inner)]);
            vec![Stmt::Return(vec![call])]
        } else {
            body
        };

        let mut full_body = std::mem::take(&mut header);
        full_body.extend(final_body);

        self.function_stack.pop();
        self.static_method_stack.pop();
        self.loop_stack = saved_loop_stack;
        self.break_targets = saved_break_targets;
        self.try_closure_depth = saved_try_depth;
        self.async_try_flags = saved_async_try_flags;
        self.pop_scope();

        let inline = is_arrow
            && matches!(full_body.as_slice(), [Stmt::Return(_)])
            && (!lua_params.is_empty() || !vararg);
        let func = FunctionExpr {
            params: lua_params,
            vararg,
            body: full_body,
            inline,
            declaration,
        };
        let func_expr = Expr::Function(func);
        if is_generator {
            self.use_feature("Generator");
            self.lualib_call("Generator", vec![func_expr])
        } else {
            func_expr
        }
    }

    fn transform_constructor_body(
        &mut self,
        body_stmts: &'a [Statement<'a>],
        header: &mut Vec<Stmt>,
        params: &'a FormalParameters<'a>,
        extra: ConstructorExtra<'a>,
    ) -> Vec<Stmt> {
        // Predeclare constructor locals.
        let local_names = self.predeclare_block_locals(body_stmts);
        let mut local_decl_names = local_names
            .iter()
            .map(|n| self.lua_decl_name(n))
            .collect::<Vec<_>>();
        let loop_flags = collect_loop_flags(body_stmts);
        local_decl_names.extend(loop_flags);
        let local_decl = if local_decl_names.is_empty() {
            None
        } else {
            Some(Stmt::Local {
                names: local_decl_names,
                values: Vec::new(),
            })
        };

        // Parameter properties.
        let mut param_props: Vec<Stmt> = Vec::new();
        for p in &params.items {
            if p.accessibility.is_some() || p.readonly {
                if let Some(name) = formal_param_ident_name(p) {
                    let lua_name = self.safe_name(name);
                    param_props.push(stmt_assign(
                        Expr::index(Expr::ident("self"), Expr::String(name.to_string())),
                        Expr::ident(lua_name),
                    ));
                }
            }
        }

        // Instance field initializers.
        let mut field_stmts: Vec<Stmt> = Vec::new();
        for field in extra.fields {
            if field.declare {
                continue;
            }
            let Some(value) = &field.value else { continue };
            let key = self.transform_property_key(&field.key, field.computed);
            let field_ty = self.parse_type_annotation(&field.type_annotation);
            let expected = if matches!(field_ty, Ty::Unknown | Ty::Any) {
                None
            } else {
                Some(&field_ty)
            };
            let (pre, val) = self.capture(|ctx| {
                ctx.transform_expression_with_context(
                    value,
                    field_ty.function_self_void(),
                    expected,
                )
            });
            field_stmts.extend(pre);
            field_stmts.push(stmt_assign(Expr::index(Expr::ident("self"), key), val));
        }

        // Find super() call among direct statements.
        let super_index = body_stmts.iter().position(|s| is_super_call_statement(s));

        let mut hoisted_fns: Vec<Stmt> = Vec::new();
        let mut skip: Vec<bool> = vec![false; body_stmts.len()];
        for (i, stmt) in body_stmts.iter().enumerate() {
            if let Statement::FunctionDeclaration(f) = stmt {
                if f.body.is_some() {
                    skip[i] = true;
                    hoisted_fns.extend(self.transform_statement(stmt));
                }
            }
        }

        let mut out: Vec<Stmt> = Vec::new();
        if let Some(decl) = local_decl {
            out.push(decl);
        }
        out.extend(hoisted_fns);
        if let Some(super_idx) = super_index {
            // Prefix through super call goes before parameter properties and fields.
            for (i, stmt) in body_stmts.iter().enumerate().take(super_idx + 1) {
                if skip[i] {
                    continue;
                }
                out.extend(self.transform_statement(stmt));
            }
            out.extend(param_props);
            out.extend(field_stmts);
            for (i, stmt) in body_stmts.iter().enumerate().skip(super_idx + 1) {
                if skip[i] {
                    continue;
                }
                out.extend(self.transform_statement(stmt));
            }
        } else {
            out.extend(param_props);
            out.extend(field_stmts);
            for (i, stmt) in body_stmts.iter().enumerate() {
                if skip[i] {
                    continue;
                }
                out.extend(self.transform_statement(stmt));
            }
        }
        let _ = header;
        out
    }

    pub fn transform_function_expression(&mut self, f: &'a Function<'a>, _is_arrow: bool) -> Expr {
        self.transform_function_expression_with_self_void(f, _is_arrow, None)
    }

    pub fn transform_function_expression_with_self_void(
        &mut self,
        f: &'a Function<'a>,
        _is_arrow: bool,
        context_self_void: Option<bool>,
    ) -> Expr {
        let Some(body) = &f.body else {
            return Expr::Nil;
        };
        let annotations = self.annotations_before(f.span.start);
        // Contextual `this: void` applies only when the function expression does
        // not declare its own `this` parameter.
        let force_self = if f.this_param.is_some() {
            None
        } else if context_self_void == Some(true) {
            Some(false)
        } else {
            None
        };
        // Named function expressions: support self-reference via a temp local.
        if let Some(id) = &f.id {
            let original = id.name.to_string();
            let temp = self.temp_name("fn");
            self.add_preceding(Stmt::Local {
                names: vec![temp.clone()],
                values: Vec::new(),
            });
            self.push_scope(ScopeKind::Block);
            self.declare_var(
                &original,
                VarInfo {
                    lua_name: Some(temp.clone()),
                    ty: self.function_ty_from_decl(f),
                    ..Default::default()
                },
            );
            let expr = self.transform_function_like(
                f.params.as_ref(),
                &body.statements,
                f.this_param.as_deref().or(f.this_param.as_deref()),
                f.r#async,
                f.generator,
                false,
                force_self,
                f.return_type.as_deref(),
                &annotations,
                false,
                0,
                None,
            );
            self.pop_scope();
            self.add_preceding(stmt_assign(Expr::ident(temp.clone()), expr));
            return Expr::ident(temp);
        }
        self.transform_function_like(
            f.params.as_ref(),
            &body.statements,
            f.this_param.as_deref(),
            f.r#async,
            f.generator,
            false,
            force_self,
            f.return_type.as_deref(),
            &annotations,
            false,
            0,
            None,
        )
    }

    pub fn transform_arrow_function(&mut self, arrow: &'a ArrowFunctionExpression<'a>) -> Expr {
        self.transform_arrow_function_with_self_void(arrow, None)
    }

    pub fn transform_arrow_function_with_self_void(
        &mut self,
        arrow: &'a ArrowFunctionExpression<'a>,
        context_self_void: Option<bool>,
    ) -> Expr {
        let annotations = self.annotations_before(arrow.span.start);
        let stmts: &'a [Statement<'a>] = &arrow.body.statements;
        let force_self = if context_self_void == Some(true) {
            Some(false)
        } else {
            None
        };
        self.arrow_concise_flags.push(arrow.expression);
        let expr = self.transform_function_like(
            arrow.params.as_ref(),
            stmts,
            None,
            arrow.r#async,
            false,
            true,
            force_self,
            arrow.return_type.as_deref(),
            &annotations,
            false,
            0,
            None,
        );
        self.arrow_concise_flags.pop();
        expr
    }

    // -----------------------------------------------------------------------
    // Return / break / continue
    // -----------------------------------------------------------------------

    fn transform_return_statement(&mut self, ret: &'a ReturnStatement<'a>) -> Vec<Stmt> {
        let mut out: Vec<Stmt> = Vec::new();
        let fn_ctx = self.function_stack.last().cloned();
        let is_async = fn_ctx.as_ref().is_some_and(|f| f.is_async);

        if let Some(arg) = &ret.argument {
            if let Some(call) = extract_multi_call(arg) {
                let values = self.transform_arguments(&call.arguments);
                out.extend(std::mem::take(&mut self.preceding));
                if let Some((flag, value_name)) = self.async_try_flags.last().cloned() {
                    let payload = if values.len() == 1 {
                        values.into_iter().next().unwrap()
                    } else {
                        pack_multi_return_values(values)
                    };
                    out.push(stmt_assign(Expr::ident(value_name), payload));
                    out.push(stmt_assign(Expr::ident(flag), Expr::True));
                    out.push(Stmt::Return(vec![]));
                } else if self.try_closure_depth > 0 {
                    let payload = pack_multi_return_values(values);
                    out.push(Stmt::Return(vec![Expr::True, payload]));
                } else if is_async {
                    let first = values.into_iter().next().unwrap_or(Expr::Nil);
                    out.push(Stmt::Return(vec![Expr::call_name(
                        "____awaiter_resolve",
                        vec![Expr::Nil, first],
                    )]));
                } else {
                    out.push(Stmt::Return(values));
                }
                return out;
            }
        }

        let expected_ret_ty = fn_ctx.as_ref().map(|f| f.return_ty.clone());
        let expected_self_void = expected_ret_ty
            .as_ref()
            .and_then(|ty| ty.function_self_void());
        let value = ret.argument.as_ref().map(|arg| {
            let (pre, val) = self.capture(|ctx| {
                ctx.transform_expression_with_context(
                    arg,
                    expected_self_void,
                    expected_ret_ty.as_ref(),
                )
            });
            out.extend(pre);
            val
        });

        if let Some((flag, value_name)) = self.async_try_flags.last().cloned() {
            if let Some(value) = value {
                out.push(stmt_assign(Expr::ident(value_name), value));
            }
            out.push(stmt_assign(Expr::ident(flag.clone()), Expr::True));
            out.push(Stmt::Return(vec![]));
            return out;
        }

        let in_try = self.try_closure_depth > 0;

        if in_try {
            // Bubble `true, value` out of the pcall closure.
            out.push(Stmt::Return({
                let mut v = vec![Expr::True];
                if let Some(value) = value {
                    v.push(value);
                }
                v
            }));
            return out;
        }

        if is_async {
            out.push(Stmt::Return(vec![Expr::call_name(
                "____awaiter_resolve",
                {
                    let mut args = vec![Expr::Nil];
                    if let Some(value) = value {
                        args.push(value);
                    }
                    args
                },
            )]));
        } else {
            out.push(Stmt::Return(value.into_iter().collect()));
        }
        out
    }

    fn transform_break_statement(&mut self) -> Vec<Stmt> {
        if let Some(target) = self.break_targets.last().cloned() {
            if self.try_closure_depth > target.try_depth {
                return vec![
                    stmt_assign(Expr::ident(target.flag), Expr::True),
                    Stmt::Return(vec![]),
                ];
            }
        }
        vec![Stmt::Break]
    }

    fn emit_continue_action(&mut self, loop_id: u32) -> Vec<Stmt> {
        if let Some(loop_ctx) = self.loop_stack.iter_mut().find(|l| l.id == loop_id) {
            loop_ctx.used_continue = true;
        }
        let target = self.options.lua_target;
        match target {
            LuaTarget::Luau => vec![Stmt::Continue],
            LuaTarget::Lua52 | LuaTarget::Lua53 | LuaTarget::Lua54 | LuaTarget::Lua55 => {
                vec![Stmt::Goto(format!("__continue{loop_id}"))]
            }
            _ => {
                let flag = format!("__continue{loop_id}");
                vec![stmts_assign_true(flag), Stmt::Break]
            }
        }
    }

    fn transform_continue_statement(&mut self) -> Vec<Stmt> {
        let cur_depth = self.try_closure_depth;
        let Some(loop_ctx) = self.loop_stack.last_mut() else {
            return Vec::new();
        };
        loop_ctx.used_continue = true;
        if cur_depth > loop_ctx.try_depth {
            let flag = loop_ctx.bubble_continue_flag.clone();
            return vec![
                stmt_assign(Expr::ident(flag), Expr::True),
                Stmt::Return(vec![]),
            ];
        }
        let id = loop_ctx.id;
        let target = self.options.lua_target;
        match target {
            LuaTarget::Luau => vec![Stmt::Continue],
            LuaTarget::Lua52 | LuaTarget::Lua53 | LuaTarget::Lua54 | LuaTarget::Lua55 => {
                vec![Stmt::Goto(format!("__continue{id}"))]
            }
            _ => {
                let flag = format!("__continue{id}");
                vec![stmt_assign(Expr::ident(flag), Expr::True), Stmt::Break]
            }
        }
    }

    fn emit_try_control_flow_checks(&mut self, out: &mut Vec<Stmt>) {
        let break_targets = self.break_targets.clone();
        for target in break_targets.iter().rev() {
            if target.try_depth >= self.try_closure_depth {
                // Flag set inside this try still needs handling; we always check.
            }
            let in_closure = self.try_closure_depth > 0;
            let then_body = if in_closure {
                vec![Stmt::Return(vec![])]
            } else {
                vec![Stmt::Break]
            };
            out.push(Stmt::If {
                cond: Expr::ident(target.flag.clone()),
                then_body,
                else_body: None,
            });
        }
        let loops: Vec<(u32, String, usize)> = self
            .loop_stack
            .iter()
            .map(|l| (l.id, l.bubble_continue_flag.clone(), l.try_depth))
            .collect();
        for (loop_id, flag, _depth) in loops {
            let in_closure = self.try_closure_depth > 0;
            let then_body = if in_closure {
                vec![Stmt::Return(vec![])]
            } else {
                let mut body = vec![stmt_assign(Expr::ident(flag.clone()), Expr::False)];
                body.extend(self.emit_continue_action(loop_id));
                body
            };
            out.push(Stmt::If {
                cond: Expr::ident(flag),
                then_body,
                else_body: None,
            });
        }
    }

    // -----------------------------------------------------------------------
    // Control flow
    // -----------------------------------------------------------------------

    fn transform_if_statement(&mut self, stmt: &'a IfStatement<'a>) -> Vec<Stmt> {
        let (cond_pre, cond) = self.capture(|ctx| ctx.transform_expression(&stmt.test));
        let mut out = cond_pre;
        let then_body = self.transform_scoped_block_or_stmt(&stmt.consequent);
        let else_branch = stmt.alternate.as_ref().map(|alt| {
            if let Statement::IfStatement(inner) = alt {
                let (pre, inner_stmt) = self.capture(|ctx| ctx.transform_if_statement_inner(inner));
                if pre.is_empty() {
                    Box::new(ElseBranch::If(Box::new(inner_stmt)))
                } else {
                    let mut body = pre;
                    body.push(inner_stmt);
                    Box::new(ElseBranch::Block(body))
                }
            } else {
                Box::new(ElseBranch::Block(self.transform_scoped_block_or_stmt(alt)))
            }
        });
        out.push(Stmt::If {
            cond,
            then_body,
            else_body: else_branch,
        });
        out
    }

    fn transform_if_statement_inner(&mut self, stmt: &'a IfStatement<'a>) -> Stmt {
        let cond = self.transform_expression(&stmt.test);
        let then_body = self.transform_scoped_block_or_stmt(&stmt.consequent);
        let else_branch = stmt.alternate.as_ref().map(|alt| {
            if let Statement::IfStatement(inner) = alt {
                let (pre, inner_stmt) = self.capture(|ctx| ctx.transform_if_statement_inner(inner));
                if pre.is_empty() {
                    Box::new(ElseBranch::If(Box::new(inner_stmt)))
                } else {
                    let mut body = pre;
                    body.push(inner_stmt);
                    Box::new(ElseBranch::Block(body))
                }
            } else {
                Box::new(ElseBranch::Block(self.transform_scoped_block_or_stmt(alt)))
            }
        });
        Stmt::If {
            cond,
            then_body,
            else_body: else_branch,
        }
    }

    fn transform_loop_body(
        &mut self,
        body: &'a Statement<'a>,
        prebind: Vec<(String, Ty)>,
        owner_span: u32,
    ) -> Vec<Stmt> {
        let id = self.loop_counter;
        self.loop_counter += 1;
        let flag = format!("__continue{id}");
        let bubble_break_flag = format!("____break_{owner_span}");
        let bubble_continue_flag = format!("____continue_{owner_span}");
        let try_depth = self.try_closure_depth;
        let use_goto = matches!(
            self.options.lua_target,
            LuaTarget::Lua52 | LuaTarget::Lua53 | LuaTarget::Lua54 | LuaTarget::Lua55
        );
        self.loop_stack.push(super::LoopCtx {
            id,
            use_continue_label: None,
            continue_flag: Some(flag.clone()),
            break_flag: Some(bubble_break_flag.clone()),
            in_try: try_depth > 0,
            used_continue: false,
            try_depth,
            bubble_continue_flag: bubble_continue_flag.clone(),
            bubble_break_flag: bubble_break_flag.clone(),
        });
        self.break_targets.push(super::BreakTarget {
            flag: bubble_break_flag,
            is_loop: true,
            loop_id: Some(id),
            try_depth,
        });
        self.push_scope(ScopeKind::Block);
        for (name, ty) in prebind {
            self.declare_var(
                &name,
                VarInfo {
                    ty,
                    ..Default::default()
                },
            );
        }
        let body_stmts = match body {
            Statement::BlockStatement(block) => self.transform_block_statements(&block.body),
            other => {
                let local_names = self.predeclare_block_locals(std::slice::from_ref(other));
                let mut v = Vec::new();
                if !local_names.is_empty() {
                    v.push(Stmt::Local {
                        names: local_names.iter().map(|n| self.lua_decl_name(n)).collect(),
                        values: Vec::new(),
                    });
                }
                v.extend(self.transform_block_contents(std::slice::from_ref(other)));
                v
            }
        };
        self.pop_scope();
        self.break_targets.pop();
        let loop_ctx = self.loop_stack.pop().unwrap();
        let used_continue = loop_ctx.used_continue;

        if !used_continue {
            return body_stmts;
        }

        let target = self.options.lua_target;
        if target == LuaTarget::Luau {
            return body_stmts;
        }
        if use_goto {
            return vec![Stmt::Do(body_stmts), Stmt::Label(flag)];
        }

        // Universal / 5.0 / 5.1 / LuaJIT: repeat-until-true with continue flag.
        let mut repeat_body: Vec<Stmt> = Vec::new();
        let mut broken = false;
        for statement in body_stmts {
            let is_break = matches!(statement, Stmt::Break);
            repeat_body.push(statement);
            if is_break {
                broken = true;
                break;
            }
        }
        if !broken {
            repeat_body.push(stmt_assign(Expr::ident(flag.clone()), Expr::True));
        }
        vec![Stmt::Do(vec![
            Stmt::Local {
                names: vec![flag.clone()],
                values: Vec::new(),
            },
            Stmt::Repeat {
                body: repeat_body,
                cond: Expr::True,
            },
            Stmt::If {
                cond: Expr::unary(UnaryOp::Not, Expr::ident(flag)),
                then_body: vec![Stmt::Break],
                else_body: None,
            },
        ])]
    }

    fn transform_while_statement(&mut self, stmt: &'a WhileStatement<'a>) -> Vec<Stmt> {
        // Transform condition and body in the loop's scope.
        let mut body = self.transform_loop_body(&stmt.body, Vec::new(), stmt.span.start);
        let (cond_pre, cond) = self.capture(|ctx| ctx.transform_expression(&stmt.test));
        let cond = if cond_pre.is_empty() {
            cond
        } else {
            let mut b = cond_pre;
            b.push(Stmt::If {
                cond: Expr::unary(UnaryOp::Not, cond),
                then_body: vec![Stmt::Break],
                else_body: None,
            });
            body.splice(0..0, b);
            Expr::True
        };
        vec![Stmt::While { cond, body }]
    }

    fn transform_do_while_statement(&mut self, stmt: &'a DoWhileStatement<'a>) -> Vec<Stmt> {
        let body = self.transform_loop_body(&stmt.body, Vec::new(), stmt.span.start);
        let (cond_pre, cond) = self.capture(|ctx| ctx.transform_expression(&stmt.test));
        if cond_pre.is_empty() {
            vec![Stmt::Repeat {
                body,
                cond: Expr::unary(UnaryOp::Not, cond),
            }]
        } else {
            let mut repeat_body = body;
            repeat_body.extend(cond_pre);
            repeat_body.push(Stmt::If {
                cond: Expr::unary(UnaryOp::Not, cond),
                then_body: vec![Stmt::Break],
                else_body: None,
            });
            vec![Stmt::Repeat {
                body: repeat_body,
                cond: Expr::False,
            }]
        }
    }

    fn transform_for_statement(&mut self, stmt: &'a ForStatement<'a>) -> Vec<Stmt> {
        self.push_scope(ScopeKind::Block);
        let mut out: Vec<Stmt> = Vec::new();

        // Initializer
        if let Some(init) = &stmt.init {
            match init {
                ForStatementInit::VariableDeclaration(decl) => {
                    for d in &decl.declarations {
                        let names = binding_pattern_names(&d.id);
                        for name in names {
                            let ty = self
                                .parse_type_annotation(&d.id.type_annotation)
                                .or_else_infer(|| d.init.as_ref().map(|i| self.infer_expr_ty(i)));
                            self.declare_var(
                                &name,
                                VarInfo {
                                    ty,
                                    is_const: decl.kind == VariableDeclarationKind::Const,
                                    ..Default::default()
                                },
                            );
                            if let Some(scope) = self.scopes.last_mut() {
                                scope.predeclared.insert(name);
                            }
                        }
                    }
                    // Transform as declarations local to the loop.
                    for d in &decl.declarations {
                        self.transform_variable_declarator_for_init(d, decl.kind, &mut out);
                    }
                }
                _ => {
                    if let Some(expr) = init.as_expression() {
                        let value = self.transform_expression(expr);
                        out.extend(std::mem::take(&mut self.preceding));
                        if !matches!(
                            value,
                            Expr::Nil | Expr::Ident(_) | Expr::Number(_) | Expr::String(_)
                        ) {
                            out.push(stmt_expr_side_effect(value));
                        }
                    }
                }
            }
        }

        let mut body = self.transform_loop_body(&stmt.body, Vec::new(), stmt.span.start);

        // Increment goes after the loop-body wrapper so continue still executes it.
        if let Some(update) = &stmt.update {
            let stmts = self.transform_statement_for_update(update);
            body.extend(stmts);
        }

        let (cond_pre, cond) = if let Some(test) = &stmt.test {
            self.capture(|ctx| ctx.transform_expression(test))
        } else {
            (Vec::new(), Expr::True)
        };
        let cond = if cond_pre.is_empty() {
            cond
        } else {
            let mut b = cond_pre;
            b.push(Stmt::If {
                cond: Expr::unary(UnaryOp::Not, cond),
                then_body: vec![Stmt::Break],
                else_body: None,
            });
            body.splice(0..0, b);
            Expr::True
        };
        out.push(Stmt::While { cond, body });
        self.pop_scope();
        if out.len() == 1 {
            out
        } else {
            vec![Stmt::Do(out)]
        }
    }

    fn transform_statement_for_update(&mut self, expr: &'a Expression<'a>) -> Vec<Stmt> {
        match expr {
            Expression::AssignmentExpression(assign) => {
                let (_, _) = self.transform_assignment(assign, false);
                std::mem::take(&mut self.preceding)
            }
            Expression::UpdateExpression(update) => {
                let value = self.transform_update_expression_impl(update);
                let mut out = std::mem::take(&mut self.preceding);
                if !matches!(
                    value,
                    Expr::Ident(_) | Expr::Nil | Expr::Number(_) | Expr::String(_)
                ) {
                    out.push(stmt_expr_side_effect(value));
                }
                out
            }
            other => {
                let value = self.transform_expression(other);
                let mut out = std::mem::take(&mut self.preceding);
                if let Expr::Call { .. } | Expr::MethodCall { .. } = &value {
                    out.push(Stmt::Expr(value));
                }
                out
            }
        }
    }

    fn transform_variable_declarator_for_init(
        &mut self,
        decl: &'a VariableDeclarator<'a>,
        kind: VariableDeclarationKind,
        out: &mut Vec<Stmt>,
    ) {
        let declared_ty = self.parse_type_annotation(&decl.id.type_annotation);
        let var_ty = declared_ty
            .clone()
            .or_else_infer(|| decl.init.as_ref().map(|i| self.infer_expr_ty(i)));
        let expected_self_void = if decl.id.type_annotation.is_some() {
            declared_ty.function_self_void()
        } else {
            None
        };
        // Loop initializer variables were marked predeclared in the loop scope, so
        // assignment mode is appropriate; but we want a local declaration for the
        // first assignment in Lua. Emit `local name = value` if not yet assigned.
        if let BindingPatternKind::BindingIdentifier(id) = &decl.id.kind {
            let name = id.name.to_string();
            let value = decl.init.as_ref().map(|e| {
                self.transform_expression_with_self_void(e, expected_self_void)
            });
            let mut pre = std::mem::take(&mut self.preceding);
            out.append(&mut pre);
            let lua_name = self.safe_name(&name);
            // predeclared set caused identifier target to be lua_name; use explicit local.
            if let Some(scope) = self.scopes.last_mut() {
                scope.predeclared.remove(&name);
            }
            self.declare_var(
                &name,
                VarInfo {
                    ty: var_ty,
                    is_const: kind == VariableDeclarationKind::Const,
                    ..Default::default()
                },
            );
            out.push(Stmt::Local {
                names: vec![lua_name],
                values: value.into_iter().collect(),
            });
            return;
        }
        let value = decl.init.as_ref().map(|e| self.transform_expression(e));
        let mut pre = std::mem::take(&mut self.preceding);
        out.append(&mut pre);
        let temp = self.temp_name("temp");
        out.push(stmt_local(temp.clone(), Some(value.unwrap_or(Expr::Nil))));
        self.bind_pattern_declare(&decl.id, Expr::ident(temp), out);
    }

    fn transform_for_of_statement(&mut self, stmt: &'a ForOfStatement<'a>) -> Vec<Stmt> {
        if let Expression::CallExpression(call) = &stmt.right {
            if let Expression::Identifier(id) = &call.callee {
                if id.name == "$range" {
                    return self.transform_range_for_of(stmt, call);
                }
            }
        }
        let iter_ty = self.infer_expr_ty(&stmt.right);
        let mut iterator_call = false;
        if let Expression::CallExpression(call) = &stmt.right {
            if let Expression::StaticMemberExpression(m) = &call.callee {
                if matches!(m.property.name.as_str(), "entries" | "keys" | "values") {
                    let obj_ty = self.infer_expr_ty(&m.object);
                    if matches!(obj_ty.strip_nullish(), Ty::Map(_, _) | Ty::Set(_)) {
                        iterator_call = true;
                    }
                }
            }
        }
        let (pre, iterable) = self.capture(|ctx| ctx.transform_expression(&stmt.right));
        let mut out = pre;
        let is_array = iter_ty.is_array() && !iterator_call;
        let element_ty = match iter_ty.strip_nullish() {
            Ty::Map(key, val) => Ty::Tuple(vec![*key, *val]),
            Ty::Set(elem) => *elem,
            other if other.is_string() => Ty::String,
            other if other.is_array() => other.element_type(),
            _ => Ty::Unknown,
        };

        let mut value_name = "____value".to_string();
        let mut prebind: Vec<(String, Ty)> = Vec::new();
        let mut prologue_stmts: Vec<Stmt> = Vec::new();

        match &stmt.left {
            ForStatementLeft::VariableDeclaration(decl) => {
                if let Some(d) = decl.declarations.first() {
                    if let BindingPatternKind::BindingIdentifier(id) = &d.id.kind {
                        let name = id.name.to_string();
                        value_name = self.safe_name(&name);
                        prebind.push((name, element_ty.clone()));
                    } else {
                        let temp = value_name.clone();
                        self.bind_pattern_declare(&d.id, Expr::ident(temp), &mut prologue_stmts);
                        self.apply_pattern_types(&d.id, element_ty.clone());
                    }
                }
            }
            _ => {
                if let Some(target) = stmt.left.as_assignment_target() {
                    let mut prologue =
                        self.assign_target_value(target, Expr::ident(value_name.clone()));
                    prologue_stmts.append(&mut prologue);
                }
            }
        }
        let _ = element_ty;

        let mut body = self.transform_loop_body(&stmt.body, prebind, stmt.span.start);
        if !prologue_stmts.is_empty() {
            let mut combined = prologue_stmts;
            combined.extend(body);
            body = combined;
        }

        let iter_expr = if is_array {
            Expr::call_name("ipairs", vec![iterable])
        } else {
            self.lualib_call("Iterator", vec![iterable])
        };
        out.push(Stmt::GenericFor {
            names: vec!["____".to_string(), value_name],
            exprs: vec![iter_expr],
            body,
        });
        out
    }

    fn transform_range_for_of(
        &mut self,
        stmt: &'a ForOfStatement<'a>,
        call: &'a CallExpression<'a>,
    ) -> Vec<Stmt> {
        let args = self.transform_arguments(&call.arguments);
        let mut it = args.into_iter();
        let start = it.next().unwrap_or(Expr::Number(0.0));
        let limit = it.next().unwrap_or(Expr::Number(0.0));
        let step = it.next();
        let pre = std::mem::take(&mut self.preceding);
        let mut out = pre;
        let mut loop_var = self.temp_name("range");
        let mut prologue: Vec<Stmt> = Vec::new();
        let mut prebind: Vec<(String, Ty)> = Vec::new();
        match &stmt.left {
            ForStatementLeft::VariableDeclaration(decl) => {
                if let Some(d) = decl.declarations.first() {
                    if let BindingPatternKind::BindingIdentifier(id) = &d.id.kind {
                        let name = id.name.to_string();
                        loop_var = self.safe_name(&name);
                        prebind.push((name, Ty::Number));
                    }
                }
            }
            _ => {
                if let Some(target) = stmt.left.as_assignment_target() {
                    let stmts = self.assign_target_value(target, Expr::ident(loop_var.clone()));
                    prologue.extend(stmts);
                }
            }
        }
        let mut body = self.transform_loop_body(&stmt.body, prebind, stmt.span.start);
        if !prologue.is_empty() {
            let mut combined = prologue;
            combined.extend(body);
            body = combined;
        }
        out.push(Stmt::NumericFor {
            var: loop_var,
            start,
            limit,
            step,
            body,
        });
        out
    }

    pub fn apply_pattern_types(&mut self, pattern: &BindingPattern<'a>, root_ty: Ty) {
        let root_ty = match root_ty {
            Ty::MultiReturn(elems) => Ty::Tuple(elems),
            other => other,
        };
        match &pattern.kind {
            BindingPatternKind::BindingIdentifier(id) => {
                self.set_var_type_force(id.name.as_str(), root_ty);
            }
            BindingPatternKind::AssignmentPattern(assign) => {
                let ty = root_ty.strip_nullish();
                self.apply_pattern_types(&assign.left, ty);
            }
            BindingPatternKind::ArrayPattern(arr) => {
                let tuple_elems = match root_ty.strip_nullish() {
                    Ty::Tuple(elems) => Some(elems),
                    _ => None,
                };
                let elem_ty = if root_ty.is_array() {
                    root_ty.element_type()
                } else {
                    Ty::Unknown
                };
                for (i, elem) in arr.elements.iter().enumerate() {
                    if let Some(elem) = elem {
                        let ty = if let Some(t) = tuple_elems.as_ref().and_then(|v| v.get(i)) {
                            t.clone()
                        } else {
                            elem_ty.clone()
                        };
                        self.apply_pattern_types(elem, ty);
                    }
                }
                if let Some(rest) = &arr.rest {
                    self.apply_pattern_types(&rest.argument, Ty::Array(Box::new(elem_ty)));
                }
            }
            BindingPatternKind::ObjectPattern(obj) => {
                for prop in &obj.properties {
                    let key_name = match &prop.key {
                        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
                        PropertyKey::StringLiteral(s) => Some(s.value.to_string()),
                        _ => None,
                    };
                    let ty = match (&root_ty.strip_nullish(), key_name) {
                        (Ty::ObjectProps(props), Some(k)) => {
                            props.get(&k).cloned().unwrap_or(Ty::Unknown)
                        }
                        _ => Ty::Unknown,
                    };
                    self.apply_pattern_types(&prop.value, ty);
                }
                if let Some(rest) = &obj.rest {
                    self.apply_pattern_types(&rest.argument, Ty::Object);
                }
            }
        }
    }

    fn transform_for_in_statement(&mut self, stmt: &'a ForInStatement<'a>) -> Vec<Stmt> {
        let (pre, object) = self.capture(|ctx| ctx.transform_expression(&stmt.right));
        let mut out = pre;
        let mut key_name = "____key".to_string();
        let mut prebind: Vec<(String, Ty)> = Vec::new();
        let mut prologue: Vec<Stmt> = Vec::new();
        match &stmt.left {
            ForStatementLeft::VariableDeclaration(decl) => {
                if let Some(d) = decl.declarations.first() {
                    if let BindingPatternKind::BindingIdentifier(id) = &d.id.kind {
                        let name = id.name.to_string();
                        key_name = self.safe_name(&name);
                        prebind.push((name, Ty::String));
                    }
                }
            }
            _ => {
                if let Some(target) = stmt.left.as_assignment_target() {
                    let stmts = self.assign_target_value(target, Expr::ident(key_name.clone()));
                    prologue.extend(stmts);
                }
            }
        }
        let mut body = self.transform_loop_body(&stmt.body, prebind, stmt.span.start);
        if !prologue.is_empty() {
            let mut combined = prologue;
            combined.extend(body);
            body = combined;
        }
        out.push(Stmt::GenericFor {
            names: vec![key_name],
            exprs: vec![Expr::call_name("pairs", vec![object])],
            body,
        });
        out
    }

    fn transform_switch_statement(&mut self, stmt: &'a SwitchStatement<'a>) -> Vec<Stmt> {
        let switch_try_depth = self.try_closure_depth;
        let switch_break_flag = format!("____break_{}", stmt.span.start);
        self.break_targets.push(super::BreakTarget {
            flag: switch_break_flag,
            is_loop: false,
            loop_id: None,
            try_depth: switch_try_depth,
        });
        let (pre, discr) = self.capture(|ctx| ctx.transform_expression(&stmt.discriminant));
        let mut out = pre;
        let switch_temp = self.temp_name("switch");
        let start_temp = self.temp_name("start");
        out.push(stmt_local(switch_temp.clone(), Some(discr)));

        let clauses = &stmt.cases;
        let default_index = clauses.iter().position(|c| c.test.is_none());
        let no_match = clauses.len() as f64 + 1.0;
        out.push(stmt_local(start_temp.clone(), Some(Expr::Number(no_match))));

        // Evaluate case expressions lazily, in source order, until one matches.
        let unmatched = || {
            Expr::binary(
                Expr::ident(start_temp.clone()),
                BinaryOp::Eq,
                Expr::Number(no_match),
            )
        };
        for (i, case) in clauses.iter().enumerate() {
            if let Some(test) = &case.test {
                let (test_pre, test_expr) = self.capture(|ctx| ctx.transform_expression(test));
                let cond = Expr::binary(
                    Expr::ident(switch_temp.clone()),
                    BinaryOp::Eq,
                    test_expr,
                );
                let mut body = test_pre;
                body.push(Stmt::If {
                    cond,
                    then_body: vec![stmt_assign(
                        Expr::ident(start_temp.clone()),
                        Expr::Number((i + 1) as f64),
                    )],
                    else_body: None,
                });
                out.push(Stmt::If {
                    cond: unmatched(),
                    then_body: body,
                    else_body: None,
                });
            }
        }
        if let Some(idx) = default_index {
            out.push(Stmt::If {
                cond: unmatched(),
                then_body: vec![stmt_assign(
                    Expr::ident(start_temp.clone()),
                    Expr::Number((idx + 1) as f64),
                )],
                else_body: None,
            });
        }

        // Predeclare locals across all clauses (shared switch scope).
        self.push_scope(ScopeKind::Block);
        let all_stmts: Vec<Statement<'a>> = Vec::new();
        let _ = all_stmts;
        let mut local_names: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for clause in clauses {
            let names = self.predeclare_block_locals(&clause.consequent);
            for n in names {
                if seen.insert(n.clone()) {
                    local_names.push(n);
                }
            }
        }
        let mut repeat_body: Vec<Stmt> = Vec::new();
        if !local_names.is_empty() {
            repeat_body.push(Stmt::Local {
                names: local_names.iter().map(|n| self.lua_decl_name(n)).collect(),
                values: Vec::new(),
            });
        }
        for (i, clause) in clauses.iter().enumerate() {
            let cond = Expr::binary(
                Expr::ident(start_temp.clone()),
                BinaryOp::Le,
                Expr::Number((i + 1) as f64),
            );
            let body = self.transform_block_contents(&clause.consequent);
            repeat_body.push(Stmt::If {
                cond,
                then_body: body,
                else_body: None,
            });
        }
        self.pop_scope();
        self.break_targets.pop();
        out.push(Stmt::Repeat {
            body: repeat_body,
            cond: Expr::True,
        });
        out
    }

    fn transform_async_try_statement(&mut self, stmt: &'a TryStatement<'a>) -> Vec<Stmt> {
        self.use_feature("Await");
        let mut out: Vec<Stmt> = Vec::new();
        let try_var = self.temp_name("async_try");
        let flag = self.temp_name("async_returned");
        let flag_value = self.temp_name("async_return_value");
        out.push(Stmt::Local {
            names: vec![flag.clone(), flag_value.clone()],
            values: Vec::new(),
        });
        self.async_try_flags
            .push((flag.clone(), flag_value.clone()));

        // Try block wrapped in a nested AsyncAwaiter.
        self.try_closure_depth += 1;
        let try_body = {
            self.push_scope(ScopeKind::Block);
            let body = self.transform_block_statements(&stmt.block.body);
            self.pop_scope();
            body
        };
        let try_awaiter = Expr::call_name(
            "__TS__AsyncAwaiter",
            vec![Expr::Function(FunctionExpr {
                params: vec![],
                vararg: false,
                body: try_body,
                inline: false,
                declaration: false,
            })],
        );
        out.push(Stmt::Local {
            names: vec![try_var.clone()],
            values: vec![try_awaiter],
        });

        // Catch handler: ____try = ____try:catch(function(____, err) return __TS__AsyncAwaiter(function() ... end) end)
        if let Some(handler) = &stmt.handler {
            self.push_scope(ScopeKind::Catch);
            let err_param = if let Some(param) = &handler.param {
                match &param.pattern.kind {
                    BindingPatternKind::BindingIdentifier(id) => {
                        let name = id.name.to_string();
                        self.declare_var(
                            &name,
                            VarInfo {
                                ty: Ty::Unknown,
                                ..Default::default()
                            },
                        );
                        self.safe_name(&name)
                    }
                    _ => self.temp_name("err"),
                }
            } else {
                "____err".to_string()
            };
            let mut catch_body: Vec<Stmt> = Vec::new();
            if let Some(param) = &handler.param {
                if !matches!(param.pattern.kind, BindingPatternKind::BindingIdentifier(_)) {
                    self.bind_pattern_declare(
                        &param.pattern,
                        Expr::ident(err_param.clone()),
                        &mut catch_body,
                    );
                }
            }
            self.try_closure_depth += 1;
            catch_body.extend(self.transform_block_statements(&handler.body.body));
            self.try_closure_depth -= 1;
            self.pop_scope();
            let catch_awaiter = Expr::call_name(
                "__TS__AsyncAwaiter",
                vec![Expr::Function(FunctionExpr {
                    params: vec![],
                    vararg: false,
                    body: catch_body,
                    inline: false,
                    declaration: false,
                })],
            );
            let catch_cb = Expr::Function(FunctionExpr {
                params: vec!["____".to_string(), err_param],
                vararg: false,
                body: vec![Stmt::Return(vec![catch_awaiter])],
                inline: false,
                declaration: false,
            });
            out.push(Stmt::Assign {
                targets: vec![Expr::ident(try_var.clone())],
                values: vec![Expr::method_call(
                    Expr::ident(try_var.clone()),
                    "catch",
                    vec![catch_cb],
                )],
            });
        }

        // Finally handler.
        if let Some(finalizer) = &stmt.finalizer {
            self.try_closure_depth += 1;
            self.push_scope(ScopeKind::Block);
            let finally_body = self.transform_block_statements(&finalizer.body);
            self.pop_scope();
            self.try_closure_depth -= 1;
            let finally_awaiter = Expr::call_name(
                "__TS__AsyncAwaiter",
                vec![Expr::Function(FunctionExpr {
                    params: vec![],
                    vararg: false,
                    body: finally_body,
                    inline: false,
                    declaration: false,
                })],
            );
            let finally_cb = Expr::Function(FunctionExpr {
                params: vec![],
                vararg: false,
                body: vec![Stmt::Return(vec![finally_awaiter])],
                inline: false,
                declaration: false,
            });
            out.push(Stmt::Assign {
                targets: vec![Expr::ident(try_var.clone())],
                values: vec![Expr::method_call(
                    Expr::ident(try_var.clone()),
                    "finally",
                    vec![finally_cb],
                )],
            });
        }

        self.try_closure_depth -= 1;
        // Await the resulting promise chain.
        let await_call = self.lualib_call("Await", vec![Expr::ident(try_var)]);
        out.push(stmt_expr(await_call));

        self.async_try_flags.pop();

        // Propagate explicit returns.
        let return_action =
            if let Some((outer_flag, outer_val)) = self.async_try_flags.last().cloned() {
                vec![
                    stmt_assign(Expr::ident(outer_flag), Expr::True),
                    stmt_assign(Expr::ident(outer_val), Expr::ident(flag_value.clone())),
                    Stmt::Return(vec![]),
                ]
            } else {
                vec![Stmt::Return(vec![Expr::call_name(
                    "____awaiter_resolve",
                    vec![Expr::Nil, Expr::ident(flag_value.clone())],
                )])]
            };
        out.push(Stmt::If {
            cond: Expr::ident(flag),
            then_body: return_action,
            else_body: None,
        });
        self.emit_try_control_flow_checks(&mut out);
        out
    }

    fn transform_try_statement(&mut self, stmt: &'a TryStatement<'a>) -> Vec<Stmt> {
        if self.function_stack.last().is_some_and(|f| f.is_async) {
            return self.transform_async_try_statement(stmt);
        }
        let mut out: Vec<Stmt> = Vec::new();
        let ok = self.temp_name("try_ok");
        let result = self.temp_name("try_result");
        let extra = self.temp_name("try_extra");

        // Transform try block as a pcall closure.
        let try_body = {
            self.try_closure_depth += 1;
            self.push_scope(ScopeKind::Block);
            let body = self.transform_block_statements(&stmt.block.body);
            self.pop_scope();
            self.try_closure_depth -= 1;
            body
        };
        let try_fn = FunctionExpr {
            params: vec![],
            vararg: false,
            body: try_body,
            inline: false,
            declaration: false,
        };
        let pcall = Expr::call_name("pcall", vec![Expr::Function(try_fn)]);
        out.push(Stmt::Local {
            names: vec![ok.clone(), result.clone(), extra.clone()],
            values: vec![pcall],
        });

        if let Some(handler) = &stmt.handler {
            // if not ok then
            //   local err = result
            //   local cok, cres, cextra = pcall(function() <catch> end)
            //   ok, result, extra = cok, cres, cextra
            //   if not cok then errorVar = cres end  (stored in result when cok false)
            // end
            let catch_body = {
                self.try_closure_depth += 1;
                self.push_scope(ScopeKind::Block);
                let mut body = Vec::new();
                if let Some(param) = &handler.param {
                    // Bind error value to the catch parameter.
                    if let BindingPatternKind::BindingIdentifier(id) = &param.pattern.kind {
                        let name = id.name.to_string();
                        let lua_name = self.safe_name(&name);
                        self.declare_var(
                            &name,
                            VarInfo {
                                ty: Ty::Unknown,
                                ..Default::default()
                            },
                        );
                        body.push(stmt_local(lua_name, Some(Expr::ident(result.clone()))));
                    } else {
                        let temp = self.temp_name("err");
                        body.push(stmt_local(temp.clone(), Some(Expr::ident(result.clone()))));
                        self.bind_pattern_declare(&param.pattern, Expr::ident(temp), &mut body);
                    }
                }
                body.extend(self.transform_block_statements(&handler.body.body));
                self.pop_scope();
                self.try_closure_depth -= 1;
                body
            };
            let catch_fn = FunctionExpr {
                params: vec![],
                vararg: false,
                body: catch_body,
                inline: false,
                declaration: false,
            };
            let catch_pcall = Expr::call_name("pcall", vec![Expr::Function(catch_fn)]);
            let _cond = Expr::unary(UnaryOp::Not, Expr::ident(ok.clone()));
            let cok = self.temp_name("catch_ok");
            let cres = self.temp_name("catch_result");
            let cextra = self.temp_name("catch_extra");
            out.push(Stmt::If {
                cond: Expr::unary(UnaryOp::Not, Expr::ident(ok.clone())),
                then_body: vec![
                    Stmt::Local {
                        names: vec![cok.clone(), cres.clone(), cextra.clone()],
                        values: vec![catch_pcall],
                    },
                    Stmt::Assign {
                        targets: vec![Expr::ident(ok.clone())],
                        values: vec![Expr::ident(cok)],
                    },
                    Stmt::Assign {
                        targets: vec![Expr::ident(result.clone()), Expr::ident(extra.clone())],
                        values: vec![Expr::ident(cres), Expr::ident(cextra)],
                    },
                ],
                else_body: None,
            });
        }

        // Finally block always runs.
        if let Some(finalizer) = &stmt.finalizer {
            self.push_scope(ScopeKind::Block);
            out.extend(self.transform_block_statements(&finalizer.body));
            self.pop_scope();
        }

        // Rethrow if still failed.
        let rethrow_cond = Expr::unary(UnaryOp::Not, Expr::ident(ok.clone()));
        out.push(Stmt::If {
            cond: rethrow_cond,
            then_body: vec![stmt_expr(Expr::call_name(
                "error",
                vec![Expr::ident(result.clone()), Expr::Number(0.0)],
            ))],
            else_body: None,
        });

        // Handle explicit return that bubbled out of the try/catch closure.
        let in_try_closure = self.try_closure_depth > 0;
        let is_async = self.function_stack.last().is_some_and(|f| f.is_async);
        let return_cond = Expr::binary(Expr::ident(result.clone()), BinaryOp::Eq, Expr::True);
        let return_body: Vec<Stmt> = if in_try_closure {
            vec![Stmt::Return(vec![Expr::True, Expr::ident(extra.clone())])]
        } else if is_async {
            vec![Stmt::Return(vec![Expr::call_name(
                "____awaiter_resolve",
                vec![Expr::Nil, Expr::ident(extra.clone())],
            )])]
        } else {
            let extra_expr = || Expr::ident(extra.clone());
            let is_table = Expr::binary(
                Expr::call_name("type", vec![extra_expr()]),
                BinaryOp::Eq,
                Expr::String("table".to_string()),
            );
            let has_marker = Expr::binary(
                Expr::call_name(
                    "rawget",
                    vec![
                        extra_expr(),
                        Expr::String(MULTI_RETURN_MARKER.to_string()),
                    ],
                ),
                BinaryOp::Neq,
                Expr::Nil,
            );
            let unpack = self.lualib_call(
                "Unpack",
                vec![
                    extra_expr(),
                    Expr::Number(1.0),
                    Expr::field(extra_expr(), "n"),
                ],
            );
            vec![Stmt::If {
                cond: Expr::binary(is_table, BinaryOp::And, has_marker),
                then_body: vec![Stmt::Return(vec![unpack])],
                else_body: Some(Box::new(ElseBranch::Block(vec![Stmt::Return(vec![
                    extra_expr(),
                ])]))),
            }]
        };
        out.push(Stmt::If {
            cond: return_cond,
            then_body: return_body,
            else_body: None,
        });
        self.emit_try_control_flow_checks(&mut out);

        out
    }
}

pub struct ConstructorExtra<'a> {
    pub fields: Vec<&'a PropertyDefinition<'a>>,
}

fn function_contains_try(stmts: &[Statement]) -> bool {
    fn walk(stmt: &Statement) -> bool {
        match stmt {
            Statement::TryStatement(_) => true,
            Statement::BlockStatement(b) => b.body.iter().any(walk),
            Statement::IfStatement(i) => {
                walk(&i.consequent) || i.alternate.as_ref().is_some_and(walk)
            }
            Statement::WhileStatement(w) => walk(&w.body),
            Statement::DoWhileStatement(d) => walk(&d.body),
            Statement::ForStatement(f) => walk(&f.body),
            Statement::ForOfStatement(f) => walk(&f.body),
            Statement::ForInStatement(f) => walk(&f.body),
            Statement::SwitchStatement(s) => s.cases.iter().any(|c| c.consequent.iter().any(walk)),
            Statement::LabeledStatement(l) => walk(&l.body),
            Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(_) => false,
                ExportDefaultDeclarationKind::ClassDeclaration(_) => false,
                _ => false,
            },
            Statement::ExportNamedDeclaration(e) => match &e.declaration {
                Some(Declaration::FunctionDeclaration(_)) => false,
                _ => false,
            },
            Statement::FunctionDeclaration(_) | Statement::ClassDeclaration(_) => false,
            _ => false,
        }
    }
    stmts.iter().any(walk)
}

fn self_name_binding(_is_arrow: bool) -> Option<String> {
    None
}

fn enum_member_name_string<'a>(name: &'a TSEnumMemberName<'a>) -> String {
    match name {
        TSEnumMemberName::Identifier(id) => id.name.to_string(),
        TSEnumMemberName::String(s) => s.value.to_string(),
        TSEnumMemberName::ComputedString(s) => s.value.to_string(),
        TSEnumMemberName::ComputedTemplateString(t) => t
            .quasis
            .first()
            .and_then(|q| q.value.cooked.as_ref())
            .map(|c| c.to_string())
            .unwrap_or_default(),
    }
}

fn enum_value_to_string(v: &EnumValue) -> String {
    match v {
        EnumValue::Number(n) => {
            if n.fract() == 0.0 {
                format!("{}", *n as i64)
            } else {
                format!("{n}")
            }
        }
        EnumValue::String(s) => s.clone(),
    }
}

fn static_property_name_string<'a>(key: &'a PropertyKey<'a>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        _ => None,
    }
}

fn is_super_call_statement<'a>(stmt: &'a Statement<'a>) -> bool {
    let Statement::ExpressionStatement(expr_stmt) = stmt else {
        return false;
    };
    let Expression::CallExpression(call) = &expr_stmt.expression else {
        return false;
    };
    matches!(call.callee, Expression::Super(_))
}

fn declaration_binding_names<'a>(decl: &'a Declaration<'a>) -> Vec<String> {
    match decl {
        Declaration::VariableDeclaration(v) => v
            .declarations
            .iter()
            .flat_map(|d| binding_pattern_names(&d.id))
            .collect(),
        Declaration::FunctionDeclaration(f) => {
            f.id.as_ref()
                .map(|id| vec![id.name.to_string()])
                .unwrap_or_default()
        }
        Declaration::ClassDeclaration(c) => {
            c.id.as_ref()
                .map(|id| vec![id.name.to_string()])
                .unwrap_or_default()
        }
        Declaration::TSEnumDeclaration(e) => vec![e.id.name.to_string()],
        Declaration::TSModuleDeclaration(m) => match &m.id {
            TSModuleDeclarationName::Identifier(id) => vec![id.name.to_string()],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn stmts_assign_true(flag: String) -> Stmt {
    stmt_assign(Expr::ident(flag), Expr::True)
}

pub fn binding_pattern_type_entries(pattern: &BindingPattern, root_ty: Ty) -> Vec<(String, Ty)> {
    fn walk(pattern: &BindingPattern, root_ty: Ty, out: &mut Vec<(String, Ty)>) {
        let root_ty = match root_ty {
            Ty::MultiReturn(elems) => Ty::Tuple(elems),
            other => other,
        };
        match &pattern.kind {
            BindingPatternKind::BindingIdentifier(id) => {
                out.push((id.name.to_string(), root_ty));
            }
            BindingPatternKind::AssignmentPattern(assign) => {
                walk(&assign.left, root_ty.strip_nullish(), out);
            }
            BindingPatternKind::ArrayPattern(arr) => {
                let tuple_elems = match root_ty.strip_nullish() {
                    Ty::Tuple(elems) => Some(elems),
                    _ => None,
                };
                let elem_ty = if root_ty.is_array() {
                    root_ty.element_type()
                } else {
                    Ty::Unknown
                };
                for (i, elem) in arr.elements.iter().enumerate() {
                    if let Some(elem) = elem {
                        let ty = tuple_elems
                            .as_ref()
                            .and_then(|v| v.get(i))
                            .cloned()
                            .unwrap_or_else(|| elem_ty.clone());
                        walk(elem, ty, out);
                    }
                }
                if let Some(rest) = &arr.rest {
                    walk(&rest.argument, Ty::Array(Box::new(elem_ty)), out);
                }
            }
            BindingPatternKind::ObjectPattern(obj) => {
                for prop in &obj.properties {
                    let key = match &prop.key {
                        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
                        PropertyKey::StringLiteral(s) => Some(s.value.to_string()),
                        _ => None,
                    };
                    let ty = match (&root_ty.strip_nullish(), key) {
                        (Ty::ObjectProps(props), Some(k)) => {
                            props.get(&k).cloned().unwrap_or(Ty::Unknown)
                        }
                        _ => Ty::Unknown,
                    };
                    walk(&prop.value, ty, out);
                }
                if let Some(rest) = &obj.rest {
                    walk(&rest.argument, Ty::Object, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(pattern, root_ty, &mut out);
    out
}

fn formal_param_ident_name<'a>(p: &'a FormalParameter<'a>) -> Option<&'a str> {
    match &p.pattern.kind {
        BindingPatternKind::BindingIdentifier(id) => Some(id.name.as_str()),
        BindingPatternKind::AssignmentPattern(assign) => match &assign.left.kind {
            BindingPatternKind::BindingIdentifier(id) => Some(id.name.as_str()),
            _ => None,
        },
        _ => None,
    }
}

pub fn binding_pattern_names<'a>(pattern: &'a BindingPattern<'a>) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(pattern: &BindingPattern, out: &mut Vec<String>) {
        match &pattern.kind {
            BindingPatternKind::BindingIdentifier(id) => out.push(id.name.to_string()),
            BindingPatternKind::ObjectPattern(obj) => {
                for prop in &obj.properties {
                    walk(&prop.value, out);
                }
                if let Some(rest) = &obj.rest {
                    walk(&rest.argument, out);
                }
            }
            BindingPatternKind::ArrayPattern(arr) => {
                for elem in arr.elements.iter().flatten() {
                    walk(elem, out);
                }
                if let Some(rest) = &arr.rest {
                    walk(&rest.argument, out);
                }
            }
            BindingPatternKind::AssignmentPattern(assign) => walk(&assign.left, out),
        }
    }
    walk(pattern, &mut out);
    out
}

fn collect_classes_in_stmts<'a, 'b>(stmts: &'b [Statement<'a>], out: &mut Vec<&'b Class<'a>>) {
    for stmt in stmts {
        match stmt {
            Statement::ClassDeclaration(c) => out.push(c),
            Statement::ExportNamedDeclaration(e) => {
                if let Some(Declaration::ClassDeclaration(c)) = &e.declaration {
                    out.push(c);
                }
            }
            Statement::ExportDefaultDeclaration(e) => {
                if let ExportDefaultDeclarationKind::ClassDeclaration(c) = &e.declaration {
                    out.push(c);
                }
            }
            Statement::TSModuleDeclaration(m) => {
                if let Some(TSModuleDeclarationBody::TSModuleBlock(block)) = &m.body {
                    collect_classes_in_stmts(&block.body, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_classes_again<'a, 'b>(stmts: &'b [Statement<'a>]) -> Vec<&'b Class<'a>> {
    let mut v = Vec::new();
    collect_classes_in_stmts(stmts, &mut v);
    v
}

// Trait for convenient optional fallback on types.
trait OrUnknownFallback {
    fn or_unknown_fallback(self, fallback: Ty) -> Ty;
}

impl OrUnknownFallback for Ty {
    fn or_unknown_fallback(self, fallback: Ty) -> Ty {
        if matches!(self, Ty::Unknown) {
            fallback
        } else {
            self
        }
    }
}

trait OrElseInfer {
    fn or_else_infer(self, f: impl FnOnce() -> Option<Ty>) -> Ty;
}

impl OrElseInfer for Ty {
    fn or_else_infer(self, f: impl FnOnce() -> Option<Ty>) -> Ty {
        if matches!(self, Ty::Unknown) {
            f().unwrap_or(Ty::Unknown)
        } else {
            self
        }
    }
}

fn collect_loop_flags(stmts: &[Statement]) -> Vec<String> {
    fn walk(stmt: &Statement, out: &mut Vec<String>) {
        match stmt {
            Statement::WhileStatement(w) => {
                push_loop_flags(w.span.start, out);
                walk(&w.body, out);
            }
            Statement::DoWhileStatement(d) => {
                push_loop_flags(d.span.start, out);
                walk(&d.body, out);
            }
            Statement::ForStatement(f) => {
                push_loop_flags(f.span.start, out);
                walk(&f.body, out);
            }
            Statement::ForOfStatement(f) => {
                push_loop_flags(f.span.start, out);
                walk(&f.body, out);
            }
            Statement::ForInStatement(f) => {
                push_loop_flags(f.span.start, out);
                walk(&f.body, out);
            }
            Statement::SwitchStatement(s) => {
                out.push(format!("____break_{}", s.span.start));
                for c in &s.cases {
                    for st in &c.consequent {
                        walk(st, out);
                    }
                }
            }
            Statement::BlockStatement(b) => {
                for st in &b.body {
                    walk(st, out);
                }
            }
            Statement::IfStatement(i) => {
                walk(&i.consequent, out);
                if let Some(alt) = &i.alternate {
                    walk(alt, out);
                }
            }
            Statement::TryStatement(t) => {
                for st in &t.block.body {
                    walk(st, out);
                }
                if let Some(h) = &t.handler {
                    for st in &h.body.body {
                        walk(st, out);
                    }
                }
                if let Some(f) = &t.finalizer {
                    for st in &f.body {
                        walk(st, out);
                    }
                }
            }
            Statement::LabeledStatement(l) => walk(&l.body, out),
            Statement::TSModuleDeclaration(m) => {
                if let Some(TSModuleDeclarationBody::TSModuleBlock(block)) = &m.body {
                    for st in &block.body {
                        walk(st, out);
                    }
                }
            }
            Statement::ExportNamedDeclaration(e) => {
                if let Some(decl) = &e.declaration {
                    walk_declaration(decl, out);
                }
            }
            _ => {}
        }
    }
    fn walk_declaration(decl: &Declaration, out: &mut Vec<String>) {
        if let Declaration::TSModuleDeclaration(m) = decl {
            if let Some(TSModuleDeclarationBody::TSModuleBlock(block)) = &m.body {
                for st in &block.body {
                    walk(st, out);
                }
            }
        }
    }
    fn push_loop_flags(span: u32, out: &mut Vec<String>) {
        out.push(format!("____break_{span}"));
        out.push(format!("____continue_{span}"));
    }
    let mut out = Vec::new();
    for stmt in stmts {
        walk(stmt, &mut out);
    }
    out
}

const MULTI_RETURN_MARKER: &str = "____tstl_multi_return";

fn pack_multi_return_values(values: Vec<Expr>) -> Expr {
    let count = values.len();
    let mut fields = vec![
        TableField {
            key: Some(Expr::String(MULTI_RETURN_MARKER.to_string())),
            value: Expr::True,
        },
        TableField {
            key: Some(Expr::String("n".to_string())),
            value: Expr::Number(count as f64),
        },
    ];
    for (i, value) in values.into_iter().enumerate() {
        let value = if i + 1 == count
            && matches!(value, Expr::Call { .. } | Expr::MethodCall { .. } | Expr::Vararg)
        {
            Expr::Paren(Box::new(value))
        } else {
            value
        };
        fields.push(TableField { key: None, value });
    }
    Expr::table(fields)
}

fn extract_multi_call<'a>(expr: &'a Expression<'a>) -> Option<&'a CallExpression<'a>> {
    match expr {
        Expression::CallExpression(call) => {
            if let Expression::Identifier(id) = &call.callee {
                if id.name == "$multi" {
                    return Some(call);
                }
            }
            None
        }
        Expression::ParenthesizedExpression(p) => extract_multi_call(&p.expression),
        Expression::TSAsExpression(e) => extract_multi_call(&e.expression),
        Expression::TSNonNullExpression(e) => extract_multi_call(&e.expression),
        Expression::TSSatisfiesExpression(e) => extract_multi_call(&e.expression),
        _ => None,
    }
}

fn insert_global_entry(
    out: &mut HashMap<String, (Ty, Option<String>)>,
    name: String,
    ty: Ty,
    custom: Option<String>,
) {
    if let Some((existing, existing_custom)) = out.get(&name).cloned() {
        out.insert(
            name,
            (merge_ty(&existing, &ty), custom.or(existing_custom)),
        );
    } else {
        out.insert(name, (ty, custom));
    }
}

fn static_prop_name_public(key: &PropertyKey) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StringLiteral(s) => Some(s.value.to_string()),
        _ => None,
    }
}

fn collect_type_decls<'a>(
    stmts: &'a [Statement<'a>],
    aliases: &mut Vec<(String, &'a TSType<'a>)>,
    interfaces: &mut Vec<&'a TSInterfaceDeclaration<'a>>,
    classes: &mut Vec<&'a Class<'a>>,
) {
    for stmt in stmts {
        match stmt {
            Statement::TSTypeAliasDeclaration(t) => {
                aliases.push((t.id.name.to_string(), &t.type_annotation));
            }
            Statement::TSInterfaceDeclaration(iface) => interfaces.push(iface),
            Statement::ClassDeclaration(c) => classes.push(c),
            Statement::ExportNamedDeclaration(e) => {
                if let Some(decl) = &e.declaration {
                    match decl {
                        Declaration::TSTypeAliasDeclaration(t) => {
                            aliases.push((t.id.name.to_string(), &t.type_annotation));
                        }
                        Declaration::TSInterfaceDeclaration(iface) => interfaces.push(iface),
                        Declaration::ClassDeclaration(c) => classes.push(c),
                        Declaration::TSModuleDeclaration(m) => {
                            collect_module_type_decls(m, aliases, interfaces, classes);
                        }
                        _ => {}
                    }
                }
            }
            Statement::TSModuleDeclaration(m) => {
                collect_module_type_decls(m, aliases, interfaces, classes);
            }
            _ => {}
        }
    }
}

fn collect_module_type_decls<'a>(
    m: &'a TSModuleDeclaration<'a>,
    aliases: &mut Vec<(String, &'a TSType<'a>)>,
    interfaces: &mut Vec<&'a TSInterfaceDeclaration<'a>>,
    classes: &mut Vec<&'a Class<'a>>,
) {
    match &m.body {
        Some(TSModuleDeclarationBody::TSModuleBlock(block)) => {
            collect_type_decls(&block.body, aliases, interfaces, classes);
        }
        Some(TSModuleDeclarationBody::TSModuleDeclaration(inner)) => {
            collect_module_type_decls(inner, aliases, interfaces, classes);
        }
        None => {}
    }
}
