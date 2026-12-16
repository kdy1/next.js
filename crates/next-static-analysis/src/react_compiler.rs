//! A fast check for whether the React Compiler could change a module.
//!
//! This is a port of `swc_ecma_react_compiler::fast_check::is_required`.

use rustc_hash::FxHashSet;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{
    ArrowFunctionBodyData, ArrowFunctionExpression, Ast, CallExpression, ChainExpression,
    Directive, Expr, ExprData, Function, JsxElement, JsxFragment, MethodDefinition,
    MethodDefinitionKind, Program, PropertyKeyData, Stmt, SubRange, TsGlobalDeclaration, Visit,
    VisitWith,
};

use crate::parse::{SourceLang, parse, strip_bom};

/// Conservatively determines whether the React Compiler could compile anything
/// in `source`.
///
/// There may be false positives, but no false negatives: `false` means that
/// compilation cannot change the module. Every function is scanned for JSX,
/// plausible hook calls, and opt-in directives.
///
/// The source is parsed as TSX. If it has syntax errors, this returns `true`,
/// because the source may still be accepted by Babel.
pub fn is_react_compiler_required(source: &str) -> bool {
    let source = strip_bom(source);
    let allocator = Allocator::new();
    let Ok(ctx) = parse(&allocator, source, SourceLang::Tsx) else {
        return true;
    };
    ctx.with(|ast| {
        let mut finder = Finder {
            ast,
            found: false,
            optional_calls: FxHashSet::default(),
        };
        finder.visit_program(ast.root_program());
        finder.found
    })
}

struct Finder<'a, 'b, B> {
    ast: &'b Ast<'a, B>,
    found: bool,
    /// Calls in an optional chain after its first `?.`. SWC v1 represents them
    /// with `OptCall`, which the check ignores.
    optional_calls: FxHashSet<usize>,
}

/// Returns whether a name follows the React hook naming convention
/// (`use[A-Z0-9]`), like `react_compiler_hir::environment::is_hook_name`.
fn is_hook_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 4
        && name.starts_with("use")
        && (bytes[3].is_ascii_uppercase() || bytes[3].is_ascii_digit())
}

fn is_opt_in_directive(value: &str) -> bool {
    matches!(value, "use memo" | "use forget") || value.starts_with("use memo if(")
}

impl<'a, B> Finder<'a, '_, B> {
    fn has_opt_in_directive(&self, directives: SubRange<Directive<B>>) -> bool {
        let ast = self.ast;
        directives.iter().any(|slot| {
            let directive = ast.get_node_in_sub_range(slot);
            ast.get_wtf8(directive.expression(ast).value(ast))
                .as_str()
                .is_some_and(is_opt_in_directive)
        })
    }

    fn is_hook_callee(&self, callee: Expr<B>) -> bool {
        let ast = self.ast;
        match ast.expr_data(callee) {
            ExprData::IdentifierReference(ident) => is_hook_name(ast.get_utf8(ident.name(ast))),
            ExprData::MemberExpression(member) => {
                if member.computed(ast) {
                    return false;
                }
                let ExprData::IdentifierReference(object) = ast.expr_data(member.object(ast))
                else {
                    return false;
                };
                let PropertyKeyData::IdentifierName(property) =
                    ast.property_key_data(member.property(ast))
                else {
                    return false;
                };
                ast.get_utf8(object.name(ast))
                    .starts_with(|c: char| c.is_ascii_uppercase())
                    && is_hook_name(ast.get_utf8(property.name(ast)))
            }
            _ => false,
        }
    }

    /// Records the calls of an optional chain that come after an optional
    /// link. Returns whether `expr` contains an optional link.
    fn mark_optional_calls(&mut self, expr: Expr<B>) -> bool {
        let ast = self.ast;
        match ast.expr_data(expr) {
            ExprData::CallExpression(call) => {
                let is_optional = self.mark_optional_calls(call.callee(ast)) | call.optional(ast);
                if is_optional {
                    self.optional_calls.insert(call.node_id().index());
                }
                is_optional
            }
            ExprData::MemberExpression(member) => {
                self.mark_optional_calls(member.object(ast)) | member.optional(ast)
            }
            ExprData::TsNonNullExpression(e) => self.mark_optional_calls(e.expression(ast)),
            _ => false,
        }
    }
}

impl<'a, B> Visit<'a, B> for Finder<'a, '_, B> {
    const VISIT_TS_TYPES: bool = false;

    fn ast(&self) -> &Ast<'a, B> {
        self.ast
    }

    fn visit_ts_global_declaration(&mut self, node: TsGlobalDeclaration<B>) {
        // `VISIT_TS_TYPES = false` skips `declare global { ... }`, but SWC v1
        // visits its declarations.
        node.visit_children_with(self);
    }

    fn visit_program(&mut self, node: Program<B>) {
        if self.has_opt_in_directive(node.directives(self.ast)) {
            self.found = true;
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_stmt(&mut self, node: Stmt<B>) {
        if self.found {
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_expr(&mut self, node: Expr<B>) {
        if self.found {
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_function(&mut self, node: Function<B>) {
        if self.has_opt_in_directive(node.body(self.ast).directives(self.ast)) {
            self.found = true;
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_method_definition(&mut self, node: MethodDefinition<B>) {
        let ast = self.ast;
        if node.kind(ast) != MethodDefinitionKind::Constructor {
            node.visit_children_with(self);
            return;
        }
        // SWC v1: a constructor is not a `Function`, so its directives are not
        // checked.
        node.decorators(ast).visit_with(self);
        node.key(ast).visit_with(self);
        node.value(ast).visit_children_with(self);
    }

    fn visit_arrow_function_expression(&mut self, node: ArrowFunctionExpression<B>) {
        let ast = self.ast;
        if let ArrowFunctionBodyData::FunctionBody(body) =
            ast.arrow_function_body_data(node.body(ast))
            && self.has_opt_in_directive(body.directives(ast))
        {
            self.found = true;
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_chain_expression(&mut self, node: ChainExpression<B>) {
        self.mark_optional_calls(node.expression(self.ast));
        node.visit_children_with(self);
    }

    fn visit_call_expression(&mut self, node: CallExpression<B>) {
        if self.found {
            return;
        }
        if !self.optional_calls.contains(&node.node_id().index())
            && self.is_hook_callee(node.callee(self.ast))
        {
            self.found = true;
            return;
        }
        node.visit_children_with(self);
    }

    fn visit_jsx_element(&mut self, _: JsxElement<B>) {
        self.found = true;
    }

    fn visit_jsx_fragment(&mut self, _: JsxFragment<B>) {
        self.found = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn assert_required(source: &str, required: bool) {
        assert_eq!(is_react_compiler_required(source), required, "{source}");
    }

    #[test]
    fn jsx() {
        assert_required(
            "function Foo() { const a = <div>Hello</div>; return a }",
            true,
        );
        assert_required("const Foo = () => <></>;", true);
        assert_required(
            "export default () => { const a = 1; console.log(a); };",
            false,
        );
    }

    #[test]
    fn hooks() {
        assert_required("const state = useState();", true);
        assert_required("const value = use3rdParty();", true);
        assert_required("const user = getUser();", false);
        assert_required("const value = useless();", false);
        assert_required("function useCounter() { return React.useState(0); }", true);
        assert_required("react.useState(0);", false);
        assert_required("React['useState'](0);", false);
        assert_required("(useState)(0);", false);
        // SWC v1 does not check calls in an optional chain.
        assert_required("useState?.(0);", false);
        assert_required("React?.useState(0);", false);
        assert_required("useState()?.foo;", true);
        assert_required("a?.b(useState());", true);
    }

    #[test]
    fn directives() {
        assert_required("function lower() { 'use memo'; return 1; }", true);
        assert_required("function lower() { 'use forget'; return 1; }", true);
        assert_required(
            "function lower() { 'use memo if(featureFlag)'; return 1; }",
            true,
        );
        assert_required("'use memo'; export const answer = 42;", true);
        assert_required(
            "function lower() { 'use strict'; 'use memo'; return 1; }",
            true,
        );
        assert_required("const lower = () => { 'use memo'; return 1; };", true);
        assert_required("const o = { get a() { 'use memo'; return 1; } };", true);
        assert_required("function lower() { work(); 'use memo'; return 1; }", false);
        assert_required("const lower = () => 'use memo';", false);
        assert_required("const marker = 'use memo';", false);
        assert_required("import value from 'use memo'; export default value;", false);
        // SWC v1 does not check the directives of a constructor.
        assert_required("class A { constructor() { 'use memo'; } }", false);
    }

    #[test]
    fn syntax_error() {
        assert_required("function Foo() {", true);
    }
}
