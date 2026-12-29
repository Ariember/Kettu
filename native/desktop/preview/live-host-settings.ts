// Only the Settings window in the main local client can ask for a projected
// section. A remote workspace never gets a service to issue raw admin calls.
import { isPort } from '@shared/remote/address'
import { listenText } from '@shared/remote/listen'
import {
  assertRemoteSettingsPatchAllowed,
  readOnlyHostKeys,
  splitSettingsPatch,
  withHostSettings,
  type HostSettingsPart,
} from '@shared/remote/host-admin'
import { defaultAgentChoice, defaultAgentPatch } from '@shared/agent-availability'
import type { AgentStatus } from '@shared/agent-host'
import {
  isAgentId,
  isHarnessId,
  isRetiredHarness,
  type AgentId,
  type HarnessId,
} from '@shared/agents'
import { portErrorCode } from '@shared/port-rpc'
import {
  readPairedHarnessProgram,
  resetPairedHarnessBinary,
  setPairedHarnessBinary,
  useFoundPairedHarnessBinary,
} from './live-agent-controls'
import { mapAgentHostError, type WireHarnessProgram } from './live-settings-agents'
import { workflowSettings } from './live-workflow-settings'
import { hostSettingFields as fields } from './host-setting-fields'
import { editHostBlockedApp, readHostOptions, revokeHostApp } from './live-host-options'
import {
  DEFAULT_AGENT_UNSET,
  DEFAULT_SETTINGS,
  isValidInboxMinFreeBytes,
  type DefaultAgentUnset,
  type SettingsPatch,
  type SettingsFile,
} from '@shared/settings'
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
  customProgram?: boolean
  canChooseProgram?: boolean
  missingCustomProgram?: boolean
  hasFoundProgram?: boolean
}
export interface HostSettingsView {
  hostId: string
  generation: number
  section: string
  fields: Field[]
  confirmDisable?: { item: AgentId; running: number }
  program?: WireHarnessProgram
}

type TextProjection = (value: unknown, limit: number) => string | null

const MIB = 1024 * 1024
const GIB = 1024 * 1024 * 1024
const INBOX_MIN_FREE_PRESETS: readonly Choice[] = [
  { value: 256 * MIB, label: '256 MB' },
  { value: 512 * MIB, label: '512 MB' },
  { value: 1 * GIB, label: '1 GB' },
  { value: 2 * GIB, label: '2 GB' },
  { value: 5 * GIB, label: '5 GB' },
]

function formatStorageBytes(bytes: number): string {
  if (bytes >= GIB && bytes % GIB === 0) return `${bytes / GIB} GB`
  if (bytes >= GIB) return `${(bytes / GIB).toFixed(1)} GB`
  if (bytes >= MIB && bytes % MIB === 0) return `${bytes / MIB} MB`
  if (bytes >= MIB) return `${Math.round(bytes / MIB)} MB`
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`
  return `${bytes} B`
}

function remoteFieldPatch(
  key: SettingId,
  value: SettingScalar,
  file: SettingsFile,
  item: AgentId | null,
): SettingsPatch | null {
  switch (key) {
    case 'remote.user-forwards':
      return { remote: { allowUserForwards: value === true } }
    case 'remote.allow-lan-forwards':
      return { remote: { allowLanForwards: value === true } }
    case 'remote.inbox-confirm':
      return { remote: { inbox: { requireConfirm: value === true } } }
    case 'remote.inbox-min-free':
      return { remote: { inbox: { minFreeBytes: Number(value) } } }
    default:
      return CATALOG[key].patch?.(value, file, item) ?? null
  }
}

function isRemoteWritableField(
  file: SettingsFile,
  key: SettingId,
  value: SettingScalar,
  choices: readonly Choice[],
  item: AgentId | null,
): boolean {
  const entry = CATALOG[key]
  if (entry.part !== 'host' && entry.part !== 'desktop') return false
  const sample =
    entry.kind === 'switch'
      ? !value
      : (choices.find((option) => option.value !== value)?.value ?? value)
  const rawPatch = remoteFieldPatch(key, sample, file, item)
  if (!rawPatch) return false
  const { host, client } = splitSettingsPatch(rawPatch)
  if (!host || client || readOnlyHostKeys({ ...rawPatch }).length > 0) return false
  try {
    assertRemoteSettingsPatchAllowed(file, { ...host })
  } catch {
    return false
  }
  return true
}

function projectField(
  file: SettingsFile,
  key: SettingId,
  item: AgentId | null = null,
): Field | null {
  const entry = CATALOG[key]
  if (!entry.get || !['switch', 'choice', 'number'].includes(entry.kind)) return null
  if (entry.item && (key !== 'agents.at-limit' || !item)) return null
  const value = entry.get(file, item)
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
  if (key === 'remote.inbox-min-free') {
    if (!isValidInboxMinFreeBytes(value)) throw new PreviewError('request_failed')
    choices.push(...INBOX_MIN_FREE_PRESETS)
    if (!INBOX_MIN_FREE_PRESETS.some((option) => option.value === value)) {
      choices.push({ value, label: formatStorageBytes(value) })
    }
  } else if (
    entry.kind === 'number' &&
    entry.min !== undefined &&
    entry.max !== undefined &&
    entry.max - entry.min <= 100
  ) {
    if (entry.nullable) choices.push({ value: null, label: '∞' })
    for (let i = entry.min; i <= entry.max; i++) choices.push({ value: i, label: String(i) })
  }
  // A switch can only send a boolean, and all other edits must be from the displayed choices.
  // Editability strictly follows HOST_SETTING_KEYS and READ_ONLY_HOST_SETTING_KEYS.
  const editable =
    isRemoteWritableField(file, key, value, choices, item) &&
    (entry.kind === 'switch' || choices.length > 0)
  return { key, value, editable, ...(choices.length ? { choices } : {}) }
}

function directActive(file: SettingsFile): boolean {
  const directFree = (file.remote.relay && file.cloud.enabled) || file.remote.ownRelayEnabled
  return !directFree || file.remote.direct.enabled
}

function supported(part: HostSettingsPart, file: SettingsFile, key: SettingId) {
  // Older hosts supply defaults for display. Never send a write for a field
  // they did not advertise, even if a newer client knows its schema.
  switch (key) {
    case 'remote.host-name':
      return Object.hasOwn(part.remote, 'name')
    case 'remote.direct-web':
    case 'remote.direct-port':
    case 'remote.direct-listen':
      return directActive(file)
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
    case 'general.agent-passwords':
      return Object.hasOwn(part.general, 'agentPasswords')
    case 'computer-use.enabled':
      return part.computerUse !== undefined && Object.hasOwn(part.computerUse, 'enabled')
    case 'computer-use.pause-on-use':
      return part.computerUse !== undefined && Object.hasOwn(part.computerUse, 'pauseOnUse')
    case 'computer-use.allow-remote-agent-automation':
      return (
        part.computerUse !== undefined &&
        Object.hasOwn(part.computerUse, 'allowRemoteAgentAutomation')
      )
    case 'agents.at-limit':
      return part.atLimit !== undefined
    case 'general.tool-loop-abort-cap':
      return Object.hasOwn(part.general, 'toolLoopAbortCap')
    case 'agents.idle-compact':
      return part.idleSessions?.compact !== undefined
    case 'agents.idle-compact-min-percent':
      return part.idleSessions?.compactMinPercent !== undefined
    case 'agents.idle-compact-lead-minutes':
      return part.idleSessions?.compactLeadMinutes !== undefined
    case 'agents.idle-compact-short-cache':
      return part.idleSessions?.compactShortCache !== undefined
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
  if (
    part.atLimit !== undefined &&
    (!part.atLimit || typeof part.atLimit !== 'object' || Array.isArray(part.atLimit))
  )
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
  const unset = file.general.defaultAgentUnset
  if (unset !== undefined && !DEFAULT_AGENT_UNSET.includes(unset))
    throw new PreviewError('request_failed')
  const choices: Choice[] = [
    ...(unset !== undefined
      ? [{ value: 'last', label: 'general.defaultAgent.lastUsed', localized: true as const }]
      : []),
    { value: null, label: 'general.defaultAgent.askEachTime', localized: true },
    ...enabledAgents(agents, text)
      .filter((a) => !file.disabledAgents.includes(a.id))
      .map(({ id, name }) => ({ value: id, label: name })),
  ]
  const raw = file.general.defaultAgent
  if (raw !== null && !isAgentId(raw)) throw new PreviewError('request_failed')
  const choice = defaultAgentChoice(file.general)
  const value = choice === 'ask' ? null : choice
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
  const repeated =
    edit.key === 'agents.workflow-auto' ||
    edit.key === 'agents.agents' ||
    edit.key === 'agents.at-limit'
  const keys = ['generation', 'key', 'before', 'value', ...(repeated ? ['item'] : [])]
  if (edit.key === 'general.agent-passwords' && edit.value === true) {
    if (edit.confirmed !== true) throw new PreviewError('operation_restricted')
    keys.push('confirmed')
  }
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

type HarnessProgramEdit =
  | { generation: number; key: 'harnesses.program'; item: HarnessId; op: 'read' | 'reset' }
  | {
      generation: number
      key: 'harnesses.program'
      item: HarnessId
      op: 'set' | 'useFound'
      path: string
    }

function isHarnessProgramEdit(section: string, edit: unknown): boolean {
  return (
    section === 'harnesses' &&
    typeof edit === 'object' &&
    edit !== null &&
    !Array.isArray(edit) &&
    'key' in edit &&
    edit.key === 'harnesses.program'
  )
}

function validateHarnessProgramEdit(raw: unknown, generation: number): HarnessProgramEdit {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('invalid_request')
  }
  const edit = raw as Record<string, unknown>
  const op = edit.op
  if (op !== 'read' && op !== 'set' && op !== 'reset' && op !== 'useFound') {
    throw new PreviewError('invalid_request')
  }
  const needsPath = op === 'set' || op === 'useFound'
  const allowed = needsPath
    ? ['generation', 'key', 'item', 'op', 'path']
    : ['generation', 'key', 'item', 'op']
  if (
    Object.keys(edit).length !== allowed.length ||
    !allowed.every((k) => Object.hasOwn(edit, k))
  ) {
    throw new PreviewError('unexpected_field')
  }
  if (edit.generation !== generation) throw new PreviewError('operation_restricted')
  if (!isHarnessId(edit.item) || isRetiredHarness(edit.item) || edit.item === 'fake-agent') {
    throw new PreviewError('invalid_request')
  }
  if (needsPath) {
    const file = edit.path
    if (
      typeof file !== 'string' ||
      file.trim().length === 0 ||
      file.length > 32_767 ||
      /[\p{Cc}\ud800-\udfff]/u.test(file)
    ) {
      throw new PreviewError('invalid_path')
    }
    return {
      generation,
      key: 'harnesses.program',
      item: edit.item,
      op,
      path: file,
    }
  }
  return {
    generation,
    key: 'harnesses.program',
    item: edit.item,
    op,
  }
}

function mapPairedBinaryError(error: unknown, isPathOp: boolean): PreviewError {
  if (error instanceof PreviewError) return error
  if (isPathOp && portErrorCode(error) === 'invalid_params') {
    return new PreviewError('invalid_path')
  }
  return mapAgentHostError(error, 'request_failed')
}

function makePatch(file: SettingsFile, change: ReturnType<typeof validateEdit>) {
  const { key, before, value, item } = change
  const field = projectField(file, key, item)
  const entry = CATALOG[key]
  if (!field?.editable || field.value !== before || before === value)
    throw new PreviewError('operation_restricted')
  if (
    entry.kind === 'switch'
      ? typeof value !== 'boolean'
      : !field.choices?.some((c) => c.value === value)
  )
    throw new PreviewError('invalid_request')
  const rawPatch = remoteFieldPatch(key, value as SettingScalar, file, item)
  if (!rawPatch) throw new PreviewError('operation_restricted')
  return updatePatch(file, rawPatch)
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
  const appEdit =
    section === 'permissions' && typeof edit === 'object' && edit !== null && 'key' in edit
      ? edit.key === 'computer-use.allowed-apps'
        ? revokeHostApp
        : edit.key === 'computer-use.blocked-apps'
          ? editHostBlockedApp
          : null
      : null
  const programOp = isHarnessProgramEdit(section, edit)
    ? validateHarnessProgramEdit(edit, generation)
    : null
  const change =
    edit === undefined || appEdit || programOp ? null : validateEdit(section, edit, generation)
  const assertConnected = () => {
    if (hub.settingsPort(hostId).generation !== generation) throw new PreviewError('session_closed')
  }
  const port = hub.port(hostId)
  let programView: WireHarnessProgram | undefined
  if (programOp) {
    try {
      if (programOp.op === 'read') {
        programView = await readPairedHarnessProgram(port, admin, programOp.item)
      } else if (programOp.op === 'reset') {
        programView = await resetPairedHarnessBinary(port, admin, programOp.item)
      } else if ('path' in programOp) {
        if (typeof admin.setAgentBinary !== 'function') {
          throw new PreviewError('unsupported_op')
        }
        const binaryAdmin = { setAgentBinary: admin.setAgentBinary }
        programView =
          programOp.op === 'set'
            ? await setPairedHarnessBinary(port, binaryAdmin, programOp.item, programOp.path)
            : await useFoundPairedHarnessBinary(port, binaryAdmin, programOp.item, programOp.path)
      } else {
        throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw mapPairedBinaryError(error, programOp.op === 'set' || programOp.op === 'useFound')
    }
    assertConnected()
  }
  let part = appEdit ? await appEdit(hub, hostId, generation, edit) : await admin.get()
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
    if (!supported(part, file, key)) throw new PreviewError('operation_restricted')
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
        if (value !== null && value !== 'last' && !isAgentId(value))
          throw new PreviewError('invalid_request')
        patch = updatePatch(file, {
          general: defaultAgentPatch((value ?? 'ask') as AgentId | DefaultAgentUnset, file.general),
        })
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
      } else if (key === 'remote.host-name') {
        const current = text(file.remote.name, 64)
        if (before !== current) throw new PreviewError('operation_restricted')
        if (value !== null && typeof value !== 'string') throw new PreviewError('invalid_request')
        if (typeof value === 'string' && /[\p{Cc}\ud800-\udfff]/u.test(value)) {
          throw new PreviewError('invalid_request')
        }
        const trimmed = typeof value === 'string' ? value.trim() : ''
        if (trimmed.length > 64) throw new PreviewError('invalid_request')
        const nextName = trimmed.length === 0 ? null : trimmed
        if (nextName === current) throw new PreviewError('operation_restricted')
        patch = updatePatch(file, { remote: { name: nextName } })
      } else {
        if (
          key === 'agents.at-limit' &&
          (!item ||
            file.disabledAgents.includes(item) ||
            !enabledAgents(agents, text).some((a) => a.id === item && !a.disabled))
        )
          throw new PreviewError('operation_restricted')
        patch = makePatch(file, change)
      }
      if (!confirmDisable) {
        part = await admin.update(patch)
        file = unpack(part)
        const expected =
          key === 'remote.host-name'
            ? typeof value === 'string' && value.trim().length > 0
              ? value.trim()
              : null
            : value
        const saved =
          key === 'agents.agents' && item
            ? !file.disabledAgents.includes(item)
            : key === 'remote.host-name'
              ? text(file.remote.name, 64)
              : CATALOG[key].get?.(file, item)
        if (!supported(part, file, key) || saved !== expected)
          throw new PreviewError('request_failed')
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
      if (supported(part, file, 'remote.host-name')) {
        const name = text(file.remote.name, 64)
        items.push({
          key: 'remote.host-name',
          value: name,
          ...(name ? { display: name } : {}),
          editable: true,
        })
      }
      if (directActive(file)) {
        const { port, listen } = file.remote.direct
        if (port !== null) {
          if (!isPort(port)) throw new PreviewError('request_failed')
          items.push({
            key: 'remote.direct-port',
            value: String(port),
            display: String(port),
            editable: false,
          })
        } else {
          items.push({ key: 'remote.direct-port', value: 'unset', editable: false })
        }
        const targets = listen ?? null
        if (targets === null) {
          items.push({ key: 'remote.direct-listen', value: 'all', editable: false })
        } else if (targets.length === 0) {
          items.push({ key: 'remote.direct-listen', value: 'none', editable: false })
        } else {
          const shown = text(targets.map(listenText).join(', '), 512)
          if (!shown) throw new PreviewError('request_failed')
          items.push({
            key: 'remote.direct-listen',
            value: 'picked',
            display: shown,
            editable: false,
          })
        }
      }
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
        if (
          !agent.disabled &&
          !file.disabledAgents.includes(agent.id) &&
          supported(part, file, 'agents.at-limit')
        ) {
          const rule = projectField(file, 'agents.at-limit', agent.id)
          if (!rule) throw new PreviewError('request_failed')
          items.push({ ...rule, item: agent.id, label: agent.name })
        }
      }
      if (supported(part, file, 'general.default-agent'))
        items.push(defaultAgent(file, agents, text))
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
    case 'bots': {
      const { bots } = await port.request('bots.list', undefined)
      for (const bot of bots) add('agents.bots-manage', bot.name, text(bot.agentId, 80))
      break
    }
    case 'harnesses': {
      const seen = new Set<string>()
      const canSetBinary = typeof admin.setAgentBinary === 'function'
      for (const a of await port.request('agents.list', undefined)) {
        if (seen.has(a.harnessId) || a.uninstalled) continue
        seen.add(a.harnessId)
        if (typeof a.harnessName !== 'string') throw new PreviewError('request_failed')
        const label = text(a.harnessName, 128)
        if (!label) continue
        const canChooseProgram = Boolean(a.program ?? a.binaryCommand)
        const customProgram = Boolean(file.agents[a.harnessId]?.binaryPath ?? a.binaryOverride)
        const missing = a.reason?.kind === 'cannot-run' ? (a.reason.missing ?? null) : null
        items.push({
          key: 'harnesses.installed',
          item: a.harnessId,
          label,
          value: text(a.version, 36),
          ...(canSetBinary && (canChooseProgram || customProgram) ? { editable: true } : {}),
          ...(customProgram ? { customProgram: true } : {}),
          ...(canChooseProgram ? { canChooseProgram: true } : {}),
          ...(missing ? { missingCustomProgram: true } : {}),
          ...(missing?.found ? { hasFoundProgram: true } : {}),
        })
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
    case 'storage': {
      const [archived, usage] = await Promise.all([
        port.request('sessions.archivedStats', undefined),
        port.request('usage.status', undefined),
      ])
      if (usage.unavailable) throw new PreviewError('request_failed')
      items.push({ key: 'storage.archived', value: count(archived.topLevel) })
      for (const log of usage.logs) add('usage.logs', log.agentId, count(log.rows))
      break
    }
    case 'permissions': {
      if (supported(part, file, 'computer-use.allow-remote-agent-automation')) {
        items.push({
          key: 'computer-use.allow-remote-agent-automation',
          value: flag(file.computerUse.allowRemoteAgentAutomation),
          editable: false,
        })
      }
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
    if (!supported(part, file, key) || items.some((item) => item.key === key)) continue
    const field = projectField(file, key)
    if (field) items.push(field)
  }
  const order = fields[section]!
  items.sort((a, b) => order.indexOf(a.key) - order.indexOf(b.key))
  return {
    hostId,
    generation,
    section,
    fields: items,
    ...(confirmDisable && { confirmDisable }),
    ...(programView && { program: programView }),
  }
}
