import type {
  ArrayExpression,
  BigIntLiteral,
  BooleanLiteral,
  ExportNamedDeclaration,
  Expression,
  Identifier,
  Node,
  NullLiteral,
  NumericLiteral,
  ObjectExpression,
  ObjectProperty,
  Program,
  RegExpLiteral,
  StringLiteral,
  TemplateLiteral,
  TSAsExpression,
  TSTypeAssertion,
  TSSatisfiesExpression,
  VariableDeclaration,
} from '@swc-next/types'

// The AST is the ESTree AST of SWC Next. Unsupported values are reported with
// the node type names of the SWC v1 AST, which this code used before.

function isExportDeclaration(node: Node): node is ExportNamedDeclaration {
  return node.type === 'ExportNamedDeclaration' && node.declaration !== null
}

function isVariableDeclaration(node: Node): node is VariableDeclaration {
  // `using` declarations are another node type in the SWC v1 AST.
  return (
    node.type === 'VariableDeclaration' &&
    (node.kind === 'var' || node.kind === 'let' || node.kind === 'const')
  )
}

function isIdentifier(node: Node): node is Identifier {
  return node.type === 'Identifier'
}

function isBooleanLiteral(node: Node): node is BooleanLiteral {
  return node.type === 'Literal' && typeof node.value === 'boolean'
}

function isNullLiteral(node: Node): node is NullLiteral {
  return (
    node.type === 'Literal' &&
    node.value === null &&
    !('regex' in node) &&
    !('bigint' in node)
  )
}

function isStringLiteral(node: Node): node is StringLiteral {
  return node.type === 'Literal' && typeof node.value === 'string'
}

function isNumericLiteral(node: Node): node is NumericLiteral {
  return node.type === 'Literal' && typeof node.value === 'number'
}

function isBigIntLiteral(node: Node): node is BigIntLiteral {
  return node.type === 'Literal' && 'bigint' in node
}

function isArrayExpression(node: Node): node is ArrayExpression {
  return node.type === 'ArrayExpression'
}

function isObjectExpression(node: Node): node is ObjectExpression {
  return node.type === 'ObjectExpression'
}

function isKeyValueProperty(node: Node): node is ObjectProperty {
  // `{ a }`, `{ a() {} }`, and accessors are other node types in the SWC v1
  // AST.
  return (
    node.type === 'Property' &&
    node.kind === 'init' &&
    !node.method &&
    !node.shorthand
  )
}

function isRegExpLiteral(node: Node): node is RegExpLiteral {
  return node.type === 'Literal' && 'regex' in node
}

function isTemplateLiteral(node: Node): node is TemplateLiteral {
  return node.type === 'TemplateLiteral'
}

function isTsAsExpression(node: Node): node is TSAsExpression {
  // This includes `as const`.
  return node.type === 'TSAsExpression'
}

function isTsTypeAssertion(node: Node): node is TSTypeAssertion {
  return node.type === 'TSTypeAssertion'
}

function isTsSatisfiesExpression(node: Node): node is TSSatisfiesExpression {
  return node.type === 'TSSatisfiesExpression'
}

/**
 * Returns a string value as the SWC v1 `parse` binding serialized it: a lone
 * surrogate is the text `\uXXXX`, and a backslash is added before a `\u` that
 * is followed by 4 hex digits.
 */
function toV1String(value: string): string {
  if (!/[\\\uD800-\uDFFF]/.test(value)) {
    return value
  }
  let result = ''
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = value.charCodeAt(i + 1)
      if (next >= 0xdc00 && next <= 0xdfff) {
        result += value[i] + value[i + 1]
        i++
        continue
      }
    }
    if (code >= 0xd800 && code <= 0xdfff) {
      result += `\\u${code.toString(16).toUpperCase().padStart(4, '0')}`
    } else if (
      value[i] === '\\' &&
      value[i + 1] === 'u' &&
      /^[0-9a-fA-F]{4}/.test(value.slice(i + 2, i + 6))
    ) {
      result += '\\\\u'
      i++
    } else {
      result += value[i]
    }
  }
  return result
}

/** The `type` of the SWC v1 AST node for an expression. */
function getV1NodeType(node: Expression): string {
  switch (node.type) {
    case 'Literal':
      if (isStringLiteral(node)) return 'StringLiteral'
      if (isNumericLiteral(node)) return 'NumericLiteral'
      if (isBigIntLiteral(node)) return 'BigIntLiteral'
      if (isBooleanLiteral(node)) return 'BooleanLiteral'
      if (isRegExpLiteral(node)) return 'RegExpLiteral'
      return 'NullLiteral'
    case 'LogicalExpression':
      return 'BinaryExpression'
    case 'MemberExpression':
      return node.object.type === 'Super'
        ? 'SuperPropExpression'
        : 'MemberExpression'
    case 'ImportExpression':
      return 'CallExpression'
    case 'ChainExpression':
      return 'OptionalChainingExpression'
    case 'ParenthesizedExpression':
      return 'ParenthesisExpression'
    case 'PrivateIdentifier':
      return 'PrivateName'
    case 'TSAsExpression':
      return 'TsAsExpression'
    case 'TSSatisfiesExpression':
      return 'TsSatisfiesExpression'
    case 'TSTypeAssertion':
      return 'TsTypeAssertion'
    case 'TSNonNullExpression':
      return 'TsNonNullExpression'
    case 'TSInstantiationExpression':
      return 'TsInstantiation'
    default:
      return node.type
  }
}

export type ExtractValueResult =
  | { value: any }
  | { unsupported: string; path?: string }

/** Formats a path array like `["config", "runtime", "[0]", "value"]` → `"config.runtime[0].value"` */
function formatCodePath(paths?: string[]): string | undefined {
  if (!paths) return undefined
  let codePath = ''
  for (const path of paths) {
    if (path[0] === '[') {
      // "array" + "[0]"
      codePath += path
    } else if (codePath === '') {
      codePath = path
    } else {
      // "object" + ".key"
      codePath += `.${path}`
    }
  }
  return codePath
}

function extractValue(node: Expression, path?: string[]): ExtractValueResult {
  if (isNullLiteral(node)) {
    return { value: null }
  } else if (isBooleanLiteral(node)) {
    // e.g. true / false
    return { value: node.value }
  } else if (isStringLiteral(node)) {
    // e.g. "abc"
    return { value: toV1String(node.value) }
  } else if (isNumericLiteral(node)) {
    // e.g. 123
    // The SWC v1 AST was sent as JSON, which has no `Infinity`.
    return { value: Number.isFinite(node.value) ? node.value : null }
  } else if (isRegExpLiteral(node)) {
    // e.g. /abc/i
    const flags = node.raw.slice(node.raw.lastIndexOf('/') + 1)
    return { value: new RegExp(node.regex.pattern, flags) }
  } else if (isIdentifier(node)) {
    switch (node.name) {
      case 'undefined':
        return { value: undefined }
      default:
        return {
          unsupported: `Unknown identifier "${node.name}"`,
          path: formatCodePath(path),
        }
    }
  } else if (isArrayExpression(node)) {
    // e.g. [1, 2, 3]
    const arr = []
    for (let i = 0, len = node.elements.length; i < len; i++) {
      const elem = node.elements[i]
      if (elem) {
        if (elem.type === 'SpreadElement') {
          // e.g. [ ...a ]
          return {
            unsupported: 'Unsupported spread operator in the Array Expression',
            path: formatCodePath(path),
          }
        }

        const result = extractValue(elem, path && [...path, `[${i}]`])
        if ('unsupported' in result) return result
        arr.push(result.value)
      } else {
        // e.g. [1, , 2]
        //         ^^
        arr.push(undefined)
      }
    }
    return { value: arr }
  } else if (isObjectExpression(node)) {
    // e.g. { a: 1, b: 2 }
    const obj: any = {}
    for (const prop of node.properties) {
      if (!isKeyValueProperty(prop)) {
        // e.g. { ...a }
        return {
          unsupported: 'Unsupported spread operator in the Object Expression',
          path: formatCodePath(path),
        }
      }

      let key
      if (prop.computed) {
        // e.g. { [a]: 1 }
        return {
          unsupported: `Unsupported key type "Computed" in the Object Expression`,
          path: formatCodePath(path),
        }
      } else if (isIdentifier(prop.key)) {
        // e.g. { a: 1, b: 2 }
        key = prop.key.name
      } else if (isStringLiteral(prop.key)) {
        // e.g. { "a": 1, "b": 2 }
        key = toV1String(prop.key.value)
      } else {
        return {
          unsupported: `Unsupported key type "${getV1NodeType(prop.key)}" in the Object Expression`,
          path: formatCodePath(path),
        }
      }

      const result = extractValue(prop.value, path && [...path, key])
      if ('unsupported' in result) return result
      obj[key] = result.value
    }

    return { value: obj }
  } else if (isTemplateLiteral(node)) {
    // e.g. `abc`
    if (node.expressions.length !== 0) {
      // TODO: should we add support for `${'e'}d${'g'}'e'`?
      return {
        unsupported: 'Unsupported template literal with expressions',
        path: formatCodePath(path),
      }
    }

    // When TemplateLiteral has 0 expressions, the length of quasis is always 1.
    // Because when parsing TemplateLiteral, the parser yields the first quasi,
    // then the first expression, then the next quasi, then the next expression, etc.,
    // until the last quasi.
    // Thus if there is no expression, the parser ends at the frst and also last quasis
    //
    // A "cooked" interpretation where backslashes have special meaning, while a
    // "raw" interpretation where backslashes do not have special meaning
    // https://exploringjs.com/impatient-js/ch_template-literals.html#template-strings-cooked-vs-raw
    const [{ value }] = node.quasis

    return {
      value: value.cooked === null ? value.raw : toV1String(value.cooked),
    }
  } else if (
    isTsSatisfiesExpression(node) ||
    isTsAsExpression(node) ||
    isTsTypeAssertion(node)
  ) {
    return extractValue(node.expression)
  } else {
    return {
      unsupported: `Unsupported node type "${getV1NodeType(node)}"`,
      path: formatCodePath(path),
    }
  }
}

/**
 * Extracts the value of an exported const variable named `exportedName`
 * (e.g. "export const config = { runtime: 'edge' }") from the ESTree AST of
 * SWC Next. The value must be one of (or returns unsupported):
 *   - string
 *   - boolean
 *   - number
 *   - null
 *   - undefined
 *   - array containing values listed in this list
 *   - object containing values listed in this list
 *
 * Returns null if the declaration is not found.
 * Returns { unsupported, path? } if the value contains unsupported nodes.
 */
export function extractExportedConstValue(
  module: Program | null,
  exportedName: string
): ExtractValueResult | null {
  if (!module) return null
  for (const moduleItem of module.body) {
    if (!isExportDeclaration(moduleItem)) {
      continue
    }

    const declaration = moduleItem.declaration!
    if (!isVariableDeclaration(declaration)) {
      continue
    }

    if (declaration.kind !== 'const') {
      continue
    }

    for (const decl of declaration.declarations) {
      if (isIdentifier(decl.id) && decl.id.name === exportedName && decl.init) {
        return extractValue(decl.init, [exportedName])
      }
    }
  }

  return null
}
