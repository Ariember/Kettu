import { serverName } from '@shared/marketplace'
import { hostKernel } from '../native-kernel'
import {
  configuredMcp,
  materializeNativeServers,
  McpConfigError,
  type ConfiguredMcp,
} from './mcp-config'

function invalid(): never {
  throw new Error('Enter a URL, a command, or an MCP configuration.')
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
    default:
      return invalid()
  }
}
