import { randomUUID } from 'node:crypto'
import { platform } from 'node:process'
import type { AgentOptions, AgentStatus, HostParams } from '@shared/agent-host'
import { harnessOf, isAgentId, isFullAccessMode, isStartMode, type AgentId } from '@shared/agents'
import { modelHasNoLevels } from '@shared/effort'
import { redactLogText } from '@shared/log/process-log'
import type { ConfigOption } from '@shared/thread'
import { withAgyModes } from '../../../src/agent-host/acp/agy-access'
import { isValidAgyModelId } from '../../../src/agent-host/acp/agy-model'
import { modeOf } from '../../../src/agent-host/codex/config'
import { t } from '../../../src/agent-host/i18n'
import { pathKey } from '../../../src/agent-host/paths'
import { parseEntryId, PreviewError, toSafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

interface Choice {
  id: string
  name: string
  fullAccess?: boolean
}

export interface LiveAgent {
  id: string
  name: string
  state: 'available' | 'unchecked' | 'missing' | 'auth_required' | 'unavailable'
  models: Choice[]
  modes: Choice[]
  model?: string
  mode?: string
}

interface Selection {
  optionId: string
  choices: Choice[]
  value?: string
}

interface CheckedAgent {
  agentId: AgentId
  project: string
  model?: Selection
  mode?: Selection
  efforts: Map<string | undefined, Selection & { revision: string; picked?: string }>
}

function visible(status: AgentStatus): boolean {
  return (
    isAgentId(status.id) &&
    harnessOf(status.id) !== 'fake-agent' &&
    status.harnessId !== 'fake-agent' &&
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

function requireInstalled(statuses: AgentStatus[], id: AgentId): AgentStatus {
  const status = statuses.find((item) => item.id === id && visible(item))
  if (!status) throw new PreviewError('agent_unavailable')
  const state = stateOf(status)
  if (state === 'auth_required') throw new PreviewError('auth_required')
  if (state !== 'available' && state !== 'unchecked') throw new PreviewError('agent_unavailable')
  return status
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
      ...(category === 'mode' && isFullAccessMode(value) && { fullAccess: true }),
    })
  }
  return [...choices.values()]
}

function selection(
  entry: AgentOptions | undefined,
  project: string,
  category: 'model' | 'mode',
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
    : category === 'model' && entry.defaults
      ? entry.defaults[pathKey(project, platform)]?.[option.id]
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

function draftLevels(entry: AgentOptions | undefined, model?: Selection): CheckedAgent['efforts'] {
  const levels: CheckedAgent['efforts'] = new Map()
  if (!entry) return levels
  const ownModel = entry.config.find((o) => o.category === 'model' && o.type === 'select')
  const ownLevel = entry.config.find((o) => o.category === 'thought_level' && o.type === 'select')
  // Do not reuse the default model's effort choices for an unobserved model.
  for (const key of model?.choices.map((c) => c.id) ?? [undefined]) {
    if (modelHasNoLevels(entry.noLevels, key)) continue
    const known = key && entry.levels && Object.hasOwn(entry.levels, key) ? entry.levels[key] : null
    const level = known ?? (ownModel?.value === key ? ownLevel : undefined)
    if (!level || level.category !== 'thought_level' || level.type !== 'select') continue
    if (entry.config.some((o) => o.id === level.id && o !== ownLevel)) continue
    const choices = selectChoices(entry.agentId, level)
    if (!choices.length) continue
    const value = entry.remembered[level.id] ?? (entry.provisional ? undefined : level.value)
    levels.set(key, {
      revision: randomUUID(),
      optionId: level.id,
      choices,
      value: choices.find((c) => c.id === value)?.id,
    })
  }
  return levels
}

function setChoice(
  options: Record<string, string>,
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
  private checked?: CheckedAgent
  private revision = 0

  constructor(private readonly port: HostRequester) {}

  async list(onStatus?: (status: AgentStatus) => void): Promise<LiveAgent[]> {
    try {
      const statuses = await this.port.request('agents.list', undefined)
      const shown = statuses.filter(visible)
      if (onStatus) shown.forEach(onStatus)
      const agents = shown.map((status) => ({
        id: status.id,
        name: status.name,
        state: stateOf(status),
        models: [],
        modes: [],
      }))
      const current = agents.find((agent) => agent.id === this.checked?.agentId)
      if (current?.state !== 'available' && current?.state !== 'unchecked') this.checked = undefined
      return agents
    } catch (error) {
      this.checked = undefined
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  async check(agent: string, project: string): Promise<LiveAgent> {
    const revision = ++this.revision
    this.checked = undefined
    try {
      if (!isAgentId(agent) || typeof project !== 'string' || !project.trim()) {
        throw new PreviewError('invalid_request')
      }
      if (!(await this.list()).some((item) => item.id === agent)) {
        throw new PreviewError('agent_unavailable')
      }
      const params = { agentId: agent }
      const installed = requireInstalled(await this.port.request('agents.check', params), agent)
      // readOptions only refreshes running agents on a cold profile. Bootstrap the
      // selected binary like New session does, never a package that might install on start.
      const harness = harnessOf(agent)
      if (
        (harness === 'codex' || harness === 'antigravity') &&
        installed.binaryPath &&
        !installed.package
      ) {
        await this.port.request('agents.readFirstOptions', params)
      }
      await this.port.request('agents.readOptions', { ...params, projectPath: project })
      const entries = await this.port.request('agents.options', undefined)
      // readOptions can resolve after marking the agent as requiring sign-in.
      const status = requireInstalled(await this.port.request('agents.list', undefined), agent)
      const entry = entries.find((item) => item.agentId === agent)
      const model = selection(entry, project, 'model')
      const mode = selection(entry, project, 'mode')
      if (revision !== this.revision) throw new PreviewError('agent_unavailable')
      this.checked = { agentId: agent, project, model, mode, efforts: draftLevels(entry, model) }
      return {
        id: agent,
        name: status.name,
        state: 'available',
        models: structuredClone(model?.choices ?? []),
        modes: structuredClone(mode?.choices ?? []),
        ...(model?.value && { model: model.value }),
        ...(mode?.value && { mode: mode.value }),
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'agent_unavailable'))
    }
  }

  draftEffort(model: string | undefined) {
    const checked = this.checked
    if (!checked) throw new PreviewError('agent_unavailable')
    if (model !== undefined && !checked.model?.choices.some((choice) => choice.id === model))
      throw new PreviewError('invalid_request')
    return checked.efforts.get(model)
  }

  createParams(
    agent: string,
    project: string,
    model?: string,
    mode?: string,
  ): Pick<HostParams<'sessions.create'>, 'agentId' | 'projectPath' | 'options'> {
    const checked = this.checked
    if (!checked || checked.agentId !== agent || checked.project !== project) {
      throw new PreviewError('agent_unavailable')
    }
    // Only user picks override the host's current defaults, especially its permission mode.
    const options: Record<string, string> = {}
    setChoice(options, checked.model, model)
    const effort = this.draftEffort(model)
    setChoice(options, effort, effort?.picked)
    setChoice(options, checked.mode, mode)
    return {
      agentId: checked.agentId,
      projectPath: project,
      ...(Object.keys(options).length && { options }),
    }
  }
}
