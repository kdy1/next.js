//! Warnings and errors for code that the Edge Runtime does not support.
//!
//! This is a port of
//! `next_custom_transforms::transforms::warn_for_edge_runtime`, which the
//! Turbopack and SWC v1 transform paths still use. It is a simple visitor that
//! only checks whether a condition (an `if` statement, a conditional
//! expression, or a logical expression) refers to an unsupported global. It
//! does not know the difference between
//!
//! ```js
//! if (typeof clearImmediate === "function") clearImmediate();
//! ```
//!
//! and
//!
//! ```js
//! if (typeof clearImmediate !== "function") clearImmediate();
//! ```

use next_taskless::{EDGE_NODE_EXTERNALS, NODE_EXTERNALS};
use swc_next_allocator::{Allocator, wtf8::Wtf8};
use swc_next_ecma_ast::{
    Ast, BinaryExpression, BinaryOperator, Class, ConditionalExpression, DoWhileStatement,
    ExportAllDeclaration, ExportNamedDeclaration, Expr, ExprData, GetSpan, IdentifierReference,
    IfStatement, ImportDeclaration, ImportExpression, LogicalExpression, MemberExpression,
    MethodDefinition, ObjectProperty, PropertyDefinition, PropertyKeyData,
    SimpleAssignmentTargetData, Span, UnaryExpression, UnaryOperator, UpdateExpression, Visit,
    VisitWith,
};
use swc_next_ecma_semantic::{AnalyzeOptions, Semantic, analyze};

use crate::{
    parse::{ParseError, SourceLang, parse, strip_bom},
    source_pos::{LineCol, SourcePositions},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeRuntimeDiagnostic {
    pub severity: Severity,
    pub message: String,
    pub start: LineCol,
    pub end: LineCol,
}

/// Reports the Node.js APIs, Node.js modules, and dynamic code evaluation in
/// `source` that the Edge Runtime does not support.
///
/// Dynamic code evaluation is only reported for production builds. The source
/// is parsed as JavaScript with JSX.
pub fn warn_for_edge_runtime(
    source: &str,
    is_production: bool,
) -> Result<Vec<EdgeRuntimeDiagnostic>, ParseError> {
    let source = strip_bom(source);
    let allocator = Allocator::new();
    let ctx = parse(&allocator, source, SourceLang::Jsx)?;
    let semantic = analyze(&ctx, AnalyzeOptions::default());
    let semantic = semantic.semantic.semantic();
    // SAFETY: Only handles obtained from this AST are used, and the AST is not
    // changed. The semantic model needs the unbranded AST.
    let ast = unsafe { ctx.ast() };
    let positions = SourcePositions::new(source);
    let mut visitor = WarnForEdgeRuntime {
        ast,
        semantic,
        positions: &positions,
        should_add_guards: false,
        guarded_symbols: Vec::new(),
        guarded_process_props: Vec::new(),
        guarded_runtime: false,
        is_production,
        diagnostics: Vec::new(),
    };
    visitor.visit_program(ast.root_program());
    Ok(visitor.diagnostics)
}

const EDGE_UNSUPPORTED_NODE_APIS: &[&str] = &[
    "clearImmediate",
    "setImmediate",
    "BroadcastChannel",
    "ByteLengthQueuingStrategy",
    "CompressionStream",
    "CountQueuingStrategy",
    "DecompressionStream",
    "DomException",
    "MessageChannel",
    "MessageEvent",
    "MessagePort",
    "ReadableByteStreamController",
    "ReadableStreamBYOBRequest",
    "ReadableStreamDefaultController",
    "TransformStreamDefaultController",
    "WritableStreamDefaultController",
];

struct WarnForEdgeRuntime<'a, 's> {
    ast: &'a Ast<'a>,
    semantic: &'s Semantic<'a>,
    positions: &'s SourcePositions<'a>,

    should_add_guards: bool,
    guarded_symbols: Vec<&'a str>,
    guarded_process_props: Vec<&'a str>,
    /// Whether `process.env.NEXT_RUNTIME` is checked.
    guarded_runtime: bool,
    is_production: bool,
    diagnostics: Vec<EdgeRuntimeDiagnostic>,
}

impl<'a> WarnForEdgeRuntime<'a, '_> {
    fn emit(&mut self, severity: Severity, span: Span, message: String) {
        self.diagnostics.push(EdgeRuntimeDiagnostic {
            severity,
            message,
            start: self.positions.lookup(span.start),
            end: self.positions.lookup(span.end),
        });
    }

    /// Whether `ident` refers to a global, i.e. no declaration in the module.
    fn is_unresolved(&self, ident: IdentifierReference) -> bool {
        self.semantic
            .reference_of(ident.node_id())
            .is_none_or(|reference| self.semantic.reference(reference).symbol.is_none())
    }

    /// `ExprExt::is_global_ref_to` of SWC v1.
    fn is_global_ref_to(&self, expr: Expr, name: &str) -> bool {
        match self.ast.expr_data(expr) {
            ExprData::IdentifierReference(ident) => {
                self.ast.get_utf8(ident.name(self.ast)) == name && self.is_unresolved(ident)
            }
            _ => false,
        }
    }

    /// The name of a non-computed `obj.name` property.
    fn member_ident_prop(&self, member: MemberExpression) -> Option<&'a str> {
        if member.computed(self.ast) {
            return None;
        }
        match self.ast.property_key_data(member.property(self.ast)) {
            PropertyKeyData::IdentifierName(name) => Some(self.ast.get_utf8(name.name(self.ast))),
            PropertyKeyData::Expr(_) => None,
        }
    }

    fn warn_if_nodejs_module(&mut self, span: Span, module_specifier: &Wtf8) {
        let Some(module_specifier) = module_specifier.as_str() else {
            return;
        };
        if self.guarded_runtime {
            return;
        }

        let module_name = module_specifier
            .strip_prefix("node:")
            .unwrap_or(module_specifier);

        if NODE_EXTERNALS.binary_search(&module_name).is_ok()
            && EDGE_NODE_EXTERNALS.binary_search(&module_name).is_err()
        {
            let message = format!(
                "A Node.js module is loaded ('{module_specifier}' at line {}) which is not \
                 supported in the Edge Runtime.
Learn More: https://nextjs.org/docs/messages/node-module-in-edge-runtime",
                self.positions.line(span.start)
            );
            self.emit(Severity::Warning, span, message);
        }
    }

    fn emit_unsupported_api_error(&mut self, span: Span, api_name: &str) {
        if self.guarded_runtime || self.guarded_symbols.contains(&api_name) {
            return;
        }

        let message = format!(
            "A Node.js API is used ({api_name} at line: {}) which is not supported in the Edge \
             Runtime.
Learn more: https://nextjs.org/docs/api-reference/edge-runtime",
            self.positions.line(span.start)
        );
        // `should_error_for_node_apis` is always false for this binding.
        self.emit(Severity::Warning, span, message);
    }

    fn warn_for_unsupported_process_api(&mut self, span: Span, prop: &str) {
        if prop == "env" {
            return;
        }
        if self.guarded_runtime || self.guarded_process_props.contains(&prop) {
            return;
        }

        self.emit_unsupported_api_error(span, &format!("process.{prop}"));
    }

    fn add_guards(&mut self, test: Expr) {
        let old = self.should_add_guards;
        self.should_add_guards = true;
        self.visit_expr(test);
        self.should_add_guards = old;
    }

    fn add_guard_for_test(&mut self, test: Expr) {
        if !self.should_add_guards {
            return;
        }

        let ast = self.ast;
        match ast.expr_data(test) {
            ExprData::IdentifierReference(ident) => {
                self.guarded_symbols.push(ast.get_utf8(ident.name(ast)));
            }
            ExprData::MemberExpression(member) => {
                if self.member_ident_prop(member) == Some("NEXT_RUNTIME")
                    && let ExprData::MemberExpression(obj_member) =
                        ast.expr_data(member.object(ast))
                    && self.is_global_ref_to(obj_member.object(ast), "process")
                    && self.member_ident_prop(obj_member) == Some("env")
                {
                    self.guarded_runtime = true;
                }
                if self.is_global_ref_to(member.object(ast), "process")
                    && let Some(prop) = self.member_ident_prop(member)
                {
                    self.guarded_process_props.push(prop);
                }
            }
            ExprData::BinaryExpression(bin)
                if matches!(
                    bin.operator(ast),
                    BinaryOperator::StrictEqual
                        | BinaryOperator::Equal
                        | BinaryOperator::StrictNotEqual
                        | BinaryOperator::NotEqual
                ) =>
            {
                self.add_guard_for_test(bin.left(ast));
                self.add_guard_for_test(bin.right(ast));
            }
            _ => {}
        }
    }

    fn emit_dynamic_not_allowed_error(&mut self, span: Span) {
        if self.is_production {
            let message = "Dynamic Code Evaluation (e. g. 'eval', 'new Function', \
                           'WebAssembly.compile') not allowed in Edge Runtime"
                .to_string();
            self.emit(Severity::Error, span, message);
        }
    }

    fn with_new_scope(&mut self, f: impl FnOnce(&mut Self)) {
        let old_guarded_symbols_len = self.guarded_symbols.len();
        // SWC v1: this reads the length of `guarded_symbols`, not of
        // `guarded_process_props`.
        let old_guarded_process_props_len = self.guarded_symbols.len();
        let old_guarded_runtime = self.guarded_runtime;
        f(self);
        self.guarded_symbols.truncate(old_guarded_symbols_len);
        self.guarded_process_props
            .truncate(old_guarded_process_props_len);
        self.guarded_runtime = old_guarded_runtime;
    }

    /// The check of `visit_expr` in SWC v1 for an identifier in an expression
    /// position. Returns whether a diagnostic was considered.
    fn check_identifier(&mut self, ident: IdentifierReference) -> bool {
        if !self.is_unresolved(ident) {
            return false;
        }
        let name = self.ast.get_utf8(ident.name(self.ast));
        if name == "eval" {
            self.emit_dynamic_not_allowed_error(ident.span(self.ast));
            return true;
        }
        if let Some(api) = EDGE_UNSUPPORTED_NODE_APIS.iter().find(|api| **api == name) {
            self.emit_unsupported_api_error(ident.span(self.ast), api);
            return true;
        }
        false
    }

    fn logical_or_binary(&mut self, operator: Option<BinaryOperator>, left: Expr, right: Expr) {
        match operator {
            // `&&`, `||`, and `??`
            None => {
                if self.should_add_guards {
                    // This is a condition and not a shorthand for if-then.
                    self.add_guards(left);
                    self.visit_expr(right);
                } else {
                    self.with_new_scope(|this| {
                        this.add_guards(left);
                        this.visit_expr(right);
                    });
                }
            }
            Some(BinaryOperator::Equal | BinaryOperator::StrictEqual) => {
                self.add_guard_for_test(left);
                self.add_guard_for_test(right);
                self.visit_expr(left);
                self.visit_expr(right);
            }
            Some(_) => {
                self.visit_expr(left);
                self.visit_expr(right);
            }
        }
    }
}

// The overrides below that only change the order of children keep the
// diagnostics in the order of the SWC v1 visitor, which visits fields in the
// order of the SWC v1 AST structs.
impl<'a> Visit<'a> for WarnForEdgeRuntime<'a, '_> {
    const VISIT_TS_TYPES: bool = false;

    fn ast(&self) -> &Ast<'a> {
        self.ast
    }

    fn visit_expr(&mut self, node: Expr) {
        if let ExprData::IdentifierReference(ident) = self.ast.expr_data(node)
            && self.check_identifier(ident)
        {
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_update_expression(&mut self, node: UpdateExpression) {
        // SWC v1: the operand of `++` and `--` is an expression.
        if let SimpleAssignmentTargetData::IdentifierReference(ident) = self
            .ast
            .simple_assignment_target_data(node.argument(self.ast))
        {
            self.check_identifier(ident);
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_object_property(&mut self, node: ObjectProperty) {
        // SWC v1: the value of a shorthand property `{ a }` is not an
        // expression.
        if node.shorthand(self.ast) {
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_import_expression(&mut self, node: ImportExpression) {
        node.visit_children_with(self);

        if let ExprData::StringLiteral(lit) = self.ast.expr_data(node.source(self.ast)) {
            let value = self.ast.get_wtf8(lit.value(self.ast));
            self.warn_if_nodejs_module(node.span(self.ast), value);
        }
    }

    fn visit_logical_expression(&mut self, node: LogicalExpression) {
        self.logical_or_binary(None, node.left(self.ast), node.right(self.ast));
    }

    fn visit_binary_expression(&mut self, node: BinaryExpression) {
        self.logical_or_binary(
            Some(node.operator(self.ast)),
            node.left(self.ast),
            node.right(self.ast),
        );
    }

    fn visit_conditional_expression(&mut self, node: ConditionalExpression) {
        self.with_new_scope(|this| {
            this.add_guards(node.test(this.ast));
            this.visit_expr(node.consequent(this.ast));
            this.visit_expr(node.alternate(this.ast));
        });
    }

    fn visit_if_statement(&mut self, node: IfStatement) {
        self.with_new_scope(|this| {
            this.add_guards(node.test(this.ast));
            node.consequent(this.ast).visit_with(this);
            node.alternate(this.ast).visit_with(this);
        });
    }

    fn visit_import_declaration(&mut self, node: ImportDeclaration) {
        node.visit_children_with(self);

        let value = self.ast.get_wtf8(node.source(self.ast).value(self.ast));
        self.warn_if_nodejs_module(node.span(self.ast), value);
    }

    fn visit_member_expression(&mut self, node: MemberExpression) {
        if self.is_global_ref_to(node.object(self.ast), "process")
            && let Some(prop) = self.member_ident_prop(node)
        {
            self.warn_for_unsupported_process_api(node.span(self.ast), prop);
            return;
        }

        node.visit_children_with(self);
    }

    fn visit_export_named_declaration(&mut self, node: ExportNamedDeclaration) {
        node.visit_children_with(self);

        if let Some(source) = node.source(self.ast) {
            let value = self.ast.get_wtf8(source.value(self.ast));
            self.warn_if_nodejs_module(node.span(self.ast), value);
        }
    }

    fn visit_export_all_declaration(&mut self, node: ExportAllDeclaration) {
        node.visit_children_with(self);

        // SWC v1: `export * as ns from "..."` is a named export, but
        // `export * from "..."` is not checked.
        if node.exported(self.ast).is_some() {
            let value = self.ast.get_wtf8(node.source(self.ast).value(self.ast));
            self.warn_if_nodejs_module(node.span(self.ast), value);
        }
    }

    fn visit_unary_expression(&mut self, node: UnaryExpression) {
        if node.operator(self.ast) == UnaryOperator::Typeof {
            self.add_guard_for_test(node.argument(self.ast));
            return;
        }

        node.visit_children_with(self);
    }

    fn visit_class(&mut self, node: Class) {
        let ast = self.ast;
        node.decorators(ast).visit_with(self);
        node.id(ast).visit_with(self);
        node.body(ast).visit_with(self);
        node.super_class(ast).visit_with(self);
    }

    fn visit_method_definition(&mut self, node: MethodDefinition) {
        let ast = self.ast;
        let function = node.value(ast);
        node.key(ast).visit_with(self);
        function.params(ast).visit_with(self);
        node.decorators(ast).visit_with(self);
        function.body(ast).visit_with(self);
    }

    fn visit_property_definition(&mut self, node: PropertyDefinition) {
        let ast = self.ast;
        node.key(ast).visit_with(self);
        node.value(ast).visit_with(self);
        node.decorators(ast).visit_with(self);
    }

    fn visit_do_while_statement(&mut self, node: DoWhileStatement) {
        let ast = self.ast;
        node.test(ast).visit_with(self);
        node.body(ast).visit_with(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(source: &str, is_production: bool) -> Vec<(Severity, String, u32, u32)> {
        warn_for_edge_runtime(source, is_production)
            .unwrap()
            .into_iter()
            .map(|d| {
                let first_line = d.message.lines().next().unwrap().to_string();
                (d.severity, first_line, d.start.line, d.start.column)
            })
            .collect()
    }

    #[test]
    fn node_apis() {
        assert_eq!(
            messages("setImmediate(() => {});\nlet x = process.version;", false),
            [
                (
                    Severity::Warning,
                    "A Node.js API is used (setImmediate at line: 1) which is not supported in \
                     the Edge Runtime."
                        .to_string(),
                    1,
                    0
                ),
                (
                    Severity::Warning,
                    "A Node.js API is used (process.version at line: 2) which is not supported in \
                     the Edge Runtime."
                        .to_string(),
                    2,
                    8
                ),
            ]
        );
        assert!(
            messages(
                "const setImmediate = 1; setImmediate(); process.env.X;",
                false
            )
            .is_empty()
        );
        assert!(
            messages(
                "if (typeof setImmediate === 'function') setImmediate()",
                false
            )
            .is_empty()
        );
        assert!(
            messages(
                "if (process.env.NEXT_RUNTIME === 'nodejs') { setImmediate(); require('fs') }",
                false
            )
            .is_empty()
        );
        assert_eq!(messages("({ setImmediate });", false).len(), 0);
        assert_eq!(messages("setImmediate++;", false).len(), 1);
    }

    #[test]
    fn modules() {
        assert_eq!(
            messages(
                "import fs from 'fs'; import 'node:path'; import { a } from 'buffer'; export * \
                 from 'os'; export * as os from 'os'; import('child_process');",
                false
            )
            .into_iter()
            .map(|(_, message, ..)| message)
            .collect::<Vec<_>>(),
            [
                "A Node.js module is loaded ('fs' at line 1) which is not supported in the Edge \
                 Runtime.",
                "A Node.js module is loaded ('node:path' at line 1) which is not supported in the \
                 Edge Runtime.",
                "A Node.js module is loaded ('os' at line 1) which is not supported in the Edge \
                 Runtime.",
                "A Node.js module is loaded ('child_process' at line 1) which is not supported in \
                 the Edge Runtime.",
            ]
        );
    }

    #[test]
    fn dynamic_code_evaluation() {
        assert!(messages("eval('1')", false).is_empty());
        assert_eq!(
            messages("eval('1')", true),
            [(
                Severity::Error,
                "Dynamic Code Evaluation (e. g. 'eval', 'new Function', 'WebAssembly.compile') \
                 not allowed in Edge Runtime"
                    .to_string(),
                1,
                0
            )]
        );
        assert!(messages("function f(eval) { eval('1') }", true).is_empty());
    }
}
