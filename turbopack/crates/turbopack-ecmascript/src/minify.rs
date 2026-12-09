use std::{borrow::Cow, ops::Range, path::PathBuf};

use anyhow::{Context, Result, bail};
use bytes_str::BytesStr;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{Lang, Severity, SourceType};
use swc_next_ecma_codegen::{Options as CodegenOptions, generate};
use swc_next_ecma_minifier::Minifier;
use swc_next_ecma_parser::{CommentMode, NoTokenParserConfig, Options as ParseOptions, Parser};
use swc_sourcemap::{SourceMapBuilder, Token};
use tracing::instrument;
use turbo_tasks_fs::rope::Rope;
use turbopack_core::{
    code_builder::{Code, CodeBuilder},
    source_map::{SourceMaps, structured::StructuredSourceMap},
};

pub use crate::emit_options::MinifyOptions;
use crate::magic_identifier;

/// Minify a whole program, typically a finished chunk.
#[instrument(level = "info", name = "minify ecmascript code", skip_all)]
pub fn minify(code: Code, emit_source_maps: bool, minify_options: &MinifyOptions) -> Result<Code> {
    // Pass None for the debug ID so we don't needlessly compute it for the pre-minified content, it
    // will be added by the Code object returned from this function
    let original_maps = code.source_maps()?;
    let source_maps = code.has_source_map();
    anyhow::ensure!(
        !source_maps || original_maps != SourceMaps::None,
        "Cannot minify code with incompatible source map variants"
    );
    let generate_debug_id = code.should_generate_debug_id();
    let source_code = BytesStr::from_utf8(code.into_source_code().into_bytes())?;
    minify_source(
        &source_code,
        original_maps,
        emit_source_maps,
        generate_debug_id,
        minify_options,
        MinifyTarget::Program,
    )
}

/// Minifies a single chunk item: one module factory expression, optionally preceded by the
/// additional module ids of a merged module (`id2, id3, <factory>`). The ids are emitted
/// unchanged and only the factory is minified, so the result can be placed in a chunk as is.
///
/// A strict factory keeps its `"use strict"` directive. If it survives minification (the
/// compressor may drop it where it provably makes no difference), its position is recorded on
/// the returned [`Code`], so that a chunk placing the factory in a strict context anyway can
/// remove it again, see [`CodeBuilder::push_code_without_strict_directive`].
#[instrument(level = "info", name = "minify chunk item", skip_all)]
pub fn minify_chunk_item(
    code: &Code,
    emit_source_maps: bool,
    minify_options: &MinifyOptions,
) -> Result<Code> {
    let original_maps = code.source_maps()?;
    let source_maps = code.has_source_map();
    anyhow::ensure!(
        !source_maps || original_maps != SourceMaps::None,
        "Cannot minify code with incompatible source map variants"
    );
    let generate_debug_id = code.should_generate_debug_id();
    let source_code = BytesStr::from_utf8(code.source_code().clone().into_bytes())?;
    minify_source(
        &source_code,
        original_maps,
        emit_source_maps,
        generate_debug_id,
        minify_options,
        MinifyTarget::ChunkItem,
    )
}

/// What [`minify_source`] is minifying. Everything except preparing the input and extracting the
/// output is shared between the two.
#[derive(Clone, Copy)]
enum MinifyTarget {
    /// A whole program whose top-level statements are side-effectful and are kept.
    Program,
    /// A single chunk item: a module factory expression, optionally preceded by the additional
    /// module ids of a merged (scope hoisted) module, i.e. `id2, id3, <factory>`.
    ///
    /// The SWC Next minifier only minifies programs, and on its own the factory is an unused
    /// expression the compressor would discard. So the item is wrapped as the program
    /// `CHUNK_ITEM_SENTINEL=[id2, id3, <factory>\n]`, and the wrapper is stripped from the printed
    /// output again. The leading ids are elements of the array, so the compressor keeps them
    /// unchanged, and they are re-emitted unmapped in front of the minified factory.
    ///
    /// The wrapper shifts the columns of the first line of the item. The mappings of the
    /// minified code are shifted back before they are composed with the item's source map. The
    /// closing bracket is on a line of its own, so that a line comment at the end of the item
    /// doesn't hide it.
    ChunkItem,
}

/// Text in front of a chunk item while it is minified. See [`MinifyTarget::ChunkItem`].
///
/// `__TURBOPACK_CHUNK_ITEM__` is never emitted. An undeclared global is used because the mangler
/// leaves unresolved names alone.
const CHUNK_ITEM_PREFIX: &str = "__TURBOPACK_CHUNK_ITEM__=[";
/// Text after a chunk item while it is minified. See [`MinifyTarget::ChunkItem`].
const CHUNK_ITEM_SUFFIX: &str = "\n]";

/// File name of the minifier's input in the source map the code generator produces. Only used
/// while that map is composed with the input's own source map.
const MINIFIER_INPUT_FILE: &str = "input.js";

fn minify_source(
    source_code: &str,
    original_maps: SourceMaps<Rope>,
    emit_source_maps: bool,
    generate_debug_id: bool,
    minify_options: &MinifyOptions,
    target: MinifyTarget,
) -> Result<Code> {
    let source_maps = !matches!(original_maps, SourceMaps::None);

    let (input, source_type, input_prefix_len) = match target {
        MinifyTarget::Program => (Cow::Borrowed(source_code), SourceType::Unambiguous, 0),
        MinifyTarget::ChunkItem => (
            Cow::Owned(format!(
                "{CHUNK_ITEM_PREFIX}{source_code}{CHUNK_ITEM_SUFFIX}"
            )),
            SourceType::Script,
            CHUNK_ITEM_PREFIX.len() as u32,
        ),
    };

    let allocator = Allocator::new();
    let parsed = Parser::init(
        &allocator,
        &input,
        ParseOptions {
            source_type,
            lang: Lang::Js,
            preserve_parens: false,
            // Comments are collected so that `/* #__PURE__ */` annotations are respected.
            comments: CommentMode::Flat,
            ..Default::default()
        },
        NoTokenParserConfig,
    )
    .parse();
    if let Some(error) = parsed
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.severity == Severity::Error)
    {
        bail!(
            "failed to parse source code: {} at {}..{}\n{}",
            error.message,
            error.span.start,
            error.span.end,
            source_code
        );
    }
    let mut ast = parsed.ast;
    Minifier::minify(&mut ast, minify_options.0.clone());

    let generated = generate(
        &ast,
        CodegenOptions {
            minify: true,
            comments: false,
            source_map_path: source_maps.then(|| PathBuf::from(MINIFIER_INPUT_FILE)),
            ..Default::default()
        },
    );
    let output = generated.code;
    let output_map = generated
        .map
        .map(|map| swc_sourcemap::SourceMap::from_slice(map.to_json_string(None).as_bytes()))
        .transpose()
        .context("failed to read the source map of the minified code")?;

    // The parts of `output` that are emitted.
    let (prefix, factory) = match target {
        MinifyTarget::Program => (None, 0..output.len()),
        MinifyTarget::ChunkItem => {
            let items = chunk_item_range(&output).with_context(|| {
                format!(
                    "chunk item minification lost its sentinel assignment; the compressor rewrote \
                     the wrapper unexpectedly:\n{output}"
                )
            })?;
            let factory_start = items.start + skip_module_ids(&output[items.clone()]);
            // The additional module ids are synthetic code without mappings, so they are
            // emitted unmapped, in front of the factory.
            let prefix = (factory_start > items.start)
                .then(|| output[items.start..factory_start].to_string());
            (prefix, factory_start..items.end)
        }
    };
    let src = &output[factory.clone()];
    let strict_directive = match target {
        MinifyTarget::Program => None,
        MinifyTarget::ChunkItem => find_leading_use_strict(src),
    };

    // The mapped part of the factory: all of it, or the body after the strict directive.
    let body = strict_directive
        .as_ref()
        .map_or(0..src.len(), |directive| directive.end..src.len());
    let mut maps = match &output_map {
        Some(output_map) => {
            let adjustment = map_section(
                output_map,
                &output,
                factory.start + body.start..factory.start + body.end,
                &input,
                input_prefix_len,
            );
            original_maps.try_map(|original_map| compose_source_maps(&original_map, &adjustment))?
        }
        None => SourceMaps::None,
    };
    if emit_source_maps && matches!(maps, SourceMaps::None) {
        maps = SourceMaps::Shared(StructuredSourceMap::from_swc_map(
            SourceMapBuilder::new(None).into_sourcemap(),
        )?);
    }
    let mut builder = CodeBuilder::new(generate_debug_id, maps.generation_options());
    if let Some(prefix) = prefix {
        builder.push_source(&prefix.into(), SourceMaps::<Rope>::None)?;
    }
    match strict_directive {
        None => builder.push_source(&src.to_string().into(), maps)?,
        Some(directive) => {
            // The directive becomes its own unmapped section, so that a chunk can remove it
            // without rewriting any source map. The code in front of it is the factory's
            // synthetic head (`function(e){` or `e=>{`, unmapped in the unminified factory as
            // well), so it is emitted unmapped too. The mappings of the body move into a section
            // starting right after the directive.
            builder.push_source(
                &src[..directive.start].to_string().into(),
                SourceMaps::<Rope>::None,
            )?;
            builder.push_strict_directive();
            builder.push_source(&src[directive.end..].to_string().into(), maps)?;
        }
    }
    Ok(builder.build())
}

/// The byte range of the array elements in the printed `CHUNK_ITEM_SENTINEL=[...]` wrapper.
fn chunk_item_range(output: &str) -> Option<Range<usize>> {
    let rest = output.strip_prefix(CHUNK_ITEM_PREFIX)?;
    let rest = rest.trim_end();
    let rest = rest.strip_suffix(';').unwrap_or(rest);
    let rest = rest.strip_suffix(']')?;
    Some(CHUNK_ITEM_PREFIX.len()..CHUNK_ITEM_PREFIX.len() + rest.len())
}

/// The length of the additional module ids (with their commas) in front of the factory in the
/// printed array elements `items`. Module ids are number or string literals, and a factory
/// never starts with a digit or a quote.
fn skip_module_ids(items: &str) -> usize {
    let bytes = items.as_bytes();
    let mut pos = 0;
    loop {
        let start = pos;
        match bytes.get(pos) {
            Some(&quote @ (b'"' | b'\'')) => {
                pos += 1;
                while let Some(&byte) = bytes.get(pos) {
                    pos += 1;
                    if byte == b'\\' {
                        pos += 1;
                    } else if byte == quote {
                        break;
                    }
                }
            }
            Some(byte) if byte.is_ascii_digit() || *byte == b'.' => {
                while bytes.get(pos).is_some_and(|&byte| byte != b',') {
                    pos += 1;
                }
            }
            _ => return start,
        }
        if bytes.get(pos) != Some(&b',') {
            // Not followed by another element, so this was not a module id.
            return start;
        }
        pos += 1;
    }
}

/// Finds the `"use strict"` directive (with its `;`, if any) that starts the body of the printed
/// factory `src`.
///
/// The parameters of a module factory are plain identifiers, so the first `{` opens the body. It
/// follows the `)` of the parameter list or the `=>` of an arrow function. A string that is not
/// followed by the end of its statement is an expression, not a directive.
fn find_leading_use_strict(src: &str) -> Option<Range<usize>> {
    let brace = src.find('{')?;
    if !matches!(src[..brace].chars().next_back(), Some(')' | '>')) {
        return None;
    }
    let start = brace + 1;
    let rest = &src[start..];
    let len = ["\"use strict\"", "'use strict'"]
        .into_iter()
        .find(|directive| rest.starts_with(directive))?
        .len();
    let len = match rest[len..].chars().next() {
        Some(';') => len + 1,
        Some('}') => len,
        _ => return None,
    };
    Some(start..start + len)
}

/// Line and column (in UTF-16 code units, as in source maps) of byte `offset` of `src`.
fn line_col(src: &str, offset: usize) -> (u32, u32) {
    let before = &src[..offset];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line = before.matches('\n').count() as u32;
    let col = before[line_start..].encode_utf16().count() as u32;
    (line, col)
}

/// Byte offsets of the starts of the lines of `src`.
fn line_starts(src: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(src.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

/// The identifier that starts at `line`/`col` (in UTF-16 code units) of `src`, without the
/// mangling of Turbopack magic identifiers.
fn name_at(src: &str, line_starts: &[usize], line: u32, col: u32) -> Option<String> {
    let line_start = *line_starts.get(line as usize)?;
    let line_end = line_starts
        .get(line as usize + 1)
        .map_or(src.len(), |next| next - 1);
    let line_text = &src[line_start..line_end];
    let mut utf16 = 0;
    let mut start = None;
    for (i, c) in line_text.char_indices() {
        if utf16 == col as usize {
            start = Some(i);
            break;
        }
        utf16 += c.len_utf16();
    }
    let rest = &line_text[start?..];
    let end = rest
        .char_indices()
        .find(|&(i, c)| {
            !(c == '$' || c == '_' || c.is_alphanumeric() || (i > 0 && c == '\u{200c}'))
        })
        .map_or(rest.len(), |(i, _)| i);
    let name = &rest[..end];
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some(magic_identifier::unmangle(name).unwrap_or_else(|| name.to_string()))
}

/// The mappings of the `section` of `output` (the minified code), with generated positions
/// relative to the start of the section and original positions in the input of the
/// minifier without the first `input_prefix_len` bytes, which the minifier added.
///
/// Mappings that point into the added prefix are unmapped, and the names of mappings are the
/// unmangled names of the identifiers in the input.
fn map_section(
    output_map: &swc_sourcemap::SourceMap,
    output: &str,
    section: Range<usize>,
    input: &str,
    input_prefix_len: u32,
) -> swc_sourcemap::SourceMap {
    let start = line_col(output, section.start);
    let end = line_col(output, section.end);
    let input_line_starts = line_starts(input);
    let mut builder = SourceMapBuilder::new(None);
    let source = builder.add_source(MINIFIER_INPUT_FILE.into());
    for token in output_map.tokens() {
        let dst = (token.get_dst_line(), token.get_dst_col());
        if dst < start || dst >= end {
            continue;
        }
        let (dst_line, dst_col) = if dst.0 == start.0 {
            (0, dst.1 - start.1)
        } else {
            (dst.0 - start.0, dst.1)
        };
        match original_position(&token, input_prefix_len) {
            Some((src_line, src_col)) => {
                let name = token.has_name().then(|| {
                    name_at(
                        input,
                        &input_line_starts,
                        token.get_src_line(),
                        token.get_src_col(),
                    )
                });
                let name = name.flatten().map(|name| builder.add_name(name.into()));
                builder.add_raw(
                    dst_line,
                    dst_col,
                    src_line,
                    src_col,
                    Some(source),
                    name,
                    false,
                );
            }
            None => {
                builder.add_raw(dst_line, dst_col, 0, 0, None, None, false);
            }
        }
    }
    builder.into_sourcemap()
}

/// The original position of `token` in the input of the minifier without the first
/// `input_prefix_len` bytes, or `None` if it has none.
fn original_position(token: &Token<'_>, input_prefix_len: u32) -> Option<(u32, u32)> {
    if !token.has_source() {
        return None;
    }
    let (line, col) = (token.get_src_line(), token.get_src_col());
    if line != 0 {
        return Some((line, col));
    }
    // The prefix is ASCII, so its length in bytes is its length in UTF-16 code units.
    Some((0, col.checked_sub(input_prefix_len)?))
}

/// Composes `original_map` (from the minifier's input to the original sources) with
/// `adjustment` (from the minified code to the minifier's input).
fn compose_source_maps(
    original_map: &Rope,
    adjustment: &swc_sourcemap::SourceMap,
) -> Result<StructuredSourceMap> {
    let bytes = original_map.to_bytes();
    let mut map = swc_sourcemap::lazy::decode(&bytes)?.into_source_map()?;
    map.adjust_mappings(adjustment.clone());
    let map = map.into_raw_sourcemap();
    // The fallback covers raw maps with fields the structured form does not know.
    StructuredSourceMap::from_serialize(&map)
        .or_else(|_| StructuredSourceMap::from_json_slice(&serde_json::to_vec(&map)?))
}

#[cfg(test)]
mod tests {
    use swc_sourcemap::{DecodedMap, SourceMapBuilder};
    use turbopack_core::{
        code_builder::{CodeBuilder, STRICT_DIRECTIVE},
        source_map::{SourceMap, SourceMapGenerationOptions, SourceMapType},
    };

    use super::*;
    use crate::emit_options::EcmascriptEmitOptions;

    const CHUNK_ITEM_SENTINEL: &str = "__TURBOPACK_CHUNK_ITEM__";

    fn optimal_size() -> MinifyOptions {
        EcmascriptEmitOptions::builder()
            .preset_minify_optimal_size()
            .build()
            .standalone_minify_options
            .unwrap()
    }

    fn deterministic() -> MinifyOptions {
        EcmascriptEmitOptions::builder()
            .preset_minify_deterministic()
            .build()
            .standalone_minify_options
            .unwrap()
    }

    fn no_mangle() -> MinifyOptions {
        EcmascriptEmitOptions::builder()
            .preset_minify_no_mangle()
            .build()
            .standalone_minify_options
            .unwrap()
    }

    const BOTH: SourceMapGenerationOptions = SourceMapGenerationOptions {
        full: true,
        shallow: true,
        shallow_sources_content: true,
    };

    fn code(src: &str) -> Code {
        let mut builder = CodeBuilder::new(false, SourceMapGenerationOptions::NONE);
        builder
            .push_source(&src.to_string().into(), SourceMaps::<Rope>::None)
            .unwrap();
        builder.build()
    }

    fn minify_item(src: &str, options: &MinifyOptions) -> String {
        let out = minify_chunk_item(&code(src), false, options).unwrap();
        out.source_code().to_str().unwrap().into_owned()
    }

    /// The minified code and the text of its recorded strict directive.
    fn minify_strict(src: &str) -> (Code, String, Option<String>) {
        let out = minify_chunk_item(&code(src), false, &deterministic()).unwrap();
        let text = out.source_code().to_str().unwrap().into_owned();
        let directive = out.strict_directive().map(|range| {
            // The directive starts the factory body.
            assert_eq!(&text[range.start - 1..range.start], "{", "{text}");
            text[range].to_string()
        });
        (out, text, directive)
    }

    fn compose_text(factory: &Code, without_directive: bool) -> String {
        let mut code = CodeBuilder::new(false, factory.source_map_generation_options());
        code += "[1,";
        if without_directive {
            code.push_code_without_strict_directive(factory).unwrap();
        } else {
            code.push_code(factory).unwrap();
        }
        code += "]";
        code.build().source_code().to_str().unwrap().into_owned()
    }

    #[test]
    fn function_factory_stays_an_expression() {
        let out = minify_item(
            r#"function (__turbopack_context__) {
                const value = 1 + 2;
                __turbopack_context__.v(value);
            }"#,
            &optimal_size(),
        );
        assert!(!out.contains(CHUNK_ITEM_SENTINEL), "{out}");
        assert!(out.starts_with("function("), "{out}");
    }

    #[test]
    fn source_map_is_generated() {
        let mut builder = CodeBuilder::new(false, SourceMapGenerationOptions::NONE);
        builder
            .push_source(
                &"function (ctx) { const value = 1; ctx.v(value); }"
                    .to_string()
                    .into(),
                SourceMaps::<Rope>::None,
            )
            .unwrap();
        let out = minify_chunk_item(&builder.build(), true, &optimal_size()).unwrap();
        assert!(out.has_source_map());
        assert!(
            !out.source_code()
                .to_str()
                .unwrap()
                .contains(CHUNK_ITEM_SENTINEL)
        );
    }

    #[test]
    fn strict_directive_is_kept_and_recorded() {
        for src in [
            r#"function (e) { "use strict"; e.v(1); }"#,
            r#"((e) => { "use strict"; e.v(1); })"#,
            // The ids in front of a merged module's factory are not mistaken for its body.
            r#""{\"use strict\";", ((e) => { "use strict"; e.v(1); })"#,
        ] {
            let (_, text, directive) = minify_strict(src);
            assert_eq!(directive.as_deref(), Some(STRICT_DIRECTIVE), "{text}");
        }
    }

    #[test]
    fn missing_strict_directive_is_not_recorded() {
        // No directive at all, a directive-like string that is not the first statement, and one
        // only in the ids in front of the factory.
        for src in [
            r#"((e) => { e.v(1); })"#,
            r#"((e) => { e.v(1); "use strict"; e.w(2); })"#,
            r#""{\"use strict\";", ((e) => { e.v(1); })"#,
        ] {
            let (factory, text, directive) = minify_strict(src);
            assert_eq!(directive, None, "{text}");
            assert_eq!(compose_text(&factory, true), compose_text(&factory, false));
        }
        // The compressor may drop a directive that makes no difference. Whether it does or not,
        // only a directive that is still there is recorded.
        let (factory, text, directive) = minify_strict(r#"((e) => { "use strict"; return 2; })"#);
        assert_eq!(
            directive.is_some(),
            text.contains("{\"use strict\""),
            "{text}"
        );
        if directive.is_none() {
            assert_eq!(compose_text(&factory, true), compose_text(&factory, false));
        }
    }

    /// `(generated line, generated column, original line, original column)` of every token
    /// mapped to an original source.
    fn tokens(code: &Code) -> Vec<(u32, u32, u32, u32)> {
        let map = match swc_sourcemap::decode_slice(
            &code
                .generate_source_map_ref(None, SourceMapType::Full)
                .unwrap()
                .to_bytes(),
        )
        .unwrap()
        {
            DecodedMap::Regular(map) => map,
            DecodedMap::Index(index) => index.flatten().unwrap(),
            DecodedMap::Hermes(_) => unreachable!(),
        };
        map.tokens()
            .filter(|token| token.has_source())
            .map(|token| {
                (
                    token.get_dst_line(),
                    token.get_dst_col(),
                    token.get_src_line(),
                    token.get_src_col(),
                )
            })
            .collect()
    }

    #[test]
    fn removing_strict_directive_keeps_source_map() {
        // A strict factory whose code maps line by line to `a.js`.
        let src = "((e) => {\n\"use strict\";\ne.v(first);\ne.w(second);\n})";
        let mut map = SourceMapBuilder::new(None);
        let id = map.add_source("a.js".into());
        map.set_source_contents(id, Some(src.to_string().into()));
        for (line, text) in src.lines().enumerate() {
            for (col, _) in text.char_indices() {
                map.add_raw(
                    line as u32,
                    col as u32,
                    line as u32,
                    col as u32,
                    Some(id),
                    None,
                    false,
                );
            }
        }
        let mut map_bytes = Vec::new();
        map.into_sourcemap().to_writer(&mut map_bytes).unwrap();
        let mut builder = CodeBuilder::new(false, BOTH);
        builder
            .push_source(
                &src.to_string().into(),
                SourceMaps::Shared(Rope::from(map_bytes)),
            )
            .unwrap();
        let factory = minify_chunk_item(&builder.build(), true, &deterministic()).unwrap();
        assert!(factory.strict_directive().is_some());

        let compose = |without_directive: bool| {
            let mut code = CodeBuilder::new(false, factory.source_map_generation_options());
            code += "[1,";
            if without_directive {
                code.push_code_without_strict_directive(&factory).unwrap();
            } else {
                code.push_code(&factory).unwrap();
            }
            code += "]";
            code.build()
        };
        let without = compose(true);
        let text = without.source_code().to_str().unwrap().into_owned();
        assert!(!text.contains("use strict"), "{text}");

        // Minified, the directive shares its line with the body, so removing it moves the body
        // left by its length and keeps every original position.
        let directive_start = factory.strict_directive().unwrap().start + "[1,".len();
        let expected = tokens(&compose(false))
            .into_iter()
            .filter(|&(_, col, ..)| col as usize >= directive_start + STRICT_DIRECTIVE.len())
            .map(|(line, col, src_line, src_col)| {
                (line, col - STRICT_DIRECTIVE.len() as u32, src_line, src_col)
            })
            .collect::<Vec<_>>();
        let actual = tokens(&without)
            .into_iter()
            .filter(|&(_, col, ..)| col as usize >= directive_start)
            .collect::<Vec<_>>();
        assert!(!expected.is_empty());
        assert_eq!(actual, expected);
        // Independent of the version with the directive, the global names are still mapped to
        // where they are in `a.js`.
        for (name, original) in [("first", (2, 4)), ("second", (3, 4))] {
            let generated = text.find(name).unwrap() as u32;
            assert!(
                actual.iter().any(|&(line, col, src_line, src_col)| {
                    line == 0 && col == generated && (src_line, src_col) == original
                }),
                "{name} at {generated} is not mapped to {original:?}: {actual:?}"
            );
        }
    }

    #[test]
    fn additional_module_ids_are_kept() {
        // Merged (scope hoisted) modules prefix their factory with their additional ids.
        let out = minify_item(
            "85296, \"other id\", (__turbopack_context__) => {\n__turbopack_context__.v(1 + 2);\n}",
            &optimal_size(),
        );
        assert!(out.starts_with("85296,\"other id\","), "{out}");
        assert!(!out.contains(CHUNK_ITEM_SENTINEL), "{out}");
    }

    #[test]
    fn whole_program_still_keeps_statements() {
        let out = minify(
            code("globalThis.TURBOPACK = [1, function () { return 2 }];"),
            false,
            &optimal_size(),
        )
        .unwrap();
        let out = out.source_code().to_str().unwrap().into_owned();
        assert!(out.contains("globalThis.TURBOPACK"), "{out}");
    }
    #[test]
    fn preserves_shared_maps() -> anyhow::Result<()> {
        let mut code = CodeBuilder::new(false, BOTH);
        code.push_source(
            &Rope::from("console.log(1);"),
            SourceMaps::Shared(SourceMap::empty_rope()),
        )
        .unwrap();
        let minified = minify(code.build(), false, &no_mangle())?;
        assert!(matches!(minified.source_maps()?, SourceMaps::Shared(_)));
        Ok(())
    }
}
