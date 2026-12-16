// @swc-next/protocol only ships ESM entry points. Re-export the parts that
// Next.js uses through this entry so ncc emits a CommonJS bundle that can be
// `require()`d. The package version must be the same as the version of the
// `swc_next_*` crates that produce the AST buffers.

/* eslint-disable import/no-extraneous-dependencies -- ncc bundles the dev dependency into src/compiled */
export { decode } from '@swc-next/protocol/ast/decode'
export { encodeParserConfig } from '@swc-next/protocol/parser'
export { encodeSource } from '@swc-next/protocol/source'
