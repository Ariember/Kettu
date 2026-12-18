// Deterministic SHA-256 digest and canonical JSON serializer for MCP tool diffs.
// Uses code-point sorting (no localeCompare) and direct string serialization so
// own "__proto__" keys are preserved verbatim and never swallowed by plain objects.
import { createHash } from 'node:crypto'
import type { McpToolDefinition, McpToolDiff } from '@shared/mcp-insight'

export const DIFF_DIGEST_RE = /^[0-9a-f]{64}$/

function compareCodePoints(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0
}

function serializeValue(value: unknown, indent: number, depth: number, seen: Set<object>): string {
  if (value === null) return 'null'
  const kind = typeof value
  if (kind === 'boolean') return value ? 'true' : 'false'
  if (kind === 'number') return Number.isFinite(value) ? JSON.stringify(value) : 'null'
  if (kind === 'string') return JSON.stringify(value)
  if (kind !== 'object') return 'null'

  const obj = value as object
  if (seen.has(obj)) {
    throw new TypeError('Circular structure in MCP tool schema')
  }
  seen.add(obj)
  try {
    if (Array.isArray(obj)) {
      if (obj.length === 0) return '[]'
      const items = obj.map((item) => serializeValue(item, indent, depth + 1, seen))
      if (indent <= 0) return `[${items.join(',')}]`
      const pad = ' '.repeat(indent * (depth + 1))
      const closePad = ' '.repeat(indent * depth)
      return `[\n${items.map((item) => `${pad}${item}`).join(',\n')}\n${closePad}]`
    }

    const record = obj as Record<string, unknown>
    const keys = Object.keys(record).sort(compareCodePoints)
    const parts: string[] = []
    for (const key of keys) {
      const child = record[key]
      if (child === undefined || typeof child === 'function' || typeof child === 'symbol') {
        continue
      }
      const rendered = serializeValue(child, indent, depth + 1, seen)
      parts.push(
        indent > 0 ? `${JSON.stringify(key)}: ${rendered}` : `${JSON.stringify(key)}:${rendered}`,
      )
    }
    if (parts.length === 0) return '{}'
    if (indent <= 0) return `{${parts.join(',')}}`
    const pad = ' '.repeat(indent * (depth + 1))
    const closePad = ' '.repeat(indent * depth)
    return `{\n${parts.map((part) => `${pad}${part}`).join(',\n')}\n${closePad}}`
  } finally {
    seen.delete(obj)
  }
}

/** Deterministic canonical JSON string without localeCompare or plain-object key assignment. */
export function canonicalJsonString(value: unknown, indent = 0): string {
  return serializeValue(value, indent, 0, new Set())
}

function encodeDefinition(def: McpToolDefinition | null): string {
  if (def === null) return 'null'
  const name = JSON.stringify(def.name)
  const desc = def.description === undefined ? 'null' : JSON.stringify(def.description)
  const schema = def.inputSchema === undefined ? 'null' : canonicalJsonString(def.inputSchema)
  return `[${name},${desc},${schema}]`
}

/**
 * Computes the SHA-256 hex digest of the full MCP tool diff list, including tool names,
 * change kinds, descriptions, inputSchemas, and removed entries.
 */
export function toolDiffDigest(diffs: readonly McpToolDiff[]): string {
  const sorted = [...diffs].sort(
    (a, b) => compareCodePoints(a.name, b.name) || compareCodePoints(a.kind, b.kind),
  )
  const entries = sorted.map(
    (diff) =>
      `[${JSON.stringify(diff.name)},${JSON.stringify(diff.kind)},${encodeDefinition(diff.before)},${encodeDefinition(diff.after)}]`,
  )
  return createHash('sha256')
    .update(`[${entries.join(',')}]`)
    .digest('hex')
}
