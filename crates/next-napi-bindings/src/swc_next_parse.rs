use napi::bindgen_prelude::*;
use napi_derive::napi;

/// Parses JavaScript or TypeScript with SWC Next, and returns the AST and the
/// diagnostics in the binary format of SWC Next.
///
/// - `source` is the UTF-8 encoded source.
/// - `source_utf16_len` is the length of the source in UTF-16 code units, which is the `length` of
///   the JavaScript string. The positions in the result are UTF-16 offsets, and they are incorrect
///   if this length is incorrect.
/// - `options` is the option word that `encodeParserConfig` of `@swc-next/protocol/parser` returns.
///
/// The format is internal to SWC Next and changes between releases. Decode the
/// result with `decode` of `@swc-next/protocol/ast/decode`, which is vendored
/// in `next/dist/compiled/@swc-next/protocol`. Its version must be the same as
/// the version of the `swc_next_*` crates.
#[napi(ts_return_type = "Uint8Array")]
pub fn parse_swc_next_to_buffer(
    source: Uint8Array,
    source_utf16_len: u32,
    options: u32,
) -> napi::Result<Buffer> {
    let source = std::str::from_utf8(&source)
        .map_err(|_| napi::Error::new(Status::InvalidArg, "`source` is not valid UTF-8"))?;
    next_static_analysis::ast_buffer::parse_to_buffer(source, source_utf16_len, options)
        .map(Buffer::from)
        .map_err(|e| napi::Error::new(Status::InvalidArg, e.to_string()))
}
