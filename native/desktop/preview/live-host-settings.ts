// Only the Settings window in the main local client can ask for a projected
// section. A remote workspace never gets a service to issue raw admin calls.
import {
  assertRemoteSettingsPatchAllowed,
  readOnlyHostKeys,
  splitSettingsPatch,
  withHostSettings,
  type HostSettingsPart,
} from '@shared/remote/host-admin'
import type { AgentStatus } from '@shared/agent-host'
import { isAgentId, type AgentId } from '@shared/agents'
import { workflowSettings } from './live-workflow-settings'
import { hostSettingFields as fields } from './host-setting-fields'
import { readHostOptions, revokeHostApp } from './live-host-options'
import { DEFAULT_SETTINGS, type SettingsPatch, type SettingsFile } from '@shared/settings'
import { CATALOG, type SettingId, type SettingScalar } from '@shared/settings-catalog'
import { validateSettingsPatch } from '../../../src/host-services/settings-schema'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError } from './protocol'

type Choice = { value: SettingScalar; label: string; localized?: true }
type Field = {
  key: SettingId
  item?: string
  value?: SettingScalar
  editable?: boolean
  choices?: Choice[]
  label?: string
  display?: string
}
export interface HostSettingsView {
  hostId: string
  generation: number
  section: string
  fields: Field[]
  confirmDisable?: { item: AgentId; running: number }
}

type TextProjection = (value: unknown, limit: number) => string | null
function projectField(file: SettingsFile, key: SettingId, section: string): Field | null {
  const entry = CATALOG[key]
  if (!entry.get || entry.item || !['switch', 'choice', 'number'].includes(entry.kind)) return null
  const value = entry.get(file, null)
  if (value === undefined) return null
  if (entry.kind === 'switch' && typeof value !== 'boolean')
    throw new PreviewError('request_failed')
  if (
    entry.kind === 'number' &&
    !(entry.nullable && value === null) &&
    !Number.isSafeInteger(value)
  )
    throw new PreviewError('request_failed')
  const choices: Choice[] = []
  if (entry.kind === 'choice' && typeof entry.options !== 'function') {
    for (const option of entry.options ?? []) {
      const label = option.label
      if ('key' in label) choices.push({ value: option.value, label: label.key, localized: true })
      if ('text' in label) choices.push({ value: option.value, label: label.text })
    }
  }
  if (entry.kind === 'choice' && !choices.some((option) => option.value === value))
    throw new PreviewError('request_failed')
  if (
    entry.kind === 'number' &&
    entry.min !== undefined &&
    entry.max !== undefined &&
    entry.max - entry.min <= 100
  ) {
    if (entry.nullable) choices.push({ value: null, label: '∞' })
    for (let i = entry.min; i <= entry.max; i++) choices.push({ value: i, label: String(i) })
  }
  // A switch can only send a boolean, and all other edits must be from the displayed choices.
  const editable =
    !!entry.patch &&
    entry.access === 'change' &&
    entry.part === 'host' &&
    section !== 'permissions' &&
    section !== 'remote' &&
    (entry.kind === 'switch' || choices.length > 0)
  return { key, value, editable, ...(choices.length ? { choices } : {}) }
}

function supported(part: HostSettingsPart, key: SettingId) {
  // Older hosts supply defaults for display. Never send a write for a field
  // they did not advertise, even if a newer client knows its schema.
  switch (key) {
    case 'remote.user-forwards':
      return Object.hasOwn(part.remote, 'allowUserForwards')
    case 'remote.allow-lan-forwards':
      return (
        part.remote.allowUserForwards === true && Object.hasOwn(part.remote, 'allowLanForwards')
      )
    case 'remote.inbox-confirm':
    case 'remote.inbox-min-free':
      return part.remote.inbox !== undefined
    case 'general.default-agent':
      return Object.hasOwn(part.general, 'defaultAgent')
    case 'general.localize-upstream-titles':
      return Object.hasOwn(part.general, 'localizeUpstreamTitles')
    case 'general.strict-permissions':
      return Object.hasOwn(part.general, 'strictPermissions')
    case 'conversation.auto-switch-account-on-limit':
      return Object.hasOwn(part.general, 'autoSwitchAccountOnLimit')
    case 'conversation.auto-archive-finished-sessions':
      return Object.hasOwn(part.general, 'autoArchiveFinishedSessions')
    case 'agents.workflow-enabled':
      return Object.hasOwn(part.workflow, 'enabled')
    case 'artifacts.document-project-files':
      return Object.hasOwn(part.general, 'documentProjectFiles')
    case 'agents.bots-max-concurrent':
      return part.bots != null && Object.hasOwn(part.bots, 'maxConcurrent')
    case 'agents.bots-allow-handoff':
      return part.bots != null && Object.hasOwn(part.bots, 'allowAgentHandoff')
    case 'conversation.auto-archive-finished-bot-work':
      return Object.hasOwn(part.general, 'autoArchiveFinishedBotWork')
    default:
      return true
  }
}

function count(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('request_failed')
  }
  return value
}

function flag(value: unknown): boolean {
  if (typeof value !== 'boolean') throw new PreviewError('request_failed')
  return value
}

function unpack(part: HostSettingsPart) {
  if (!part || typeof part !== 'object' || !part.general || !part.workflow || !part.remote)
    throw new PreviewError('request_failed')
  return withHostSettings(DEFAULT_SETTINGS, part)
}

function enabledAgents(agents: AgentStatus[], text: TextProjection) {
  return agents.flatMap((agent) => {
    if (
      !isAgentId(agent.id) ||
      typeof agent.name !== 'string' ||
      (agent.disabled !== undefined && typeof agent.disabled !== 'boolean')
    )
      throw new PreviewError('request_failed')
    if (agent.uninstalled || agent.registered === false || agent.id === 'fake-agent') return []
    const label = text(agent.name, 128)
    if (!label) return []
    return [{ id: agent.id, name: label, disabled: agent.disabled }]
  })
}

function defaultAgent(file: SettingsFile, agents: AgentStatus[], text: TextProjection): Field {
  const choices: Choice[] = [
    { value: null, label: 'general.defaultAgent.askEachTime', localized: true },
    ...enabledAgents(agents, text)
      .filter((a) => !file.disabledAgents.includes(a.id))
      .map(({ id, name }) => ({ value: id, label: name })),
  ]
  const value = file.general.defaultAgent
  if (value !== null && !isAgentId(value)) throw new PreviewError('request_failed')
  return { key: 'general.default-agent', value, choices, editable: true }
}

function updatePatch(file: SettingsFile, raw: unknown) {
  const patch = validateSettingsPatch(raw)
  const { host, client } = splitSettingsPatch(patch)
  if (!host || client || readOnlyHostKeys({ ...patch }).length)
    throw new PreviewError('operation_restricted')
  assertRemoteSettingsPatchAllowed(file, { ...host })
  return host
}

function checkSwitch(before: unknown, value: unknown, actual: unknown): boolean {
  if (typeof actual !== 'boolean' || before !== actual || before === value)
    throw new PreviewError('operation_restricted')
  if (typeof value !== 'boolean') throw new PreviewError('invalid_request')
  return value
}

function memoryField(key: SettingId, value: unknown): Field {
  return { key, value: flag(value), editable: true }
}

function validateEdit(section: string, raw: unknown, generation: number) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw))
    throw new PreviewError('invalid_request')
  const edit = raw as Record<string, unknown>
  const repeated = edit.key === 'agents.workflow-auto' || edit.key === 'agents.agents'
  const keys = ['generation', 'key', 'before', 'value', ...(repeated ? ['item'] : [])]
  const confirmed = Object.hasOwn(edit, 'confirmedRunning')
  if (confirmed && edit.key === 'agents.agents' && edit.value === false)
    keys.push('confirmedRunning')
  if (Object.keys(edit).length !== keys.length || !keys.every((key) => Object.hasOwn(edit, key)))
    throw new PreviewError('unexpected_field')
  if (edit.generation !== generation) throw new PreviewError('operation_restricted')
  const key = fields[section]!.find((id) => id === edit.key)
  if (!key) throw new PreviewError('operation_restricted')
  const item = isAgentId(edit.item) && edit.item !== 'fake-agent' ? edit.item : null
  if (repeated && !item) throw new PreviewError('operation_restricted')
  const confirmedRunning = confirmed ? edit.confirmedRunning : undefined
  if (
    confirmed &&
    (typeof confirmedRunning !== 'number' ||
      !Number.isSafeInteger(confirmedRunning) ||
      confirmedRunning < 1)
  )
    throw new PreviewError('invalid_request')
  return { key, before: edit.before, value: edit.value, item, confirmedRunning }
}

function makePatch(file: SettingsFile, section: string, change: ReturnType<typeof validateEdit>) {
  const { key, before, value } = change
  const field = projectField(file, key, section)
  const entry = CATALOG[key]
  if (!field?.editable || !entry.patch || field.value !== before || before === value)
    throw new PreviewError('operation_restricted')
  if (
    entry.kind === 'switch'
      ? typeof value !== 'boolean'
      : !field.choices?.some((c) => c.value === value)
  )
    throw new PreviewError('invalid_request')
  return updatePatch(file, entry.patch(value as SettingScalar, file, null))
}

// List rows are projected individually. Never send the settings file, provider
// endpoints or headers, memory contents, drafts, log paths or raw host errors.
export async function readHostSettings(
  hub: RemoteHub,
  hostId: string,
  section: unknown,
  edit: unknown,
  text: TextProjection,
): Promise<HostSettingsView> {
  if (typeof section !== 'string' || !Object.hasOwn(fields, section))
    throw new PreviewError('invalid_request')
  const admin = hub.settingsPort(hostId)
  const { generation } = admin
  const revoke =
    section === 'permissions' &&
    typeof edit === 'object' &&
    edit !== null &&
    'key' in edit &&
    edit.key === 'computer-use.allowed-apps'
  const change = edit === undefined || revoke ? null : validateEdit(section, edit, generation)
  const assertConnected = () => {
    if (hub.settingsPort(hostId).generation !== generation) throw new PreviewError('session_closed')
  }
  const port = hub.port(hostId)
  let part = revoke ? await revokeHostApp(hub, hostId, generation, edit) : await admin.get()
  let file = unpack(part)
  let confirmDisable: HostSettingsView['confirmDisable']
  assertConnected()
  const agents =
    section === 'agents' || section === 'workflows'
      ? await port.request('agents.list', undefined)
      : []
  let memory = section === 'memory' ? await port.request('memory.overview', undefined) : null
  let workflow =
    section === 'workflows' ? await workflowSettings(port, { action: 'workflowSettings' }) : null
  assertConnected()
  if (change) {
    const { key, before, value, item } = change
    if (!supported(part, key)) throw new PreviewError('operation_restricted')
    if (key === 'memory.enabled' || key === 'memory.botEnabled') {
      if (!memory) throw new PreviewError('operation_restricted')
      const bot = key === 'memory.botEnabled'
      const enabled = checkSwitch(before, value, bot ? memory.botEnabled : memory.enabled)
      await port.request(bot ? 'memory.setBotEnabled' : 'memory.setEnabled', { enabled })
      assertConnected()
      memory = await port.request('memory.overview', undefined)
      if ((bot ? memory.botEnabled : memory.enabled) !== enabled)
        throw new PreviewError('request_failed')
    } else if (key === 'agents.workflow-suggest' || key === 'agents.workflow-auto') {
      if (!workflow) throw new PreviewError('operation_restricted')
      const auto = key === 'agents.workflow-auto'
      const read = (state: NonNullable<typeof workflow>) =>
        auto ? state.agents.find((a) => a.agentId === item)?.allowed : state.suggest
      const on = checkSwitch(before, value, read(workflow))
      if (auto && (!item || !enabledAgents(agents, text).some((a) => a.id === item && !a.disabled)))
        throw new PreviewError('operation_restricted')
      workflow = await workflowSettings(port, {
        action: 'workflowSettings',
        change: auto && item ? { autoPick: { [item]: on } } : { suggest: on },
      })
      if (read(workflow) !== on) throw new PreviewError('request_failed')
    } else {
      let patch: SettingsPatch
      if (key === 'general.default-agent') {
        const field = defaultAgent(file, agents, text)
        if (
          field.value !== before ||
          before === value ||
          !field.choices?.some((c) => c.value === value)
        )
          throw new PreviewError('operation_restricted')
        if (value !== null && !isAgentId(value)) throw new PreviewError('invalid_request')
        patch = updatePatch(file, { general: { defaultAgent: value } })
      } else if (key === 'agents.agents') {
        const agent = enabledAgents(agents, text).find((a) => a.id === item)
        if (!item || typeof agent?.disabled !== 'boolean' || !Object.hasOwn(part, 'disabledAgents'))
          throw new PreviewError('operation_restricted')
        const on = checkSwitch(before, value, !file.disabledAgents.includes(item))
        if (!on) {
          // Only inspect running work on an explicit disable. Session names,
          // workspaces and messages must never enter the Settings response.
          const sessions = await port.request('sessions.list', { excludeArchived: true })
          assertConnected()
          if (!Array.isArray(sessions)) throw new PreviewError('request_failed')
          const running = sessions.filter(
            (s) =>
              s.agentId === item && (s.status === 'running' || s.status === 'awaiting_permission'),
          ).length
          if (running > 0 && running !== change.confirmedRunning) confirmDisable = { item, running }
          part = await admin.get()
          assertConnected()
          file = unpack(part)
          if (!Object.hasOwn(part, 'disabledAgents') || file.disabledAgents.includes(item))
            throw new PreviewError('conflict')
        }
        const remaining = file.disabledAgents.filter((id) => id !== item)
        patch = updatePatch(file, { disabledAgents: on ? remaining : [...remaining, item] })
      } else {
        patch = makePatch(file, section, change)
      }
      if (!confirmDisable) {
        part = await admin.update(patch)
        file = unpack(part)
        const saved =
          key === 'agents.agents' && item
            ? !file.disabledAgents.includes(item)
            : CATALOG[key].get?.(file, null)
        if (!supported(part, key) || saved !== value) throw new PreviewError('request_failed')
      }
    }
    assertConnected()
  }
  const items: Field[] = await readHostOptions(hub, hostId, generation, section, part, text)
  const add = (key: SettingId, name: unknown, value: SettingScalar = null) => {
    if (typeof name !== 'string') throw new PreviewError('request_failed')
    const label = text(name, 128)
    if (label) items.push({ key, label, value })
  }
  switch (section) {
    case 'remote': {
      const name = text(file.remote.name, 64)
      if (name) items.push({ key: 'remote.host-name', display: name })
      break
    }
    case 'agents': {
      for (const agent of enabledAgents(agents, text)) {
        const editable =
          typeof agent.disabled === 'boolean' && Object.hasOwn(part, 'disabledAgents')
        items.push({
          key: 'agents.agents',
          label: agent.name,
          item: agent.id,
          ...(editable ? { value: !file.disabledAgents.includes(agent.id), editable: true } : {}),
        })
      }
      if (supported(part, 'general.default-agent')) items.push(defaultAgent(file, agents, text))
      break
    }
    case 'workflows': {
      if (!workflow) throw new PreviewError('request_failed')
      items.push({ key: 'agents.workflow-suggest', value: workflow.suggest, editable: true })
      const enabled = enabledAgents(agents, text)
      for (const a of workflow.agents) {
        const agent = enabled.find((other) => a.agentId === other.id)
        if (!agent || agent.disabled) continue
        items.push({
          key: 'agents.workflow-auto',
          item: a.agentId,
          label: agent.name,
          value: a.allowed,
          editable: true,
        })
      }
      break
    }
    case 'harnesses': {
      const seen = new Set<string>()
      for (const a of await port.request('agents.list', undefined)) {
        if (seen.has(a.harnessId) || a.uninstalled) continue
        seen.add(a.harnessId)
        add('harnesses.installed', a.harnessName, text(a.version, 36))
      }
      break
    }
    case 'roles': {
      const { roles } = await port.request('roles.list', undefined)
      for (const role of roles) add('agents.user-roles', role.title)
      break
    }
    case 'providers':
      for (const provider of await port.request('providers.list', undefined))
        add('providers.list', provider.name, text(provider.kind, 40))
      break
    case 'memory': {
      if (!memory) throw new PreviewError('request_failed')
      items.push(memoryField('memory.enabled', memory.enabled))
      if (memory.botEnabled !== undefined)
        items.push(memoryField('memory.botEnabled', memory.botEnabled))
      const backend = text(memory.providers?.defaultBackend, 80)
      if (backend) items.push({ key: 'memory.defaultBackend', value: backend })
      break
    }
    case 'bots': {
      const { bots } = await port.request('bots.list', undefined)
      for (const bot of bots) add('agents.bots-manage', bot.name, text(bot.agentId, 80))
      break
    }
    case 'usage': {
      const usage = await port.request('usage.status', undefined)
      if (usage.unavailable) throw new PreviewError('request_failed')
      for (const log of usage.logs) add('usage.logs', log.agentId, count(log.rows))
      break
    }
    case 'storage': {
      const archived = await port.request('sessions.archivedStats', undefined)
      items.push({ key: 'storage.archived', value: count(archived.topLevel) })
      break
    }
    case 'advanced':
      items.push({
        key: 'advanced.detailed-records',
        value: count(file.diagnostics.verboseUntil ?? 0) > Date.now(),
      })
      break
  }
  assertConnected()
  for (const key of fields[section]!) {
    if (!supported(part, key) || items.some((item) => item.key === key)) continue
    const field = projectField(file, key, section)
    if (field) items.push(field)
  }
  const order = fields[section]!
  items.sort((a, b) => order.indexOf(a.key) - order.indexOf(b.key))
  return { hostId, generation, section, fields: items, ...(confirmDisable && { confirmDisable }) }
}
