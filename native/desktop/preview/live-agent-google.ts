// The agent host owns the OAuth process, authorization URL and isolated CLI home.
// GPUI receives a display origin and asks explicitly to open or copy the URL.
import { supportsModelProviders } from '@shared/agent-providers'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { validateMarketBrowserUrl } from './authorization-url'
import { googleSignIn } from './live-agent-signin'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export { googleSignIn, type WireGoogleSignIn } from './live-agent-signin'

interface Login {
  agentId: AgentId
  flow: number
  key: string
  url: string | null
  controller: AbortController
  starting?: Promise<{ url: string }>
  started: boolean
  cancelling?: Promise<void>
  busy: boolean
}

type Handoff = (url: string, signal: AbortSignal) => Promise<void>

export class GoogleAgentLogin {
  private active: Login | null = null
  private closed = false

  constructor(
    private readonly port: HostRequester,
    private readonly open: Handoff = async (url, signal) =>
      (await import('./live-market-calls')).openSystemBrowser(url, signal),
    private readonly copy: Handoff = async (url, signal) =>
      (await import('./live-account-sync')).copyTerminalLoginToClipboard(url, signal),
  ) {}

  private async validate(login: Login): Promise<void> {
    const { agentId, key } = login
    if (supportsModelProviders(harnessOf(agentId))) {
      const config = await this.port.request('agentProviders.get', { agentId })
      if (config.officialDisabled) throw new PreviewError('operation_restricted')
    }
    const status = (await this.port.request('agents.list', undefined)).find((a) => a.id === agentId)
    if (
      !status ||
      this.closed ||
      this.active !== login ||
      login.controller.signal.aborted ||
      googleSignIn(status)?.key !== key
    )
      throw new PreviewError('operation_restricted')
  }

  private async stop(login: Login): Promise<void> {
    if (login.cancelling) return login.cancelling
    if (this.active !== login) return
    const starting = !login.started
    login.controller.abort()
    login.url = null
    login.cancelling = (async () => {
      try {
        if (login.starting) {
          const params = { agentId: login.agentId }
          await this.port.request('agents.cancelAgyLogin', params)
          // Detection and isolated folder creation can finish after the first
          // cancellation. Wait before allowing a replacement for this agent.
          if (
            starting &&
            (await login.starting.then(
              () => true,
              () => false,
            ))
          ) {
            await this.port.request('agents.cancelAgyLogin', params)
          }
        }
      } catch {
        throw new PreviewError('cancel_failed')
      } finally {
        if (this.active === login) this.active = null
      }
    })()
    return login.cancelling
  }

  private async start(agentId: AgentId, flow: number, key: string) {
    if (this.active) throw new PreviewError('operation_restricted')
    const login: Login = {
      agentId,
      flow,
      key,
      controller: new AbortController(),
      url: null,
      busy: false,
      started: false,
    }
    this.active = login
    try {
      await this.validate(login)
      login.starting = this.port.request('agents.startAgyLogin', { agentId })
      const result = await login.starting
      if (login.controller.signal.aborted) throw new PreviewError('operation_restricted')
      login.started = true
      const url = validateMarketBrowserUrl(result.url)
      if (!url || new URL(url).origin !== 'https://accounts.google.com') {
        throw new PreviewError('operation_restricted')
      }
      login.url = url
      return { origin: new URL(url).origin }
    } catch (error) {
      await this.stop(login)
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  async handle(data: Record<string, unknown>): Promise<{ origin: string } | null> {
    const { agentId, op, flow } = data
    if (
      !isAgentId(agentId) ||
      harnessOf(agentId) !== 'antigravity' ||
      typeof flow !== 'number' ||
      !Number.isSafeInteger(flow) ||
      flow <= 0 ||
      this.closed
    )
      throw new PreviewError('invalid_request')
    const count = Object.keys(data).length
    if (op === 'start') {
      if (
        count !== 6 ||
        data.confirmed !== true ||
        typeof data.key !== 'string' ||
        !/^[a-f0-9]{64}$/.test(data.key)
      ) {
        throw new PreviewError('invalid_request')
      }
      return this.start(agentId, flow, data.key)
    }
    if (count !== (op === 'finish' ? 5 : 4)) throw new PreviewError('invalid_request')
    const login = this.active
    if (!login || login.agentId !== agentId || login.flow !== flow) {
      if (op === 'cancel') return null
      throw new PreviewError('operation_restricted')
    }
    if (op === 'cancel') {
      await this.stop(login)
      return null
    }
    if (login.busy || !login.url || login.controller.signal.aborted)
      throw new PreviewError('operation_restricted')
    const url = login.url
    login.busy = true
    try {
      await this.validate(login)
      const signal = AbortSignal.any([login.controller.signal, AbortSignal.timeout(10_000)])
      if (op === 'open') await this.open(url, signal)
      else if (op === 'copy') await this.copy(url, signal)
      else if (op === 'finish') {
        const code = data.code
        if (
          typeof code !== 'string' ||
          !code.trim() ||
          code.length > 8192 ||
          /[\p{Cc}\u202a-\u202e\u2066-\u2069]/u.test(code)
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.port.request('agents.finishAgyLogin', { agentId, code: code.trim() })
        login.url = null
        login.controller.abort()
        if (this.active === login) this.active = null
      } else throw new PreviewError('invalid_request')
      return null
    } catch (error) {
      if (error instanceof PreviewError) throw error
      // The CLI may echo the callback in its diagnostics. Never forward that text.
      throw new PreviewError('request_failed')
    } finally {
      login.busy = false
    }
  }

  async close(): Promise<void> {
    this.closed = true
    if (this.active) await this.stop(this.active)
  }
}
