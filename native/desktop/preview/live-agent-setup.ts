// Source selection and vendor keys use the same agent-host methods as the
// Electron settings page. The native profile never stores, lists or returns keys.
import type { AgentStatus } from '@shared/agent-host'
import { resolveProviderRoute, supportsModelProviders } from '@shared/agent-providers'
import {
  CODEBUDDY_SITES,
  HARNESS_IDS,
  KEY_ONLY_ADDED_HARNESSES,
  MULTI_AGENT_HARNESSES,
  harnessOf,
  type AgentId,
  type HarnessId,
  type CodebuddySite,
} from '@shared/agents'
import { awaitsPackage, hasProgram } from '@shared/harness-install-state'
import { redactLogText } from '@shared/log/process-log'
import { PROVIDER_ID_RE, PROVIDER_MAX_NAME_CHARS, type ModelProvider } from '@shared/providers'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

function keyOf(value: unknown): string {
  if (
    typeof value !== 'string' ||
    !value.trim() ||
    value.trim().length > 4096 ||
    /[\s\p{Cc}]/u.test(value.trim())
  )
    throw new PreviewError('invalid_request')
  return value.trim()
}

function takesKey(status: AgentStatus) {
  return !!status.apiKey && ['deepseek', 'codebuddy', 'glm'].includes(status.harnessId)
}

function active(status: AgentStatus | undefined, id: AgentId): status is AgentStatus {
  return (
    !!status &&
    status.id === id &&
    status.harnessId === harnessOf(id) &&
    !status.uninstalled &&
    status.registered !== false &&
    !status.hidden
  )
}

export async function changeAgentKey(
  port: HostRequester,
  id: AgentId,
  data: Record<string, unknown>,
) {
  const clear = data.op === 'clear'
  if (
    data.confirmed !== true ||
    (clear
      ? Object.keys(data).length !== 4
      : data.op !== 'set' || Object.keys(data).length !== 5 || !Object.hasOwn(data, 'key'))
  )
    throw new PreviewError('invalid_request')
  const key = clear ? null : keyOf(data.key)
  const status = (await port.request('agents.list', undefined)).find((a) => a.id === id)
  if (!active(status, id) || !takesKey(status) || (clear && !status.apiKey?.set))
    throw new PreviewError('agent_unavailable')
  try {
    if (key === null) await port.request('agents.clearApiKey', { agentId: id })
    else await port.request('agents.setApiKey', { agentId: id, key })
  } catch {
    // Do not forward a harness error, which may include its input.
    throw new PreviewError('request_failed')
  }
}

export async function agentSourceOptions(port: HostRequester) {
  const providers = await port.request('providers.list', undefined)
  return providers
    .filter((p) => PROVIDER_ID_RE.test(p.id))
    .map((p) => ({
      id: p.id,
      name: redactLogText(p.name)
        .replace(/\p{Cc}/gu, ' ')
        .slice(0, PROVIDER_MAX_NAME_CHARS),
      icon: typeof p.icon === 'string' && /^[\w-]{1,80}$/.test(p.icon) ? p.icon : null,
      local: p.isLocal === true,
      models: p.models.filter((m) => m.enabled).length || p.models.length,
      problem: p.status.state === 'auth_error' || p.status.state === 'unreachable',
      revision: p.updatedAt,
      routes: Object.fromEntries(
        HARNESS_IDS.filter(supportsModelProviders).map((h) => [
          h,
          resolveProviderRoute(h, p, null).kind,
        ]),
      ),
    }))
}

interface Setup {
  providers: ModelProvider[]
  disableOfficial: boolean
  site?: CodebuddySite
  key?: string
}

// Complete validation, including the provider route currently on disk, before
// registering a new agent or claiming a user-selected folder.
export async function prepareAgentSetup(
  port: HostRequester,
  harness: HarnessId,
  adding: boolean,
  raw: unknown,
): Promise<Setup> {
  const status = (await port.request('agents.list', undefined)).find((a) => a.id === harness)
  if (
    !status ||
    !status.isDefault ||
    status.harnessId !== harness ||
    status.uninstalled ||
    !hasProgram(status) ||
    awaitsPackage(status) ||
    (adding
      ? !MULTI_AGENT_HARNESSES.includes(harness)
      : status.registered !== false && !status.hidden)
  ) {
    throw new PreviewError('agent_unavailable')
  }
  const keyOnly = adding && KEY_ONLY_ADDED_HARNESSES.includes(harness)
  const setup: Setup = { providers: [], disableOfficial: false }
  if (raw === undefined && !keyOnly) return setup
  if (!raw || typeof raw !== 'object' || Array.isArray(raw))
    throw new PreviewError('invalid_request')
  const data = raw as Record<string, unknown>
  if (
    data.confirmed !== true ||
    Object.keys(data).some(
      (k) => !['confirmed', 'site', 'key', 'sources', 'disableOfficial'].includes(k),
    )
  )
    throw new PreviewError('invalid_request')
  if (keyOnly) {
    const site = CODEBUDDY_SITES.find((s) => s === data.site)
    if (!site || data.key === undefined) throw new PreviewError('invalid_request')
    setup.site = site
  } else if (data.site !== undefined) throw new PreviewError('invalid_request')
  if (data.disableOfficial !== undefined) {
    if (data.disableOfficial !== true || !supportsModelProviders(harness))
      throw new PreviewError('invalid_request')
    setup.disableOfficial = true
  }
  if (data.key !== undefined) {
    if (!adding || (!keyOnly && !takesKey(status)) || setup.disableOfficial)
      throw new PreviewError('invalid_request')
    setup.key = keyOf(data.key)
  }
  if (data.sources !== undefined) {
    if (!supportsModelProviders(harness) || !Array.isArray(data.sources) || !data.sources.length)
      throw new PreviewError('invalid_request')
    const providers = await port.request('providers.list', undefined)
    const seen = new Set<string>()
    for (const item of data.sources) {
      if (
        !item ||
        typeof item !== 'object' ||
        Object.keys(item).length !== 2 ||
        typeof item.id !== 'string' ||
        !PROVIDER_ID_RE.test(item.id) ||
        !Number.isFinite(item.revision) ||
        seen.has(item.id)
      )
        throw new PreviewError('invalid_request')
      seen.add(item.id)
      const provider = providers.find((p) => p.id === item.id)
      if (!provider || provider.updatedAt !== item.revision) throw new PreviewError('conflict')
      if (resolveProviderRoute(harness, provider, null).kind === 'unavailable')
        throw new PreviewError('operation_restricted')
      setup.providers.push(provider)
    }
  }
  return setup
}

// The profile has been created by now. Report a partial failure separately
// from a failed add so retrying configuration cannot create a duplicate account.
export async function configureAddedAgent(port: HostRequester, agentId: AgentId, setup: Setup) {
  if (!setup.providers.length && !setup.disableOfficial && !setup.key) return null
  let stage: 'sources' | 'site' | 'key' | 'bridge' = 'sources'
  try {
    const status = (await port.request('agents.list', undefined)).find((a) => a.id === agentId)
    if (!active(status, agentId)) return 'registration'
    let convert = false
    if (setup.providers.length) {
      const providers = await port.request('providers.list', undefined)
      if (
        setup.providers.some(
          (p) =>
            !providers.some((current) => current.id === p.id && current.updatedAt === p.updatedAt),
        )
      )
        return 'sources'
      const config = await port.request('agentProviders.setSelected', {
        agentId,
        selections: setup.providers.map((p) => ({ providerId: p.id })),
      })
      convert = setup.providers.some(
        (p) =>
          resolveProviderRoute(
            harnessOf(agentId),
            p,
            config.bindings.find((b) => b.providerId === p.id) ?? null,
          ).kind === 'convert',
      )
    }
    if (setup.disableOfficial)
      await port.request('agentProviders.setOfficialDisabled', { agentId, disabled: true })
    if (setup.site) {
      stage = 'site'
      await port.request('agents.setCodebuddySite', { agentId, change: { site: setup.site } })
    }
    if (setup.key) {
      stage = 'key'
      if (!takesKey(status)) return stage
      await port.request('agents.setApiKey', { agentId, key: setup.key })
    }
    if (convert) {
      stage = 'bridge'
      if ((await port.request('protocolBridge.ensure', undefined)).state === 'failed') return stage
    }
    return null
  } catch {
    return stage
  }
}
