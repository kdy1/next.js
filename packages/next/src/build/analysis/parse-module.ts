import type { Program } from '@swc-next/types'
import { LRUCache } from '../../server/lib/lru-cache'
import { withPromiseCache } from '../../lib/with-promise-cache'
import { createHash } from 'crypto'
import { parseSwcNext } from '../swc'
import type { SwcNextParserConfig } from '../swc/types'

/**
 * Parses a module with SWC Next using an LRU cache where the parsed module will
 * be indexed by a sha of its content holding up to 500 entries. Resolves to
 * the ESTree AST of the module, or to `null` when it has syntax errors.
 */
export const parseModule = withPromiseCache(
  new LRUCache<Promise<Program | null>>(500),
  async (filename: string, content: string): Promise<Program | null> => {
    try {
      const config = getParserConfig(filename)
      const program = parseSwcNext(content, config)
      if (hasDisabledSyntax(content, program, config)) {
        return null
      }
      return program
    } catch {
      return null
    }
  },
  (_, content) => createHash('sha1').update(content).digest('hex')
)

/** Parses with the syntax that `getParserOptions` selects for the file. */
function getParserConfig(filename: string): SwcNextParserConfig {
  const { syntax, tsx, jsx } = (
    require('../swc/options') as typeof import('../swc/options')
  ).getParserOptions({ filename })
  return {
    lang: syntax === 'typescript' ? (tsx ? 'tsx' : 'ts') : jsx ? 'jsx' : 'js',
    // Detect whether the module is an ES module or a script.
    sourceType: 'unambiguous',
    preserveParens: true,
    comments: 'none',
  }
}

/**
 * Returns whether the module uses syntax that is disabled in the SWC v1 parser
 * options that `getParserOptions` returns: decorators, and in JavaScript,
 * `using` declarations and `accessor` fields. A module that used them failed
 * to parse.
 */
function hasDisabledSyntax(
  content: string,
  program: Program,
  config: SwcNextParserConfig
): boolean {
  const checkDecorators = content.includes('@')
  const isJavaScript = config.lang === 'js' || config.lang === 'jsx'
  const checkUsing = isJavaScript && content.includes('using')
  const checkAccessor = isJavaScript && content.includes('accessor')
  if (!checkDecorators && !checkUsing && !checkAccessor) {
    return false
  }

  const visit = (node: unknown): boolean => {
    if (Array.isArray(node)) {
      for (const item of node) {
        if (visit(item)) return true
      }
      return false
    }
    if (node === null || typeof node !== 'object') {
      return false
    }
    const { type, kind, decorators } = node as Record<string, unknown>
    if (
      (checkDecorators && Array.isArray(decorators) && decorators.length > 0) ||
      (checkUsing &&
        type === 'VariableDeclaration' &&
        (kind === 'using' || kind === 'await using')) ||
      (checkAccessor && type === 'AccessorProperty')
    ) {
      return true
    }
    for (const key in node) {
      const value = (node as Record<string, unknown>)[key]
      if (value !== null && typeof value === 'object' && visit(value)) {
        return true
      }
    }
    return false
  }
  return visit(program)
}
