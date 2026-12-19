//! Lightweight AST scans that do not require the full semantic checker.

use std::collections::HashSet;

use oxc_ast::ast::*;

/// Collects all identifier names that are referenced in value positions.
/// Used to determine whether an import is used at runtime or only as a type.
pub fn collect_value_identifiers<'a>(program: &Program<'a>) -> HashSet<String> {
    let mut out = HashSet::new();
    for stmt in &program.body {
        visit_stmt(stmt, &mut out);
    }
    out
}

fn add_ident(out: &mut HashSet<String>, name: &str) {
    out.insert(name.to_string());
}

fn visit_stmt<'a>(stmt: &Statement<'a>, out: &mut HashSet<String>) {
    match stmt {
        Statement::BlockStatement(b) => {
            for s in &b.body {
                visit_stmt(s, out);
            }
        }
        Statement::BreakStatement(_)
        | Statement::ContinueStatement(_)
        | Statement::DebuggerStatement(_)
        | Statement::EmptyStatement(_) => {}
        Statement::DoWhileStatement(d) => {
            visit_stmt(&d.body, out);
            visit_expr(&d.test, out);
        }
        Statement::ExpressionStatement(e) => visit_expr(&e.expression, out),
        Statement::ForInStatement(f) => {
            visit_for_left(&f.left, out);
            visit_expr(&f.right, out);
            visit_stmt(&f.body, out);
        }
        Statement::ForOfStatement(f) => {
            visit_for_left(&f.left, out);
            visit_expr(&f.right, out);
            visit_stmt(&f.body, out);
        }
        Statement::ForStatement(f) => {
            if let Some(init) = &f.init {
                visit_for_init(init, out);
            }
            if let Some(test) = &f.test {
                visit_expr(test, out);
            }
            if let Some(update) = &f.update {
                visit_expr(update, out);
            }
            visit_stmt(&f.body, out);
        }
        Statement::IfStatement(i) => {
            visit_expr(&i.test, out);
            visit_stmt(&i.consequent, out);
            if let Some(alt) = &i.alternate {
                visit_stmt(alt, out);
            }
        }
        Statement::LabeledStatement(l) => visit_stmt(&l.body, out),
        Statement::ReturnStatement(r) => {
            if let Some(arg) = &r.argument {
                visit_expr(arg, out);
            }
        }
        Statement::SwitchStatement(s) => {
            visit_expr(&s.discriminant, out);
            for case in &s.cases {
                if let Some(test) = &case.test {
                    visit_expr(test, out);
                }
                for st in &case.consequent {
                    visit_stmt(st, out);
                }
            }
        }
        Statement::ThrowStatement(t) => visit_expr(&t.argument, out),
        Statement::TryStatement(t) => {
            for s in &t.block.body {
                visit_stmt(s, out);
            }
            if let Some(handler) = &t.handler {
                if let Some(param) = &handler.param {
                    visit_binding_pattern(&param.pattern, out);
                }
                for s in &handler.body.body {
                    visit_stmt(s, out);
                }
            }
            if let Some(finalizer) = &t.finalizer {
                for s in &finalizer.body {
                    visit_stmt(s, out);
                }
            }
        }
        Statement::WhileStatement(w) => {
            visit_expr(&w.test, out);
            visit_stmt(&w.body, out);
        }
        Statement::WithStatement(w) => {
            visit_expr(&w.object, out);
            visit_stmt(&w.body, out);
        }
        Statement::VariableDeclaration(v) => visit_var_decl(v, out),
        Statement::FunctionDeclaration(f) => {
            visit_formal_parameters(&f.params, out);
            if let Some(body) = &f.body {
                for s in &body.statements {
                    visit_stmt(s, out);
                }
            }
        }
        Statement::ClassDeclaration(c) => visit_class(c, out),
        Statement::TSTypeAliasDeclaration(_) | Statement::TSInterfaceDeclaration(_) => {}
        Statement::TSEnumDeclaration(e) => {
            for member in &e.body.members {
                if let Some(init) = &member.initializer {
                    visit_expr(init, out);
                }
            }
        }
        Statement::TSModuleDeclaration(m) => visit_module_decl(m, out),
        Statement::TSImportEqualsDeclaration(imp) => match &imp.module_reference {
            TSModuleReference::ExternalModuleReference(_) => {}
            TSModuleReference::IdentifierReference(id) => add_ident(out, id.name.as_str()),
            TSModuleReference::QualifiedName(q) => visit_ts_type_name_ref(&q.left, out),
            TSModuleReference::ThisExpression(_) => {}
        },
        Statement::ImportDeclaration(_) => {}
        Statement::ExportAllDeclaration(_) => {}
        Statement::ExportDefaultDeclaration(e) => match &e.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                visit_formal_parameters(&f.params, out);
                if let Some(body) = &f.body {
                    for s in &body.statements {
                        visit_stmt(s, out);
                    }
                }
            }
            ExportDefaultDeclarationKind::ClassDeclaration(c) => visit_class(c, out),
            ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => {}
            other => {
                if let Some(expr) = other.as_expression() {
                    visit_expr(expr, out);
                }
            }
        },
        Statement::ExportNamedDeclaration(e) => {
            if let Some(decl) = &e.declaration {
                visit_decl(decl, out);
            }
            if e.source.is_none() {
                for spec in &e.specifiers {
                    if let Some(name) = module_export_name_ident(&spec.local) {
                        add_ident(out, name);
                    }
                }
            }
        }
        Statement::TSExportAssignment(e) => visit_expr(&e.expression, out),
        Statement::TSNamespaceExportDeclaration(_) => {}
    }
}

fn visit_decl<'a>(decl: &Declaration<'a>, out: &mut HashSet<String>) {
    match decl {
        Declaration::VariableDeclaration(v) => visit_var_decl(v, out),
        Declaration::FunctionDeclaration(f) => {
            visit_formal_parameters(&f.params, out);
            if let Some(body) = &f.body {
                for s in &body.statements {
                    visit_stmt(s, out);
                }
            }
        }
        Declaration::ClassDeclaration(c) => visit_class(c, out),
        Declaration::TSTypeAliasDeclaration(_) | Declaration::TSInterfaceDeclaration(_) => {}
        Declaration::TSEnumDeclaration(e) => {
            for member in &e.body.members {
                if let Some(init) = &member.initializer {
                    visit_expr(init, out);
                }
            }
        }
        Declaration::TSModuleDeclaration(m) => visit_module_decl(m, out),
        Declaration::TSImportEqualsDeclaration(_) => {}
    }
}

fn visit_module_decl<'a>(m: &TSModuleDeclaration<'a>, out: &mut HashSet<String>) {
    if let Some(body) = &m.body {
        match body {
            TSModuleDeclarationBody::TSModuleDeclaration(inner) => visit_module_decl(inner, out),
            TSModuleDeclarationBody::TSModuleBlock(block) => {
                for s in &block.body {
                    visit_stmt(s, out);
                }
            }
        }
    }
}

fn visit_var_decl<'a>(v: &VariableDeclaration<'a>, out: &mut HashSet<String>) {
    for decl in &v.declarations {
        visit_binding_pattern(&decl.id, out);
        if let Some(init) = &decl.init {
            visit_expr(init, out);
        }
    }
}

fn visit_for_init<'a>(init: &ForStatementInit<'a>, out: &mut HashSet<String>) {
    match init {
        ForStatementInit::VariableDeclaration(v) => visit_var_decl(v, out),
        other => {
            if let Some(e) = other.as_expression() {
                visit_expr(e, out);
            }
        }
    }
}

fn visit_for_left<'a>(left: &ForStatementLeft<'a>, out: &mut HashSet<String>) {
    match left {
        ForStatementLeft::VariableDeclaration(v) => visit_var_decl(v, out),
        other => {
            if let Some(t) = other.as_assignment_target() {
                visit_assignment_target(t, out);
            }
        }
    }
}

fn visit_decorators<'a>(decorators: &'a [Decorator<'a>], out: &mut HashSet<String>) {
    for decorator in decorators {
        visit_expr(&decorator.expression, out);
    }
}

fn visit_formal_parameters<'a>(params: &FormalParameters<'a>, out: &mut HashSet<String>) {
    for param in &params.items {
        visit_decorators(&param.decorators, out);
        visit_binding_pattern(&param.pattern, out);
    }
    if let Some(rest) = &params.rest {
        visit_binding_pattern(&rest.argument, out);
    }
}

fn visit_binding_pattern<'a>(pattern: &BindingPattern<'a>, out: &mut HashSet<String>) {
    match &pattern.kind {
        BindingPatternKind::BindingIdentifier(_) => {}
        BindingPatternKind::ObjectPattern(obj) => {
            for prop in &obj.properties {
                visit_property_key(&prop.key, prop.computed, out);
                visit_binding_pattern(&prop.value, out);
            }
            if let Some(rest) = &obj.rest {
                visit_binding_pattern(&rest.argument, out);
            }
        }
        BindingPatternKind::ArrayPattern(arr) => {
            for elem in arr.elements.iter().flatten() {
                visit_binding_pattern(elem, out);
            }
            if let Some(rest) = &arr.rest {
                visit_binding_pattern(&rest.argument, out);
            }
        }
        BindingPatternKind::AssignmentPattern(assign) => {
            visit_binding_pattern(&assign.left, out);
            visit_expr(&assign.right, out);
        }
    }
}

fn visit_property_key<'a>(key: &PropertyKey<'a>, computed: bool, out: &mut HashSet<String>) {
    if computed {
        if let Some(expr) = key.as_expression() {
            visit_expr(expr, out);
        }
    } else if let PropertyKey::PrivateIdentifier(_) = key {
        // ignore
    }
}

fn visit_class<'a>(class: &Class<'a>, out: &mut HashSet<String>) {
    visit_decorators(&class.decorators, out);
    if let Some(super_class) = &class.super_class {
        visit_expr(super_class, out);
    }
    for elem in &class.body.body {
        match elem {
            ClassElement::MethodDefinition(m) => {
                visit_decorators(&m.decorators, out);
                visit_formal_parameters(&m.value.params, out);
                if m.computed {
                    if let Some(expr) = m.key.as_expression() {
                        visit_expr(expr, out);
                    }
                }
                if let Some(body) = &m.value.body {
                    for s in &body.statements {
                        visit_stmt(s, out);
                    }
                }
            }
            ClassElement::PropertyDefinition(p) => {
                visit_decorators(&p.decorators, out);
                if p.computed {
                    if let Some(expr) = p.key.as_expression() {
                        visit_expr(expr, out);
                    }
                }
                if let Some(value) = &p.value {
                    visit_expr(value, out);
                }
            }
            ClassElement::AccessorProperty(p) => {
                visit_decorators(&p.decorators, out);
                if p.computed {
                    if let Some(expr) = p.key.as_expression() {
                        visit_expr(expr, out);
                    }
                }
                if let Some(value) = &p.value {
                    visit_expr(value, out);
                }
            }
            ClassElement::StaticBlock(b) => {
                for s in &b.body {
                    visit_stmt(s, out);
                }
            }
            ClassElement::TSIndexSignature(_) => {}
        }
    }
}

fn visit_assignment_target<'a>(target: &AssignmentTarget<'a>, out: &mut HashSet<String>) {
    match target {
        AssignmentTarget::AssignmentTargetIdentifier(id) => add_ident(out, id.name.as_str()),
        AssignmentTarget::ComputedMemberExpression(m) => {
            visit_expr(&m.object, out);
            visit_expr(&m.expression, out);
        }
        AssignmentTarget::StaticMemberExpression(m) => visit_expr(&m.object, out),
        AssignmentTarget::PrivateFieldExpression(m) => visit_expr(&m.object, out),
        AssignmentTarget::TSAsExpression(e) => visit_expr(&e.expression, out),
        AssignmentTarget::TSSatisfiesExpression(e) => visit_expr(&e.expression, out),
        AssignmentTarget::TSNonNullExpression(e) => visit_expr(&e.expression, out),
        AssignmentTarget::TSTypeAssertion(e) => visit_expr(&e.expression, out),
        AssignmentTarget::ArrayAssignmentTarget(arr) => {
            for elem in arr.elements.iter().flatten() {
                visit_assignment_target_maybe_default(elem, out);
            }
            if let Some(rest) = &arr.rest {
                visit_assignment_target(&rest.target, out);
            }
        }
        AssignmentTarget::ObjectAssignmentTarget(obj) => {
            for prop in &obj.properties {
                match prop {
                    AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
                        add_ident(out, p.binding.name.as_str());
                        if let Some(init) = &p.init {
                            visit_expr(init, out);
                        }
                    }
                    AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                        visit_property_key(&p.name, p.computed, out);
                        visit_assignment_target_maybe_default(&p.binding, out);
                    }
                }
            }
            if let Some(rest) = &obj.rest {
                visit_assignment_target(&rest.target, out);
            }
        }
    }
}

fn visit_assignment_target_maybe_default<'a>(
    target: &AssignmentTargetMaybeDefault<'a>,
    out: &mut HashSet<String>,
) {
    match target {
        AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
            visit_assignment_target(&d.binding, out);
            visit_expr(&d.init, out);
        }
        other => {
            if let Some(t) = other.as_assignment_target() {
                visit_assignment_target(t, out);
            }
        }
    }
}

fn visit_argument<'a>(arg: &Argument<'a>, out: &mut HashSet<String>) {
    if let Some(expr) = arg.as_expression() {
        visit_expr(expr, out);
    } else if let Argument::SpreadElement(spread) = arg {
        visit_expr(&spread.argument, out);
    }
}

fn visit_expr<'a>(expr: &Expression<'a>, out: &mut HashSet<String>) {
    match expr {
        Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::ThisExpression(_)
        | Expression::Super(_)
        | Expression::MetaProperty(_) => {}
        Expression::TemplateLiteral(t) => {
            for e in &t.expressions {
                visit_expr(e, out);
            }
        }
        Expression::Identifier(id) => add_ident(out, id.name.as_str()),
        Expression::ArrayExpression(a) => {
            for elem in &a.elements {
                if let Some(expr) = elem.as_expression() {
                    visit_expr(expr, out);
                } else if let ArrayExpressionElement::SpreadElement(spread) = elem {
                    visit_expr(&spread.argument, out);
                }
            }
        }
        Expression::ArrowFunctionExpression(f) => {
            visit_formal_parameters(&f.params, out);
            for s in &f.body.statements {
                visit_stmt(s, out);
            }
        }
        Expression::FunctionExpression(f) => {
            visit_formal_parameters(&f.params, out);
            if let Some(body) = &f.body {
                for s in &body.statements {
                    visit_stmt(s, out);
                }
            }
        }
        Expression::AssignmentExpression(a) => {
            visit_assignment_target(&a.left, out);
            visit_expr(&a.right, out);
        }
        Expression::AwaitExpression(a) => visit_expr(&a.argument, out),
        Expression::BinaryExpression(b) => {
            visit_expr(&b.left, out);
            visit_expr(&b.right, out);
        }
        Expression::CallExpression(c) => {
            visit_expr(&c.callee, out);
            for arg in &c.arguments {
                visit_argument(arg, out);
            }
        }
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::CallExpression(call) => {
                visit_expr(&call.callee, out);
                for arg in &call.arguments {
                    visit_argument(arg, out);
                }
            }
            ChainElement::ComputedMemberExpression(m) => {
                visit_expr(&m.object, out);
                visit_expr(&m.expression, out);
            }
            ChainElement::StaticMemberExpression(m) => visit_expr(&m.object, out),
            ChainElement::PrivateFieldExpression(m) => visit_expr(&m.object, out),
            ChainElement::TSNonNullExpression(e) => visit_expr(&e.expression, out),
        },
        Expression::ClassExpression(c) => visit_class(c, out),
        Expression::ConditionalExpression(c) => {
            visit_expr(&c.test, out);
            visit_expr(&c.consequent, out);
            visit_expr(&c.alternate, out);
        }
        Expression::ImportExpression(i) => visit_expr(&i.source, out),
        Expression::LogicalExpression(l) => {
            visit_expr(&l.left, out);
            visit_expr(&l.right, out);
        }
        Expression::NewExpression(n) => {
            visit_expr(&n.callee, out);
            for arg in &n.arguments {
                visit_argument(arg, out);
            }
        }
        Expression::ObjectExpression(o) => {
            for prop in &o.properties {
                match prop {
                    ObjectPropertyKind::ObjectProperty(p) => {
                        visit_property_key(&p.key, p.computed, out);
                        visit_expr(&p.value, out);
                    }
                    ObjectPropertyKind::SpreadProperty(spread) => visit_expr(&spread.argument, out),
                }
            }
        }
        Expression::ParenthesizedExpression(p) => visit_expr(&p.expression, out),
        Expression::SequenceExpression(s) => {
            for e in &s.expressions {
                visit_expr(e, out);
            }
        }
        Expression::TaggedTemplateExpression(t) => {
            visit_expr(&t.tag, out);
            for e in &t.quasi.expressions {
                visit_expr(e, out);
            }
        }
        Expression::UnaryExpression(u) => visit_expr(&u.argument, out),
        Expression::UpdateExpression(u) => visit_simple_assignment_target(&u.argument, out),
        Expression::YieldExpression(y) => {
            if let Some(arg) = &y.argument {
                visit_expr(arg, out);
            }
        }
        Expression::PrivateInExpression(p) => visit_expr(&p.right, out),
        Expression::ComputedMemberExpression(m) => {
            visit_expr(&m.object, out);
            visit_expr(&m.expression, out);
        }
        Expression::StaticMemberExpression(m) => visit_expr(&m.object, out),
        Expression::PrivateFieldExpression(m) => visit_expr(&m.object, out),
        Expression::TSAsExpression(e) => visit_expr(&e.expression, out),
        Expression::TSSatisfiesExpression(e) => visit_expr(&e.expression, out),
        Expression::TSTypeAssertion(e) => visit_expr(&e.expression, out),
        Expression::TSNonNullExpression(e) => visit_expr(&e.expression, out),
        Expression::TSInstantiationExpression(e) => visit_expr(&e.expression, out),
        Expression::JSXElement(e) => visit_jsx_element(e, out),
        Expression::JSXFragment(f) => {
            for child in &f.children {
                match child {
                    JSXChild::Element(e) => visit_jsx_element(e, out),
                    JSXChild::Fragment(fr) => {
                        for c in &fr.children {
                            if let JSXChild::Element(e) = c {
                                visit_jsx_element(e, out);
                            }
                        }
                    }
                    JSXChild::ExpressionContainer(c) => {
                        if let Some(expr) = c.expression.as_expression() {
                            visit_expr(expr, out);
                        }
                    }
                    JSXChild::Spread(s) => visit_expr(&s.expression, out),
                    _ => {}
                }
            }
        }
        Expression::V8IntrinsicExpression(v) => {
            for arg in &v.arguments {
                visit_argument(arg, out);
            }
        }
    }
}

fn visit_simple_assignment_target<'a>(
    target: &SimpleAssignmentTarget<'a>,
    out: &mut HashSet<String>,
) {
    match target {
        SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => add_ident(out, id.name.as_str()),
        SimpleAssignmentTarget::ComputedMemberExpression(m) => {
            visit_expr(&m.object, out);
            visit_expr(&m.expression, out);
        }
        SimpleAssignmentTarget::StaticMemberExpression(m) => visit_expr(&m.object, out),
        SimpleAssignmentTarget::PrivateFieldExpression(m) => visit_expr(&m.object, out),
        SimpleAssignmentTarget::TSAsExpression(e) => visit_expr(&e.expression, out),
        SimpleAssignmentTarget::TSSatisfiesExpression(e) => visit_expr(&e.expression, out),
        SimpleAssignmentTarget::TSNonNullExpression(e) => visit_expr(&e.expression, out),
        SimpleAssignmentTarget::TSTypeAssertion(e) => visit_expr(&e.expression, out),
    }
}

fn visit_jsx_element<'a>(el: &JSXElement<'a>, out: &mut HashSet<String>) {
    match &el.opening_element.name {
        JSXElementName::IdentifierReference(id) => add_ident(out, id.name.as_str()),
        JSXElementName::MemberExpression(m) => match &m.object {
            JSXMemberExpressionObject::IdentifierReference(id) => {
                add_ident(out, id.name.as_str());
            }
            JSXMemberExpressionObject::MemberExpression(inner) => {
                visit_jsx_member_object(&inner.object, out);
            }
            JSXMemberExpressionObject::ThisExpression(_) => {}
        },
        _ => {}
    }
    for attr in &el.opening_element.attributes {
        if let JSXAttributeItem::Attribute(attr) = attr {
            if let Some(value) = &attr.value {
                match value {
                    JSXAttributeValue::ExpressionContainer(c) => {
                        if let Some(expr) = c.expression.as_expression() {
                            visit_expr(expr, out);
                        }
                    }
                    JSXAttributeValue::Element(e) => visit_jsx_element(e, out),
                    _ => {}
                }
            }
        }
    }
    for child in &el.children {
        match child {
            JSXChild::Element(e) => visit_jsx_element(e, out),
            JSXChild::ExpressionContainer(c) => {
                if let Some(expr) = c.expression.as_expression() {
                    visit_expr(expr, out);
                }
            }
            JSXChild::Spread(s) => visit_expr(&s.expression, out),
            _ => {}
        }
    }
}

fn visit_jsx_member_object<'a>(obj: &JSXMemberExpressionObject<'a>, out: &mut HashSet<String>) {
    match obj {
        JSXMemberExpressionObject::IdentifierReference(id) => {
            add_ident(out, id.name.as_str());
        }
        JSXMemberExpressionObject::MemberExpression(inner) => {
            visit_jsx_member_object(&inner.object, out);
        }
        JSXMemberExpressionObject::ThisExpression(_) => {}
    }
}

fn visit_ts_type_name_ref<'a>(name: &TSTypeName<'a>, out: &mut HashSet<String>) {
    match name {
        TSTypeName::IdentifierReference(id) => add_ident(out, id.name.as_str()),
        TSTypeName::QualifiedName(q) => visit_ts_type_name_ref(&q.left, out),
        TSTypeName::ThisExpression(_) => {}
    }
}

pub fn module_export_name_ident<'a>(name: &ModuleExportName<'a>) -> Option<&'a str> {
    match name {
        ModuleExportName::IdentifierName(id) => Some(id.name.as_str()),
        ModuleExportName::IdentifierReference(id) => Some(id.name.as_str()),
        ModuleExportName::StringLiteral(s) => Some(s.value.as_str()),
    }
}
