//! Class, enum, namespace and module declaration transformation.

use std::collections::HashMap;

use oxc_ast::ast::*;

use super::scan::module_export_name_ident;

use crate::lua_ast::*;

use super::stmt::{binding_pattern_names, ConstructorExtra};
use super::{Annotations, ClassCtx, EnumValue, ExportRef, FnCtx, ScopeKind, Ty, VarInfo};

impl<'a> super::Transform<'a> {
    // -----------------------------------------------------------------------
    // Classes
    // -----------------------------------------------------------------------

    pub fn transform_class_declaration(
        &mut self,
        class: &'a Class<'a>,
        _export: Option<Expr>,
    ) -> Vec<Stmt> {
        let (mut stmts, _) = self.transform_class_common(class, false);
        if let Some(comment) = self.jsdoc_comment_before(class.span.start) {
            stmts.insert(0, comment);
        }
        stmts
    }

    pub fn transform_class_as_expression(&mut self, class: &'a Class<'a>) -> Expr {
        let (mut stmts, expr) = self.transform_class_common(class, true);
        self.add_preceding_all(std::mem::take(&mut stmts));
        expr
    }

    fn decorators_exprs_in(
        &mut self,
        decorators: &'a [Decorator<'a>],
        out: &mut Vec<Stmt>,
    ) -> Vec<Expr> {
        let mut exprs = Vec::new();
        for d in decorators {
            let (pre, expr) = self.capture(|ctx| ctx.transform_expression(&d.expression));
            out.extend(pre);
            exprs.push(expr);
        }
        exprs
    }

    fn make_decorator_context(&self, kind: &str, name: Expr, private: bool, static_: bool) -> Expr {
        Expr::table(vec![
            TableField {
                key: Some(Expr::String("kind".to_string())),
                value: Expr::String(kind.to_string()),
            },
            TableField {
                key: Some(Expr::String("name".to_string())),
                value: name,
            },
            TableField {
                key: Some(Expr::String("private".to_string())),
                value: if private { Expr::True } else { Expr::False },
            },
            TableField {
                key: Some(Expr::String("static".to_string())),
                value: if static_ { Expr::True } else { Expr::False },
            },
        ])
    }

    #[allow(clippy::too_many_arguments)]
    fn make_standard_decorated(
        &mut self,
        class_local: &Expr,
        value: Expr,
        decorators: &'a [Decorator<'a>],
        out: &mut Vec<Stmt>,
        kind: &str,
        name: Expr,
        private: bool,
        static_: bool,
    ) -> Expr {
        if decorators.is_empty() {
            return value;
        }
        let decorator_exprs = self.decorators_exprs_in(decorators, out);
        let decorator_table = Expr::positional(decorator_exprs);
        let context = self.make_decorator_context(kind, name, private, static_);
        self.lualib_call(
            "Decorate",
            vec![class_local.clone(), value, decorator_table, context],
        )
    }

    fn make_legacy_decorated(
        &mut self,
        decorator_exprs: Vec<Expr>,
        target: Expr,
        key: Option<Expr>,
        is_method_or_accessor: bool,
    ) -> Expr {
        let decorator_table = Expr::positional(decorator_exprs);
        let mut args = vec![decorator_table, target];
        if let Some(key) = key {
            args.push(key);
            if is_method_or_accessor {
                args.push(Expr::True);
            }
        }
        self.lualib_call("DecorateLegacy", args)
    }

    fn transform_class_common(
        &mut self,
        class: &'a Class<'a>,
        as_expression: bool,
    ) -> (Vec<Stmt>, Expr) {
        if class.declare {
            return (Vec::new(), Expr::Nil);
        }
        let mut out: Vec<Stmt> = Vec::new();
        let ts_name = class.id.as_ref().map(|id| id.name.to_string());
        let (lua_name, local_decl_needed, export_ref) = if as_expression {
            let temp = match &class.id {
                Some(id) => format!("____class_{}", self.safe_name(&id.name)),
                None => self.temp_name("class"),
            };
            (temp, true, None)
        } else if let Some(name) = &ts_name {
            let export_ref = self.lookup_var(name).and_then(|i| i.export_ref.clone());
            let lua_name = self.lua_decl_name(name);
            // Local declaration needed when exported (to alias the exports entry) or
            // when not predeclared anywhere.
            let predeclared = self
                .scopes
                .last()
                .is_some_and(|s| s.predeclared.contains(name))
                || self.is_global_scope();
            let needs_alias = export_ref.is_some() && !self.namespace_stack.is_empty()
                || (export_ref.is_some() && self.is_module && self.is_top_file_scope());
            let local_decl = !predeclared || needs_alias;
            (lua_name, local_decl, export_ref)
        } else {
            (self.temp_name("class"), true, None)
        };

        let class_init = self.lualib_call("Class", vec![]);
        if from_expression_or_default(as_expression, &export_ref) {
            // handled below
        }
        if let Some(export_ref) = &export_ref {
            let target = export_ref.to_expr();
            out.push(stmt_assign(target.clone(), class_init));
            if local_decl_needed && ts_name.is_some() {
                // local alias so class internals and same-file references are concise.
                let name = ts_name.clone().unwrap();
                out.push(Stmt::Local {
                    names: vec![self.lua_decl_name(&name)],
                    values: vec![target],
                });
            }
        } else if local_decl_needed {
            out.push(Stmt::Local {
                names: vec![lua_name.clone()],
                values: vec![class_init],
            });
        } else {
            out.push(stmt_assign(Expr::ident(lua_name.clone()), class_init));
        }
        let class_ident = if let Some(name) = &ts_name {
            if export_ref.is_some() && !local_decl_needed {
                if let Some(info) = self.lookup_var(name) {
                    if let Some(export_ref) = &info.export_ref {
                        export_ref.to_expr()
                    } else {
                        Expr::ident(self.safe_name(name))
                    }
                } else {
                    Expr::ident(lua_name.clone())
                }
            } else {
                Expr::ident(lua_name.clone())
            }
        } else {
            Expr::ident(lua_name.clone())
        };
        // For exported classes the local alias has the same name as lua_name; use it.
        let class_local = Expr::ident(lua_name.clone());

        let reflection_name = ts_name.clone().unwrap_or_else(|| String::new());
        out.push(stmt_assign(
            Expr::index(class_local.clone(), Expr::String("name".to_string())),
            Expr::String(reflection_name),
        ));

        let mut super_expr: Option<Expr> = None;
        if let Some(super_class) = &class.super_class {
            let (pre, base) = self.capture(|ctx| ctx.transform_expression(super_class));
            out.extend(pre);
            let class_extends =
                self.lualib_call("ClassExtends", vec![class_local.clone(), base.clone()]);
            out.push(stmt_expr(class_extends));
            super_expr = Some(base);
        }
        let _ = class_ident;

        let pushed_expr_scope = as_expression && ts_name.is_some();
        if pushed_expr_scope {
            self.push_scope(ScopeKind::Block);
            if let Some(name) = &ts_name {
                self.declare_var(
                    name,
                    VarInfo {
                        ty: Ty::Object,
                        lua_name: Some(lua_name.clone()),
                        ..Default::default()
                    },
                );
            }
        }
        self.class_stack.push(ClassCtx {
            local_name: lua_name.clone(),
            super_expr: super_expr.clone(),
        });
        self.static_method_stack.push(false);

        // Instance fields with initializers.
        let instance_fields: Vec<&'a PropertyDefinition<'a>> = class
            .body
            .body
            .iter()
            .filter_map(|elem| match elem {
                ClassElement::PropertyDefinition(p)
                    if !p.r#static && p.value.is_some() && !p.declare =>
                {
                    Some(p.as_ref())
                }
                _ => None,
            })
            .collect();

        // Explicit constructor (first one with a body).
        let constructor = class.body.body.iter().find_map(|elem| match elem {
            ClassElement::MethodDefinition(m)
                if m.kind == MethodDefinitionKind::Constructor && m.value.body.is_some() =>
            {
                Some(m)
            }
            _ => None,
        });

        let ctor_target = Expr::index(
            Expr::field(class_local.clone(), "prototype"),
            Expr::String("____constructor".to_string()),
        );

        if let Some(ctor) = constructor {
            let annotations = self.annotations_before(ctor.value.span.start);
            let ctor_fn = self.transform_parts_into_function(
                &ctor.value.params,
                ctor.value.body.as_ref().unwrap().statements.as_slice(),
                None,
                false,
                false,
                false,
                Some(true),
                ctor.value.return_type.as_deref(),
                &annotations,
                true,
                Some(ConstructorExtra {
                    fields: instance_fields.clone(),
                }),
                Some(true),
            );
            out.push(Stmt::Assign {
                targets: vec![ctor_target],
                values: vec![ctor_fn],
            });
        } else if class.super_class.is_none() {
            // Default base-class constructor (with field initializers).
            let mut body: Vec<Stmt> = Vec::new();
            for field in &instance_fields {
                if field.declare {
                    continue;
                }
                if let Some(value) = &field.value {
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
                    body.extend(pre);
                    body.push(stmt_assign(Expr::index(Expr::ident("self"), key), val));
                }
            }
            let ctor_fn = Expr::Function(FunctionExpr {
                params: vec!["self".to_string()],
                vararg: false,
                body,
                inline: false,
                declaration: true,
            });
            out.push(Stmt::Assign {
                targets: vec![ctor_target],
                values: vec![ctor_fn],
            });
        } else if !instance_fields.is_empty() {
            // Derived class with field initializers but no explicit constructor.
            let mut body: Vec<Stmt> = Vec::new();
            if let Some(base) = &super_expr {
                body.push(stmt_expr(Expr::call(
                    Expr::field(Expr::field(base.clone(), "prototype"), "____constructor"),
                    vec![Expr::ident("self"), Expr::Vararg],
                )));
            }
            for field in &instance_fields {
                if field.declare {
                    continue;
                }
                if let Some(value) = &field.value {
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
                    body.extend(pre);
                    body.push(stmt_assign(Expr::index(Expr::ident("self"), key), val));
                }
            }
            let ctor_fn = Expr::Function(FunctionExpr {
                params: vec!["self".to_string()],
                vararg: true,
                body,
                inline: false,
                declaration: true,
            });
            out.push(Stmt::Assign {
                targets: vec![ctor_target],
                values: vec![ctor_fn],
            });
        }

        // Constructor parameter decorators.
        if let Some(ctor) = constructor {
            let has_param_decorators = ctor
                .value
                .params
                .items
                .iter()
                .any(|p| !p.decorators.is_empty());
            if has_param_decorators {
                let mut dec_exprs: Vec<Expr> = Vec::new();
                for (idx, p) in ctor.value.params.items.iter().enumerate() {
                    if !p.decorators.is_empty() {
                        let pdecs = self.decorators_exprs_in(&p.decorators, &mut out);
                        for d in pdecs {
                            dec_exprs.push(
                                self.lualib_call(
                                    "DecorateParam",
                                    vec![Expr::Number(idx as f64), d],
                                ),
                            );
                        }
                    }
                }
                let legacy =
                    self.make_legacy_decorated(dec_exprs, class_local.clone(), None, false);
                out.push(stmt_expr(legacy));
            }
        }

        // Methods (except constructor/accessors).
        for elem in &class.body.body {
            if let ClassElement::MethodDefinition(m) = elem {
                if m.r#type == MethodDefinitionType::TSAbstractMethodDefinition {
                    continue;
                }
                if !matches!(
                    m.kind,
                    MethodDefinitionKind::Method
                        | MethodDefinitionKind::Get
                        | MethodDefinitionKind::Set
                ) {
                    continue;
                }
                if m.kind != MethodDefinitionKind::Method {
                    continue;
                }
                let Some(body) = &m.value.body else { continue };
                let target_base = if m.r#static {
                    class_local.clone()
                } else {
                    Expr::field(class_local.clone(), "prototype")
                };
                let mut key = self.transform_property_key(&m.key, m.computed);
                if let Expr::String(s) = &key {
                    if let Some(custom) = self.custom_property_names.get(s) {
                        key = Expr::String(custom.clone());
                    }
                }
                if matches!(&key, Expr::String(s) if s == "toString") {
                    key = Expr::String("__tostring".to_string());
                }
                let annotations = self.annotations_before(m.value.span.start);
                self.static_method_stack.push(m.r#static);
                let func = self.transform_parts_into_function(
                    &m.value.params,
                    body.statements.as_slice(),
                    m.value.this_param.as_deref(),
                    m.value.r#async,
                    m.value.generator,
                    false,
                    Some(true),
                    m.value.return_type.as_deref(),
                    &annotations,
                    true,
                    None,
                    None,
                );
                self.static_method_stack.pop();
                let has_decorators = !m.decorators.is_empty()
                    || m.value
                        .params
                        .items
                        .iter()
                        .any(|p| !p.decorators.is_empty());
                if let Some(comment) = self.jsdoc_comment_before(m.span.start) {
                    out.push(comment);
                }
                if self.options.experimental_decorators && has_decorators {
                    out.push(Stmt::Assign {
                        targets: vec![Expr::index(target_base.clone(), key.clone())],
                        values: vec![func],
                    });
                    let mut decorator_exprs = self.decorators_exprs_in(&m.decorators, &mut out);
                    for (idx, p) in m.value.params.items.iter().enumerate() {
                        if !p.decorators.is_empty() {
                            let pdecs = self.decorators_exprs_in(&p.decorators, &mut out);
                            for d in pdecs {
                                decorator_exprs.push(self.lualib_call(
                                    "DecorateParam",
                                    vec![Expr::Number(idx as f64), d],
                                ));
                            }
                        }
                    }
                    let legacy =
                        self.make_legacy_decorated(decorator_exprs, target_base, Some(key), true);
                    out.push(stmt_expr(legacy));
                } else if !m.decorators.is_empty() {
                    let decorated = self.make_standard_decorated(
                        &class_local,
                        func,
                        &m.decorators,
                        &mut out,
                        "method",
                        key.clone(),
                        matches!(m.key, PropertyKey::PrivateIdentifier(_)),
                        m.r#static,
                    );
                    out.push(Stmt::Assign {
                        targets: vec![Expr::index(target_base, key)],
                        values: vec![decorated],
                    });
                } else {
                    out.push(Stmt::Assign {
                        targets: vec![Expr::index(target_base, key)],
                        values: vec![func],
                    });
                }
            }
        }

        // Accessors (getters and setters grouped by name).
        let mut handled_accessors: Vec<String> = Vec::new();
        for elem in &class.body.body {
            let ClassElement::MethodDefinition(m) = elem else {
                continue;
            };
            if !matches!(
                m.kind,
                MethodDefinitionKind::Get | MethodDefinitionKind::Set
            ) {
                continue;
            }
            let key_string = property_key_display(&m.key);
            if handled_accessors.contains(&key_string) {
                continue;
            }
            handled_accessors.push(key_string.clone());
            let mut getter: Option<&'a MethodDefinition<'a>> = None;
            let mut setter: Option<&'a MethodDefinition<'a>> = None;
            for other in &class.body.body {
                if let ClassElement::MethodDefinition(om) = other {
                    if property_key_display(&om.key) == key_string && om.r#static == m.r#static {
                        match om.kind {
                            MethodDefinitionKind::Get => {
                                if getter.is_none() {
                                    getter = Some(om)
                                }
                            }
                            MethodDefinitionKind::Set => {
                                if setter.is_none() {
                                    setter = Some(om)
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            let mut name_expr = self.transform_property_key(&m.key, m.computed);
            if let Expr::String(s) = &name_expr {
                if let Some(custom) = self.custom_property_names.get(s) {
                    name_expr = Expr::String(custom.clone());
                }
            }
            let mut descriptor_fields: Vec<TableField> = Vec::new();
            self.static_method_stack.push(m.r#static);
            if let Some(g) = getter {
                if let Some(body) = &g.value.body {
                    let annotations = self.annotations_before(g.value.span.start);
                    let f = self.transform_parts_into_function(
                        &g.value.params,
                        body.statements.as_slice(),
                        g.value.this_param.as_deref(),
                        false,
                        false,
                        false,
                        Some(true),
                        g.value.return_type.as_deref(),
                        &annotations,
                        false,
                        None,
                        None,
                    );
                    let f = if !g.decorators.is_empty() && !self.options.experimental_decorators {
                        self.make_standard_decorated(
                            &class_local,
                            f,
                            &g.decorators,
                            &mut out,
                            "getter",
                            name_expr.clone(),
                            matches!(g.key, PropertyKey::PrivateIdentifier(_)),
                            g.r#static,
                        )
                    } else {
                        f
                    };
                    descriptor_fields.push(TableField {
                        key: Some(Expr::String("get".to_string())),
                        value: f,
                    });
                }
            }
            if let Some(s) = setter {
                if let Some(body) = &s.value.body {
                    let annotations = self.annotations_before(s.value.span.start);
                    let f = self.transform_parts_into_function(
                        &s.value.params,
                        body.statements.as_slice(),
                        s.value.this_param.as_deref(),
                        false,
                        false,
                        false,
                        Some(true),
                        s.value.return_type.as_deref(),
                        &annotations,
                        false,
                        None,
                        None,
                    );
                    let f = if !s.decorators.is_empty() && !self.options.experimental_decorators {
                        self.make_standard_decorated(
                            &class_local,
                            f,
                            &s.decorators,
                            &mut out,
                            "setter",
                            name_expr.clone(),
                            matches!(s.key, PropertyKey::PrivateIdentifier(_)),
                            s.r#static,
                        )
                    } else {
                        f
                    };
                    descriptor_fields.push(TableField {
                        key: Some(Expr::String("set".to_string())),
                        value: f,
                    });
                }
            }
            self.static_method_stack.pop();
            let descriptor = Expr::table(descriptor_fields);
            let target_base = if m.r#static {
                class_local.clone()
            } else {
                Expr::field(class_local.clone(), "prototype")
            };
            let call = if m.r#static {
                self.lualib_call(
                    "ObjectDefineProperty",
                    vec![target_base, name_expr, descriptor],
                )
            } else {
                self.lualib_call(
                    "SetDescriptor",
                    vec![target_base, name_expr, descriptor, Expr::True],
                )
            };
            out.push(stmt_expr(call));
        }

        // Property / accessor-property decorators.
        for elem in &class.body.body {
            match elem {
                ClassElement::PropertyDefinition(p) if !p.decorators.is_empty() => {
                    let mut key = self.transform_property_key(&p.key, p.computed);
                    if let Expr::String(s) = &key {
                        if let Some(custom) = self.custom_property_names.get(s) {
                            key = Expr::String(custom.clone());
                        }
                    }
                    let is_private = matches!(p.key, PropertyKey::PrivateIdentifier(_));
                    if self.options.experimental_decorators {
                        let decs = self.decorators_exprs_in(&p.decorators, &mut out);
                        let target = if p.r#static {
                            class_local.clone()
                        } else {
                            Expr::field(class_local.clone(), "prototype")
                        };
                        let call = self.make_legacy_decorated(decs, target, Some(key), false);
                        out.push(stmt_expr(call));
                    } else {
                        let call = self.make_standard_decorated(
                            &class_local,
                            Expr::Nil,
                            &p.decorators,
                            &mut out,
                            "field",
                            key,
                            is_private,
                            p.r#static,
                        );
                        out.push(stmt_expr(call));
                    }
                }
                ClassElement::AccessorProperty(p) if !p.decorators.is_empty() => {
                    let key = self.transform_property_key(&p.key, p.computed);
                    let is_private = matches!(p.key, PropertyKey::PrivateIdentifier(_));
                    if !self.options.experimental_decorators {
                        let call = self.make_standard_decorated(
                            &class_local,
                            Expr::Nil,
                            &p.decorators,
                            &mut out,
                            "accessor",
                            key,
                            is_private,
                            p.r#static,
                        );
                        out.push(stmt_expr(call));
                    }
                }
                _ => {}
            }
        }

        // Static properties and static blocks.
        for elem in &class.body.body {
            match elem {
                ClassElement::PropertyDefinition(p) => {
                    if !p.r#static || p.declare {
                        continue;
                    }
                    if p.r#type == PropertyDefinitionType::TSAbstractPropertyDefinition {
                        continue;
                    }
                    let Some(value) = &p.value else { continue };
                    let mut key = self.transform_property_key(&p.key, p.computed);
                    if let Expr::String(s) = &key {
                        if let Some(custom) = self.custom_property_names.get(s) {
                            key = Expr::String(custom.clone());
                        }
                    }
                    let field_ty = self.parse_type_annotation(&p.type_annotation);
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
                    out.extend(pre);
                    out.push(stmt_assign(Expr::index(class_local.clone(), key), val));
                }
                ClassElement::StaticBlock(block) => {
                    if block.body.is_empty() {
                        continue;
                    }
                    let body = {
                        self.push_scope(ScopeKind::Function);
                        let saved_loops = std::mem::take(&mut self.loop_stack);
                        let saved_try = std::mem::replace(&mut self.try_closure_depth, 0);
                        self.function_stack.push(FnCtx {
                            return_ty: Ty::Unknown,
                            is_async: false,
                            is_generator: false,
                            is_arrow: false,
                            has_try: false,
                        });
                        self.static_method_stack.push(true);
                        let b = self.transform_block_statements(&block.body);
                        self.static_method_stack.pop();
                        self.function_stack.pop();
                        self.loop_stack = saved_loops;
                        self.try_closure_depth = saved_try;
                        self.pop_scope();
                        b
                    };
                    let func = Expr::Function(FunctionExpr {
                        params: vec!["self".to_string()],
                        vararg: false,
                        body,
                        inline: false,
                        declaration: false,
                    });
                    out.push(stmt_expr(Expr::call(func, vec![class_local.clone()])));
                }
                _ => {}
            }
        }

        self.static_method_stack.pop();

        if !class.decorators.is_empty() {
            if self.options.experimental_decorators {
                let decs = self.decorators_exprs_in(&class.decorators, &mut out);
                let legacy = self.make_legacy_decorated(decs, class_local.clone(), None, false);
                out.push(stmt_assign(class_local.clone(), legacy));
            } else {
                let decorated = self.make_standard_decorated(
                    &class_local,
                    class_local.clone(),
                    &class.decorators,
                    &mut out,
                    "class",
                    Expr::String(ts_name.clone().unwrap_or_default()),
                    false,
                    false,
                );
                out.push(stmt_assign(class_local.clone(), decorated));
            }
            if let Some(export_ref) = &export_ref {
                out.push(stmt_assign(export_ref.to_expr(), class_local.clone()));
            }
        }

        if pushed_expr_scope {
            self.pop_scope();
        }
        self.class_stack.pop();

        (out, Expr::ident(lua_name))
    }

    #[allow(clippy::too_many_arguments)]
    fn transform_parts_into_function(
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
        constructor_extra: Option<ConstructorExtra<'a>>,
        _force_constructor: Option<bool>,
    ) -> Expr {
        // Delegate to the general function transformer in stmt.rs, but pass the
        // constructor extra through. `transform_function_like` already supports it.
        self.transform_function_like(
            params,
            body_stmts,
            this_param,
            is_async,
            is_generator,
            is_arrow,
            force_self,
            return_type,
            annotations,
            declaration,
            0,
            constructor_extra,
        )
    }

    // -----------------------------------------------------------------------
    // Enums
    // -----------------------------------------------------------------------

    pub fn transform_enum_declaration(
        &mut self,
        decl: &'a TSEnumDeclaration<'a>,
        _export: Option<Expr>,
    ) -> Vec<Stmt> {
        if decl.declare {
            return Vec::new();
        }
        if decl.r#const && !self.options.preserve_const_enums {
            return Vec::new();
        }
        let name = decl.id.name.to_string();
        let members_only = self.compile_members_only_enums.contains(&name);
        let binding = self.lookup_var(&name).cloned();
        let mut out: Vec<Stmt> = Vec::new();
        if let Some(comment) = self.jsdoc_comment_before(decl.span.start) {
            out.push(comment);
        }

        let enum_ref = if members_only {
            Expr::Nil
        } else if let Some(info) = &binding {
            let target = info
                .export_ref
                .as_ref()
                .map(|e| e.to_expr())
                .unwrap_or_else(|| Expr::ident(self.lua_decl_name(&name)));
            out.push(stmt_assign(
                target.clone(),
                Expr::binary(target.clone(), BinaryOp::Or, Expr::table(vec![])),
            ));
            target
        } else {
            let target = Expr::ident(self.lua_decl_name(&name));
            out.push(stmt_assign(
                target.clone(),
                Expr::binary(target.clone(), BinaryOp::Or, Expr::table(vec![])),
            ));
            target
        };

        let mut env: HashMap<String, EnumValue> = HashMap::new();
        let mut prev_value: Option<EnumValue> = None;
        let mut prev_member_key: Option<String> = None;
        self.enum_member_refs.push(HashMap::new());

        for member in &decl.body.members {
            let member_name = enum_member_name_string(&member.id);
            let member_key = member_name.clone();
            let value_expr = if let Some(init) = &member.initializer {
                if let Some(value) = self.eval_const_expr(init, &env, &name) {
                    env.insert(member_name.clone(), value.clone());
                    prev_value = Some(value.clone());
                    enum_value_to_expr(&value)
                } else {
                    let (pre, val) = self.capture(|ctx| ctx.transform_expression(init));
                    out.extend(pre);
                    prev_value = None;
                    val
                }
            } else {
                match &prev_value {
                    Some(EnumValue::Number(n)) => {
                        let v = n + 1.0;
                        prev_value = Some(EnumValue::Number(v));
                        env.insert(member_name.clone(), EnumValue::Number(v));
                        Expr::Number(v)
                    }
                    Some(EnumValue::String(_)) => {
                        // Invalid TS; emit nil.
                        Expr::Nil
                    }
                    None => {
                        if let Some(prev_key) = &prev_member_key {
                            let expr = Expr::binary(
                                Expr::index(enum_ref.clone(), Expr::String(prev_key.clone())),
                                BinaryOp::Add,
                                Expr::Number(1.0),
                            );
                            prev_value = None;
                            expr
                        } else {
                            prev_value = Some(EnumValue::Number(0.0));
                            env.insert(member_name.clone(), EnumValue::Number(0.0));
                            Expr::Number(0.0)
                        }
                    }
                }
            };

            let key_expr = Expr::String(member_name.clone());
            if members_only {
                let target_info = self.lookup_var(&member_name).cloned();
                if let Some(info) = target_info {
                    let target = info
                        .export_ref
                        .as_ref()
                        .map(|e| e.to_expr())
                        .unwrap_or_else(|| Expr::ident(self.safe_name(&member_name)));
                    out.push(stmt_assign(target, value_expr));
                } else {
                    // Exported member in members-only enum: target the enum's export table.
                    let target = if let Some(info) = &binding {
                        if let Some(export_ref) = &info.export_ref {
                            let table = export_ref
                                .table
                                .clone()
                                .unwrap_or_else(|| Expr::ident("____exports"));
                            Expr::index(table, Expr::String(member_name.clone()))
                        } else {
                            Expr::ident(self.safe_name(&member_name))
                        }
                    } else {
                        Expr::ident(self.safe_name(&member_name))
                    };
                    self.declare_var(
                        &member_name,
                        VarInfo {
                            export_ref: None,
                            ty: Ty::Unknown,
                            ..Default::default()
                        },
                    );
                    out.push(stmt_assign(target, value_expr));
                }
            } else {
                let access = Expr::index(enum_ref.clone(), Expr::String(member_key.clone()));
                out.push(stmt_assign(access.clone(), value_expr.clone()));
                if !matches!(value_expr, Expr::String(_) | Expr::Nil) {
                    let reverse_access = Expr::index(enum_ref.clone(), access);
                    out.push(stmt_assign(reverse_access, key_expr.clone()));
                }
            }
            if let Some(map) = self.enum_member_refs.last_mut() {
                map.insert(
                    member_name,
                    Expr::index(enum_ref.clone(), Expr::String(member_key.clone())),
                );
            }
            prev_member_key = Some(member_key);
        }
        self.enum_member_refs.pop();
        out
    }

    // -----------------------------------------------------------------------
    // Namespaces
    // -----------------------------------------------------------------------

    pub fn transform_namespace(
        &mut self,
        module: &'a TSModuleDeclaration<'a>,
        _export: Option<Expr>,
    ) -> Vec<Stmt> {
        self.transform_namespace_inner(module, None)
    }

    fn transform_namespace_inner(
        &mut self,
        module: &'a TSModuleDeclaration<'a>,
        parent_table: Option<Expr>,
    ) -> Vec<Stmt> {
        if module.declare || module.kind == TSModuleDeclarationKind::Global {
            return Vec::new();
        }
        let name = match &module.id {
            TSModuleDeclarationName::Identifier(id) => id.name.to_string(),
            TSModuleDeclarationName::StringLiteral(_) => return Vec::new(),
        };

        let mut out: Vec<Stmt> = Vec::new();
        if let Some(comment) = self.jsdoc_comment_before(module.span.start) {
            out.push(comment);
        }
        let binding = self.lookup_var(&name).cloned();
        let export_ref = binding.as_ref().and_then(|info| info.export_ref.clone());
        let lua_name = self.lua_decl_name(&name);

        let table_expr = if let Some(parent) = parent_table {
            let target = Expr::index(parent, Expr::String(name.clone()));
            out.push(stmt_assign(
                target.clone(),
                Expr::binary(target.clone(), BinaryOp::Or, Expr::table(vec![])),
            ));
            out.push(Stmt::Local {
                names: vec![lua_name.clone()],
                values: vec![target],
            });
            Expr::ident(lua_name.clone())
        } else if let Some(export_ref) = &export_ref {
            let target = export_ref.to_expr();
            out.push(stmt_assign(
                target.clone(),
                Expr::binary(target.clone(), BinaryOp::Or, Expr::table(vec![])),
            ));
            out.push(Stmt::Local {
                names: vec![lua_name.clone()],
                values: vec![target],
            });
            Expr::ident(lua_name.clone())
        } else {
            let target = Expr::ident(lua_name.clone());
            out.push(stmt_assign(
                target.clone(),
                Expr::binary(target.clone(), BinaryOp::Or, Expr::table(vec![])),
            ));
            target
        };

        self.namespace_stack.push(table_expr.clone());
        self.push_scope(ScopeKind::Namespace);

        let body = module.body.as_ref();
        let mut inner_stmts: Vec<Stmt> = Vec::new();
        match body {
            Some(TSModuleDeclarationBody::TSModuleBlock(block)) => {
                // Predeclare exported members into the namespace scope.
                for stmt in &block.body {
                    if let Statement::ExportNamedDeclaration(export) = stmt {
                        if let Some(decl) = &export.declaration {
                            self.predeclare_namespace_export(decl, &table_expr);
                        } else if export.source.is_none() {
                            for spec in &export.specifiers {
                                if let (Some(local), Some(exported)) = (
                                    module_export_name_ident(&spec.local),
                                    module_export_name_ident(&spec.exported),
                                ) {
                                    let target = Expr::index(
                                        table_expr.clone(),
                                        Expr::String(exported.to_string()),
                                    );
                                    if let Some(info) = self.lookup_var(local).cloned() {
                                        // Keep local binding local; record alias update.
                                        let _ = info;
                                    }
                                    self.alias_exports
                                        .entry(local.to_string())
                                        .or_default()
                                        .push(ExportRef {
                                            table: Some(table_expr.clone()),
                                            key: exported.to_string(),
                                        });
                                    let _ = target;
                                }
                            }
                        }
                    }
                }
                inner_stmts = self.transform_block_statements(&block.body);
            }
            Some(TSModuleDeclarationBody::TSModuleDeclaration(nested)) => {
                inner_stmts = self.transform_namespace_inner(nested, Some(table_expr.clone()));
            }
            None => {}
        }
        self.pop_scope();
        self.namespace_stack.pop();

        if !inner_stmts.is_empty() {
            out.push(Stmt::Do(inner_stmts));
        }
        out
    }

    fn predeclare_namespace_export(&mut self, decl: &'a Declaration<'a>, table: &Expr) {
        let add = |this: &mut Self, name: String, ty: Ty| {
            let key = name.clone();
            let info = VarInfo {
                ty,
                export_ref: Some(ExportRef {
                    table: Some(table.clone()),
                    key,
                }),
                ..Default::default()
            };
            this.declare_var(&name, info);
        };
        match decl {
            Declaration::VariableDeclaration(v) => {
                for d in &v.declarations {
                    let ty = self
                        .parse_type_annotation(&d.id.type_annotation)
                        .or_else_infer(|| d.init.as_ref().map(|i| self.infer_expr_ty(i)));
                    for name in binding_pattern_names(&d.id) {
                        add(self, name, ty.clone());
                    }
                }
            }
            Declaration::FunctionDeclaration(f) => {
                if let Some(id) = &f.id {
                    let name = id.name.to_string();
                    let ty = self.function_ty_from_decl(f);
                    add(self, name, ty);
                }
            }
            Declaration::ClassDeclaration(c) => {
                if let Some(id) = &c.id {
                    let name = id.name.to_string();
                    add(self, name, Ty::Object);
                }
            }
            Declaration::TSEnumDeclaration(e) => {
                let name = e.id.name.to_string();
                add(self, name, Ty::Object);
            }
            Declaration::TSModuleDeclaration(m) => {
                if let TSModuleDeclarationName::Identifier(id) = &m.id {
                    let name = id.name.to_string();
                    add(self, name, Ty::Object);
                }
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Modules: imports and exports
    // -----------------------------------------------------------------------

    pub fn transform_import_declaration(&mut self, import: &'a ImportDeclaration<'a>) -> Vec<Stmt> {
        if import.import_kind == ImportOrExportKind::Type {
            return Vec::new();
        }
        let (spec, module_exports) = self.resolve_module_specifier(import.source.value.as_str());
        let require = || Expr::call_name("require", vec![Expr::String(spec.clone())]);

        let Some(specifiers) = &import.specifiers else {
            return vec![stmt_expr(require())];
        };
        if specifiers.is_empty() {
            return Vec::new();
        }

        let mut out: Vec<Stmt> = Vec::new();
        let mut need_module_temp = false;
        let mut bindings: Vec<(String, String, bool)> = Vec::new(); // local_name, imported_name, unaliased
        let mut namespace_bindings: Vec<String> = Vec::new();
        let mut default_bindings: Vec<String> = Vec::new();

        for specifier in specifiers {
            match specifier {
                ImportDeclarationSpecifier::ImportSpecifier(s) => {
                    if s.import_kind == ImportOrExportKind::Type {
                        continue;
                    }
                    let local = s.local.name.to_string();
                    let imported = module_export_name_ident(&s.imported)
                        .unwrap_or(local.as_str())
                        .to_string();
                    if let Some(info) = &module_exports {
                        if let Some(values) = info.const_enums.get(&imported) {
                            if !self.options.preserve_const_enums {
                                self.const_enums.insert(local.clone(), values.clone());
                                continue;
                            }
                        }
                    }
                    if !self.used_import_names.contains(&local) {
                        continue;
                    }
                    let unaliased = imported == local;
                    bindings.push((local, imported, unaliased));
                    need_module_temp = true;
                }
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                    let local = s.local.name.to_string();
                    if !self.used_import_names.contains(&local) {
                        continue;
                    }
                    default_bindings.push(local);
                    need_module_temp = true;
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                    let local = s.local.name.to_string();
                    if !self.used_import_names.contains(&local) {
                        continue;
                    }
                    namespace_bindings.push(local);
                }
            }
        }

        if !bindings.is_empty() || !default_bindings.is_empty() {
            let stem = module_stem(&spec);
            let temp = self.temp_name(&stem);
            out.push(Stmt::Local {
                names: vec![temp.clone()],
                values: vec![require()],
            });
            for local in default_bindings {
                let lua_local = self.safe_name(&local);
                out.push(Stmt::Local {
                    names: vec![lua_local],
                    values: vec![Expr::index(
                        Expr::ident(temp.clone()),
                        Expr::String("default".to_string()),
                    )],
                });
                let ty = module_exports
                    .as_ref()
                    .and_then(|m| m.values.get("default").cloned())
                    .unwrap_or(Ty::Unknown);
                self.declare_var(
                    &local,
                    VarInfo {
                        ty,
                        ..Default::default()
                    },
                );
            }
            for (local, imported, unaliased) in bindings {
                let custom = module_exports
                    .as_ref()
                    .and_then(|m| m.custom_names.get(&imported).cloned());
                let property_name = custom.clone().unwrap_or_else(|| imported.clone());
                let local_custom = if unaliased { custom } else { None };
                let lua_local = match &local_custom {
                    Some(c) => c.clone(),
                    None => self.safe_name(&local),
                };
                out.push(Stmt::Local {
                    names: vec![lua_local],
                    values: vec![Expr::index(
                        Expr::ident(temp.clone()),
                        Expr::String(property_name),
                    )],
                });
                let ty = module_exports
                    .as_ref()
                    .and_then(|m| {
                        m.values
                            .get(&imported)
                            .or_else(|| m.values.get(&imported))
                            .cloned()
                    })
                    .unwrap_or(Ty::Unknown);
                self.declare_var(
                    &local,
                    VarInfo {
                        ty,
                        lua_name: local_custom,
                        ..Default::default()
                    },
                );
            }
        }
        for local in namespace_bindings {
            let lua_local = self.safe_name(&local);
            out.push(Stmt::Local {
                names: vec![lua_local],
                values: vec![require()],
            });
            let ty = module_exports
                .as_ref()
                .map(|m| Ty::ObjectProps(m.values.clone()))
                .unwrap_or(Ty::Unknown);
            self.declare_var(
                &local,
                VarInfo {
                    ty,
                    ..Default::default()
                },
            );
        }
        let _ = need_module_temp;
        out
    }

    pub fn transform_import_equals(&mut self, imp: &'a TSImportEqualsDeclaration<'a>) -> Vec<Stmt> {
        let name = imp.id.name.to_string();
        let (value, import_ty) = match &imp.module_reference {
            TSModuleReference::ExternalModuleReference(ext) => {
                let (spec, exports) =
                    self.resolve_module_specifier(ext.expression.value.as_str());
                let ty = exports
                    .and_then(|info| {
                        info.export_equals.or_else(|| {
                            if info.values.is_empty() {
                                None
                            } else {
                                Some(Ty::ObjectProps(info.values))
                            }
                        })
                    })
                    .unwrap_or(Ty::Unknown);
                (
                    Expr::call_name("require", vec![Expr::String(spec)]),
                    ty,
                )
            }
            other => {
                let mut names: Vec<String> = Vec::new();
                collect_module_ref_names(other, &mut names);
                let mut expr = Expr::Nil;
                for (i, n) in names.iter().enumerate() {
                    if i == 0 {
                        expr = self.identifier_expr_public(n);
                    } else {
                        expr = Expr::index(expr, Expr::String(n.clone()));
                    }
                }
                (expr, Ty::Unknown)
            }
        };
        let lua_name = self.safe_name(&name);
        self.declare_var(
            &name,
            VarInfo {
                ty: import_ty,
                ..Default::default()
            },
        );
        vec![Stmt::Local {
            names: vec![lua_name],
            values: vec![value],
        }]
    }

    pub fn transform_export_named(&mut self, export: &'a ExportNamedDeclaration<'a>) -> Vec<Stmt> {
        if export.export_kind == ImportOrExportKind::Type {
            return Vec::new();
        }
        if let Some(decl) = &export.declaration {
            return self.transform_declaration(decl);
        }
        if let Some(source) = &export.source {
            let (spec, _) = self.resolve_module_specifier(source.value.as_str());
            let temp = self.temp_name(&module_stem(&spec));
            let mut out = vec![Stmt::Local {
                names: vec![temp.clone()],
                values: vec![Expr::call_name("require", vec![Expr::String(spec)])],
            }];
            let table = self
                .current_export_target()
                .unwrap_or_else(|| Expr::ident("____exports"));
            for s in &export.specifiers {
                if s.export_kind == ImportOrExportKind::Type {
                    continue;
                }
                let Some(local) = module_export_name_ident(&s.local) else {
                    continue;
                };
                let Some(exported) = module_export_name_ident(&s.exported) else {
                    continue;
                };
                let rhs = Expr::index(Expr::ident(temp.clone()), Expr::String(local.to_string()));
                let lhs = Expr::index(table.clone(), Expr::String(exported.to_string()));
                out.push(stmt_assign(lhs, rhs));
            }
            return out;
        }
        // export { local as exported }
        let table = self
            .current_export_target()
            .unwrap_or_else(|| Expr::ident("____exports"));
        let mut out = Vec::new();
        for s in &export.specifiers {
            if s.export_kind == ImportOrExportKind::Type {
                continue;
            }
            let Some(local) = module_export_name_ident(&s.local) else {
                continue;
            };
            let Some(exported) = module_export_name_ident(&s.exported) else {
                continue;
            };
            let rhs = self.identifier_expr_public(local);
            let lhs = Expr::index(table.clone(), Expr::String(exported.to_string()));
            out.push(stmt_assign(lhs, rhs));
        }
        out
    }

    pub fn transform_export_default(
        &mut self,
        export: &'a ExportDefaultDeclaration<'a>,
    ) -> Vec<Stmt> {
        let table = self
            .current_export_target()
            .unwrap_or_else(|| Expr::ident("____exports"));
        let target = Expr::index(table, Expr::String("default".to_string()));
        match &export.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                if f.id.is_some() {
                    if f.body.is_some() {
                        return self.transform_function_declaration(f, Some("default"));
                    }
                    return Vec::new();
                }
                let Some(body) = &f.body else {
                    return Vec::new();
                };
                let annotations = self.annotations_before(f.span.start);
                let expr = self.transform_parts_into_function(
                    &f.params,
                    &body.statements,
                    f.this_param.as_deref(),
                    f.r#async,
                    f.generator,
                    false,
                    None,
                    f.return_type.as_deref(),
                    &annotations,
                    true,
                    None,
                    None,
                );
                vec![stmt_assign(target, expr)]
            }
            ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                if c.id.is_some() {
                    let mut stmts = self.transform_class_declaration(c, None);
                    // Named default class: its export ref points at exports.default.
                    // If it was not already bound (defensive), add the assignment.
                    if let Some(id) = &c.id {
                        let name = id.name.to_string();
                        let already_exported = self
                            .lookup_var(&name)
                            .and_then(|i| i.export_ref.clone())
                            .is_some();
                        if already_exported {
                            return stmts;
                        }
                        let local = Expr::ident(self.safe_name(&name));
                        stmts.push(stmt_assign(target, local));
                    }
                    stmts
                } else {
                    let class_expr = self.transform_class_as_expression(c);
                    let mut out = std::mem::take(&mut self.preceding);
                    out.push(stmt_assign(target, class_expr));
                    out
                }
            }
            ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => Vec::new(),
            other => {
                let Some(expr) = other.as_expression() else {
                    return Vec::new();
                };
                let value = self.transform_expression(expr);
                let mut out = std::mem::take(&mut self.preceding);
                out.push(stmt_assign(target, value));
                out
            }
        }
    }

    pub fn transform_export_all(&mut self, export: &'a ExportAllDeclaration<'a>) -> Vec<Stmt> {
        if export.export_kind == ImportOrExportKind::Type {
            return Vec::new();
        }
        let (spec, _) = self.resolve_module_specifier(export.source.value.as_str());
        let require = Expr::call_name("require", vec![Expr::String(spec)]);
        let table = self
            .current_export_target()
            .unwrap_or_else(|| Expr::ident("____exports"));
        if let Some(name) = &export.exported {
            let Some(exported) = module_export_name_ident(name) else {
                return Vec::new();
            };
            let lhs = Expr::index(table, Expr::String(exported.to_string()));
            return vec![stmt_assign(lhs, require)];
        }
        let temp = self.temp_name("export");
        let key = self.temp_name("exportKey");
        let value = self.temp_name("exportValue");
        let lhs = Expr::index(table, Expr::ident(key.clone()));
        let if_stmt = Stmt::If {
            cond: Expr::binary(
                Expr::ident(key.clone()),
                BinaryOp::Neq,
                Expr::String("default".to_string()),
            ),
            then_body: vec![stmt_assign(lhs, Expr::ident(value.clone()))],
            else_body: None,
        };
        let for_in = Stmt::GenericFor {
            names: vec![key, value],
            exprs: vec![Expr::call_name("pairs", vec![Expr::ident(temp.clone())])],
            body: vec![if_stmt],
        };
        vec![Stmt::Do(vec![
            Stmt::Local {
                names: vec![temp],
                values: vec![require],
            },
            for_in,
        ])]
    }

    fn transform_declaration(&mut self, decl: &'a Declaration<'a>) -> Vec<Stmt> {
        match decl {
            Declaration::VariableDeclaration(v) => self.transform_variable_declaration_statement(v),
            Declaration::FunctionDeclaration(f) => self.transform_function_declaration(f, None),
            Declaration::ClassDeclaration(c) => self.transform_class_declaration(c, None),
            Declaration::TSTypeAliasDeclaration(_) | Declaration::TSInterfaceDeclaration(_) => {
                Vec::new()
            }
            Declaration::TSEnumDeclaration(e) => self.transform_enum_declaration(e, None),
            Declaration::TSModuleDeclaration(m) => self.transform_namespace(m, None),
            Declaration::TSImportEqualsDeclaration(imp) => self.transform_import_equals(imp),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn from_expression_or_default(as_expression: bool, export_ref: &Option<ExportRef>) -> bool {
    as_expression && export_ref.is_some()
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

fn enum_value_to_expr(v: &EnumValue) -> Expr {
    match v {
        EnumValue::Number(n) => Expr::Number(*n),
        EnumValue::String(s) => Expr::String(s.clone()),
    }
}

fn property_key_display<'a>(key: &'a PropertyKey<'a>) -> String {
    match key {
        PropertyKey::StaticIdentifier(id) => id.name.to_string(),
        PropertyKey::StringLiteral(s) => s.value.to_string(),
        PropertyKey::NumericLiteral(n) => format!("{}", n.value),
        PropertyKey::PrivateIdentifier(id) => format!("____private_{}", id.name),
        _ => String::new(),
    }
}

fn collect_module_ref_names<'a>(node: &'a TSModuleReference<'a>, names: &mut Vec<String>) {
    match node {
        TSModuleReference::IdentifierReference(id) => names.push(id.name.to_string()),
        TSModuleReference::QualifiedName(q) => {
            collect_ts_type_names(&q.left, names);
            names.push(q.right.name.to_string());
        }
        _ => {}
    }
}

fn collect_ts_type_names<'a>(name: &'a TSTypeName<'a>, names: &mut Vec<String>) {
    match name {
        TSTypeName::IdentifierReference(id) => names.push(id.name.to_string()),
        TSTypeName::QualifiedName(q) => {
            collect_ts_type_names(&q.left, names);
            names.push(q.right.name.to_string());
        }
        TSTypeName::ThisExpression(_) => {}
    }
}

fn module_stem(spec: &str) -> String {
    let last = spec.rsplit(['/', '.']).next().unwrap_or(spec);
    let stem = last.split('.').next().unwrap_or(last);
    let mut out = String::new();
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "module".to_string()
    } else {
        out
    }
}

trait OrElseInferDecl {
    fn or_else_infer(self, f: impl FnOnce() -> Option<Ty>) -> Ty;
}

impl OrElseInferDecl for Ty {
    fn or_else_infer(self, f: impl FnOnce() -> Option<Ty>) -> Ty {
        if matches!(self, Ty::Unknown) {
            f().unwrap_or(Ty::Unknown)
        } else {
            self
        }
    }
}
