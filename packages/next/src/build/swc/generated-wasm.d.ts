// DO NOT MANUALLY EDIT THESE TYPES
// You can regenerate this file by running `pnpm swc-build-wasm` in the root of the repo.

/* tslint:disable */
/* eslint-disable */

export function codeFrameColumns(
  source: Uint8Array,
  location: any,
  options: any
): string

export function expandNextJsTemplate(
  content: Uint8Array,
  template_path: string,
  next_package_dir_path: string,
  replacements: any,
  injections: any,
  imports: any
): string

export function mdxCompile(value: string, opts: any): Promise<any>

export function mdxCompileSync(value: string, opts: any): any

export function minify(s: string, opts: any): Promise<any>

export function minifySync(s: string, opts: any): any

export function parse(s: string, opts: any): Promise<any>

/**
 * Parses JavaScript or TypeScript with SWC Next, and returns the AST and the
 * diagnostics in the binary format of SWC Next.
 *
 * `source` is the UTF-8 encoded source, `source_utf16_len` is the `length` of
 * the JavaScript string, and `options` is the option word that
 * `encodeParserConfig` of `@swc-next/protocol/parser` returns. Decode the
 * result with `decode` of `@swc-next/protocol/ast/decode`. See
 * `next_static_analysis::ast_buffer`.
 */
export function parseSwcNextToBuffer(
  source: Uint8Array,
  source_utf16_len: number,
  options: number
): Uint8Array

export function parseSync(s: string, opts: any): any

export function transform(s: any, opts: any): Promise<any>

export function transformSync(s: any, opts: any): any
