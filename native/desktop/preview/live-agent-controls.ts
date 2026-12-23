// Real agent-host controls for GPUI Settings > Agents and proxy diagnostics.
// Designed to be instantiated and delegated to from LiveSettings without
// editing shared routing directly; keeps secrets, raw host errors, and
// arbitrary commands strictly off the wire.
import { homedir } from 'node:os'
import {
  MAX_PINNED_MODELS,
  type AgentProviderAction,
  type AgentStatus,
  type ClaudeSettingChange,
  type CodebuddySiteChange,
} from '@shared/agent-host'
import {
  CODEBUDDY_SITES,
  PROMPT_CACHE_TTLS,
  harnessOf,
  isAgentId,
  isHarnessId,
  isRetiredHarness,
  signsInWithKeyOnly,
  takesClaudeSettings,
  takesCodebuddySettings,
  type AgentId,
  type CodebuddySite,
  type HarnessId,
  type PromptCacheTtl,
} from '@shared/agents'
import { compactSpec, inCompactRange } from '@shared/auto-compact'
import { redactLogText } from '@shared/log/process-log'
import {
  healthyProxyStatus,
  type ProxyHealthStatus,
  type ProxyTestParams,
} from '@shared/proxy-health'
import { REPORT_ORIGINS, type ReportOrigin } from '@shared/report'
import { withHostSettings, type HostSettingsPart } from '@shared/remote/host-admin'
import { DEFAULT_SETTINGS, type SettingsFile } from '@shared/settings'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import {
  validateAgentProgramPath,
  withClearedAgentBinary,
  withSelectedAgentBinary,
} from './live-developer-tools'
import {
  clearAgentCredentials,
  resolveProviderTerminalSignIn,
  type WirePostClearAction,
} from './live-agent-signin'
import { revealLocalPath } from './live-file-actions'
import {
  buildAgentsOverview,
  findActiveAgentStatus,
  findHarnessTaskStatus,
  foundHarnessProgram,
  isUnsupportedPortError,
  mapAgentHostError,
  projectAgentPanel,
  projectClaudeSettings,
  projectCodebuddySettings,
  projectDraftReport,
  projectHarnessProgram,
  projectImportableSessions,
  projectProxyHealth,
  projectProxyTestResult,
  type WireAgentPanel,
  type WireAgentSessionsPage,
  type WireAgentsOverview,
  type WireClaudeSettingsState,
  type WireCodebuddySettingsState,
  type WireDraftReport,
  type WireHarnessProgram,
  type WireProxyHealth,
  type WireProxyTestResult,
} from './live-settings-agents'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export const AGENT_CONTROL_ACTIONS = [
  'proxyStatus',
  'proxyTest',
  'agentPanel',
  'agentClearCredentials',
  'agentCheckSharedAccount',
  'agentProviderAction',
  'agentProviderSignIn',
  'agentSpendReset',
  'agentClaudeSettings',
  'agentSetClaudeSetting',
  'agentCodebuddySettings',
  'agentSetCodebuddySite',
  'agentListSessions',
  'agentPinModel',
  'agentReorderPinnedModels',
  'agentReorderAgents',
  'agentDraftReport',
  'agentRevealPlace',
  'agentSetEnv',
  'agentSetPiPermissionModes',
  'agentProgram',
  'agentSetBinary',
  'agentResetBinary',
  'agentUseFoundBinary',
] as const

export type AgentControlAction = (typeof AGENT_CONTROL_ACTIONS)[number]

export function isAgentControlAction(action: unknown): action is AgentControlAction {
  return typeof action === 'string' && (AGENT_CONTROL_ACTIONS as readonly string[]).includes(action)
}

export interface AgentControlsSettings {
  snapshot(): SettingsFile
  mutate(update: (current: SettingsFile) => SettingsFile, notify?: boolean): Promise<void>
}

export interface AgentControlsOptions {
  /** Optional terminal launcher callback for `agentProviderSignIn`; when omitted, `mode: 'terminal'` throws `unsupported_op` (GPUI terminal sign-in launches via `live-terminal.ts` + `resolveTerminalSignIn`). */
  launchProviderTerminal?: (agentId: AgentId, command: string, providerId: string) => Promise<void>
  /** Optional clipboard writer override for `agentProviderSignIn` with `mode: 'copy'`. */
  copyProviderCommand?: (command: string, signal: AbortSignal) => Promise<void>
  /** Optional local file manager reveal override for `agentRevealPlace` tests. */
  revealPlace?: (target: string, isDirectory: boolean, signal: AbortSignal) => Promise<boolean>
  /** Host-side MarketKeys adapter matching upstream `marketplace.setAgentEnv`. */
  setAgentEnv?: (agentId: string, variable: string, value: string | null) => Promise<void>
}

function asAgentId(value: unknown): AgentId {
  if (!isAgentId(value) || harnessOf(value) === 'fake-agent') {
    throw new PreviewError('invalid_request')
  }
  return value
}

function asHarnessId(value: unknown): HarnessId {
  if (!isHarnessId(value) || isRetiredHarness(value) || value === 'fake-agent') {
    throw new PreviewError('invalid_request')
  }
  return value
}

/** Paired-host admin bridge interface for remote agent binary selection and reset. */
export interface PairedHostBinaryPort {
  get(): Promise<HostSettingsPart>
  setAgentBinary(harnessId: HarnessId, path: string): Promise<HostSettingsPart>
  update(patch: {
    agents: Partial<Record<HarnessId, { binaryPath: null }>>
  }): Promise<HostSettingsPart>
}

function findPairedHarnessStatus(
  statuses: readonly AgentStatus[],
  id: HarnessId,
): AgentStatus | null {
  return (
    findHarnessTaskStatus(statuses, id) ??
    statuses.find((s) => s.harnessId === id && s.id === id && !s.uninstalled) ??
    statuses.find((s) => s.harnessId === id && !s.uninstalled) ??
    null
  )
}

export async function readPairedHarnessProgram(
  port: HostRequester,
  admin: Pick<PairedHostBinaryPort, 'get'>,
  harnessId: unknown,
): Promise<WireHarnessProgram> {
  const id = asHarnessId(harnessId)
  const [statuses, part] = await Promise.all([port.request('agents.list', undefined), admin.get()])
  const status = findPairedHarnessStatus(statuses, id)
  if (!status) throw new PreviewError('not_found')
  return projectHarnessProgram(status, withHostSettings(DEFAULT_SETTINGS, part))
}

export async function setPairedHarnessBinary(
  port: HostRequester,
  admin: Pick<PairedHostBinaryPort, 'setAgentBinary'>,
  harnessId: unknown,
  rawPath: unknown,
): Promise<WireHarnessProgram> {
  const id = asHarnessId(harnessId)
  if (
    typeof rawPath !== 'string' ||
    rawPath.trim().length === 0 ||
    rawPath.length > 32_767 ||
    /[\p{Cc}\ud800-\udfff]/u.test(rawPath)
  ) {
    throw new PreviewError('invalid_path')
  }
  const part = await admin.setAgentBinary(id, rawPath)
  const statuses = await port.request('agents.list', undefined)
  const status = findPairedHarnessStatus(statuses, id)
  if (!status) throw new PreviewError('not_found')
  return projectHarnessProgram(status, withHostSettings(DEFAULT_SETTINGS, part))
}

export async function resetPairedHarnessBinary(
  port: HostRequester,
  admin: Pick<PairedHostBinaryPort, 'update'>,
  harnessId: unknown,
): Promise<WireHarnessProgram> {
  const id = asHarnessId(harnessId)
  const part = await admin.update({ agents: { [id]: { binaryPath: null } } })
  const statuses = await port.request('agents.list', undefined)
  const status = findPairedHarnessStatus(statuses, id)
  if (!status) throw new PreviewError('not_found')
  return projectHarnessProgram(status, withHostSettings(DEFAULT_SETTINGS, part))
}

export async function useFoundPairedHarnessBinary(
  port: HostRequester,
  admin: Pick<PairedHostBinaryPort, 'setAgentBinary'>,
  harnessId: unknown,
  expectedPath: unknown,
): Promise<WireHarnessProgram> {
  const id = asHarnessId(harnessId)
  if (typeof expectedPath !== 'string' || expectedPath.trim().length === 0) {
    throw new PreviewError('invalid_path')
  }
  const statuses = await port.request('agents.list', undefined)
  const status = findPairedHarnessStatus(statuses, id)
  if (!status) throw new PreviewError('not_found')
  const found = foundHarnessProgram(status)
  if (found === null || found !== expectedPath) {
    throw new PreviewError('conflict')
  }
  const part = await admin.setAgentBinary(id, found)
  const nextStatuses = await port.request('agents.list', undefined)
  const nextStatus = findPairedHarnessStatus(nextStatuses, id)
  if (!nextStatus) throw new PreviewError('not_found')
  return projectHarnessProgram(nextStatus, withHostSettings(DEFAULT_SETTINGS, part))
}

function asNonEmptyString(value: unknown, maxLen: number, allowWhitespace = true): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (
    !trimmed ||
    trimmed.length > maxLen ||
    /[\p{Cc}\ud800-\udfff]/u.test(trimmed) ||
    (!allowWhitespace && /\s/.test(trimmed))
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function safeShortText(value: unknown, maxChars: number): string | null {
  if (typeof value !== 'string') return null
  const clean = redactLogText(value)
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]+/gu, ' ')
    .trim()
  if (!clean) return null
  return clean.length > maxChars ? clean.slice(0, maxChars).trimEnd() : clean
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: readonly string[]): void {
  for (const key of Object.keys(data)) {
    if (!allowed.includes(key)) throw new PreviewError('unexpected_field')
  }
}

export class LiveAgentControls {
  constructor(
    private readonly port: HostRequester,
    private readonly settings: AgentControlsSettings,
    private readonly options: AgentControlsOptions = {},
  ) {}

  private async activeStatus(agentId: AgentId): Promise<{
    statuses: AgentStatus[]
    status: AgentStatus
  }> {
    const statuses = await this.port.request('agents.list', undefined)
    const status = findActiveAgentStatus(statuses, agentId)
    if (!status) throw new PreviewError('agent_unavailable')
    return { statuses, status }
  }

  private async readProxyHealth(): Promise<ProxyHealthStatus | null> {
    try {
      return await this.port.request('proxy.status', undefined)
    } catch (error) {
      if (isUnsupportedPortError(error)) return null
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async proxyStatus(data: Record<string, unknown>): Promise<WireProxyHealth> {
    checkAllowedKeys(data, ['action'])
    const raw = await this.readProxyHealth()
    return projectProxyHealth(raw ?? healthyProxyStatus())!
  }

  async proxyTest(data: Record<string, unknown>): Promise<WireProxyTestResult> {
    checkAllowedKeys(data, ['action', 'agentId', 'url'])
    const params: ProxyTestParams = {}
    if (data.agentId !== undefined && data.agentId !== null) {
      params.agentId = asAgentId(data.agentId)
    }
    if (data.url !== undefined && data.url !== null) {
      if (
        typeof data.url !== 'string' ||
        data.url.length > 4096 ||
        /[\p{Cc}\ud800-\udfff]/u.test(data.url)
      ) {
        throw new PreviewError('invalid_request')
      }
      const trimmed = data.url.trim()
      if (trimmed) params.url = trimmed
    }
    try {
      const result = await this.port.request('proxy.test', params)
      return projectProxyTestResult(result)
    } catch (error) {
      // Never forward a proxy error containing user-entered credentials.
      if (isUnsupportedPortError(error)) throw new PreviewError('unsupported_op')
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async agentPanel(data: Record<string, unknown>): Promise<WireAgentPanel> {
    checkAllowedKeys(data, ['action', 'agentId'])
    const agentId = asAgentId(data.agentId)
    const [{ status }, proxyHealth] = await Promise.all([
      this.activeStatus(agentId),
      this.readProxyHealth().catch(() => null),
    ])
    return projectAgentPanel(status, this.settings.snapshot(), proxyHealth)
  }

  async clearCredentials(data: Record<string, unknown>): Promise<{
    agentId: AgentId
    postClearAction: WirePostClearAction
    overview: WireAgentsOverview
    panel: WireAgentPanel
  }> {
    checkAllowedKeys(data, ['action', 'agentId'])
    const agentId = asAgentId(data.agentId)
    let postClearAction: WirePostClearAction
    try {
      const cleared = await clearAgentCredentials(this.port, agentId)
      postClearAction = cleared.postClearAction
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
    const [statuses, proxyHealth] = await Promise.all([
      this.port.request('agents.list', undefined),
      this.readProxyHealth().catch(() => null),
    ])
    const settings = this.settings.snapshot()
    const overview = await buildAgentsOverview(this.port, settings, { statuses })
    const status = findActiveAgentStatus(statuses, agentId)
    if (!status) throw new PreviewError('agent_unavailable')
    return {
      agentId,
      postClearAction,
      overview,
      panel: projectAgentPanel(status, settings, proxyHealth),
    }
  }

  async checkSharedAccount(data: Record<string, unknown>): Promise<{
    agentId: AgentId
    account: string | null
    overview?: WireAgentsOverview
  }> {
    checkAllowedKeys(data, ['action', 'agentId', 'accept'])
    const agentId = asAgentId(data.agentId)
    await this.activeStatus(agentId)
    let accept: string | undefined
    if (data.accept !== undefined) {
      accept = asNonEmptyString(data.accept, 254)
    }
    try {
      const result = await this.port.request(
        'agents.checkSharedAccount',
        accept !== undefined ? { agentId, accept } : { agentId },
      )
      const account = safeShortText(result.account, 160)
      if (accept !== undefined) {
        const overview = await buildAgentsOverview(this.port, this.settings.snapshot())
        return { agentId, account, overview }
      }
      return { agentId, account }
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async providerAction(data: Record<string, unknown>): Promise<{
    agentId: AgentId
    overview: WireAgentsOverview
    panel: WireAgentPanel
  }> {
    checkAllowedKeys(data, ['action', 'agentId', 'providerId', 'op', 'credentialId', 'key'])
    const agentId = asAgentId(data.agentId)
    const providerId = asNonEmptyString(data.providerId, 128, false)
    const op = data.op
    if (op !== 'logout' && op !== 'activate' && op !== 'set-key') {
      throw new PreviewError('invalid_request')
    }
    const { status } = await this.activeStatus(agentId)
    const provider = status.providers?.find((entry) => entry.id === providerId)
    if (!provider) throw new PreviewError('not_found')

    let payload: AgentProviderAction
    if (op === 'set-key') {
      if (!provider.methods.some((m) => m.type === 'key')) {
        throw new PreviewError('operation_restricted')
      }
      const key = asNonEmptyString(data.key, 4096, false)
      payload = { agentId, providerId, action: 'set-key', key }
    } else {
      const credentialId = asNonEmptyString(data.credentialId, 256)
      const hasCredential = provider.accounts.some((acc) => acc.id === credentialId)
      if (!hasCredential) throw new PreviewError('not_found')
      payload = { agentId, providerId, action: op, credentialId }
    }

    try {
      await this.port.request('agents.providerAction', payload)
    } catch (error) {
      // Never forward a harness error when submitting an API key.
      if (op === 'set-key') throw new PreviewError('request_failed')
      throw mapAgentHostError(error, 'request_failed')
    }

    const [statuses, proxyHealth] = await Promise.all([
      this.port.request('agents.list', undefined),
      this.readProxyHealth().catch(() => null),
    ])
    const settings = this.settings.snapshot()
    const overview = await buildAgentsOverview(this.port, settings, { statuses })
    const nextStatus = findActiveAgentStatus(statuses, agentId)
    if (!nextStatus) throw new PreviewError('agent_unavailable')
    return {
      agentId,
      overview,
      panel: projectAgentPanel(nextStatus, settings, proxyHealth),
    }
  }

  async providerSignIn(data: Record<string, unknown>): Promise<{ mode: 'copy' } | null> {
    checkAllowedKeys(data, ['action', 'agentId', 'providerId', 'key', 'confirmed', 'mode'])
    const agentId = asAgentId(data.agentId)
    const providerId = asNonEmptyString(data.providerId, 128, false)
    const mode = data.mode === undefined ? 'terminal' : data.mode
    if (mode !== 'terminal' && mode !== 'copy') {
      throw new PreviewError('invalid_request')
    }
    const command = await resolveProviderTerminalSignIn(this.port, {
      agentId,
      providerId,
      key: data.key,
      confirmed: data.confirmed,
    })
    if (mode === 'copy') {
      const copy =
        this.options.copyProviderCommand ??
        (async (cmd: string, signal: AbortSignal) => {
          const { copyTerminalLoginToClipboard } = await import('./live-account-sync')
          await copyTerminalLoginToClipboard(cmd, signal)
        })
      await copy(command, AbortSignal.timeout(10_000))
      return { mode: 'copy' }
    }
    if (!this.options.launchProviderTerminal) {
      throw new PreviewError('unsupported_op')
    }
    await this.options.launchProviderTerminal(agentId, command, providerId)
    return null
  }

  async spendReset(data: Record<string, unknown>): Promise<{
    agentId: AgentId
    code: 'reset' | 'nothing_to_reset' | 'no_credit' | 'already_redeemed'
    overview: WireAgentsOverview
    panel: WireAgentPanel
  }> {
    checkAllowedKeys(data, ['action', 'agentId', 'creditId', 'requestId', 'confirmed'])
    if (data.confirmed !== true) throw new PreviewError('invalid_request')
    const agentId = asAgentId(data.agentId)
    const creditId = asNonEmptyString(data.creditId, 128, false)
    const requestId = asNonEmptyString(data.requestId, 128, false)
    const { status } = await this.activeStatus(agentId)
    if (status.disabled) throw new PreviewError('operation_restricted')
    const validCredit = status.resets?.each?.some((entry) => entry.id === creditId) ?? false
    if (!validCredit) throw new PreviewError('conflict')

    let code: 'reset' | 'nothing_to_reset' | 'no_credit' | 'already_redeemed'
    try {
      const answer = await this.port.request('agents.spendReset', { agentId, creditId, requestId })
      code = answer.code
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
    if (code === 'reset') {
      await this.port.request('agents.refreshLimits', { agentId, force: true }).catch(() => {})
    }
    const [statuses, proxyHealth] = await Promise.all([
      this.port.request('agents.list', undefined),
      this.readProxyHealth().catch(() => null),
    ])
    const settings = this.settings.snapshot()
    const overview = await buildAgentsOverview(this.port, settings, { statuses })
    const nextStatus = findActiveAgentStatus(statuses, agentId)
    if (!nextStatus) throw new PreviewError('agent_unavailable')
    return {
      agentId,
      code,
      overview,
      panel: projectAgentPanel(nextStatus, settings, proxyHealth),
    }
  }

  async claudeSettings(data: Record<string, unknown>): Promise<WireClaudeSettingsState> {
    checkAllowedKeys(data, ['action', 'agentId'])
    const agentId = asAgentId(data.agentId)
    if (!takesClaudeSettings(agentId)) {
      return {
        agentId,
        status: 'unsupported',
        promptCacheTtl: null,
        defaultWindow: null,
        compact: [],
      }
    }
    try {
      const settings = await this.port.request('agents.claudeSettings', { agentId })
      return projectClaudeSettings(agentId, settings)
    } catch (error) {
      if (isUnsupportedPortError(error)) {
        return {
          agentId,
          status: 'unsupported',
          promptCacheTtl: null,
          defaultWindow: null,
          compact: [],
        }
      }
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async setClaudeSetting(data: Record<string, unknown>): Promise<WireClaudeSettingsState> {
    checkAllowedKeys(data, ['action', 'agentId', 'setting', 'value', 'model'])
    const agentId = asAgentId(data.agentId)
    if (!takesClaudeSettings(agentId)) throw new PreviewError('unsupported_op')
    let change: ClaudeSettingChange
    if (data.setting === 'promptCacheTtl') {
      if (data.model !== undefined) throw new PreviewError('unexpected_field')
      let value: PromptCacheTtl | null = null
      if (data.value !== null) {
        if (
          typeof data.value !== 'string' ||
          !(PROMPT_CACHE_TTLS as readonly string[]).includes(data.value)
        ) {
          throw new PreviewError('invalid_request')
        }
        value = data.value as PromptCacheTtl
      }
      change = { setting: 'promptCacheTtl', value }
    } else if (data.setting === 'autoCompactWindow') {
      const spec = compactSpec('claude-code')
      if (!spec) throw new PreviewError('unsupported_op')
      const model =
        data.model === null || data.model === undefined
          ? null
          : asNonEmptyString(data.model, 256, false)
      let value: number | null = null
      if (data.value !== null) {
        if (typeof data.value !== 'number' || !inCompactRange(spec, data.value)) {
          throw new PreviewError('invalid_request')
        }
        value = data.value
      }
      change = { setting: 'autoCompactWindow', model, value }
    } else {
      throw new PreviewError('invalid_request')
    }
    try {
      await this.port.request('agents.setClaudeSetting', { agentId, change })
      const updated = await this.port.request('agents.claudeSettings', { agentId })
      return projectClaudeSettings(agentId, updated)
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async codebuddySettings(data: Record<string, unknown>): Promise<WireCodebuddySettingsState> {
    checkAllowedKeys(data, ['action', 'agentId'])
    const agentId = asAgentId(data.agentId)
    if (!takesCodebuddySettings(agentId)) {
      return {
        agentId,
        status: 'unsupported',
        site: 'automatic',
        otherSite: null,
        shellOverrides: [],
        keyOnly: signsInWithKeyOnly(agentId),
      }
    }
    try {
      const settings = await this.port.request('agents.codebuddySettings', { agentId })
      return projectCodebuddySettings(agentId, settings)
    } catch (error) {
      if (isUnsupportedPortError(error)) {
        return {
          agentId,
          status: 'unsupported',
          site: 'automatic',
          otherSite: null,
          shellOverrides: [],
          keyOnly: signsInWithKeyOnly(agentId),
        }
      }
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async setCodebuddySite(data: Record<string, unknown>): Promise<WireCodebuddySettingsState> {
    checkAllowedKeys(data, ['action', 'agentId', 'site'])
    const agentId = asAgentId(data.agentId)
    if (!takesCodebuddySettings(agentId)) throw new PreviewError('unsupported_op')
    const rawSite = data.site
    let site: CodebuddySite | 'automatic'
    if (rawSite === 'automatic') {
      if (signsInWithKeyOnly(agentId)) throw new PreviewError('invalid_request')
      site = 'automatic'
    } else if (
      typeof rawSite === 'string' &&
      (CODEBUDDY_SITES as readonly string[]).includes(rawSite)
    ) {
      site = rawSite as CodebuddySite
    } else {
      throw new PreviewError('invalid_request')
    }
    const change: CodebuddySiteChange = { site }
    try {
      await this.port.request('agents.setCodebuddySite', { agentId, change })
      void this.port.request('agents.readFirstOptions', { agentId }).catch(() => {})
      const updated = await this.port.request('agents.codebuddySettings', { agentId })
      return projectCodebuddySettings(agentId, updated)
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async listSessions(data: Record<string, unknown>): Promise<WireAgentSessionsPage> {
    checkAllowedKeys(data, ['action', 'agentId', 'projectPath', 'cursor', 'allFolders'])
    const agentId = asAgentId(data.agentId)
    if (data.allFolders !== undefined && typeof data.allFolders !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const allFolders = data.allFolders === true
    const hasPath =
      data.projectPath !== undefined &&
      data.projectPath !== null &&
      (typeof data.projectPath !== 'string' || data.projectPath.trim().length > 0)
    const projectPath = hasPath
      ? asNonEmptyString(data.projectPath, 4096)
      : allFolders
        ? homedir()
        : asNonEmptyString(data.projectPath, 4096)
    const cursor =
      data.cursor === undefined || data.cursor === null
        ? undefined
        : asNonEmptyString(data.cursor, 512)
    const { status } = await this.activeStatus(agentId)
    if (status.capabilities?.listSessions !== true) {
      throw new PreviewError('unsupported_op')
    }
    try {
      const page = await this.port.request('agents.listSessions', {
        agentId,
        projectPath,
        ...(cursor !== undefined ? { cursor } : {}),
        ...(data.allFolders !== undefined ? { allFolders: data.allFolders } : {}),
      })
      return projectImportableSessions(agentId, page)
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async pinModel(data: Record<string, unknown>): Promise<WireAgentsOverview> {
    checkAllowedKeys(data, ['action', 'agentId', 'model', 'pinned'])
    const agentId = asAgentId(data.agentId)
    const model = asNonEmptyString(data.model, 256)
    if (model !== data.model || typeof data.pinned !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    try {
      await this.port.request('agents.pinModel', { agentId, model, pinned: data.pinned })
      return await buildAgentsOverview(this.port, this.settings.snapshot(), {
        requireOptions: true,
      })
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async reorderPinnedModels(data: Record<string, unknown>): Promise<WireAgentsOverview> {
    checkAllowedKeys(data, ['action', 'agentId', 'models'])
    const agentId = asAgentId(data.agentId)
    if (!Array.isArray(data.models)) throw new PreviewError('invalid_request')
    const unique: string[] = []
    for (const item of data.models) {
      const model = asNonEmptyString(item, 256)
      if (model !== item) throw new PreviewError('invalid_request')
      if (!unique.includes(model)) unique.push(model)
    }
    if (unique.length > MAX_PINNED_MODELS) throw new PreviewError('conflict')
    try {
      await this.port.request('agents.setPinnedModels', {
        agentId,
        models: unique,
        reorder: true,
      })
      return await buildAgentsOverview(this.port, this.settings.snapshot(), {
        requireOptions: true,
      })
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async reorderAgents(data: Record<string, unknown>): Promise<WireAgentsOverview> {
    checkAllowedKeys(data, ['action', 'order'])
    if (!Array.isArray(data.order) || data.order.length > 200) {
      throw new PreviewError('invalid_request')
    }
    const order: AgentId[] = []
    for (const entry of data.order) {
      const id = asAgentId(entry)
      if (!order.includes(id)) order.push(id)
    }
    await this.settings.mutate((current) =>
      mergeSettings(current, validateSettingsPatch({ agentOrder: order })),
    )
    return buildAgentsOverview(this.port, this.settings.snapshot())
  }

  async draftReport(data: Record<string, unknown>): Promise<WireDraftReport> {
    checkAllowedKeys(data, ['action', 'origin', 'sessionId', 'agentId', 'error', 'language'])
    let origin: ReportOrigin | null = null
    if (data.origin !== undefined && data.origin !== null) {
      if (
        typeof data.origin !== 'string' ||
        !(REPORT_ORIGINS as readonly string[]).includes(data.origin)
      ) {
        throw new PreviewError('invalid_request')
      }
      origin = data.origin as ReportOrigin
    }
    const sessionId =
      data.sessionId === undefined || data.sessionId === null
        ? null
        : asNonEmptyString(data.sessionId, 200)
    const agentId =
      data.agentId === undefined || data.agentId === null ? null : asAgentId(data.agentId)
    let errorText: string | null = null
    if (data.error !== undefined && data.error !== null) {
      if (typeof data.error !== 'string' || data.error.length > 4096) {
        throw new PreviewError('invalid_request')
      }
      errorText = safeShortText(data.error, 4096)
    }
    const language =
      data.language === undefined || data.language === null
        ? 'en'
        : asNonEmptyString(data.language, 32, false)
    try {
      const result = await this.port.request('agents.draftReport', {
        origin,
        sessionId,
        agentId,
        error: errorText,
        language,
      })
      return projectDraftReport(result)
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
  }

  async revealPlace(data: Record<string, unknown>): Promise<{ ok: true }> {
    checkAllowedKeys(data, ['action', 'agentId', 'placeId'])
    const agentId = asAgentId(data.agentId)
    const placeId = asNonEmptyString(data.placeId, 64, false)
    if (!/^[a-z0-9_-]+$/i.test(placeId)) {
      throw new PreviewError('invalid_request')
    }
    await this.activeStatus(agentId)
    let details
    try {
      details = await this.port.request('agents.details', { agentId })
    } catch (error) {
      throw mapAgentHostError(error, 'request_failed')
    }
    const item = details.config.find((entry) => entry.id === placeId)
    if (!item || !item.exists || typeof item.path !== 'string' || !item.path.trim()) {
      throw new PreviewError('not_found')
    }
    const reveal =
      this.options.revealPlace ??
      ((target: string, isDirectory: boolean, signal: AbortSignal) =>
        revealLocalPath(target, isDirectory, { signal }))
    let ok: boolean
    try {
      ok = await reveal(item.path, item.id === 'folder', AbortSignal.timeout(10_000))
    } catch {
      ok = false
    }
    if (!ok) {
      throw new PreviewError('request_failed')
    }
    return { ok: true }
  }

  async setEnv(data: Record<string, unknown>): Promise<WireAgentsOverview> {
    checkAllowedKeys(data, ['action', 'agentId', 'variable', 'value'])
    const agentId = asAgentId(data.agentId)
    const variable = asNonEmptyString(data.variable, 128, false)
    if (!/^[A-Za-z_][A-Za-z0-9_]{0,127}$/.test(variable)) {
      throw new PreviewError('invalid_request')
    }
    let nextValue: string | null
    if (data.value === null) {
      nextValue = null
    } else if (typeof data.value === 'string') {
      const trimmed = data.value.trim()
      if (trimmed.length === 0 || trimmed.length > 4096 || /[\p{Cc}\ud800-\udfff]/u.test(trimmed)) {
        throw new PreviewError('invalid_request')
      }
      nextValue = trimmed
    } else {
      throw new PreviewError('invalid_request')
    }
    const { status } = await this.activeStatus(agentId)
    const declared = (status.authMethods ?? []).some(
      (method) =>
        method.type === 'env' && (method.envVars ?? []).some((entry) => entry.name === variable),
    )
    if (!declared) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.options.setAgentEnv) {
      throw new PreviewError('unsupported_op')
    }
    try {
      await this.options.setAgentEnv(agentId, variable, nextValue)
    } catch (error) {
      if (error instanceof PreviewError) throw error
      // Never forward raw errors or secrets from credential storage.
      throw new PreviewError('request_failed')
    }
    await this.port.request('agents.refreshAccount', { agentId, force: true }).catch(() => {})
    return buildAgentsOverview(this.port, this.settings.snapshot())
  }

  async setPiPermissionModes(data: Record<string, unknown>): Promise<WireAgentsOverview> {
    checkAllowedKeys(data, ['action', 'enabled'])
    if (typeof data.enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    await this.settings.mutate(
      (current) =>
        mergeSettings(
          current,
          validateSettingsPatch({ agents: { pi: { permissionModes: data.enabled } } }),
        ),
      true,
    )
    return buildAgentsOverview(this.port, this.settings.snapshot())
  }

  private async harnessStatus(harnessId: HarnessId): Promise<{
    statuses: AgentStatus[]
    status: AgentStatus
  }> {
    const statuses = await this.port.request('agents.list', undefined)
    const status = findHarnessTaskStatus(statuses, harnessId)
    if (!status) throw new PreviewError('not_found')
    return { statuses, status }
  }

  async agentProgram(data: Record<string, unknown>): Promise<WireHarnessProgram> {
    checkAllowedKeys(data, ['action', 'harnessId'])
    const harnessId = asHarnessId(data.harnessId)
    const { status } = await this.harnessStatus(harnessId)
    return projectHarnessProgram(status, this.settings.snapshot())
  }

  async setBinary(data: Record<string, unknown>): Promise<{
    harnessId: HarnessId
    program: WireHarnessProgram
    overview: WireAgentsOverview
  }> {
    checkAllowedKeys(data, ['action', 'harnessId', 'path'])
    const harnessId = asHarnessId(data.harnessId)
    const { status } = await this.harnessStatus(harnessId)
    if (!(status.program ?? status.binaryCommand)) {
      throw new PreviewError('operation_restricted')
    }
    const programPath = await validateAgentProgramPath(data.path, process.platform)
    await this.settings.mutate(
      (current) => withSelectedAgentBinary(current, harnessId, programPath),
      true,
    )
    const statuses = await this.port.request('agents.list', undefined)
    const settings = this.settings.snapshot()
    const nextStatus = findHarnessTaskStatus(statuses, harnessId)
    if (!nextStatus) throw new PreviewError('not_found')
    return {
      harnessId,
      program: projectHarnessProgram(nextStatus, settings),
      overview: await buildAgentsOverview(this.port, settings, { statuses }),
    }
  }

  async resetBinary(data: Record<string, unknown>): Promise<{
    harnessId: HarnessId
    program: WireHarnessProgram
    overview: WireAgentsOverview
  }> {
    checkAllowedKeys(data, ['action', 'harnessId'])
    const harnessId = asHarnessId(data.harnessId)
    await this.harnessStatus(harnessId)
    await this.settings.mutate((current) => withClearedAgentBinary(current, harnessId), true)
    const statuses = await this.port.request('agents.list', undefined)
    const settings = this.settings.snapshot()
    const nextStatus = findHarnessTaskStatus(statuses, harnessId)
    if (!nextStatus) throw new PreviewError('not_found')
    return {
      harnessId,
      program: projectHarnessProgram(nextStatus, settings),
      overview: await buildAgentsOverview(this.port, settings, { statuses }),
    }
  }

  async useFoundBinary(data: Record<string, unknown>): Promise<{
    harnessId: HarnessId
    program: WireHarnessProgram
    overview: WireAgentsOverview
  }> {
    checkAllowedKeys(data, ['action', 'harnessId', 'path'])
    const harnessId = asHarnessId(data.harnessId)
    if (typeof data.path !== 'string' || data.path.trim().length === 0) {
      throw new PreviewError('invalid_path')
    }
    const { status } = await this.harnessStatus(harnessId)
    // Only the program the agent host itself found on PATH is accepted here.
    const found = foundHarnessProgram(status)
    if (found === null || found !== data.path) {
      throw new PreviewError('conflict')
    }
    const programPath = await validateAgentProgramPath(found, process.platform)
    await this.settings.mutate(
      (current) => withSelectedAgentBinary(current, harnessId, programPath),
      true,
    )
    const statuses = await this.port.request('agents.list', undefined)
    const settings = this.settings.snapshot()
    const nextStatus = findHarnessTaskStatus(statuses, harnessId)
    if (!nextStatus) throw new PreviewError('not_found')
    return {
      harnessId,
      program: projectHarnessProgram(nextStatus, settings),
      overview: await buildAgentsOverview(this.port, settings, { statuses }),
    }
  }

  /** Unified dispatcher invoked from `LiveSettings` for every `AgentControlAction`. */
  handle(action: AgentControlAction, data: Record<string, unknown>): Promise<unknown> {
    switch (action) {
      case 'proxyStatus':
        return this.proxyStatus(data)
      case 'proxyTest':
        return this.proxyTest(data)
      case 'agentPanel':
        return this.agentPanel(data)
      case 'agentClearCredentials':
        return this.clearCredentials(data)
      case 'agentCheckSharedAccount':
        return this.checkSharedAccount(data)
      case 'agentProviderAction':
        return this.providerAction(data)
      case 'agentProviderSignIn':
        return this.providerSignIn(data)
      case 'agentSpendReset':
        return this.spendReset(data)
      case 'agentClaudeSettings':
        return this.claudeSettings(data)
      case 'agentSetClaudeSetting':
        return this.setClaudeSetting(data)
      case 'agentCodebuddySettings':
        return this.codebuddySettings(data)
      case 'agentSetCodebuddySite':
        return this.setCodebuddySite(data)
      case 'agentListSessions':
        return this.listSessions(data)
      case 'agentPinModel':
        return this.pinModel(data)
      case 'agentReorderPinnedModels':
        return this.reorderPinnedModels(data)
      case 'agentReorderAgents':
        return this.reorderAgents(data)
      case 'agentDraftReport':
        return this.draftReport(data)
      case 'agentRevealPlace':
        return this.revealPlace(data)
      case 'agentSetEnv':
        return this.setEnv(data)
      case 'agentSetPiPermissionModes':
        return this.setPiPermissionModes(data)
      case 'agentProgram':
        return this.agentProgram(data)
      case 'agentSetBinary':
        return this.setBinary(data)
      case 'agentResetBinary':
        return this.resetBinary(data)
      case 'agentUseFoundBinary':
        return this.useFoundBinary(data)
    }
  }
}
