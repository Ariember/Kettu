import { randomUUID } from 'node:crypto'
import { isAbsolute } from 'node:path'
import { platform } from 'node:process'
import type { AgentOptions, AgentStatus, HostParams } from '@shared/agent-host'
import {
  decodeProviderModelChoice,
  encodeProviderModelChoice,
  buildProviderEffortOption,
  supportsModelProviders,
} from '@shared/agent-providers'
import { redactLogText, writeLog } from '@shared/log/process-log'
import type { Platform } from '@shared/platform'
import {
  modelIdNamespace,
  resolveModelOrigins,
  type ModelOrigin,
  type ModelOriginItem,
} from '@shared/provider-model-display'
import {
  harnessOf,
  isAgentId,
  isFullAccessMode,
  isStartMode,
  sortAgentIds,
  type AgentId,
} from '@shared/agents'
import {
  modelHasNoLevels,
  rememberedEffortForModel,
  supportedRememberedEffort,
} from '@shared/effort'
import { CODEX_COLLABORATION_OPTION_ID } from '@shared/permission-modes'
import { isSpeedOption, modelHasNoSpeeds, speedValueForOption } from '@shared/speed-option'
import { isConfigValue, type ConfigOption } from '@shared/thread'
import { withAgyModes } from '../../../src/agent-host/acp/agy-access'
import { isValidAgyModelId } from '../../../src/agent-host/acp/agy-model'
import { modeOf } from '../../../src/agent-host/codex/config'
import { t } from '../../../src/agent-host/i18n'
import { pathKey } from '../../../src/agent-host/paths'
import { watchSettings, type WatchTarget } from '../../../src/agent-host/prepared'
import { workflowAgents } from '../../../src/agent-host/workflow/host-agents'
import { parseEntryId, PreviewError, toSafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export type ModeLook = 'asks' | 'edits' | 'plan' | 'auto' | 'full'

const MODE_LOOKS: Record<string, ModeLook> = {
  ask: 'asks',
  default: 'asks',
  'read-only': 'asks',
  'workspace-write': 'edits',
  acceptEdits: 'edits',
  'accept-edits': 'edits',
  plan: 'plan',
  auto: 'auto',
  agent: 'auto',
  'danger-full-access-ask': 'full',
  'full-access': 'full',
}

export function modeLook(value: string | undefined, agentId: AgentId): ModeLook {
  if (isFullAccessMode(value, agentId)) return 'full'
  if (value === 'yolo' && harnessOf(agentId) === 'kimi') return 'auto'
  return (value !== undefined && Object.hasOwn(MODE_LOOKS, value) && MODE_LOOKS[value]) || 'asks'
}

interface Choice {
  id: string
  name: string
  origin?: ModelOrigin
  fullAccess?: boolean
  look?: ModeLook
}

export interface LiveAgent {
  id: string
  name: string
  state: 'available' | 'unchecked' | 'missing' | 'auth_required' | 'unavailable'
  models: Choice[]
  /** Index of the local custom models, absent for remote or provider-only agents. */
  customModelStart?: number
  modes: Choice[]
  model?: string
  mode?: string
}

export interface LiveAgentsFrame {
  agents: LiveAgent[]
  discovering?: true
}

export interface CheckAgentOptions {
  retry?: boolean
  stale?: () => boolean
  cached?: AgentOptions
}

// The host checks content fingerprints asynchronously. Only monitor file
// metadata here, including files created or replaced after opening the draft.
export function watchAgentSettings(targets: WatchTarget[], changed: () => void): () => void {
  return watchSettings(
    // Scratch drafts must never watch the adapter's working directory.
    targets.filter(({ dir }) => isAbsolute(dir)),
    changed,
    200,
    (message) => writeLog('warn', 'live-service', message),
    { metadataOnly: true },
  )
}

interface Selection {
  optionId: string
  choices: Choice[]
  value?: string
}

interface CheckedAgent {
  agentId: AgentId
  project: string | null
  model?: Selection
  customModelStart?: number
  mode?: Selection
  entry?: AgentOptions
  providerLevels?: Map<string, ConfigOption>
  revisions: Map<string | undefined, string>
  picks: Map<ControlKind, { id: string; value: string | boolean }>
  efforts: Map<string | undefined, string>
}

function isTrackable(status: AgentStatus | undefined): status is AgentStatus {
  return (
    !!status &&
    isAgentId(status.id) &&
    harnessOf(status.id) !== 'fake-agent' &&
    status.harnessId !== 'fake-agent'
  )
}

function visible(status: AgentStatus): boolean {
  return (
    isTrackable(status) &&
    status.registered !== false &&
    !status.uninstalled &&
    !status.hidden &&
    !status.disabled
  )
}

function stateOf(status: AgentStatus): LiveAgent['state'] {
  if (status.credentialExpired || status.signIn === 'required') return 'auth_required'
  // Even an SDK beside an installed CLI may require installation on first use.
  if (status.state === 'not-installed' || (status.package && !status.package.installed)) {
    return 'missing'
  }
  if (status.cli?.installed?.problem) return 'unavailable'
  if (status.state === 'ready') return 'available'
  if (status.state === 'available') {
    return status.signIn === 'signed-in' ? 'available' : 'unchecked'
  }
  return 'unavailable'
}

function isUsableState(state: LiveAgent['state']): boolean {
  return state === 'available' || state === 'unchecked'
}

function toLiveAgent(status: AgentStatus): LiveAgent {
  return {
    id: status.id,
    name: status.name,
    state: stateOf(status),
    models: [],
    modes: [],
  }
}

function sameLiveAgents(a: readonly LiveAgent[] | undefined, b: readonly LiveAgent[]): boolean {
  if (!a || a.length !== b.length) return false
  return a.every(
    (item, index) =>
      item.id === b[index]!.id && item.name === b[index]!.name && item.state === b[index]!.state,
  )
}

function projectStatuses(
  statuses: readonly AgentStatus[],
  onStatus?: (status: AgentStatus) => void,
  agentOrder?: readonly AgentId[],
): LiveAgent[] {
  const byId = new Map<AgentId, AgentStatus>()
  for (const status of statuses) {
    if (visible(status)) byId.set(status.id, status)
  }
  const agents: LiveAgent[] = []
  for (const id of sortAgentIds(byId.keys(), agentOrder)) {
    const status = byId.get(id)!
    onStatus?.(status)
    agents.push(toLiveAgent(status))
  }
  return agents
}

function requireStatusInstalled(status: AgentStatus | undefined): AgentStatus {
  if (!status || !visible(status)) throw new PreviewError('agent_unavailable')
  const state = stateOf(status)
  if (state === 'auth_required') throw new PreviewError('auth_required')
  if (!isUsableState(state)) throw new PreviewError('agent_unavailable')
  return status
}

function canBootstrapFirstOptions(agentId: AgentId, status: AgentStatus): boolean {
  const harness = harnessOf(agentId)
  return (
    (harness === 'codex' || harness === 'antigravity') &&
    Boolean(status.binaryPath) &&
    !status.package
  )
}

// Tracks live agent statuses across progressive discovery, agents.list calibration,
// subsequent status updates and explicit retry state without leaking hidden/unavailable agents.
export class LiveAgentCatalog {
  private readonly statuses = new Map<AgentId, AgentStatus>()
  private readonly removed = new Set<AgentId>()
  private readonly failed = new Set<AgentId>()
  private calibrated = false
  private loadSeq = 0
  private lastEmitted?: LiveAgent[]
  private order?: readonly AgentId[]

  constructor(private readonly onCheckUpdate?: () => void) {}

  setOrder(order: readonly AgentId[] | undefined): void {
    this.order = order ? [...order] : undefined
  }

  get isCalibrated(): boolean {
    return this.calibrated
  }

  limitCandidates(options: ReadonlyMap<AgentId, AgentOptions>) {
    return sortAgentIds(this.statuses.keys(), this.order).map((id) => {
      const status = this.statuses.get(id)!
      const saved = options.get(id)
      return {
        id,
        name: status.name,
        account: status.account?.label,
        state: status.state,
        registered: status.registered,
        disabled: status.disabled,
        officialDisabled: status.officialDisabled,
        hidden: status.hidden,
        uninstalled: status.uninstalled,
        signIn: status.signIn,
        credentialExpired: status.credentialExpired,
        startable: visible(status) && isUsableState(stateOf(status)),
        config: saved?.config,
        levels: saved?.levels,
        limits: status.limits,
      }
    })
  }

  statusOf(id: AgentId): AgentStatus | undefined {
    return this.statuses.get(id)
  }

  wasRemoved(id: AgentId): boolean {
    return this.removed.has(id)
  }

  needsRetry(id: AgentId): boolean {
    return this.failed.has(id)
  }

  markFailed(id: AgentId): void {
    this.failed.add(id)
  }

  clearFailed(id: AgentId): void {
    this.failed.delete(id)
  }

  assertUsable(id: AgentId): void {
    if (this.removed.has(id)) throw new PreviewError('agent_unavailable')
    const status = this.statuses.get(id)
    if (status) {
      requireStatusInstalled(status)
    } else if (this.calibrated) {
      throw new PreviewError('agent_unavailable')
    }
  }

  receiveStatus(status: AgentStatus): void {
    if (!isTrackable(status)) return
    this.removed.delete(status.id)
    this.statuses.set(status.id, status)
  }

  receiveRemoved(agentId: AgentId): void {
    if (!isAgentId(agentId) || harnessOf(agentId) === 'fake-agent') return
    this.statuses.delete(agentId)
    this.removed.add(agentId)
    this.failed.delete(agentId)
  }

  applyChecked(agentId: AgentId, match: AgentStatus | undefined): void {
    if (isTrackable(match)) {
      this.receiveStatus(match)
    } else if (this.statuses.has(agentId)) {
      this.receiveRemoved(agentId)
    }
    if (this.calibrated || this.lastEmitted !== undefined) {
      this.onCheckUpdate?.()
    }
  }

  beginLoad(): number {
    return ++this.loadSeq
  }

  calibrate(
    seq: number,
    statuses: readonly AgentStatus[],
    onStatus?: (status: AgentStatus) => void,
  ): LiveAgent[] | undefined {
    if (seq !== this.loadSeq) return undefined
    this.statuses.clear()
    this.removed.clear()
    for (const status of statuses) {
      if (isTrackable(status)) this.statuses.set(status.id, status)
    }
    this.calibrated = true
    const agents = projectStatuses([...this.statuses.values()], onStatus, this.order)
    this.lastEmitted = agents
    return agents
  }

  nextFrame(): LiveAgentsFrame | undefined {
    const agents = projectStatuses([...this.statuses.values()], undefined, this.order)
    if (sameLiveAgents(this.lastEmitted, agents)) return
    if (!this.calibrated && !this.lastEmitted && !agents.some((a) => isUsableState(a.state))) return
    this.lastEmitted = agents
    return this.calibrated ? { agents } : { agents, discovering: true }
  }
}

// Cached choices can come from a previous launch in a different language.
// Localize known labels without adding choices the current agent did not offer.
export function modeLabel(
  agentId: AgentId,
  option: ConfigOption,
  value: string,
): string | undefined {
  switch (harnessOf(agentId)) {
    case 'codex': {
      const mode = modeOf(value)
      return mode ? t(`codex.mode.${mode.id}.name`) : undefined
    }
    case 'antigravity':
      return withAgyModes([option], { full: false })[0]?.choices?.find((c) => c.value === value)
        ?.name
  }
}

function validId(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    parseEntryId(value) !== undefined &&
    !/[\u202a-\u202e\u2066-\u2069\ud800-\udfff]/u.test(value) &&
    redactLogText(value) === value
  )
}

// Expose only human-readable origin labels. Provider ids, endpoints and raw
// descriptions are unnecessary for filtering and must stay on the host.
function attachModelOrigins(
  choices: Choice[],
  options?: ConfigOption['choices'],
  providers?: ReadonlyMap<string, string>,
): void {
  const sourceOptions = new Map(options?.map((choice) => [choice.value, choice]))
  const facts: ModelOriginItem[] = []
  const labels = new Map<string, string>()
  const gateway = (description?: string): string | undefined => {
    const via = /(?:^|\s·\s)via (\S.*)$/.exec(description ?? '')?.[1]?.trim()
    if (via && !via.includes('://') && validId(via))
      return via.charAt(0).toUpperCase() + via.slice(1)
  }
  const gateways = new Set(options?.flatMap((choice) => gateway(choice.description) ?? []))
  const [commonGateway] = gateways.size === 1 ? gateways : []
  for (const { id, name } of choices) {
    const provider = decodeProviderModelChoice(id)
    const option = sourceOptions.get(id)
    const via = gateway(option?.description) ?? commonGateway
    const group = option?.group?.trim()
    const explicit = option?.modelId
    const qualified = explicit && id.endsWith('/' + explicit)
    const native = qualified ? id.slice(0, -(explicit.length + 1)) : undefined
    const source = provider
      ? (providers?.get(provider.providerId) ?? name.split(' · ')[0])
      : via || group || native
    const modelId = provider?.modelId ?? (qualified ? id : (explicit ?? option?.canonicalId ?? id))
    if (!source || source.includes('://') || !validId(source) || !validId(modelId)) continue
    const sourceId = provider?.providerId ?? `native:${source}`
    // Duplicate provider names need distinct menu labels without exposing provider ids.
    if (!labels.has(sourceId)) labels.set(sourceId, `#${labels.size + 1}`)
    const after = /\s·\s+(.+?)(?=\s+\(|$)/
    const upstream =
      via && !provider && modelIdNamespace(modelId) ? after.exec(option?.name ?? name)?.[1] : null
    const displayName = name.startsWith(source + ' · ') ? name.slice(source.length + 3) : name
    facts.push({
      key: id,
      displayName: upstream ? displayName.replace(after, '') : displayName,
      modelId,
      sourceId: labels.get(sourceId)!,
      sourceName: source,
      ...(upstream && validId(upstream) ? { upstreamName: upstream } : {}),
    })
  }
  const origins = resolveModelOrigins(facts)
  const display = new Map(facts.map((entry) => [entry.key, entry.displayName]))
  for (const choice of choices) {
    const origin = origins.get(choice.id)
    if (origin && validId(origin.source) && (!origin.upstream || validId(origin.upstream))) {
      choice.origin = origin
      if (!decodeProviderModelChoice(choice.id) && origin.upstream) {
        choice.name = display.get(choice.id) ?? choice.name
      }
    }
  }
}

// The host dispatches synthetic mode ids specially, regardless of the category.
// An ambiguous option must never turn a model or effort pick into a mode change.
export function selectChoices(agentId: AgentId, option: ConfigOption): Choice[] {
  const { id, category } = option
  if (
    !validId(id) ||
    Object.hasOwn(Object.prototype, id) ||
    (category !== 'mode' && (id === 'mode' || id === '__mode'))
  ) {
    throw new PreviewError('agent_unavailable')
  }
  const agyModel = category === 'model' && harnessOf(agentId) === 'antigravity'
  const choices = new Map<string, Choice>()
  for (const { value, name } of option.choices ?? []) {
    if (!validId(value) || (agyModel && !isValidAgyModelId(value))) continue
    if (choices.has(value)) throw new PreviewError('agent_unavailable')
    const label = category === 'mode' ? modeLabel(agentId, option, value) : undefined
    const title = label?.trim() || name.trim()
    choices.set(value, {
      id: value,
      name: validId(title) ? title : value,
      ...(category === 'mode' && { look: modeLook(value, agentId) }),
      ...(category === 'mode' && isFullAccessMode(value, agentId) && { fullAccess: true }),
    })
  }
  const selected = [...choices.values()]
  if (category === 'model') attachModelOrigins(selected, option.choices)
  return selected
}

function selection(
  entry: AgentOptions | undefined,
  project: string | null,
  category: 'model' | 'mode',
  hostPlatform: Platform = platform,
): Selection | undefined {
  if (!entry) return
  const option = entry.config.find((item) => item.category === category && item.type === 'select')
  if (!option) return
  if (entry.config.some((item) => item !== option && item.id === option.id))
    throw new PreviewError('agent_unavailable')
  const choices = selectChoices(entry.agentId, option)

  // A resumed session's active value is not a new-session default. Folder defaults,
  // when tracked, must belong to the selected project.
  const own = entry.provisional
    ? undefined
    : category === 'model' && project !== null && entry.defaults
      ? entry.defaults[pathKey(project, hostPlatform)]?.[option.id]
      : option.value
  const start =
    category === 'mode' && isStartMode(entry.agentId, entry.startMode) ? entry.startMode : undefined
  const value = start ?? entry.remembered[option.id] ?? own
  return {
    optionId: option.id,
    choices,
    value: typeof value === 'string' && choices.some((c) => c.id === value) ? value : undefined,
  }
}

export type ControlKind =
  'effort' | 'speed' | 'ultracode' | 'thinking' | 'context' | 'collaboration' | 'preset'

export function isCollaborationOption(
  agentId: AgentId,
  option: ConfigOption,
): option is ConfigOption & { value: 'default' | 'plan' } {
  return (
    option.id === CODEX_COLLABORATION_OPTION_ID &&
    harnessOf(agentId) === 'codex' &&
    option.category === 'other' &&
    option.type === 'select' &&
    (option.value === 'default' || option.value === 'plan') &&
    option.choices?.length === 2 &&
    isConfigValue(option, 'default') &&
    isConfigValue(option, 'plan')
  )
}

export function controlKind(agentId: AgentId, option: ConfigOption): ControlKind | undefined {
  if (isCollaborationOption(agentId, option)) return 'collaboration'
  if (
    option.id === 'agent_preset' &&
    harnessOf(agentId) === 'deepseek' &&
    option.category === 'other' &&
    option.type === 'select'
  )
    return 'preset'
  if (option.category === 'thought_level' && option.type === 'select') return 'effort'
  if (
    isSpeedOption(option) &&
    ['service-tier', 'service_tier', 'fast-mode', 'fast_mode', 'fast'].includes(option.id)
  )
    return 'speed'
  if (option.id === '__ultracode' && option.category === 'other' && option.type === 'boolean')
    return 'ultracode'
  if (
    option.id === 'thinking' &&
    option.type === 'boolean' &&
    (option.category === 'model_config' || option.category === 'thought_level')
  )
    return 'thinking'
  if (
    option.category === 'model_config' &&
    option.type === 'select' &&
    (option.id === 'context' || option.id === 'context_window')
  )
    return 'context'
}

function draftControls(checked: CheckedAgent, key = checked.model?.value) {
  const { entry, picks } = checked
  const config = entry?.config ?? []
  const kindOf = (option: ConfigOption) => controlKind(checked.agentId, option)
  const ownModel = config.find((o) => o.category === 'model' && o.type === 'select')
  const controls: {
    kind: ControlKind
    option: ConfigOption
    value?: string | boolean
    picked?: string | boolean
  }[] = []
  const provider = key ? checked.providerLevels?.get(key) : undefined
  function add(kind: ControlKind, option?: ConfigOption) {
    if (!option || kindOf(option) !== kind) return
    if (
      controls.some((c) => c.kind === kind || c.option.id === option.id) ||
      config.some((o) => o.id === option.id && kindOf(o) !== kind) ||
      checked.mode?.optionId === option.id ||
      checked.model?.optionId === option.id
    )
      throw new PreviewError('operation_restricted')
    const pick = picks.get(kind)
    const candidate =
      kind === 'speed'
        ? (speedValueForOption(option, pick && { [pick.id]: pick.value }) ?? undefined)
        : kind === 'effort'
          ? checked.efforts.get(key)
          : pick?.id === option.id
            ? pick.value
            : undefined
    const picked =
      !option.locked && candidate !== undefined && isConfigValue(option, candidate)
        ? candidate
        : undefined
    let remembered: string | boolean | null | undefined
    if (kind === 'speed') {
      remembered = speedValueForOption(option, entry?.remembered)
    } else if (kind === 'effort' && entry?.rememberedEfforts !== undefined) {
      // An empty map means the host tracks each model independently. Never carry
      // an unrelated model's global level into a new or unsupported choice.
      const saved = rememberedEffortForModel(entry.rememberedEfforts, key, ownModel)
      remembered = supportedRememberedEffort(option, saved)
    } else if (kind !== 'collaboration') {
      remembered = entry?.remembered[option.id]
    }
    // Provisional effort is the last session's selection, not a new-session default.
    const initial = kind === 'effort' && entry?.provisional && !provider ? undefined : option.value
    const value =
      picked ??
      (!option.locked && remembered != null && isConfigValue(option, remembered)
        ? remembered
        : initial)
    if (option.type === 'select' && !selectChoices(checked.agentId, option).length) return
    controls.push({ kind, option, value, picked })
  }
  const own = (kind: ControlKind) => config.find((o) => kindOf(o) === kind)
  const level =
    key && entry?.levels && Object.hasOwn(entry.levels, key) ? entry.levels[key] : undefined
  if (provider || !modelHasNoLevels(entry?.noLevels, key)) {
    add('effort', provider ?? level ?? (ownModel?.value === key ? own('effort') : undefined))
  }
  if (!modelHasNoSpeeds(entry?.noSpeeds, key)) {
    const speed =
      key && entry?.speeds && Object.hasOwn(entry.speeds, key) ? entry.speeds[key] : undefined
    add('speed', speed ?? own('speed'))
  }
  for (const option of config) {
    const kind = kindOf(option)
    if (kind && kind !== 'speed' && kind !== 'effort') add(kind, option)
  }
  return controls
}

function setChoice(
  options: Record<string, string | boolean>,
  selection: Selection | undefined,
  value: string | undefined,
): void {
  if (value === undefined) return
  if (!selection?.choices.some((choice) => choice.id === value)) {
    throw new PreviewError('invalid_request')
  }
  options[selection.optionId] = value
}

export class LiveAgents {
  private readonly failed = new Set<AgentId>()
  private checked?: CheckedAgent
  private revision = 0

  constructor(
    private readonly port: HostRequester,
    private readonly catalog?: LiveAgentCatalog,
    private readonly hostPlatform: Platform = platform,
    private readonly savedModels?: (agent: AgentId) => readonly string[],
  ) {}

  private async modelSources(
    status: AgentStatus,
    entry: AgentOptions | undefined,
    model: Selection | undefined,
  ): Promise<Pick<CheckedAgent, 'model' | 'customModelStart' | 'providerLevels'>> {
    // Remote hosts never read the local profile. Their advertised choices remain authoritative.
    if (!this.savedModels) return { model }
    const harnessId = harnessOf(status.id)
    const config = supportsModelProviders(harnessId)
      ? await this.port.request('agentProviders.get', { agentId: status.id })
      : undefined
    const disabled = config?.officialDisabled === true
    const choices = disabled
      ? []
      : (model?.choices ?? []).filter(
          (c) => !c.id.startsWith('kettu_') && !decodeProviderModelChoice(c.id),
        )
    const providerLevels = new Map<string, ConfigOption>()
    let value = disabled ? undefined : model?.value
    if (config?.bindings.length) {
      // Share route compatibility, default selection and enabled-model semantics with workflows.
      // Only the bound provider choices are needed here, never any provider credentials.
      const providers = await this.port.request('providers.list', undefined)
      for (const provider of providers) {
        if (!config.bindings.some((binding) => binding.providerId === provider.id)) continue
        for (const model of provider.models) {
          const level = buildProviderEffortOption(harnessId, model)
          if (level) providerLevels.set(encodeProviderModelChoice(provider.id, model.id), level)
        }
      }
      const [bound] = workflowAgents({
        statuses: [{ ...status, harnessId }],
        catalog: [],
        marketplace: { mcp: [], skills: [] },
        options: () => null,
        providers,
        agentProviders: () => config,
      })
      for (const { value: id, name } of bound?.models ?? []) {
        if (validId(id) && decodeProviderModelChoice(id) && validId(name)) {
          choices.push({ id, name })
        }
      }
      attachModelOrigins(
        choices,
        model && entry?.config.find((item) => item.id === model.optionId)?.choices,
        new Map(providers.map((provider) => [provider.id, provider.name])),
      )
      if (disabled || config.defaultSelection?.kind === 'provider') {
        value = choices.find((c) => c.id === bound?.defaultModel)?.id ?? value
      }
    }
    if (disabled && !choices.length) throw new PreviewError('agent_unavailable')
    // Only synthesize the canonical model option for upstream provider-only agents.
    // An existing non-model option must never be overridden by a model selection.
    if (!model && (!choices.length || entry?.config.some((o) => o.id === 'model'))) {
      if (disabled) throw new PreviewError('agent_unavailable')
      return {}
    }
    return {
      model: {
        optionId: model?.optionId ?? 'model',
        choices,
        value: choices.some((c) => c.id === value) ? value : undefined,
      },
      providerLevels,
      ...(!disabled && { customModelStart: choices.length }),
    }
  }

  private currentModel(checked: CheckedAgent): Selection | undefined {
    const { agentId, model, customModelStart } = checked
    if (!model || customModelStart === undefined || !this.savedModels) return model
    // Re-read the *persisted* list at the point of use. An untrusted draft cannot introduce an
    // arbitrary id, retain a removed custom model, or manufacture a provider choice.
    model.choices.length = customModelStart
    const ids = new Set(model.choices.map((c) => c.id))
    for (const raw of this.savedModels(agentId)) {
      const id = raw.trim()
      if (
        !validId(id) ||
        id.length > 200 ||
        ids.has(id) ||
        id.startsWith('kettu_') ||
        id.startsWith('kettu-provider:') ||
        (harnessOf(agentId) === 'antigravity' && !isValidAgyModelId(id))
      )
        continue
      ids.add(id)
      model.choices.push({ id, name: `Custom/${id}` })
    }
    return model
  }

  /** An agent preview or draft can outlive edits made in Settings. The host must still offer
   * the selected provider model and allow the official source at the point of use. */
  async validateModelSource(agent: string, project: string | null, model?: string): Promise<void> {
    const checked = this.checked
    if (!checked || checked.agentId !== agent || checked.project !== project)
      throw new PreviewError('agent_unavailable')
    if (!this.savedModels || !supportsModelProviders(harnessOf(checked.agentId))) return
    const status = requireStatusInstalled(await this.resolveStatus(checked.agentId))
    const refreshed = await this.modelSources(status, undefined, this.currentModel(checked))
    if (checked !== this.checked) throw new PreviewError('agent_unavailable')
    if (model !== undefined && !refreshed.model?.choices.some((choice) => choice.id === model))
      throw new PreviewError('agent_unavailable')
    if (model === undefined && refreshed.model?.value !== checked.model?.value)
      throw new PreviewError('agent_unavailable')
  }

  modelChoices(): Choice[] {
    return structuredClone((this.checked && this.currentModel(this.checked)?.choices) ?? [])
  }

  private needsRetry(agent: AgentId): boolean {
    return this.catalog ? this.catalog.needsRetry(agent) : this.failed.has(agent)
  }

  private markFailed(agent: AgentId): void {
    if (this.catalog) this.catalog.markFailed(agent)
    else this.failed.add(agent)
  }

  private clearFailed(agent: AgentId): void {
    if (this.catalog) this.catalog.clearFailed(agent)
    else this.failed.delete(agent)
  }

  private async resolveStatus(agent: AgentId): Promise<AgentStatus | undefined> {
    if (this.catalog) {
      if (this.catalog.wasRemoved(agent)) return undefined
      const known = this.catalog.statusOf(agent)
      if (known) return known
      if (this.catalog.isCalibrated) return undefined
    }
    const statuses = await this.port.request('agents.list', undefined)
    return statuses.find((item) => item.id === agent)
  }

  async list(onStatus?: (status: AgentStatus) => void): Promise<LiveAgent[]> {
    try {
      const statuses = await this.port.request('agents.list', undefined)
      const agents = projectStatuses(statuses, onStatus)
      const current = agents.find((agent) => agent.id === this.checked?.agentId)
      if (!current || !isUsableState(current.state)) this.checked = undefined
      return agents
    } catch (error) {
      this.checked = undefined
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  async check(
    agent: string,
    project: string | null,
    options?: CheckAgentOptions,
  ): Promise<LiveAgent> {
    const revision = ++this.revision
    this.checked = undefined
    const stale = () => revision !== this.revision || options?.stale?.() === true
    let visibleAgent: AgentId | undefined
    try {
      if (
        !isAgentId(agent) ||
        (project !== null && (typeof project !== 'string' || !project.trim()))
      ) {
        throw new PreviewError('invalid_request')
      }
      const current = await this.resolveStatus(agent)
      if (stale()) throw new PreviewError('agent_unavailable')
      if (!current || !visible(current)) {
        throw new PreviewError('agent_unavailable')
      }
      visibleAgent = agent
      const params = { agentId: agent }
      const forceCheck = options?.retry === true || this.needsRetry(agent)
      let installed = current
      if (forceCheck || !isUsableState(stateOf(current))) {
        const before = this.catalog?.statusOf(agent)
        const checkedStatuses = await this.port.request('agents.check', params)
        if (stale()) throw new PreviewError('agent_unavailable')
        // A removal or sign-in change received during the check takes precedence.
        const latest = this.catalog?.statusOf(agent)
        if (this.catalog?.wasRemoved(agent) || latest !== before) {
          installed = requireStatusInstalled(latest)
        } else {
          const match = checkedStatuses.find((item) => item.id === agent)
          this.catalog?.applyChecked(agent, match)
          installed = requireStatusInstalled(match)
        }
      }

      let entry = options?.cached
      if (forceCheck || entry?.agentId !== agent || entry.provisional) {
        // Only binary agents eligible for first-run discovery need a snapshot
        // before the read. The host checks project defaults and config freshness.
        let bootstrap = false
        if (canBootstrapFirstOptions(agent, installed)) {
          const cached = (await this.port.request('agents.options', undefined)).find(
            (item) => item.agentId === agent,
          )
          if (stale()) throw new PreviewError('agent_unavailable')
          bootstrap = !cached || cached.provisional === true
        }
        if (bootstrap) {
          await this.port.request('agents.readFirstOptions', params)
        } else {
          await this.port.request('agents.readOptions', { ...params, projectPath: project })
        }
        if (stale()) throw new PreviewError('agent_unavailable')
        entry = (await this.port.request('agents.options', undefined)).find(
          (item) => item.agentId === agent,
        )
      }
      if (stale()) throw new PreviewError('agent_unavailable')
      // Both option reads can resolve after marking the agent as requiring sign-in.
      const status = requireStatusInstalled(await this.resolveStatus(agent))
      if (stale()) throw new PreviewError('agent_unavailable')
      const result = await this.applyOptions(status, project, entry, stale)
      this.clearFailed(agent)
      return result
    } catch (error) {
      if (visibleAgent && !stale()) this.markFailed(visibleAgent)
      throw new PreviewError(toSafeErrorCode(error, 'agent_unavailable'))
    }
  }

  private async applyOptions(
    status: AgentStatus,
    project: string | null,
    entry: AgentOptions | undefined,
    stale: () => boolean,
  ): Promise<LiveAgent> {
    const sources = await this.modelSources(
      status,
      entry,
      selection(entry, project, 'model', this.hostPlatform),
    )
    if (stale()) throw new PreviewError('agent_unavailable')
    this.catalog?.assertUsable(status.id)
    const { model, customModelStart } = sources
    const mode = selection(entry, project, 'mode', this.hostPlatform)
    this.checked = {
      agentId: status.id,
      project,
      ...sources,
      mode,
      entry,
      revisions: new Map(),
      picks: this.checked?.picks ?? new Map(),
      efforts: this.checked?.efforts ?? new Map(),
    }
    return {
      id: status.id,
      name: status.name,
      state: 'available',
      models: this.modelChoices(),
      ...(customModelStart !== undefined && { customModelStart }),
      modes: structuredClone(mode?.choices ?? []),
      ...(model?.value && { model: model.value }),
      ...(mode?.value && { mode: mode.value }),
    }
  }

  async refresh(entry?: AgentOptions): Promise<LiveAgent | undefined> {
    const checked = this.checked
    if (!checked || (entry && checked.agentId !== entry.agentId)) return
    const revision = ++this.revision
    const stale = () => revision !== this.revision
    try {
      const status = requireStatusInstalled(this.catalog?.statusOf(checked.agentId))
      return await this.applyOptions(status, checked.project, entry ?? checked.entry, stale)
    } catch (error) {
      if (stale()) return
      this.checked = undefined
      throw error
    }
  }

  draftSettings(model: string | undefined) {
    const checked = this.checked
    if (!checked) throw new PreviewError('agent_unavailable')
    this.catalog?.assertUsable(checked.agentId)
    if (
      model !== undefined &&
      !this.currentModel(checked)?.choices.some((choice) => choice.id === model)
    )
      throw new PreviewError('invalid_request')
    const revision = checked.revisions.get(model) ?? randomUUID()
    checked.revisions.set(model, revision)
    const controls = draftControls(checked, model)
    return {
      agentId: checked.agentId,
      revision,
      controls,
      pick(kind: ControlKind, value: string | boolean) {
        if (checked.revisions.get(model) !== revision) throw new PreviewError('conflict')
        const option = controls.find((c) => c.kind === kind)?.option
        if (!option || !isConfigValue(option, value)) throw new PreviewError('invalid_request')
        if (option.locked) throw new PreviewError('operation_restricted')
        if (kind === 'effort' && typeof value === 'string')
          checked.efforts.set(model ?? checked.model?.value, value)
        else checked.picks.set(kind, { id: option.id, value })
        checked.revisions.clear()
      },
    }
  }

  createParams(
    agent: string,
    project: string | null,
    model?: string,
    mode?: string,
  ): Pick<HostParams<'sessions.create'>, 'agentId' | 'projectPath' | 'options'> {
    const checked = this.checked
    if (!checked || checked.agentId !== agent || checked.project !== project) {
      throw new PreviewError('agent_unavailable')
    }
    this.catalog?.assertUsable(checked.agentId)
    // Only user picks override the host's current defaults, especially its permission mode.
    const options: Record<string, string | boolean> = {}
    const { controls } = this.draftSettings(model)
    setChoice(options, checked.model, model)
    for (const { option, picked } of controls) {
      if (picked !== undefined) options[option.id] = picked
    }
    setChoice(options, checked.mode, mode)
    return {
      agentId: checked.agentId,
      projectPath: project,
      ...(Object.keys(options).length && { options }),
    }
  }
}
