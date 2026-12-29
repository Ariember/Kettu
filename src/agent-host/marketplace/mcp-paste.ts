import { serverName } from '@shared/marketplace'
import { hostKernel } from '../native-kernel'
import {
  configuredMcp,
  materializeNativeServers,
  McpConfigError,
  type ConfiguredMcp,
} from './mcp-config'
import { parseServerJson } from './server-json'

const MAX_SERVER_JSON_ENTRIES = 100

function invalid(): never {
  throw new Error('Enter a URL, a command, or an MCP configuration.')
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function looksLikeServerJson(raw: Record<string, unknown>): boolean {
  return (
    typeof raw.name === 'string' ||
    typeof raw.version === 'string' ||
    Array.isArray(raw.packages) ||
    Array.isArray(raw.remotes)
  )
}

function parseServerJsonPaste(input: string): ConfiguredMcp[] | null {
  const trimmed = input.trim()
  if (!trimmed.startsWith('{')) return null
  let raw: unknown
  try {
    raw = JSON.parse(trimmed)
  } catch {
    return null
  }
  if (!isRecord(raw) || 'mcpServers' in raw) return null
  if (Array.isArray(raw.servers)) {
    if (raw.servers.length === 0 || raw.servers.length > MAX_SERVER_JSON_ENTRIES) return null
    const out: ConfiguredMcp[] = []
    for (const entry of raw.servers) {
      const parsed = parseServerJson(entry)
      if (!parsed.ok) throw new Error(parsed.problem)
      out.push(parsed.configured)
    }
    return out
  }
  if (!looksLikeServerJson(raw)) return null
  const parsed = parseServerJson(raw)
  if (!parsed.ok) throw new Error(parsed.problem)
  return [parsed.configured]
}

export function parseMcpPaste(input: string): ConfiguredMcp[] {
  const source = { path: '' }
  const result = hostKernel().parseMcpPasteNative(input)
  switch (result.kind) {
    case 'url': {
      const text = result.url ?? ''
      let url: URL
      try {
        url = new URL(text)
      } catch {
        return invalid()
      }
      return [
        configuredMcp(serverName(url.hostname.split('.')[0] ?? '', []), { url: text }, source, {
          emptyAsLiteral: false,
        }) ?? invalid(),
      ]
    }
    case 'servers': {
      const { servers } = materializeNativeServers(result.servers ?? [], source, { strict: true })
      if (servers.length === 0) return invalid()
      return servers
    }
    case 'invalid-server':
      throw new McpConfigError('invalid-server')
    default: {
      const registryServers = parseServerJsonPaste(input)
      if (registryServers) return registryServers
      return invalid()
    }
  }
}
