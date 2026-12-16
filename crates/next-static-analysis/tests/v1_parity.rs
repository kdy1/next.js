//! Compares the analyses with the SWC v1 implementations that they replace.
//!
//! The inline cases always run. To also compare every JavaScript and
//! TypeScript file under some directories, set
//! `NEXT_STATIC_ANALYSIS_PARITY_CORPUS` to a list of directories separated by
//! `:`, and run with `--nocapture` to see the summary.

use std::{cell::RefCell, path::Path, sync::Arc};

use next_static_analysis::{
    SourceLang,
    edge_runtime::{self, EdgeRuntimeDiagnostic},
    module_exports, react_compiler,
};
use swc_core::{
    base::{Compiler, HandlerOpts, config::IsModule, try_with_handler},
    common::{
        FileName, FilePathMapping, GLOBALS, Mark, SourceMap, SyntaxContext, errors::ColorConfig,
    },
    ecma::{
        ast::{Decl, EsVersion, ExportDecl, ExportNamedSpecifier, ExportNamespaceSpecifier, Id},
        atoms::Atom,
        parser::{EsSyntax, Syntax, TsSyntax, parse_file_as_program},
        utils::{ExprCtx, find_pat_ids},
        visit::{Visit, VisitMutWith, VisitWith},
    },
};

/// The SWC v1 implementations, copied from `crates/next-napi-bindings`.
mod v1 {
    use super::*;

    fn es_syntax() -> Syntax {
        Syntax::Es(EsSyntax {
            jsx: true,
            fn_bind: true,
            decorators: true,
            decorators_before_export: true,
            export_default_from: true,
            import_attributes: true,
            allow_super_outside_method: true,
            allow_return_outside_function: true,
            auto_accessors: true,
            explicit_resource_management: true,
        })
    }

    fn parse_js(
        source: &str,
        syntax: Syntax,
    ) -> Result<(Arc<SourceMap>, swc_core::ecma::ast::Program), String> {
        let c = Compiler::new(Arc::new(SourceMap::new(FilePathMapping::empty())));
        let fm =
            c.cm.new_source_file(Arc::new(FileName::Anon), source.to_string());
        let program = try_with_handler(
            c.cm.clone(),
            HandlerOpts {
                color: ColorConfig::Never,
                skip_filename: false,
            },
            |handler| {
                c.parse_js(
                    fm,
                    handler,
                    EsVersion::default(),
                    syntax,
                    IsModule::Unknown,
                    None,
                )
            },
        )
        .map_err(|e| e.to_pretty_error().to_string())?;
        Ok((c.cm.clone(), program))
    }

    struct Finder {
        named_exports: Vec<Atom>,
    }

    impl Visit for Finder {
        fn visit_export_decl(&mut self, node: &ExportDecl) {
            match &node.decl {
                Decl::Class(class_decl) => self.named_exports.push(class_decl.ident.sym.clone()),
                Decl::Fn(fn_decl) => self.named_exports.push(fn_decl.ident.sym.clone()),
                Decl::Var(var_decl) => {
                    let ids: Vec<Id> = find_pat_ids(&var_decl.decls);
                    for id in ids {
                        self.named_exports.push(id.0);
                    }
                }
                _ => {}
            }
        }

        fn visit_export_named_specifier(&mut self, node: &ExportNamedSpecifier) {
            let named_export = if let Some(exported) = &node.exported {
                exported.atom().into_owned()
            } else {
                node.orig.atom().into_owned()
            };
            self.named_exports.push(named_export);
        }

        fn visit_export_namespace_specifier(&mut self, node: &ExportNamespaceSpecifier) {
            self.named_exports.push(node.name.atom().into_owned());
        }
    }

    pub fn module_named_exports(source: &str, path: &str) -> Result<Vec<String>, String> {
        let extension = Path::new(path)
            .extension()
            .map(|ext| ext.to_string_lossy().into_owned());
        let ts = |tsx| {
            Syntax::Typescript(TsSyntax {
                tsx,
                decorators: true,
                dts: false,
                no_early_errors: true,
                disallow_ambiguous_jsx_like: false,
            })
        };
        let syntax = match extension.as_deref() {
            Some("ts" | "mts" | "cts") => ts(false),
            Some("tsx" | "mtsx" | "ctsx") => ts(true),
            _ => es_syntax(),
        };
        GLOBALS.set(&Default::default(), || {
            let (_, program) = parse_js(source, syntax)?;
            let mut finder = Finder {
                named_exports: Vec::new(),
            };
            program.visit_with(&mut finder);
            Ok(finder
                .named_exports
                .into_iter()
                .map(|name| name.to_string())
                .collect())
        })
    }

    /// Returns an error if the source has syntax errors. The binding returned
    /// `false` for unrecoverable errors and `true` for recoverable ones.
    pub fn is_react_compiler_required(source: &str) -> Result<bool, String> {
        GLOBALS.set(&Default::default(), || {
            let cm = Arc::new(SourceMap::default());
            let fm = cm.new_source_file(Arc::new(FileName::Anon), source.to_string());
            let mut errors = vec![];
            let Ok(program) = parse_file_as_program(
                &fm,
                Syntax::Typescript(TsSyntax {
                    tsx: true,
                    ..Default::default()
                }),
                EsVersion::EsNext,
                None,
                &mut errors,
            ) else {
                return Err("unrecoverable syntax error".into());
            };
            if !errors.is_empty() {
                return Err("syntax error".into());
            }
            Ok(swc_ecma_react_compiler::fast_check::is_required(&program))
        })
    }

    /// Returns `(severity, message, start, end)` with 1-based lines.
    pub type Diagnostic = (&'static str, String, (u32, u32), (u32, u32));

    pub fn warn_for_edge_runtime(
        source: &str,
        is_production: bool,
    ) -> Result<Vec<Diagnostic>, String> {
        GLOBALS.set(&Default::default(), || {
            let (cm, mut program) = parse_js(source, es_syntax())?;
            let diagnostics = RefCell::new(Vec::new());
            let top_level_mark = Mark::fresh(Mark::root());
            let unresolved_mark = Mark::fresh(Mark::root());
            let mut resolver = swc_core::ecma::transforms::base::resolver(
                unresolved_mark,
                top_level_mark,
                true,
            );
            let push = |severity: &'static str, span: swc_core::common::Span, msg: String| {
                let start = cm.lookup_char_pos(span.lo);
                let end = cm.lookup_char_pos(span.hi);
                diagnostics.borrow_mut().push((
                    severity,
                    msg,
                    (start.line as u32, start.col_display as u32),
                    (end.line as u32, end.col_display as u32),
                ));
            };
            let mut visitor =
                next_custom_transforms::transforms::warn_for_edge_runtime::warn_for_edge_runtime_with_handlers(
                    cm.clone(),
                    ExprCtx {
                        is_unresolved_ref_safe: true,
                        unresolved_ctxt: SyntaxContext::empty().apply_mark(unresolved_mark),
                        in_strict: false,
                        remaining_depth: 4,
                    },
                    false,
                    is_production,
                    |span, msg| push("Warning", span, msg),
                    |span, msg| push("Error", span, msg),
                );
            program.visit_mut_with(&mut resolver);
            program.visit_with(&mut visitor);
            drop(visitor);
            Ok(diagnostics.take())
        })
    }
}

fn new_edge_diagnostics(source: &str, is_production: bool) -> Result<Vec<v1::Diagnostic>, String> {
    edge_runtime::warn_for_edge_runtime(source, is_production)
        .map(|diagnostics| {
            diagnostics
                .into_iter()
                .map(|d: EdgeRuntimeDiagnostic| {
                    (
                        match d.severity {
                            edge_runtime::Severity::Warning => "Warning",
                            edge_runtime::Severity::Error => "Error",
                        },
                        d.message,
                        (d.start.line, d.start.column),
                        (d.end.line, d.end.column),
                    )
                })
                .collect()
        })
        .map_err(|e| e.to_string())
}

#[derive(Default)]
struct Report {
    compared: usize,
    mismatches: Vec<String>,
    /// Inputs that only one implementation could parse.
    parse_disagreements: Vec<String>,
}

impl Report {
    fn compare<T: PartialEq + std::fmt::Debug>(
        &mut self,
        what: &str,
        name: &str,
        old: Result<T, String>,
        new: Result<T, String>,
    ) {
        match (old, new) {
            (Ok(old), Ok(new)) => {
                self.compared += 1;
                if old != new {
                    self.mismatches
                        .push(format!("{what} {name}:\n  v1:  {old:?}\n  new: {new:?}"));
                }
            }
            (Err(_), Err(_)) => {}
            (old, new) => self.parse_disagreements.push(format!(
                "{what} {name}: v1 parsed: {}, new parsed: {}",
                old.is_ok(),
                new.is_ok()
            )),
        }
    }

    fn compare_file(&mut self, name: &str, path: &str, source: &str) {
        self.compare(
            "getModuleNamedExports",
            name,
            v1::module_named_exports(source, path),
            module_exports::module_named_exports(source, module_exports::lang_for_path(path))
                .map_err(|e| e.to_string()),
        );
        // `is_react_compiler_required` returns `true` for syntax errors, so
        // check whether the source parses as TSX first.
        let new = module_exports::module_named_exports(source, SourceLang::Tsx)
            .map(|_| react_compiler::is_react_compiler_required(source))
            .map_err(|e| e.to_string());
        self.compare(
            "isReactCompilerRequired",
            name,
            v1::is_react_compiler_required(source),
            new,
        );
        let is_js = matches!(
            Path::new(path).extension().and_then(|ext| ext.to_str()),
            Some("js" | "jsx" | "mjs" | "cjs")
        );
        if is_js {
            for is_production in [false, true] {
                self.compare(
                    "warnForEdgeRuntime",
                    name,
                    v1::warn_for_edge_runtime(source, is_production),
                    new_edge_diagnostics(source, is_production),
                );
            }
        }
    }
}

const CASES: &[(&str, &str)] = &[
    (
        "edge.js",
        "import fs from 'fs'; import 'node:path'; import { Buffer } from 'buffer';\nexport * from \
         'os'; export * as os from 'os'; export { a } from 'crypto';\nimport('child_process');",
    ),
    (
        "edge-apis.js",
        "setImmediate(() => {});\nlet x = process.version, y = process?.arch, z = \
         process.env.FOO;\nclearImmediate++; ({ setImmediate }); ({ a: setImmediate });\nfunction \
         f(setImmediate) { setImmediate() }\nnew MessageChannel(); eval('1'); (0, eval)('1');",
    ),
    (
        "edge-guards.js",
        "if (typeof setImmediate === 'function') { setImmediate() } else { setImmediate() }\nif \
         (process.env.NEXT_RUNTIME === 'edge') { require('fs'); setImmediate() }\nconst a = \
         typeof clearImmediate !== 'undefined' ? clearImmediate() : null;\nprocess.version && \
         process.version.length; process.cwd || process.cwd();\nif (setImmediate == x || \
         process.arch) { setImmediate(); process.arch }\nswitch (x) { case 1: process.exit(1) }",
    ),
    (
        "edge-order.js",
        "@dec(setImmediate) class A extends setImmediate { [setImmediate] = process.cwd(); \
         @dec(clearImmediate) m(a = setImmediate) { eval() } constructor() { process.exit() } \
         }\ndo { setImmediate() } while (clearImmediate);\n<div a={setImmediate}>{process.pid} <B \
         {...MessagePort} /></div>;",
    ),
    (
        "edge-columns.js",
        "\t\tconst 宽 = '宽';\tsetImmediate(宽);\r\n\u{1F600}; process.pid;\r  eval(1)",
    ),
    (
        "edge-scopes.js",
        "var process = {}; process.version;\n{ let setImmediate; setImmediate() }\ntry {} catch \
         (eval) { eval() }\nconst f = function setImmediate() { setImmediate() };\nclass \
         MessagePort {} new MessagePort();\nwith (o) { setImmediate() }",
    ),
    (
        "exports.ts",
        "export const a = 1, { b, c: [d, ...e] = f } = g; export function h(): void; export \
         function h() {}\nexport declare function i(): void; export class J {} export enum K {} \
         export type L = 1;\nexport namespace M { export const n = 1 } namespace O { export const \
         p = 1 }\nexport { a as q, a as 'r' }; export * as s from 'x'; export * from 'y'; export \
         default a;",
    ),
    (
        "exports.js",
        "export { default } from 'x'; export { default as a, b } from 'y'; export let c, d = 1;",
    ),
    (
        "compiler.tsx",
        "export default function Page() { return <div /> }",
    ),
    (
        "compiler-hooks.ts",
        "useState(); React.useEffect(); react.useEffect(); React['useMemo'](); useState?.(); \
         React?.useState(); a?.b.useC(); useD()?.e; f?.(useG());",
    ),
    (
        "compiler-directives.js",
        "class A { constructor() { 'use memo' } get b() { 'use memo' } }\nconst o = { get c() { \
         'use forget' } };",
    ),
];

#[test]
fn inline_cases() {
    let mut report = Report::default();
    for (path, source) in CASES {
        report.compare_file(path, path, source);
        // Also check each line on its own.
        for (i, line) in source.lines().enumerate() {
            report.compare_file(&format!("{path}:{}", i + 1), path, line);
        }
    }
    assert!(
        report.mismatches.is_empty(),
        "{}",
        report.mismatches.join("\n")
    );
}

fn collect_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_files(&path, files);
        } else if file_type.is_file()
            && matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts")
            )
        {
            files.push(path);
        }
    }
}

#[test]
fn corpus() {
    let Ok(dirs) = std::env::var("NEXT_STATIC_ANALYSIS_PARITY_CORPUS") else {
        return;
    };
    let mut files = Vec::new();
    for dir in dirs.split(':').filter(|dir| !dir.is_empty()) {
        collect_files(Path::new(dir), &mut files);
    }
    files.sort();

    let mut report = Report::default();
    for file in &files {
        let Ok(source) = std::fs::read_to_string(file) else {
            continue;
        };
        if source.len() > 2 * 1024 * 1024 {
            continue;
        }
        let path = file.to_string_lossy();
        report.compare_file(&path, &path, &source);
    }

    println!(
        "files: {}, comparisons: {}, mismatches: {}, parse disagreements: {}",
        files.len(),
        report.compared,
        report.mismatches.len(),
        report.parse_disagreements.len()
    );
    for disagreement in &report.parse_disagreements {
        println!("{disagreement}");
    }
    assert!(
        report.mismatches.is_empty(),
        "{}",
        report.mismatches.join("\n")
    );
}
