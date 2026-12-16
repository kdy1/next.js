use std::fmt;

use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{AstCtx, Lang, Severity, SourceType};
use swc_next_ecma_parser::{CommentMode, NoTokenParserConfig, Options, Parser};

use crate::source_pos::SourcePositions;

/// The syntax that a module is parsed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceLang {
    Js,
    Jsx,
    Ts,
    Tsx,
}

impl SourceLang {
    pub fn new(typescript: bool, jsx: bool) -> Self {
        match (typescript, jsx) {
            (false, false) => Self::Js,
            (false, true) => Self::Jsx,
            (true, false) => Self::Ts,
            (true, true) => Self::Tsx,
        }
    }

    fn to_swc(self) -> Lang {
        match self {
            Self::Js => Lang::Js,
            Self::Jsx => Lang::Jsx,
            Self::Ts => Lang::Ts,
            Self::Tsx => Lang::Tsx,
        }
    }
}

/// The source has syntax errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    message: String,
}

impl ParseError {
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

/// Removes a UTF-8 byte order mark, like `swc_common::SourceMap::new_source_file`
/// does, so that positions match the SWC v1 implementation.
pub(crate) fn strip_bom(source: &str) -> &str {
    source.strip_prefix('\u{feff}').unwrap_or(source)
}

/// Parses `source` like `swc_core::base::Compiler::parse_js` with
/// `IsModule::Unknown` does: the module or script goal is detected from the
/// source, parentheses are kept as nodes, and any error fails the parse.
pub(crate) fn parse<'a>(
    allocator: &'a Allocator,
    source: &'a str,
    lang: SourceLang,
) -> Result<AstCtx<'a>, ParseError> {
    let options = Options {
        source_type: SourceType::Unambiguous,
        lang: lang.to_swc(),
        preserve_parens: true,
        comments: CommentMode::None,
        decode_jsx_html_entities: false,
    };
    let ret = Parser::init(allocator, source, options, NoTokenParserConfig).parse();

    let mut errors = ret
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .peekable();
    if errors.peek().is_none() {
        return Ok(ret.ast);
    }

    let positions = SourcePositions::new(source);
    let mut message = String::new();
    for error in errors {
        if !message.is_empty() {
            message.push('\n');
        }
        let start = positions.lookup(error.span.start);
        message.push_str(&format!(
            "Syntax error at {}:{}: {}",
            start.line,
            start.column + 1,
            error.message
        ));
        if let Some(help) = &error.help {
            message.push_str(&format!(" ({help})"));
        }
    }
    Err(ParseError { message })
}
