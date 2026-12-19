// The settings connection test is a version handshake only. Keep the
// approved connection open for the status banner until Disconnect or close.
import WebSocket from 'ws'
import { findActivePort, type AutoConnectEnv, type DiscoveredActivePort } from './autoconnect-port'

type Result = 'no_port' | 'connection_failed' | 'timeout' | 'not_allowed'

export class BrowserConnectionTest {
  private socket?: WebSocket
  private connected?: { port: DiscoveredActivePort; version: string }
  private problem?: Result
  private closed = false

  constructor(
    private readonly env: AutoConnectEnv,
    private readonly changed: () => void,
  ) {}

  async status() {
    const info = this.connected
    const discovered = info?.port ?? (await findActivePort(this.env))
    if (!info && (this.problem === 'no_port' ? discovered : !discovered)) this.problem = undefined
    return {
      connected: !!info,
      ...(discovered && { browser: discovered.browserName, port: discovered.port }),
      ...(info && { version: info.version }),
      ...(this.problem && { problem: this.problem }),
    }
  }

  disconnect(): void {
    const socket = this.socket
    this.socket = undefined
    this.connected = undefined
    this.problem = undefined
    socket?.terminate()
  }

  close(): void {
    this.closed = true
    this.disconnect()
  }

  async test(): Promise<void> {
    if (this.connected || this.closed) return
    this.disconnect()
    const port = await findActivePort(this.env)
    if (!port || this.closed) {
      this.problem = 'no_port'
      return
    }
    // The parser constructs ws://127.0.0.1 from an installed browser's
    // DevToolsActivePort. No address or method is taken from a UI message.
    const socket = new WebSocket(port.wsUrl, {
      followRedirects: false,
      maxPayload: 64 * 1024,
      perMessageDeflate: false,
    })
    this.socket = socket
    await new Promise<void>((resolve) => {
      let pending = true
      const settle = (error?: Result) => {
        if (!pending) return
        pending = false
        clearTimeout(timer)
        if (error && this.socket === socket) {
          this.disconnect()
          this.problem = error
        }
        resolve()
      }
      const timer = setTimeout(() => settle('timeout'), 30_000)
      socket.once('error', () => settle('connection_failed'))
      socket.once('close', () => {
        if (pending) settle('connection_failed')
        else if (this.socket === socket) {
          this.socket = undefined
          this.connected = undefined
          this.changed()
        }
      })
      socket.once('unexpected-response', (_, response) => {
        response.destroy()
        settle(response.statusCode === 403 ? 'not_allowed' : 'connection_failed')
      })
      socket.once('open', () => {
        if (this.socket === socket)
          socket.send(JSON.stringify({ id: 1, method: 'Browser.getVersion' }))
      })
      socket.on('message', (message) => {
        if (!pending || this.socket !== socket) return
        try {
          const data: unknown = JSON.parse(message.toString())
          if (!data || typeof data !== 'object' || !('id' in data) || data.id !== 1) return
          const result = 'result' in data && data.result
          const product =
            result && typeof result === 'object' && 'product' in result && result.product
          const match =
            typeof product === 'string' && /^[A-Za-z -]{1,40}\/([\d.]{1,40})$/.exec(product)
          if (!match) return settle('connection_failed')
          this.connected = { port, version: match[1]! }
          settle()
        } catch {
          settle('connection_failed')
        }
      })
    })
  }
}
