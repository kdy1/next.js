//! Parsing into the binary AST format of SWC Next, which JavaScript decodes
//! with `@swc-next/protocol/ast/decode`.
//!
//! This is a port of `swc_next::js::parser::bridge::parse_to_buffer` of
//! `swc_next` 0.11.0, and its option word is the one that `encodeParserConfig`
//! of `@swc-next/protocol/parser` 0.11.0 returns. The format is internal to SWC
//! Next and changes between releases, so the versions of the `swc_next_*`
//! crates and of `@swc-next/protocol` must be the same.
//!
//! The `swc_next` bridge is not used directly, because `swc_next_bridge` 0.11.0
//! requires `napi = "=3.16.2"` and `napi-derive = "^3.8.0"`. The code that
//! `napi-derive` 3.8 generates for `#[napi]` classes calls
//! `napi::bindgen_prelude::alloc_class_value`, which napi 3.16 does not have,
//! so the napi bindings would not compile.

use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{Lang, SourceType, ffi::ast::serialize_into};
use swc_next_ecma_parser::{CommentMode, NoTokenParserConfig, Options, Parser};
use swc_next_ecma_semantic::{SyntaxChecks, check_syntax};

/// The option word is not one that `encodeParserConfig` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidParserConfig;

impl std::fmt::Display for InvalidParserConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid parser options")
    }
}

impl std::error::Error for InvalidParserConfig {}

/// Parses `source` and returns the AST and all diagnostics in the binary
/// format of SWC Next.
///
/// `source_utf16_len` is the length of `source` in UTF-16 code units. The
/// positions in the result are UTF-16 offsets, and they are incorrect if this
/// length is incorrect. `options` is the option word that `encodeParserConfig`
/// returns.
pub fn parse_to_buffer(
    source: &str,
    source_utf16_len: u32,
    options: u32,
) -> Result<Vec<u8>, InvalidParserConfig> {
    let ParserConfig {
        options,
        semantic_errors,
    } = ParserConfig::decode(options).ok_or(InvalidParserConfig)?;

    let allocator = Allocator::new();
    let result = Parser::init(&allocator, source, options, NoTokenParserConfig).parse();
    let mut diagnostics = result.diagnostics;
    if semantic_errors {
        diagnostics.extend(check_syntax(&result.ast, SyntaxChecks::all()));
    }

    let size = serialize_into(
        &result.ast,
        &diagnostics,
        &mut [],
        source_utf16_len as usize,
    );
    let mut buffer = vec![0; size];
    let written = serialize_into(
        &result.ast,
        &diagnostics,
        &mut buffer,
        source_utf16_len as usize,
    );
    debug_assert_eq!(written, size);
    Ok(buffer)
}

struct ParserConfig {
    options: Options,
    semantic_errors: bool,
}

// The option word of `encodeParserConfig`. Each field is 0 when it is not set.
const OPTIONS_PRESENT: u32 = 1 << 0;
const SOURCE_TYPE_SHIFT: u32 = 1;
const SOURCE_TYPE_MASK: u32 = 0b111 << SOURCE_TYPE_SHIFT;
const LANG_SHIFT: u32 = 4;
const LANG_MASK: u32 = 0b111 << LANG_SHIFT;
const PRESERVE_PARENS_SHIFT: u32 = 7;
const PRESERVE_PARENS_MASK: u32 = 0b11 << PRESERVE_PARENS_SHIFT;
const COMMENTS_SHIFT: u32 = 9;
const COMMENTS_MASK: u32 = 0b11 << COMMENTS_SHIFT;
const SEMANTIC_ERRORS_SHIFT: u32 = 11;
const SEMANTIC_ERRORS_MASK: u32 = 0b11 << SEMANTIC_ERRORS_SHIFT;
const KNOWN_MASK: u32 = OPTIONS_PRESENT
    | SOURCE_TYPE_MASK
    | LANG_MASK
    | PRESERVE_PARENS_MASK
    | COMMENTS_MASK
    | SEMANTIC_ERRORS_MASK;

impl ParserConfig {
    fn decode(value: u32) -> Option<Self> {
        let field = |mask: u32, shift: u32| (value & mask) >> shift;
        let mut options = Options {
            // The bridge always decodes HTML entities in JSX.
            decode_jsx_html_entities: true,
            ..Default::default()
        };
        let mut semantic_errors = false;
        if value == 0 {
            return Some(Self {
                options,
                semantic_errors,
            });
        }
        if value & OPTIONS_PRESENT == 0 || value & !KNOWN_MASK != 0 {
            return None;
        }

        match field(SOURCE_TYPE_MASK, SOURCE_TYPE_SHIFT) {
            0 => {}
            1 => options.source_type = SourceType::Module,
            2 => options.source_type = SourceType::Script,
            3 => options.source_type = SourceType::CommonJs,
            4 => options.source_type = SourceType::Unambiguous,
            _ => return None,
        }
        match field(LANG_MASK, LANG_SHIFT) {
            0 => {}
            1 => options.lang = Lang::Js,
            2 => options.lang = Lang::Ts,
            3 => options.lang = Lang::Jsx,
            4 => options.lang = Lang::Tsx,
            5 => options.lang = Lang::Dts,
            _ => return None,
        }
        match field(PRESERVE_PARENS_MASK, PRESERVE_PARENS_SHIFT) {
            0 => {}
            1 => options.preserve_parens = false,
            2 => options.preserve_parens = true,
            _ => return None,
        }
        match field(COMMENTS_MASK, COMMENTS_SHIFT) {
            0 => {}
            1 => options.comments = CommentMode::Flat,
            2 => options.comments = CommentMode::None,
            _ => return None,
        }
        match field(SEMANTIC_ERRORS_MASK, SEMANTIC_ERRORS_SHIFT) {
            0 | 1 => {}
            2 => semantic_errors = true,
            _ => return None,
        }
        Some(Self {
            options,
            semantic_errors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_word() {
        let config = ParserConfig::decode(0).unwrap();
        assert_eq!(config.options.source_type, SourceType::Module);
        assert_eq!(config.options.lang, Lang::Js);
        assert!(config.options.preserve_parens);
        assert_eq!(config.options.comments, CommentMode::Flat);
        assert!(!config.semantic_errors);

        // `encodeParserConfig({ sourceType: "unambiguous", lang: "tsx",
        // preserveParens: false, comments: "none", semanticErrors: true })`
        let word = 1 | (4 << 1) | (4 << 4) | (1 << 7) | (2 << 9) | (2 << 11);
        let config = ParserConfig::decode(word).unwrap();
        assert_eq!(config.options.source_type, SourceType::Unambiguous);
        assert_eq!(config.options.lang, Lang::Tsx);
        assert!(!config.options.preserve_parens);
        assert_eq!(config.options.comments, CommentMode::None);
        assert!(config.semantic_errors);

        // A word without the "present" bit, and a word with unknown bits.
        assert!(ParserConfig::decode(4 << 4).is_none());
        assert!(ParserConfig::decode(1 | (1 << 13)).is_none());
        assert!(ParserConfig::decode(1 | (7 << 4)).is_none());
    }

    #[test]
    fn buffer() {
        let source = "const a = 'é';";
        let buffer = parse_to_buffer(source, source.encode_utf16().count() as u32, 0).unwrap();
        assert!(!buffer.is_empty());
        assert_eq!(
            parse_to_buffer(source, 0, 1 << 13),
            Err(InvalidParserConfig)
        );
    }
}
