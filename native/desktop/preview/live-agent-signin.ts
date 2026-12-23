// Keep the harness's command, method ID and delegated browser URL on the host.
// The UI selects a previously advertised method. Re-read it immediately before
// use so a changed account folder or executable requires a fresh selection.
import { createHmac, randomBytes } from 'node:crypto'
import type { AgentAuthMethod, AgentProvider, AgentStatus, HostEvent } from '@shared/agent-host'
import { supportsModelProviders } from '@shared/agent-providers'
import { harnessOf, isAgentId, signsInWithKeyOnly, type AgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import { orderSignInMethods, resolveSignInRecovery } from '@shared/sign-in-recovery'
import { validateMarketBrowserUrl } from './authorization-url'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

const signInKey = randomBytes(32)

function methodKey(status: AgentStatus, method: AgentAuthMethod): string {
  return createHmac('sha256', signInKey)
    .update(
      JSON.stringify([
        status.id,
        status.name,
        status.version,
        method.id,
        method.type,
        method.name,
        method.command,
        method.delegated,
        status.signIn,
        status.account?.email,
        status.configDir?.runs,
        status.binaryOverride,
        status.binaryCommand,
        status.isolation?.mode,
        status.isolation?.sharedConfig,
      ]),
    )
    .digest('hex')
}

function label(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const clean = redactLogText(value)
    .replace(/https?:\/\/\S+/gi, '')
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]/gu, ' ')
    .trim()
  return clean ? clean.slice(0, 200) : null
}

function available(status: AgentStatus): boolean {
  return (
    isAgentId(status.id) &&
    harnessOf(status.id) !== 'fake-agent' &&
    (!status.harnessId || status.harnessId === harnessOf(status.id)) &&
    status.registered !== false &&
    !status.disabled &&
    !status.uninstalled &&
    !status.hidden
  )
}

export interface WireSignIn {
  kind: AgentAuthMethod['type']
  name: string
  description: string | null
  key: string | null
  variables: { name: string; set: boolean; optional: boolean }[]
}

function usable(method: AgentAuthMethod): boolean {
  if (!method.id || !label(method.name)) return false
  if (method.type === 'agent') return true
  if (method.type === 'env') return Boolean(method.envVars?.length)
  return (
    method.type === 'terminal' &&
    typeof method.command === 'string' &&
    method.command.trim().length > 0 &&
    method.command.length <= 16_384 &&
    !/[\p{Cc}\u202a-\u202e\u2066-\u2069]/u.test(method.command) &&
    redactLogText(method.command) === method.command
  )
}

export function signInMethods(status: AgentStatus): WireSignIn[] {
  if (!available(status)) return []
  const ordered = orderSignInMethods(status.authMethods ?? [], { remote: false, wsl: false })
  return ordered.filter(usable).map((method) => ({
    kind: method.type,
    name: label(method.name)!,
    description: label(method.description),
    key: method.type === 'env' ? null : methodKey(status, method),
    variables:
      method.type === 'env'
        ? (method.envVars ?? [])
            .filter(({ name }) => /^[A-Za-z_][A-Za-z0-9_]{0,127}$/.test(name))
            .map(({ name, set, optional }) => ({
              name,
              set: set === true,
              optional: optional === true,
            }))
        : [],
  }))
}

function providerMethod(provider: AgentProvider): AgentAuthMethod | null {
  if (!provider.id || !provider.loginCommand) return null
  const candidate: AgentAuthMethod = {
    type: 'terminal',
    id: `provider:${provider.id}`,
    name: provider.name || provider.id,
    command: provider.loginCommand,
  }
  return usable(candidate) ? candidate : null
}

function providerMethods(status: AgentStatus): AgentAuthMethod[] {
  if (!available(status)) return []
  return (status.providers ?? [])
    .map(providerMethod)
    .filter((method): method is AgentAuthMethod => method !== null)
}

/** Host-bound HMAC key for an agent provider's terminal login command, or null if absent/unsafe. */
export function providerTerminalKey(status: AgentStatus, provider: AgentProvider): string | null {
  if (!available(status)) return null
  const method = providerMethod(provider)
  return method ? methodKey(status, method) : null
}

/** Resolves a host-held provider login command immediately before launching a terminal. */
export async function resolveProviderTerminalSignIn(
  port: HostRequester,
  value: unknown,
): Promise<string> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new PreviewError('invalid_request')
  }
  const request = value as Record<string, unknown>
  if (
    !isAgentId(request.agentId) ||
    typeof request.providerId !== 'string' ||
    !request.providerId ||
    request.providerId.length > 128 ||
    typeof request.key !== 'string' ||
    !/^[0-9a-f]{64}$/.test(request.key) ||
    request.confirmed !== true
  ) {
    throw new PreviewError('invalid_request')
  }
  const current = (await port.request('agents.list', undefined)).find(
    (item) => item.id === request.agentId,
  )
  if (!current || !available(current)) throw new PreviewError('agent_unavailable')
  const provider = current.providers?.find((entry) => entry.id === request.providerId)
  const method = provider ? providerMethod(provider) : null
  if (!method || methodKey(current, method) !== request.key) {
    throw new PreviewError('operation_restricted')
  }
  return method.command!
}

export interface WirePostClearAction {
  kind: 'authenticate' | 'terminal' | 'choose'
  key: string | null
}

/**
 * Clears expired local credentials for an agent that explicitly supports recovery cleanup,
 * returning the host-signed post-clear sign-in step matching upstream `resolveSignInRecovery`.
 */
export async function clearAgentCredentials(
  port: HostRequester,
  agentId: AgentId,
): Promise<{ postClearAction: WirePostClearAction }> {
  const current = (await port.request('agents.list', undefined)).find((item) => item.id === agentId)
  if (!current || !available(current)) throw new PreviewError('agent_unavailable')
  const ordered = orderSignInMethods(current.authMethods ?? [], { remote: false, wsl: false })
  const recovery = resolveSignInRecovery({
    status: current,
    methods: ordered,
    remote: false,
    canRunTerminal: true,
    keyOnly: signsInWithKeyOnly(current.id),
    modelProviders: current.modelProviders !== undefined,
  })
  if (!recovery.canClearCredentials) throw new PreviewError('operation_restricted')
  await port.request('agents.clearCredentials', { agentId })
  const refreshed =
    (await port.request('agents.list', undefined)).find((item) => item.id === agentId) ?? current
  const postClear = recovery.postClearAction
  if (postClear.kind === 'authenticate') {
    const methodId = postClear.method.id
    const target = (refreshed.authMethods ?? []).find(
      (m) => m.type === 'agent' && m.id === methodId && usable(m),
    )
    return {
      postClearAction: {
        kind: target ? 'authenticate' : 'choose',
        key: target ? methodKey(refreshed, target) : null,
      },
    }
  }
  if (postClear.kind === 'terminal') {
    const methodId = postClear.method.id
    const target = (refreshed.authMethods ?? []).find(
      (m) => m.type === 'terminal' && m.id === methodId && usable(m),
    )
    return {
      postClearAction: {
        kind: target ? 'terminal' : 'choose',
        key: target ? methodKey(refreshed, target) : null,
      },
    }
  }
  return { postClearAction: { kind: 'choose', key: null } }
}

// Antigravity uses a distinct piped OAuth session. Only the fallback selected by
// the user may cross into the terminal service, and only as a host-resolved key.
const googleMethod: AgentAuthMethod = { type: 'agent', id: 'google', name: 'Google' }
const shells = ['powershell', 'cmd', 'posix'] as const

export interface WireGoogleSignIn {
  key: string | null
  minimum: string | null
  fallback: Partial<Record<(typeof shells)[number], string>>
}

function googleTerminals(status: AgentStatus): AgentAuthMethod[] {
  if (harnessOf(status.id) !== 'antigravity' || !status.isolation) return []
  if (
    status.id !== 'antigravity' &&
    (!status.isolation.supported || status.isolation.mode !== 'file')
  )
    return []
  return shells
    .map((shell): AgentAuthMethod => ({
      type: 'terminal',
      id: 'google-' + shell,
      name: shell,
      command: status.isolation?.loginCommands?.[shell],
    }))
    .filter(usable)
}

export function googleSignIn(status: AgentStatus): WireGoogleSignIn | null {
  if (!available(status) || harnessOf(status.id) !== 'antigravity') return null
  const supported =
    status.id === 'antigravity' ||
    (status.isolation?.supported === true && status.isolation.mode === 'file')
  return {
    key: supported ? methodKey(status, googleMethod) : null,
    minimum: label(status.isolation?.minVersion),
    fallback: supported
      ? Object.fromEntries(
          googleTerminals(status).map((method) => [method.name, methodKey(status, method)]),
        )
      : {},
  }
}

async function resolveMethod(
  port: HostRequester,
  agentId: AgentId,
  key: unknown,
  type: 'agent' | 'terminal',
): Promise<AgentAuthMethod> {
  if (!isAgentId(agentId) || typeof key !== 'string' || !/^[0-9a-f]{64}$/.test(key)) {
    throw new PreviewError('invalid_request')
  }
  const current = (await port.request('agents.list', undefined)).find((item) => item.id === agentId)
  if (!current || !available(current)) throw new PreviewError('agent_unavailable')
  // Native harness provider terminal logins carry a distinct host-bound HMAC key
  // (`provider:<id>`) and are resolved independently of Kettu's model-provider gateway.
  if (type === 'terminal') {
    const providerLogin = providerMethods(current).find((m) => methodKey(current, m) === key)
    if (providerLogin) return providerLogin
  }
  if (supportsModelProviders(harnessOf(agentId))) {
    const config = await port.request('agentProviders.get', { agentId })
    if (config.officialDisabled) throw new PreviewError('operation_restricted')
  }
  const methods =
    harnessOf(current.id) === 'antigravity' ? googleTerminals(current) : (current.authMethods ?? [])
  const method = methods.find((m) => m.type === type && usable(m) && methodKey(current, m) === key)
  if (!method) throw new PreviewError('operation_restricted')
  return method
}

export async function resolveTerminalSignIn(port: HostRequester, value: unknown): Promise<string> {
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw new PreviewError('invalid_request')
  const request = value as Record<string, unknown>
  if (
    Object.keys(request).length !== 3 ||
    request.confirmed !== true ||
    !isAgentId(request.agentId) ||
    !Object.hasOwn(request, 'key')
  )
    throw new PreviewError('invalid_request')
  const method = await resolveMethod(port, request.agentId, request.key, 'terminal')
  return method.command!
}

type Pending = {
  agentId: AgentId
  delegated: boolean
  opening: Promise<void> | null
  started: boolean
  cancelled: boolean
  cancelFailed: boolean
  controller: AbortController
}

export class AgentSignIn {
  private active: Pending | null = null
  private closed = false

  constructor(
    private readonly port: HostRequester,
    private readonly open: (url: string, signal: AbortSignal) => Promise<void> = async (
      url,
      signal,
    ) => (await import('./live-market-calls')).openSystemBrowser(url, signal),
  ) {}

  receive(event: HostEvent): void {
    const current = this.active
    if (
      !current ||
      event.type !== 'agents.signInLink' ||
      event.agentId !== current.agentId ||
      !current.delegated ||
      current.opening ||
      current.controller.signal.aborted
    )
      return
    const url = validateMarketBrowserUrl(event.url)
    current.opening = this.openPage(current, url)
  }

  private async openPage(current: Pending, url: string | null): Promise<void> {
    try {
      if (!url) throw new PreviewError('operation_restricted')
      await this.open(url, current.controller.signal)
    } catch {
      // Rejecting a handoff must also release the host's pending sign-in.
      if (!current.controller.signal.aborted && this.active === current) {
        try {
          await this.port.request('agents.cancelSignIn', { agentId: current.agentId })
        } catch {
          current.cancelFailed = true
        } finally {
          current.controller.abort()
        }
      }
    }
  }

  async start(agentId: AgentId, key: unknown): Promise<void> {
    if (this.closed || this.active) throw new PreviewError('operation_restricted')
    const current: Pending = {
      agentId,
      delegated: false,
      opening: null,
      controller: new AbortController(),
      started: false,
      cancelled: false,
      cancelFailed: false,
    }
    this.active = current
    try {
      const stopped = new Promise<never>((_, reject) => {
        current.controller.signal.addEventListener(
          'abort',
          () => reject(new PreviewError('request_failed')),
          { once: true },
        )
      })
      const method = await Promise.race([resolveMethod(this.port, agentId, key, 'agent'), stopped])
      if (current.controller.signal.aborted || this.closed) throw new PreviewError('request_failed')
      current.delegated = method.delegated === true
      current.started = true
      await Promise.race([
        this.port.request('agents.authenticate', { agentId, methodId: method.id }),
        stopped,
      ])
      await current.opening
      if (current.controller.signal.aborted) throw new PreviewError('request_failed')
    } catch (error) {
      if (current.cancelled) return
      if (current.cancelFailed) throw new PreviewError('cancel_failed')
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    } finally {
      current.controller.abort()
      this.active = null
    }
  }

  async cancel(agentId: AgentId): Promise<void> {
    if (!this.active || this.active.agentId !== agentId)
      throw new PreviewError('operation_restricted')
    const started = this.active.started
    this.active.cancelled = true
    this.active.controller.abort()
    if (started) await this.port.request('agents.cancelSignIn', { agentId })
  }

  async close(): Promise<void> {
    this.closed = true
    if (this.active) await this.cancel(this.active.agentId)
  }
}
