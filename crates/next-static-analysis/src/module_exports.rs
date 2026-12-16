//! The names that a module exports, for `getModuleNamedExports` (used with Rspack).

use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{
    Ast, BindingPattern, BindingPatternData, DeclData, ExportAllDeclaration,
    ExportNamedDeclaration, ModuleExportName, ModuleExportNameData, TsGlobalDeclaration,
    VariableKind, Visit, VisitWith,
};

use crate::parse::{ParseError, SourceLang, parse, strip_bom};

/// Returns the syntax that `getModuleNamedExports` parses a file with.
pub fn lang_for_path(path: &str) -> SourceLang {
    let extension = std::path::Path::new(path)
        .extension()
        .map(|ext| ext.to_string_lossy());
    match extension.as_deref() {
        Some("ts" | "mts" | "cts") => SourceLang::Ts,
        Some("tsx" | "mtsx" | "ctsx") => SourceLang::Tsx,
        _ => SourceLang::Jsx,
    }
}

/// Returns the names of the named exports of a module, in source order.
///
/// Like the SWC v1 implementation, this also collects exports in TypeScript
/// namespace and module declarations, does not look inside exported namespace
/// declarations, and returns a name once for each declaration, so overload
/// signatures repeat a name.
pub fn module_named_exports(source: &str, lang: SourceLang) -> Result<Vec<String>, ParseError> {
    let source = strip_bom(source);
    let allocator = Allocator::new();
    let ctx = parse(&allocator, source, lang)?;
    Ok(ctx.with(|ast| {
        let mut finder = Finder {
            ast,
            named_exports: Vec::new(),
        };
        finder.visit_program(ast.root_program());
        finder.named_exports
    }))
}

struct Finder<'a, 'b, B> {
    ast: &'b Ast<'a, B>,
    named_exports: Vec<String>,
}

impl<'a, B> Finder<'a, '_, B> {
    fn push_module_export_name(&mut self, name: ModuleExportName<B>) {
        let ast = self.ast;
        let name = match ast.module_export_name_data(name) {
            ModuleExportNameData::IdentifierName(name) => ast.get_utf8(name.name(ast)).to_string(),
            ModuleExportNameData::StringLiteral(lit) => {
                ast.get_wtf8(lit.value(ast)).to_string_lossy().into_owned()
            }
        };
        self.named_exports.push(name);
    }

    /// Collects the binding identifiers of a pattern, like `find_pat_ids`.
    fn push_pattern_ids(&mut self, pattern: BindingPattern<B>) {
        let ast = self.ast;
        match ast.binding_pattern_data(pattern) {
            BindingPatternData::BindingIdentifier(id) => {
                self.named_exports
                    .push(ast.get_utf8(id.name(ast)).to_string());
            }
            BindingPatternData::AssignmentPattern(assign) => {
                self.push_pattern_ids(assign.left(ast))
            }
            BindingPatternData::BindingRestElement(rest) => {
                self.push_pattern_ids(rest.argument(ast))
            }
            BindingPatternData::ArrayPattern(array) => {
                for slot in array.elements(ast).iter() {
                    if let Some(element) = ast.get_node_in_sub_range(slot) {
                        self.push_pattern_ids(element);
                    }
                }
                if let Some(rest) = array.rest(ast) {
                    self.push_pattern_ids(rest.argument(ast));
                }
            }
            BindingPatternData::ObjectPattern(object) => {
                for slot in object.properties(ast).iter() {
                    let property = ast.get_node_in_sub_range(slot);
                    self.push_pattern_ids(property.value(ast));
                }
                if let Some(rest) = object.rest(ast) {
                    self.push_pattern_ids(rest.argument(ast));
                }
            }
            BindingPatternData::SimpleAssignmentTarget(_) => {}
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

    fn visit_export_named_declaration(&mut self, node: ExportNamedDeclaration<B>) {
        let ast = self.ast;
        if let Some(declaration) = node.declaration(ast) {
            match ast.decl_data(declaration) {
                DeclData::Class(class) => {
                    if let Some(id) = class.id(ast) {
                        self.named_exports
                            .push(ast.get_utf8(id.name(ast)).to_string());
                    }
                }
                DeclData::Function(function) => {
                    if let Some(id) = function.id(ast) {
                        self.named_exports
                            .push(ast.get_utf8(id.name(ast)).to_string());
                    }
                }
                // SWC v1: `declare function` and overload signatures are
                // function declarations too.
                DeclData::TsFunction(function) => {
                    if let Some(id) = function.id(ast) {
                        self.named_exports
                            .push(ast.get_utf8(id.name(ast)).to_string());
                    }
                }
                DeclData::VariableDeclaration(var)
                    if matches!(
                        var.kind(ast),
                        VariableKind::Var | VariableKind::Let | VariableKind::Const
                    ) =>
                {
                    for slot in var.declarators(ast).iter() {
                        let declarator = ast.get_node_in_sub_range(slot);
                        self.push_pattern_ids(declarator.id(ast));
                    }
                }
                _ => {}
            }
        }
        for slot in node.specifiers(ast).iter() {
            let specifier = ast.get_node_in_sub_range(slot);
            self.push_module_export_name(specifier.exported(ast));
        }
        // SWC v1: the declaration is not visited, so exports in an exported
        // namespace are not collected.
    }

    fn visit_export_all_declaration(&mut self, node: ExportAllDeclaration<B>) {
        // `export * as ns from "..."`
        if let Some(exported) = node.exported(self.ast) {
            self.push_module_export_name(exported);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exports(source: &str, lang: SourceLang) -> Vec<String> {
        module_named_exports(source, lang).unwrap()
    }

    #[test]
    fn declarations_and_specifiers() {
        assert_eq!(
            exports(
                "export const a = 1, { b, c: [d, ...e] = f } = g; export function h() {} export \
                 class I {}",
                SourceLang::Jsx
            ),
            ["a", "b", "d", "e", "h", "I"]
        );

        assert_eq!(
            exports(
                "const a = 1; export { a, a as b, a as 'c' }; export * as d from 'x'; export * \
                 from 'y'; export default a;",
                SourceLang::Jsx
            ),
            ["a", "b", "c", "d"]
        );
    }

    #[test]
    fn typescript() {
        assert_eq!(
            exports(
                "export function f(a: string): void; export function f(a: any) {} export type T = \
                 1; export interface I {} export enum E {} export namespace N { export const x = \
                 1 } namespace M { export const y = 1 } declare module 'm' { export const z: \
                 number }",
                SourceLang::Ts
            ),
            ["f", "f", "y", "z"]
        );
    }

    #[test]
    fn syntax_error() {
        assert!(module_named_exports("export const = 1", SourceLang::Jsx).is_err());
    }
}
