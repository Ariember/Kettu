// Installed plugin controls service for GPUI --live mode.
// Uses the official plugin-contract, plugin-choices, plugin-controls, plugin-settings,
// plugin-activity, plugin-native, and plugin-recalls shared types and host RPCs.
// Secrets never leave the host key store; update approvals and project consents are bound
// to server-held opaque handles and TOCTOU-rechecked before mutation.
import { createHash, randomBytes } from 'node:crypto'
import type { AgentOptions, AgentStatus, HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import { offeredProviderModels, type ModelProvider } from '@shared/providers'
import {
  isPluginActivityKind,
  type PluginActivityEntry,
  type PluginActivityKind,
} from '@shared/plugin-activity'
import {
  controlsOffered,
  isPluginLimit,
  isPluginWidestMode,
  widestModesOffered,
  type PluginControls,
  type PluginWidestMode,
} from '@shared/plugin-controls'
import { programName } from '@shared/plugin-native'
import { recallText, type PluginRecallState } from '@shared/plugin-recalls'
import { parseLinkPattern } from '@shared/plugin-refs'
import {
  checkSetting,
  declaredSettings,
  effectiveSetting,
  isEmptySetting,
  isPluginSettingType,
  modelChoice,
  shownSettings,
  type PluginSetting,
  type PluginSettingType,
  type PluginSettingValue,
} from '@shared/plugin-settings'
import {
  describePermission,
  PLUGIN_ID,
  PLUGIN_LOG_BUFFER_LIMIT,
  PLUGIN_SECRET_BYTES,
  PLUGIN_SETTING_KEY,
  pluginState,
  pluginText,
  settingDescription,
  settingTitle,
  type InstalledKettuPlugin,
  type PluginLogEntry,
  type PluginProjectAddAsk,
  type PluginState,
  type PluginTemplateSummary,
  type PluginTexts,
} from '@shared/plugins'
import {
  sortProjectConfigConsents,
  type ProjectConfigConsentRow,
} from '@shared/project-config-consent'
import { pluginUpdateReview } from '../../../src/agent-host/plugins/update-review'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const REVIEW_HANDLE_RE = /^upd_[0-9a-f]{32}$/
const CONSENT_HANDLE_RE = /^pc_[0-9a-f]{24}$/
const ACTION_ID_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,63}$/
const REQUEST_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/
const RECALL_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/
const SAFE_KETTU_ORIGIN = /^@[a-z0-9][a-z0-9-]{0,31}\/[a-z0-9][a-z0-9._-]{0,63}$/

const REVIEW_TTL_MS = 10 * 60_000
const EVENT_COALESCE_MS = 400
const MAX_LOGS = PLUGIN_LOG_BUFFER_LIMIT
const MAX_ACTIVITY_ENTRIES = 500
const MAX_WARNINGS = 12
const MAX_LIST_ITEMS = 64
const MAX_LOG_TEXT_CHARS = 2_000
const MAX_ASK_REASON_CHARS = 500
const MAX_ASK_PATH_CHARS = 1_024

const GET_KEYS = new Set(['action', 'pluginId'])
const SET_ENABLED_KEYS = new Set(['action', 'pluginId', 'enabled', 'acceptRecall'])
const SET_SETTING_KEYS = new Set(['action', 'pluginId', 'key', 'value'])
const SET_SECRET_KEYS = new Set(['action', 'pluginId', 'key', 'value'])
const SET_TOOL_AGENTS_KEYS = new Set(['action', 'pluginId', 'agents'])
const SET_CONTROLS_KEYS = new Set([
  'action',
  'pluginId',
  'sessionsAtOnce',
  'sessionsPerDay',
  'widestMode',
  'approves',
])
const SET_LISTEN_LAN_KEYS = new Set(['action', 'pluginId', 'open'])
const START_PROGRAM_KEYS = new Set(['action', 'pluginId'])
const LOGS_KEYS = new Set(['action', 'pluginId'])
const CLEAR_LOGS_KEYS = new Set(['action', 'pluginId'])
const ACTIVITY_KEYS = new Set(['action', 'pluginId'])
const CLEAR_ACTIVITY_KEYS = new Set(['action', 'pluginId'])
const RELOAD_KEYS = new Set(['action', 'pluginId'])
const CHECK_UPDATES_KEYS = new Set(['action', 'pluginId'])
const APPLY_UPDATE_KEYS = new Set(['action', 'pluginId', 'reviewHandle', 'confirmed'])
const DECLINE_UPDATE_KEYS = new Set(['action', 'pluginId', 'reviewHandle'])
const RESTORE_UPDATE_KEYS = new Set(['action', 'pluginId', 'reviewHandle'])
const ROLLBACK_KEYS = new Set(['action', 'pluginId', 'reviewHandle'])
const PENDING_PROJECT_ADDS_KEYS = new Set(['action', 'pluginId'])
const ANSWER_PROJECT_ADD_KEYS = new Set(['action', 'pluginId', 'requestId', 'allow'])
const PROJECT_CONSENTS_KEYS = new Set(['action'])
const CHANGE_PROJECT_CONSENT_KEYS = new Set(['action', 'handle', 'revision'])
const RUN_ACTION_KEYS = new Set(['action', 'pluginId', 'actionId'])

type ParsedControlsRequest =
  | { action: 'controls.get'; pluginId: string }
  | {
      action: 'controls.setEnabled'
      pluginId: string
      enabled: boolean
      acceptRecall?: string
    }
  | {
      action: 'controls.setSetting'
      pluginId: string
      key: string
      value: PluginSettingValue
    }
  | { action: 'controls.setSecret'; pluginId: string; key: string; value: string | null }
  | { action: 'controls.setToolAgents'; pluginId: string; agents: 'all' | AgentId[] }
  | {
      action: 'controls.setControls'
      pluginId: string
      controls: Partial<PluginControls>
    }
  | { action: 'controls.setListenLan'; pluginId: string; open: boolean }
  | { action: 'controls.startProgram'; pluginId: string }
  | { action: 'controls.logs'; pluginId: string }
  | { action: 'controls.clearLogs'; pluginId: string }
  | { action: 'controls.activity'; pluginId: string }
  | { action: 'controls.clearActivity'; pluginId: string }
  | { action: 'controls.reload'; pluginId: string }
  | { action: 'controls.checkUpdates'; pluginId: string }
  | {
      action: 'controls.applyUpdate'
      pluginId: string
      reviewHandle: string
      confirmed: boolean
    }
  | { action: 'controls.declineUpdate'; pluginId: string; reviewHandle: string }
  | { action: 'controls.restoreUpdate'; pluginId: string; reviewHandle: string }
  | { action: 'controls.rollBack'; pluginId: string; reviewHandle: string }
  | { action: 'controls.pendingProjectAdds'; pluginId: string | null }
  | {
      action: 'controls.answerProjectAdd'
      pluginId: string
      requestId: string
      allow: boolean
    }
  | { action: 'controls.projectConsents' }
  | { action: 'controls.allowProjectConsent'; handle: string; revision: number }
  | { action: 'controls.resetProjectConsent'; handle: string; revision: number }
  | { action: 'controls.runAction'; pluginId: string; actionId: string }

export interface WireControlPermission {
  permission: string
  risk: 'normal' | 'caution' | 'high'
  isNetwork: boolean
  domain: string | null
}

export interface WireControlSettingOption {
  value: string
  title: string
}

export interface WireControlSettingSection {
  before: string
  title: string
  description: string
}

export interface WireControlSetting {
  key: string
  type: PluginSettingType
  title: string
  description: string
  required: boolean
  isSet: boolean
  value: PluginSettingValue
  options: WireControlSettingOption[]
  min: number | null
  max: number | null
  step: number | null
  unit: string | null
  reach: 'open' | 'nothing' | 'unchosen' | null
}

export interface WireControlGuardrails {
  sessionsAtOnce: number | null
  sessionsPerDay: number | null
  widestMode: PluginWidestMode
  approves: boolean
  offerLimits: boolean
  offerWidestMode: boolean
  offerApproves: boolean
  widestModes: PluginWidestMode[]
}

export interface WireControlAgentOption {
  id: AgentId
  name: string
  available: boolean
  disabled: boolean
}

export interface WireControlModelOption {
  id: string
  name: string
}

export interface WireControlModelProvider {
  id: string
  name: string
  models: WireControlModelOption[]
}

export interface WireControlAgentModels {
  agentId: AgentId
  name: string
  models: WireControlModelOption[]
}

export interface WireControlLogEntry {
  id: number
  at: number
  level: 'debug' | 'info' | 'warn' | 'error'
  source: 'plugin' | 'host'
  text: string
}

export interface WireControlActivityEntry {
  kind: PluginActivityKind
  target: string
  count: number
  sent: number
  received: number
  tokens: number
  firstAt: number
  lastAt: number
}

export interface WireControlProgramStatus {
  name: string | null
  startMode: 'auto' | 'demand'
  state: 'stopped' | 'starting' | 'running' | 'down' | 'failed'
  bar: 'system' | 'screen' | null
  problem: string | null
  firstStart: 'asks' | 'refuses' | null
  canStartAgain: boolean
}

export interface WireControlListener {
  name: string
  displayAddress: string
  copyAddress: string
  lan: boolean
}

export interface WireControlSchedule {
  name: string
  everyMs: number | null
  nextAt: number
}

export interface WireControlBackground {
  start: boolean
  lastWokeAt: number | null
  schedules: WireControlSchedule[]
  shortcuts: string[]
}

export interface WireControlRecall {
  id: string
  reason: string
  advice: string | null
  recalledAt: number
  stopped: boolean
}

export interface WireControlHeldServer {
  name: string
  serverType: 'stdio' | 'streamable-http' | 'sse'
  target: string
  change: 'added' | 'changed'
  highRisk: boolean
}

export interface WireControlHeldUpdate {
  version: string | null
  revision: string
  script: boolean
  native: boolean
  addedPermissions: WireControlPermission[]
  unchangedPermissions: WireControlPermission[]
  servers: WireControlHeldServer[]
  foundAt: number
}

export interface WireControlAvailableUpdate {
  version: string | null
  revision: string
  foundAt: number
}

export interface WireControlSkippedUpdate {
  version: string | null
  revision: string
  permissions: WireControlPermission[]
  skippedAt: number
}

export interface WireControlPreviousVersion {
  version: string | null
  revision: string | null
  automatic: boolean
}

export interface WireControlProjectAddAsk {
  requestId: string
  pluginId: string
  pluginTitle: string
  path: string
  folderName: string
  name: string
  customName: boolean
  reason: string | null
  hostName: string
  expiresAt: number
}

export interface WireControlProjectConsent {
  handle: string
  name: string
  pathLabel: string
  status: 'allowed' | 'skipped' | 'mixed'
  all: boolean
  allowedCount: number
  skippedCount: number
  harnesses: string[]
  hasMcp: boolean
}

export interface WireControlActionItem {
  id: string
  title: string
  description: string
}

export interface WireControlWhereRow {
  kind:
    | 'pane'
    | 'mention'
    | 'links'
    | 'action'
    | 'botChannel'
    | 'syncBackend'
    | 'quotaSource'
    | 'memoryBackend'
  title: string
  note: string
}

export interface WireControlTemplate {
  id: string
  name: string
  title: string
  summary: string
  type: string
  filesCount: number
}

export interface WireControlDependency {
  plugin: string
  pluginId: string | null
  state: 'installed' | 'off' | 'missing'
}

export interface WireControlProvidedFn {
  name: string
  description: string
}

export interface WirePluginControlsSnapshot {
  action: string
  pluginId: string
  name: string
  title: string
  description: string
  version: string | null
  author: string | null
  license: string | null
  sourceKind: 'kettu' | 'github' | 'local'
  sourceLabel: string | null
  origin: string | null
  development: boolean
  enabled: boolean
  state: PluginState
  scriptState: 'idle' | 'active' | 'disabled' | null
  status: string | null
  native: boolean
  hasScript: boolean
  scriptApi: number | null
  cloudEnabled: boolean
  installedAt: number
  updatedAt: number
  revision: string | null
  recall: WireControlRecall | null
  program: WireControlProgramStatus | null
  guardrails: WireControlGuardrails | null
  settings: WireControlSetting[]
  settingSections: WireControlSettingSection[]
  missingSettingTitles: string[]
  hasTools: boolean
  toolNames: string[]
  toolAgents: 'all' | AgentId[]
  availableAgents: WireControlAgentOption[]
  modelProviders: WireControlModelProvider[]
  agentModels: WireControlAgentModels[]
  hasListeners: boolean
  listenLan: boolean
  listeners: WireControlListener[]
  background: WireControlBackground | null
  logs: WireControlLogEntry[]
  logsLimit: number
  activitySupported: boolean
  activity: WireControlActivityEntry[]
  reviewHandle: string | null
  heldUpdate: WireControlHeldUpdate | null
  availableUpdate: WireControlAvailableUpdate | null
  skippedUpdate: WireControlSkippedUpdate | null
  previous: WireControlPreviousVersion | null
  updateError: string | null
  skippedSkills: { name: string; from: string }[]
  warnings: string[]
  hasIgnoredHooks: boolean
  permissions: WireControlPermission[]
  events: string[]
  requires: WireControlDependency[]
  provides: WireControlProvidedFn[]
  address: string | null
  whereRows: WireControlWhereRow[]
  actions: WireControlActionItem[]
  templates: WireControlTemplate[]
  activeMemoryLayers: string[]
  canRequestProjects: boolean
  projectAdds: WireControlProjectAddAsk[]
  projectConsents: WireControlProjectConsent[]
  projectConsentsRevision: number
}

interface StagedReview {
  row: number
  handle: string
  pluginId: string
  expectedUpdate: string
  skippedRevision: string | null
  expiresAt: number
}

interface BoundProjectConsent {
  folder: string
  item: WireControlProjectConsent
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function assertAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasForbiddenChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function isRealAgent(value: unknown): value is AgentId {
  return typeof value === 'string' && isAgentId(value) && harnessOf(value) !== 'fake-agent'
}

function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  let clean = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
    .replace(/\bBearer\s+\S+/gi, 'Bearer [redacted]')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > maxLen) {
    clean = clean.slice(0, maxLen - 1).trimEnd() + '…'
  }
  return clean
}

function sanitizeLogMessage(value: unknown): string {
  if (typeof value !== 'string') return ''
  const redacted = redactLogText(value)
  let clean = redacted
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > MAX_LOG_TEXT_CHARS) {
    clean = clean.slice(0, MAX_LOG_TEXT_CHARS - 1).trimEnd() + '…'
  }
  return clean
}

function sanitizePathLabel(rawPath: string): string {
  const clean = sanitizeText(rawPath, MAX_ASK_PATH_CHARS)
  return clean || '(folder)'
}

function safeTokenLabel(value: unknown, maxLen = 80): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen || hasForbiddenChars(trimmed)) return null
  return trimmed
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function localizedRecordText(
  texts: PluginTexts | string | undefined,
  fallback: string,
  locale: string,
): string {
  if (!texts) return fallback
  if (typeof texts === 'string') return texts
  return pluginText(texts, fallback, locale)
}

function maskListenerAddress(address: string): string {
  const parsed = URL.parse(address)
  if (!parsed) return sanitizeText(address, 120)
  return `${parsed.origin}${parsed.pathname.slice(0, 5)}…`
}

function projectPermissions(raw: readonly string[] | undefined): WireControlPermission[] {
  if (!Array.isArray(raw)) return []
  const out: WireControlPermission[] = []
  for (const entry of raw.slice(0, 48)) {
    if (typeof entry !== 'string') continue
    const info = describePermission(entry)
    if (!info) continue
    out.push({
      permission: info.permission,
      risk: info.risk,
      isNetwork: info.permission.startsWith('network:'),
      domain: info.params.domain ?? null,
    })
  }
  return out
}

function projectSetting(
  setting: PluginSetting,
  plugin: InstalledKettuPlugin,
  locale: string,
): WireControlSetting | null {
  if (typeof setting.key !== 'string' || !PLUGIN_SETTING_KEY.test(setting.key)) return null
  if (!isPluginSettingType(setting.type)) return null

  const title = sanitizeText(settingTitle(setting, locale), 120) || setting.key
  const description = sanitizeText(settingDescription(setting, locale), 280)
  const stored = plugin.values?.[setting.key]

  const value = effectiveSetting(setting, stored)
  const isSet =
    setting.type === 'secret'
      ? (plugin.secretsSet ?? []).includes(setting.key)
      : setting.type === 'boolean'
        ? value === true
        : !isEmptySetting(value)

  const options: WireControlSettingOption[] =
    (setting.type === 'select' || setting.type === 'multiselect') && Array.isArray(setting.options)
      ? setting.options.slice(0, 64).map((opt) => ({
          value: opt.value,
          title: sanitizeText(settingTitle(opt, locale), 120) || opt.value,
        }))
      : []

  const unitRaw = setting.units
    ? pluginText(setting.units, setting.unit ?? '', locale)
    : (setting.unit ?? '')
  const unit = sanitizeText(unitRaw, 24) || null
  const reach =
    setting.type === 'folder' || setting.type === 'file'
      ? (plugin.reach?.[setting.key] ?? null)
      : null

  return {
    key: setting.key,
    type: setting.type,
    title,
    description,
    required: setting.required === true,
    isSet,
    value,
    options,
    min: typeof setting.min === 'number' && Number.isFinite(setting.min) ? setting.min : null,
    max: typeof setting.max === 'number' && Number.isFinite(setting.max) ? setting.max : null,
    step:
      typeof setting.step === 'number' && Number.isFinite(setting.step) && setting.step > 0
        ? setting.step
        : null,
    unit,
    reach,
  }
}

function projectGuardrails(plugin: InstalledKettuPlugin): WireControlGuardrails | null {
  if (!plugin.controls || !plugin.contents.script) return null
  const offered = controlsOffered(plugin.contents.permissions)
  if (!offered.limits && !offered.widestMode && !offered.approves) return null

  const widestMode: PluginWidestMode = isPluginWidestMode(plugin.controls.widestMode)
    ? plugin.controls.widestMode
    : 'default-to-auto'

  return {
    sessionsAtOnce: isPluginLimit(plugin.controls.sessionsAtOnce)
      ? plugin.controls.sessionsAtOnce
      : null,
    sessionsPerDay: isPluginLimit(plugin.controls.sessionsPerDay)
      ? plugin.controls.sessionsPerDay
      : null,
    widestMode,
    approves: plugin.controls.approves === true,
    offerLimits: offered.limits,
    offerWidestMode: offered.widestMode,
    offerApproves: offered.approves,
    widestModes: widestModesOffered(widestMode),
  }
}

function projectProgram(plugin: InstalledKettuPlugin): WireControlProgramStatus | null {
  const prog = plugin.program
  const decl = plugin.contents.programs
  if (!prog) return null
  const state =
    prog.state === 'stopped' ||
    prog.state === 'starting' ||
    prog.state === 'running' ||
    prog.state === 'down' ||
    prog.state === 'failed'
      ? prog.state
      : 'stopped'
  const bar = prog.bar === 'system' || prog.bar === 'screen' ? prog.bar : null
  const firstStart =
    prog.firstStart === 'asks' || prog.firstStart === 'refuses' ? prog.firstStart : null
  return {
    name: prog.own ? sanitizeText(programName(prog.own), 120) || 'program' : null,
    startMode: decl?.start === 'auto' ? 'auto' : 'demand',
    state,
    bar,
    problem: prog.problem ? sanitizeLogMessage(prog.problem) || null : null,
    firstStart,
    canStartAgain: plugin.enabled && (state === 'down' || state === 'failed'),
  }
}

function projectRecall(
  recall: PluginRecallState | null | undefined,
  locale: string,
): WireControlRecall | null {
  if (!recall || typeof recall.id !== 'string' || !RECALL_ID_RE.test(recall.id)) return null
  const reason = sanitizeText(recallText(recall.reason, locale), 400)
  const advice = recall.advice ? sanitizeText(recallText(recall.advice, locale), 400) || null : null
  return {
    id: recall.id,
    reason: reason || 'This plugin has been recalled.',
    advice,
    recalledAt: nonNegInt(recall.recalledAt),
    stopped: recall.stopped === true,
  }
}

function projectHeldUpdate(plugin: InstalledKettuPlugin): WireControlHeldUpdate | null {
  const held = plugin.held
  if (!held) return null
  const addedList = Array.isArray(held.permissions) ? held.permissions : []
  const declared = Array.isArray(held.declared)
    ? held.declared
    : [...plugin.contents.permissions, ...addedList]
  const addedSet = new Set(addedList)
  const unchangedList = declared.filter((p) => !addedSet.has(p))

  const servers: WireControlHeldServer[] = []
  for (const server of (held.servers ?? []).slice(0, 16)) {
    const name = safeTokenLabel(server.name, 80)
    if (!name) continue
    const serverType =
      server.type === 'stdio' || server.type === 'streamable-http' || server.type === 'sse'
        ? server.type
        : 'stdio'
    const parsedUrl = serverType === 'stdio' ? null : URL.parse(server.runs.trim())
    const target = parsedUrl
      ? parsedUrl.host
      : sanitizeText(redactLogText(server.runs), 160) || server.name
    servers.push({
      name,
      serverType,
      target,
      change: server.change === 'changed' ? 'changed' : 'added',
      highRisk: serverType === 'stdio',
    })
  }

  return {
    version: safeTokenLabel(held.version, 48),
    revision: safeTokenLabel(held.revision, 64) ?? '',
    script: held.script === true && plugin.contents.script === null,
    native: held.native === true,
    addedPermissions: projectPermissions(addedList),
    unchangedPermissions: projectPermissions(unchangedList),
    servers,
    foundAt: nonNegInt(held.foundAt),
  }
}

function projectSkippedUpdate(plugin: InstalledKettuPlugin): WireControlSkippedUpdate | null {
  const skipped = plugin.skippedUpdate
  if (!skipped) return null
  return {
    version: safeTokenLabel(skipped.version, 48),
    revision: safeTokenLabel(skipped.revision, 64) ?? '',
    permissions: projectPermissions(skipped.held?.permissions ?? []),
    skippedAt: nonNegInt(skipped.skippedAt),
  }
}

function projectLogEntry(entry: PluginLogEntry): WireControlLogEntry | null {
  if (!entry || typeof entry.text !== 'string') return null
  const level =
    entry.level === 'debug' ||
    entry.level === 'info' ||
    entry.level === 'warn' ||
    entry.level === 'error'
      ? entry.level
      : 'info'
  const source = entry.source === 'host' ? 'host' : 'plugin'
  return {
    id: nonNegInt(entry.id),
    at: nonNegInt(entry.at),
    level,
    source,
    text: sanitizeLogMessage(entry.text),
  }
}

function projectActivityEntry(entry: PluginActivityEntry): WireControlActivityEntry | null {
  if (!entry || !isPluginActivityKind(entry.kind) || typeof entry.target !== 'string') return null
  return {
    kind: entry.kind,
    target: sanitizeLogMessage(entry.target),
    count: nonNegInt(entry.count),
    sent: nonNegInt(entry.sent),
    received: nonNegInt(entry.received),
    tokens: nonNegInt(entry.tokens),
    firstAt: nonNegInt(entry.firstAt),
    lastAt: nonNegInt(entry.lastAt),
  }
}

function projectProjectAddAsk(ask: PluginProjectAddAsk): WireControlProjectAddAsk | null {
  if (
    !ask ||
    typeof ask.requestId !== 'string' ||
    !REQUEST_ID_RE.test(ask.requestId) ||
    typeof ask.pluginId !== 'string' ||
    !PLUGIN_ID.test(ask.pluginId)
  ) {
    return null
  }
  return {
    requestId: ask.requestId,
    pluginId: ask.pluginId,
    pluginTitle: sanitizeText(ask.pluginTitle || ask.pluginName, 120) || ask.pluginId,
    path: sanitizePathLabel(ask.path),
    folderName: sanitizeText(ask.folderName, 120) || 'project',
    name: sanitizeText(ask.name || ask.folderName, 120) || 'project',
    customName: ask.customName === true,
    reason: ask.reason ? sanitizeText(ask.reason, MAX_ASK_REASON_CHARS) || null : null,
    hostName: sanitizeText(ask.hostName, 80) || 'Local',
    expiresAt: nonNegInt(ask.expiresAt),
  }
}

function consentHandleOf(folder: string): string {
  return `pc_${createHash('sha256').update(folder).digest('hex').slice(0, 24)}`
}

function bindProjectConsents(rows: readonly ProjectConfigConsentRow[]): BoundProjectConsent[] {
  const sorted = sortProjectConfigConsents(Array.isArray(rows) ? rows : [])
  const out: BoundProjectConsent[] = []
  for (const row of sorted.slice(0, MAX_LIST_ITEMS)) {
    if (!row || typeof row.folder !== 'string' || !row.folder.trim()) continue
    const status =
      row.status === 'allowed' || row.status === 'skipped' || row.status === 'mixed'
        ? row.status
        : 'skipped'
    out.push({
      folder: row.folder,
      item: {
        handle: consentHandleOf(row.folder),
        name: sanitizeText(row.name, 120) || 'Project',
        pathLabel: sanitizePathLabel(row.path || row.folder),
        status,
        all: row.all === true,
        allowedCount: nonNegInt(row.allowedCount),
        skippedCount: nonNegInt(row.skippedCount),
        harnesses: (Array.isArray(row.harnesses) ? row.harnesses : [])
          .map((h) => safeTokenLabel(h, 40))
          .filter((h): h is string => h !== null)
          .slice(0, 16),
        hasMcp: row.hasMcp === true,
      },
    })
  }
  return out
}

function projectWhereRows(plugin: InstalledKettuPlugin, locale: string): WireControlWhereRow[] {
  const c = plugin.contents
  const rows: WireControlWhereRow[] = []
  for (const view of (c.views ?? []).filter((v) => v.pane)) {
    rows.push({
      kind: 'pane',
      title: sanitizeText(localizedRecordText(view.title, view.id, locale), 120) || view.id,
      note: view.description
        ? sanitizeText(localizedRecordText(view.description, '', locale), 200)
        : '',
    })
  }
  for (const mention of c.mentions ?? []) {
    rows.push({
      kind: 'mention',
      title:
        sanitizeText(localizedRecordText(mention.title, mention.id, locale), 120) || mention.id,
      note: '',
    })
  }
  const hosts = [
    ...new Set(
      (c.links ?? []).flatMap((link) =>
        (link.patterns ?? []).flatMap((pattern) => parseLinkPattern(pattern)?.host ?? []),
      ),
    ),
  ]
  if (hosts.length > 0) {
    rows.push({ kind: 'links', title: hosts.slice(0, 6).join(', '), note: '' })
  }
  for (const action of c.actions ?? []) {
    rows.push({
      kind: 'action',
      title: sanitizeText(localizedRecordText(action.title, action.id, locale), 120) || action.id,
      note: action.description
        ? sanitizeText(localizedRecordText(action.description, '', locale), 200)
        : '',
    })
  }
  for (const bc of c.botChannels ?? []) {
    rows.push({
      kind: 'botChannel',
      title: sanitizeText(localizedRecordText(bc.title, bc.id, locale), 120) || bc.id,
      note: bc.description
        ? sanitizeText(localizedRecordText(bc.description, '', locale), 200)
        : '',
    })
  }
  if (c.syncBackend) {
    const sb = c.syncBackend
    rows.push({
      kind: 'syncBackend',
      title: sanitizeText(localizedRecordText(sb.title, sb.id, locale), 120) || sb.id,
      note: sb.description
        ? sanitizeText(localizedRecordText(sb.description, '', locale), 200)
        : '',
    })
  }
  if (c.quotaSource) {
    const qs = c.quotaSource
    rows.push({
      kind: 'quotaSource',
      title: sanitizeText(localizedRecordText(qs.title, qs.id, locale), 120) || qs.id,
      note: qs.description
        ? sanitizeText(localizedRecordText(qs.description, '', locale), 200)
        : '',
    })
  }
  if (c.memoryBackend) {
    const mb = c.memoryBackend
    rows.push({
      kind: 'memoryBackend',
      title: sanitizeText(localizedRecordText(mb.title, mb.id, locale), 120) || mb.id,
      note: (mb.layers ?? []).join(', '),
    })
  }
  return rows.slice(0, MAX_LIST_ITEMS)
}

function projectSourceLabel(plugin: InstalledKettuPlugin): string | null {
  if (plugin.source.kind === 'kettu') {
    return typeof plugin.origin === 'string' && SAFE_KETTU_ORIGIN.test(plugin.origin)
      ? plugin.origin
      : null
  }
  if (plugin.source.kind === 'github') {
    const parsed = URL.parse(plugin.source.url)
    if (parsed && parsed.host) {
      return sanitizeText(`${parsed.host}${parsed.pathname}`, 160) || null
    }
    return null
  }
  return sanitizePathLabel(plugin.source.path)
}

function isUnsupportedRpcError(error: unknown): boolean {
  const code = toSafeErrorCode(error, 'request_failed')
  if (code === 'not_found' || code === 'unsupported_version' || code === 'invalid_request') {
    return true
  }
  if (error instanceof Error && /unknown method|not implemented/i.test(error.message)) {
    return true
  }
  return false
}

export class MarketControls {
  private closing = false
  private readonly stagedReviews = new Map<string, StagedReview>()
  private readonly knownProjectAdds = new Map<string, string>()
  private readonly projectConsentByHandle = new Map<string, BoundProjectConsent>()
  private projectConsentsRevision = 0
  private lastPluginEmitAt = 0
  private pluginEmitTimer: ReturnType<typeof setTimeout> | null = null
  private lastProviderEmitAt = 0
  private providerEmitTimer: ReturnType<typeof setTimeout> | null = null

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings,
    private readonly now: () => number = () => Date.now(),
  ) {}

  private parseRequest(data: unknown): ParsedControlsRequest {
    if (!isPlainRecord(data)) throw new PreviewError('invalid_request')
    const action = data.action
    if (typeof action !== 'string' || !action.startsWith('controls.')) {
      throw new PreviewError('invalid_request')
    }

    const requirePluginId = (): string => {
      const id = data.pluginId
      if (typeof id !== 'string' || !PLUGIN_ID.test(id)) {
        throw new PreviewError('invalid_request')
      }
      return id
    }

    switch (action) {
      case 'controls.get':
        assertAllowedKeys(data, GET_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.setEnabled': {
        assertAllowedKeys(data, SET_ENABLED_KEYS)
        if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
        let acceptRecall: string | undefined
        if (data.acceptRecall !== undefined) {
          if (typeof data.acceptRecall !== 'string' || !RECALL_ID_RE.test(data.acceptRecall)) {
            throw new PreviewError('invalid_request')
          }
          acceptRecall = data.acceptRecall
        }
        return {
          action,
          pluginId: requirePluginId(),
          enabled: data.enabled,
          ...(acceptRecall ? { acceptRecall } : {}),
        }
      }

      case 'controls.setSetting': {
        assertAllowedKeys(data, SET_SETTING_KEYS)
        const key = data.key
        if (typeof key !== 'string' || !PLUGIN_SETTING_KEY.test(key)) {
          throw new PreviewError('invalid_request')
        }
        const value = data.value
        const okScalar =
          value === null ||
          typeof value === 'string' ||
          typeof value === 'boolean' ||
          (typeof value === 'number' && Number.isFinite(value))
        const okArray =
          Array.isArray(value) &&
          value.length <= 64 &&
          value.every((item) => typeof item === 'string')
        const okModel = !okScalar && !okArray && modelChoice(value) !== null
        if (!okScalar && !okArray && !okModel) {
          throw new PreviewError('invalid_request')
        }
        return { action, pluginId: requirePluginId(), key, value: value as PluginSettingValue }
      }

      case 'controls.setSecret': {
        assertAllowedKeys(data, SET_SECRET_KEYS)
        const key = data.key
        if (typeof key !== 'string' || !PLUGIN_SETTING_KEY.test(key)) {
          throw new PreviewError('invalid_request')
        }
        const value = data.value
        if (value !== null) {
          if (typeof value !== 'string' || value.length === 0) {
            throw new PreviewError('invalid_request')
          }
          if (Buffer.byteLength(value, 'utf8') > PLUGIN_SECRET_BYTES) {
            throw new PreviewError('invalid_request')
          }
        }
        return { action, pluginId: requirePluginId(), key, value }
      }

      case 'controls.setToolAgents': {
        assertAllowedKeys(data, SET_TOOL_AGENTS_KEYS)
        const rawAgents = data.agents
        if (rawAgents === 'all') {
          return { action, pluginId: requirePluginId(), agents: 'all' }
        }
        if (!Array.isArray(rawAgents) || rawAgents.length > 64) {
          throw new PreviewError('invalid_request')
        }
        const unique: AgentId[] = []
        const seen = new Set<string>()
        for (const item of rawAgents) {
          if (!isRealAgent(item)) throw new PreviewError('invalid_request')
          if (!seen.has(item)) {
            seen.add(item)
            unique.push(item)
          }
        }
        return { action, pluginId: requirePluginId(), agents: unique }
      }

      case 'controls.setControls': {
        assertAllowedKeys(data, SET_CONTROLS_KEYS)
        const controls: Partial<PluginControls> = {}
        if (Object.hasOwn(data, 'sessionsAtOnce')) {
          if (!isPluginLimit(data.sessionsAtOnce)) throw new PreviewError('invalid_request')
          controls.sessionsAtOnce = data.sessionsAtOnce
        }
        if (Object.hasOwn(data, 'sessionsPerDay')) {
          if (!isPluginLimit(data.sessionsPerDay)) throw new PreviewError('invalid_request')
          controls.sessionsPerDay = data.sessionsPerDay
        }
        if (Object.hasOwn(data, 'widestMode')) {
          if (!isPluginWidestMode(data.widestMode)) throw new PreviewError('invalid_request')
          controls.widestMode = data.widestMode
        }
        if (Object.hasOwn(data, 'approves')) {
          if (typeof data.approves !== 'boolean') throw new PreviewError('invalid_request')
          controls.approves = data.approves
        }
        if (Object.keys(controls).length === 0) throw new PreviewError('invalid_request')
        return { action, pluginId: requirePluginId(), controls }
      }

      case 'controls.setListenLan':
        assertAllowedKeys(data, SET_LISTEN_LAN_KEYS)
        if (typeof data.open !== 'boolean') throw new PreviewError('invalid_request')
        return { action, pluginId: requirePluginId(), open: data.open }

      case 'controls.startProgram':
        assertAllowedKeys(data, START_PROGRAM_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.logs':
        assertAllowedKeys(data, LOGS_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.clearLogs':
        assertAllowedKeys(data, CLEAR_LOGS_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.activity':
        assertAllowedKeys(data, ACTIVITY_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.clearActivity':
        assertAllowedKeys(data, CLEAR_ACTIVITY_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.reload':
        assertAllowedKeys(data, RELOAD_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.checkUpdates':
        assertAllowedKeys(data, CHECK_UPDATES_KEYS)
        return { action, pluginId: requirePluginId() }

      case 'controls.applyUpdate': {
        assertAllowedKeys(data, APPLY_UPDATE_KEYS)
        const reviewHandle = data.reviewHandle
        if (typeof reviewHandle !== 'string' || !REVIEW_HANDLE_RE.test(reviewHandle)) {
          throw new PreviewError('invalid_request')
        }
        if (data.confirmed !== undefined && typeof data.confirmed !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action,
          pluginId: requirePluginId(),
          reviewHandle,
          confirmed: data.confirmed === true,
        }
      }

      case 'controls.declineUpdate': {
        assertAllowedKeys(data, DECLINE_UPDATE_KEYS)
        const reviewHandle = data.reviewHandle
        if (typeof reviewHandle !== 'string' || !REVIEW_HANDLE_RE.test(reviewHandle)) {
          throw new PreviewError('invalid_request')
        }
        return { action, pluginId: requirePluginId(), reviewHandle }
      }

      case 'controls.restoreUpdate': {
        assertAllowedKeys(data, RESTORE_UPDATE_KEYS)
        const reviewHandle = data.reviewHandle
        if (typeof reviewHandle !== 'string' || !REVIEW_HANDLE_RE.test(reviewHandle)) {
          throw new PreviewError('invalid_request')
        }
        return { action, pluginId: requirePluginId(), reviewHandle }
      }

      case 'controls.rollBack': {
        assertAllowedKeys(data, ROLLBACK_KEYS)
        const reviewHandle = data.reviewHandle
        if (typeof reviewHandle !== 'string' || !REVIEW_HANDLE_RE.test(reviewHandle)) {
          throw new PreviewError('invalid_request')
        }
        return { action, pluginId: requirePluginId(), reviewHandle }
      }

      case 'controls.pendingProjectAdds': {
        assertAllowedKeys(data, PENDING_PROJECT_ADDS_KEYS)
        let pluginId: string | null = null
        if (data.pluginId !== undefined && data.pluginId !== null) {
          if (typeof data.pluginId !== 'string' || !PLUGIN_ID.test(data.pluginId)) {
            throw new PreviewError('invalid_request')
          }
          pluginId = data.pluginId
        }
        return { action, pluginId }
      }

      case 'controls.answerProjectAdd': {
        assertAllowedKeys(data, ANSWER_PROJECT_ADD_KEYS)
        const requestId = data.requestId
        if (typeof requestId !== 'string' || !REQUEST_ID_RE.test(requestId)) {
          throw new PreviewError('invalid_request')
        }
        if (typeof data.allow !== 'boolean') throw new PreviewError('invalid_request')
        return { action, pluginId: requirePluginId(), requestId, allow: data.allow }
      }

      case 'controls.projectConsents':
        assertAllowedKeys(data, PROJECT_CONSENTS_KEYS)
        return { action }

      case 'controls.allowProjectConsent':
      case 'controls.resetProjectConsent': {
        assertAllowedKeys(data, CHANGE_PROJECT_CONSENT_KEYS)
        const handle = data.handle
        const revision = data.revision
        if (
          typeof handle !== 'string' ||
          !CONSENT_HANDLE_RE.test(handle) ||
          typeof revision !== 'number' ||
          !Number.isSafeInteger(revision) ||
          revision < 1
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action, handle, revision }
      }

      case 'controls.runAction': {
        assertAllowedKeys(data, RUN_ACTION_KEYS)
        const actionId = data.actionId
        if (typeof actionId !== 'string' || !ACTION_ID_RE.test(actionId)) {
          throw new PreviewError('invalid_request')
        }
        return { action, pluginId: requirePluginId(), actionId }
      }

      default:
        throw new PreviewError('invalid_request')
    }
  }

  private async findInstalledPlugin(pluginId: string): Promise<InstalledKettuPlugin> {
    const res = await this.ctx.port.request('plugins.list', undefined)
    if (this.closing) throw new PreviewError('operation_restricted')
    const list = Array.isArray(res?.plugins) ? res.plugins : []
    const plugin = list.find((item) => item.id === pluginId)
    if (!plugin) throw new PreviewError('not_found')
    return plugin
  }

  private stageReview(row: number, plugin: InstalledKettuPlugin): string | null {
    const nowMs = this.now()
    const samePluginHandles: string[] = []
    for (const [handle, staged] of this.stagedReviews) {
      if (staged.expiresAt <= nowMs) {
        this.stagedReviews.delete(handle)
        continue
      }
      if (staged.row === row && staged.pluginId === plugin.id) {
        samePluginHandles.push(handle)
      }
    }
    const hasPending = Boolean(
      plugin.held || plugin.availableUpdate || plugin.skippedUpdate || plugin.previous,
    )
    if (!hasPending) {
      for (const handle of samePluginHandles) this.stagedReviews.delete(handle)
      return null
    }
    // Keep up to 3 recent handles for the same plugin so an overlapping background refresh
    // does not invalidate a handle the user just clicked; TOCTOU still verifies expectedUpdate.
    while (samePluginHandles.length >= 3) {
      const oldest = samePluginHandles.shift()
      if (oldest) this.stagedReviews.delete(oldest)
    }
    const handle = `upd_${randomBytes(16).toString('hex')}`
    this.stagedReviews.set(handle, {
      row,
      handle,
      pluginId: plugin.id,
      expectedUpdate: pluginUpdateReview(plugin),
      skippedRevision: plugin.skippedUpdate?.revision ?? null,
      expiresAt: nowMs + REVIEW_TTL_MS,
    })
    return handle
  }

  private consumeReview(row: number, pluginId: string, reviewHandle: string): StagedReview {
    const staged = this.stagedReviews.get(reviewHandle)
    if (!staged || staged.row !== row || staged.pluginId !== pluginId) {
      throw new PreviewError('conflict')
    }
    this.stagedReviews.delete(reviewHandle)
    if (staged.expiresAt <= this.now()) {
      throw new PreviewError('conflict')
    }
    return staged
  }

  private async loadAvailableAgents(): Promise<WireControlAgentOption[]> {
    const disabledSet = new Set<string>(this.settings?.snapshot().disabledAgents ?? [])
    let list: AgentStatus[] = []
    try {
      const res = await this.ctx.port.request('agents.list', undefined)
      if (Array.isArray(res)) list = res
    } catch {
      list = []
    }
    const out: WireControlAgentOption[] = []
    const seen = new Set<string>()
    for (const status of list) {
      if (!isRealAgent(status.id) || seen.has(status.id)) continue
      seen.add(status.id)
      out.push({
        id: status.id,
        name: sanitizeText(status.name, 80) || status.id,
        available: status.state === 'available',
        disabled: status.disabled === true || disabledSet.has(status.id),
      })
    }
    return out
  }

  private async loadLogs(
    pluginId: string,
    hasScript: boolean,
  ): Promise<{ logs: WireControlLogEntry[]; limit: number }> {
    if (!hasScript) return { logs: [], limit: MAX_LOGS }
    try {
      const res = await this.ctx.port.request('plugins.logs', { pluginId })
      const rawLogs = Array.isArray(res?.logs) ? res.logs : []
      const limit =
        typeof res?.limit === 'number' && Number.isSafeInteger(res.limit) && res.limit > 0
          ? Math.min(res.limit, 1000)
          : MAX_LOGS
      const logs = rawLogs
        .slice(-limit)
        .map(projectLogEntry)
        .filter((item): item is WireControlLogEntry => item !== null)
      return { logs, limit }
    } catch {
      return { logs: [], limit: MAX_LOGS }
    }
  }

  private async loadActivity(
    pluginId: string,
  ): Promise<{ supported: boolean; entries: WireControlActivityEntry[] }> {
    try {
      const res = await this.ctx.port.request('plugins.activity', { pluginId })
      const raw = Array.isArray(res?.entries) ? res.entries : []
      const entries = raw
        .slice(0, MAX_ACTIVITY_ENTRIES)
        .map(projectActivityEntry)
        .filter((item): item is WireControlActivityEntry => item !== null)
      return { supported: true, entries }
    } catch (error) {
      if (isUnsupportedRpcError(error)) {
        return { supported: false, entries: [] }
      }
      return { supported: true, entries: [] }
    }
  }

  private async loadPendingProjectAdds(
    pluginId: string | null,
  ): Promise<WireControlProjectAddAsk[]> {
    let rawAsks: PluginProjectAddAsk[] = []
    try {
      const res = await this.ctx.port.request('plugins.pendingProjectAdds', undefined)
      if (Array.isArray(res?.asks)) rawAsks = res.asks
    } catch {
      return []
    }
    this.knownProjectAdds.clear()
    const projected: WireControlProjectAddAsk[] = []
    for (const raw of rawAsks) {
      const item = projectProjectAddAsk(raw)
      if (!item) continue
      this.knownProjectAdds.set(item.requestId, item.pluginId)
      projected.push(item)
    }
    if (!pluginId) return projected
    const own = projected.filter((a) => a.pluginId === pluginId)
    const others = projected.filter((a) => a.pluginId !== pluginId)
    return [...own, ...others]
  }

  private async loadProjectConsents(): Promise<{
    revision: number
    items: WireControlProjectConsent[]
  }> {
    let raw: ProjectConfigConsentRow[] = []
    try {
      const res = await this.ctx.port.request('projectConfig.consents', undefined)
      if (Array.isArray(res)) raw = res
    } catch {
      return { revision: this.projectConsentsRevision, items: [] }
    }
    if (this.closing) throw new PreviewError('operation_restricted')
    const bound = bindProjectConsents(raw)
    this.projectConsentByHandle.clear()
    for (const entry of bound) {
      this.projectConsentByHandle.set(entry.item.handle, entry)
    }
    this.projectConsentsRevision += 1
    return {
      revision: this.projectConsentsRevision,
      items: bound.map((entry) => entry.item),
    }
  }

  private async loadTemplates(plugin: InstalledKettuPlugin): Promise<WireControlTemplate[]> {
    if (
      !plugin.enabled ||
      !Array.isArray(plugin.contents.templates) ||
      plugin.contents.templates.length === 0
    ) {
      return []
    }
    try {
      const res = await this.ctx.port.request('plugins.templates', undefined)
      const list: PluginTemplateSummary[] = Array.isArray(res?.templates) ? res.templates : []
      return list
        .filter((tpl) => tpl.pluginId === plugin.id)
        .slice(0, MAX_LIST_ITEMS)
        .map((tpl) => ({
          id: safeTokenLabel(tpl.id, 120) ?? tpl.name,
          name: safeTokenLabel(tpl.name, 80) ?? tpl.id,
          title: sanitizeText(tpl.title || tpl.name, 120),
          summary: sanitizeText(tpl.summary, 200),
          type: safeTokenLabel(tpl.type, 24) ?? 'document',
          filesCount: Array.isArray(tpl.files) ? tpl.files.length : 0,
        }))
    } catch {
      return []
    }
  }

  private async loadModelChoices(
    availableAgents: readonly WireControlAgentOption[],
    needed: boolean,
  ): Promise<{
    modelProviders: WireControlModelProvider[]
    agentModels: WireControlAgentModels[]
  }> {
    if (!needed) return { modelProviders: [], agentModels: [] }

    let rawProviders: ModelProvider[] = []
    let rawOptions: AgentOptions[] = []
    await Promise.all([
      this.ctx.port
        .request('providers.list', undefined)
        .then((res) => {
          if (Array.isArray(res)) rawProviders = res
        })
        .catch(() => {
          rawProviders = []
        }),
      this.ctx.port
        .request('agents.options', undefined)
        .then((res) => {
          if (Array.isArray(res)) rawOptions = res
        })
        .catch(() => {
          rawOptions = []
        }),
    ])

    const modelProviders: WireControlModelProvider[] = []
    for (const provider of rawProviders.slice(0, 32)) {
      if (!provider || typeof provider.id !== 'string' || !provider.id.trim()) continue
      const models = offeredProviderModels(provider)
        .slice(0, 64)
        .map((m) => ({
          id: m.id,
          name: sanitizeText(m.name || m.id, 120) || m.id,
        }))
        .filter((m) => m.id.length > 0)
      if (models.length === 0) continue
      modelProviders.push({
        id: provider.id,
        name: sanitizeText(provider.name || provider.id, 80) || provider.id,
        models,
      })
    }

    const nameByAgent = new Map<AgentId, string>(availableAgents.map((a) => [a.id, a.name]))
    const agentModels: WireControlAgentModels[] = []
    for (const opt of rawOptions) {
      if (!opt || !isRealAgent(opt.agentId) || !Array.isArray(opt.config)) continue
      const modelCfg = opt.config.find(
        (item) =>
          item.category === 'model' && item.type === 'select' && Array.isArray(item.choices),
      )
      if (!modelCfg?.choices?.length) continue
      const seen = new Set<string>()
      const models: WireControlModelOption[] = []
      for (const ch of modelCfg.choices.slice(0, 64)) {
        if (!ch || typeof ch.value !== 'string' || !ch.value.trim() || seen.has(ch.value)) continue
        seen.add(ch.value)
        models.push({
          id: ch.value,
          name: sanitizeText(ch.name || ch.value, 120) || ch.value,
        })
      }
      if (models.length === 0) continue
      agentModels.push({
        agentId: opt.agentId,
        name: nameByAgent.get(opt.agentId) ?? opt.agentId,
        models,
      })
    }

    return { modelProviders, agentModels }
  }

  private async buildSnapshot(
    action: string,
    row: number,
    plugin: InstalledKettuPlugin,
  ): Promise<WirePluginControlsSnapshot> {
    const locale = this.ctx.locale()
    const c = plugin.contents
    const hasScript = c.script !== null && c.script !== undefined
    const declared = declaredSettings(c)
    const needsModelChoices = declared.some((s) => s.type === 'model')

    const [availableAgents, logData, activityData, projectAdds, consentData, templates] =
      await Promise.all([
        this.loadAvailableAgents(),
        this.loadLogs(plugin.id, hasScript),
        this.loadActivity(plugin.id),
        this.loadPendingProjectAdds(plugin.id),
        this.loadProjectConsents(),
        this.loadTemplates(plugin),
      ])
    const { modelProviders, agentModels } = await this.loadModelChoices(
      availableAgents,
      needsModelChoices,
    )
    if (this.closing) throw new PreviewError('operation_restricted')

    const shown = shownSettings(declared, plugin.values ?? {})
    const settings = shown
      .map((setting) => projectSetting(setting, plugin, locale))
      .filter((item): item is WireControlSetting => item !== null)

    const settingSections: WireControlSettingSection[] = (
      Array.isArray(c.settingSections) ? c.settingSections : []
    )
      .slice(0, 32)
      .map((sec) => ({
        before: safeTokenLabel(sec.before, 64) ?? '',
        title: sanitizeText(settingTitle(sec, locale), 120),
        description: sanitizeText(settingDescription(sec, locale), 280),
      }))
      .filter((sec) => sec.before.length > 0 && sec.title.length > 0)

    const missingSettingTitles: string[] = []
    for (const s of settings) {
      if (!s.required) continue
      const isMissing = s.type === 'secret' ? !s.isSet : isEmptySetting(s.value)
      if (isMissing) missingSettingTitles.push(s.title)
    }

    const hasTools =
      Array.isArray(c.permissions) &&
      c.permissions.includes('tools') &&
      Array.isArray(c.tools) &&
      c.tools.length > 0

    const toolAgents: 'all' | AgentId[] =
      plugin.toolAgents === undefined || plugin.toolAgents === 'all'
        ? 'all'
        : Array.isArray(plugin.toolAgents)
          ? plugin.toolAgents.filter(isRealAgent)
          : 'all'

    const actions: WireControlActionItem[] = (Array.isArray(c.actions) ? c.actions : [])
      .slice(0, 32)
      .map((act) => ({
        id: safeTokenLabel(act.id, 64) ?? '',
        title: sanitizeText(localizedRecordText(act.title, act.id, locale), 80),
        description: act.description
          ? sanitizeText(localizedRecordText(act.description, '', locale), 160)
          : '',
      }))
      .filter((act) => act.id.length > 0)

    const hasListeners =
      Boolean(plugin.listeners) &&
      Array.isArray(c.permissions) &&
      c.permissions.includes('network.listen')
    const listeners: WireControlListener[] = []
    if (hasListeners && Array.isArray(plugin.listeners)) {
      for (const item of plugin.listeners.slice(0, 16)) {
        const name = sanitizeText(item.name, 80) || 'listener'
        if (typeof item.address === 'string' && item.address.trim()) {
          listeners.push({
            name,
            displayAddress: maskListenerAddress(item.address),
            copyAddress: item.address.trim(),
            lan: false,
          })
        }
        if (typeof item.lanAddress === 'string' && item.lanAddress.trim()) {
          listeners.push({
            name,
            displayAddress: maskListenerAddress(item.lanAddress),
            copyAddress: item.lanAddress.trim(),
            lan: true,
          })
        }
      }
    }

    const bg = plugin.background
    const shortcuts = (Array.isArray(plugin.shortcuts) ? plugin.shortcuts : [])
      .slice(0, 16)
      .map((s) => safeTokenLabel(s, 64))
      .filter((s): s is string => s !== null)
    const background: WireControlBackground | null =
      (bg && (bg.start || bg.schedules.length > 0)) || shortcuts.length > 0
        ? {
            start: bg?.start === true,
            lastWokeAt: typeof bg?.lastWokeAt === 'number' ? nonNegInt(bg.lastWokeAt) : null,
            schedules: (bg?.schedules ?? []).slice(0, 16).map((sc) => ({
              name: safeTokenLabel(sc.name, 64) ?? 'default',
              everyMs: typeof sc.every === 'number' && sc.every > 0 ? nonNegInt(sc.every) : null,
              nextAt: nonNegInt(sc.nextAt),
            })),
            shortcuts,
          }
        : null

    const recall = projectRecall(plugin.recall, locale)
    const reviewHandle = this.stageReview(row, plugin)
    const state = pluginState(plugin)

    const sourceKind =
      plugin.source.kind === 'kettu' ||
      plugin.source.kind === 'github' ||
      plugin.source.kind === 'local'
        ? plugin.source.kind
        : 'local'

    return {
      action,
      pluginId: plugin.id,
      name: safeTokenLabel(c.name, 80) ?? plugin.id,
      title: sanitizeText(pluginText(c.titles ?? {}, c.title || c.name, locale), 160) || plugin.id,
      description: sanitizeText(pluginText(c.descriptions ?? {}, c.description || '', locale), 400),
      version: safeTokenLabel(c.version, 48),
      author: sanitizeText(c.author, 80) || null,
      license: safeTokenLabel(c.license, 48),
      sourceKind,
      sourceLabel: projectSourceLabel(plugin),
      origin:
        sourceKind === 'kettu' &&
        typeof plugin.origin === 'string' &&
        SAFE_KETTU_ORIGIN.test(plugin.origin)
          ? plugin.origin
          : null,
      development: plugin.development === true,
      enabled: plugin.enabled === true,
      state,
      scriptState:
        plugin.scriptState === 'idle' ||
        plugin.scriptState === 'active' ||
        plugin.scriptState === 'disabled'
          ? plugin.scriptState
          : null,
      status: plugin.status ? sanitizeText(plugin.status, 120) || null : null,
      native: c.native === true || Boolean(c.programs),
      hasScript,
      scriptApi: hasScript && typeof c.script?.api === 'number' ? c.script.api : null,
      cloudEnabled: this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud(),
      installedAt: nonNegInt(plugin.installedAt),
      updatedAt: nonNegInt(plugin.updatedAt),
      revision: safeTokenLabel(plugin.revision, 64),
      recall,
      program: projectProgram(plugin),
      guardrails: projectGuardrails(plugin),
      settings,
      settingSections,
      missingSettingTitles,
      hasTools,
      toolNames: (Array.isArray(c.tools) ? c.tools : [])
        .slice(0, 32)
        .map((tool) => safeTokenLabel(tool.name, 48))
        .filter((name): name is string => name !== null),
      toolAgents,
      availableAgents,
      modelProviders,
      agentModels,
      hasListeners,
      listenLan: plugin.listenLan === true,
      listeners,
      background,
      logs: logData.logs,
      logsLimit: logData.limit,
      activitySupported: activityData.supported,
      activity: activityData.entries,
      reviewHandle,
      heldUpdate: projectHeldUpdate(plugin),
      availableUpdate: plugin.availableUpdate
        ? {
            version: safeTokenLabel(plugin.availableUpdate.version, 48),
            revision: safeTokenLabel(plugin.availableUpdate.revision, 64) ?? '',
            foundAt: nonNegInt(plugin.availableUpdate.foundAt),
          }
        : null,
      skippedUpdate: projectSkippedUpdate(plugin),
      previous: plugin.previous
        ? {
            version: safeTokenLabel(plugin.previous.version, 48),
            revision: safeTokenLabel(plugin.previous.revision, 64),
            automatic: plugin.previous.automatic === true,
          }
        : null,
      updateError: plugin.updateError ? sanitizeLogMessage(plugin.updateError) || null : null,
      skippedSkills: (Array.isArray(plugin.skipped) ? plugin.skipped : [])
        .slice(0, 24)
        .map((sk) => ({
          name: safeTokenLabel(sk.name, 80) ?? '',
          from: sanitizeText(sk.from, 80) || 'installed',
        }))
        .filter((sk) => sk.name.length > 0),
      warnings: (Array.isArray(c.warnings) ? c.warnings : [])
        .slice(0, MAX_WARNINGS)
        .map((w) => sanitizeLogMessage(w))
        .filter((w) => w.length > 0),
      hasIgnoredHooks: c.hooks === true,
      permissions: projectPermissions(c.permissions),
      events: (Array.isArray(c.events) ? c.events : [])
        .slice(0, 32)
        .map((ev) => safeTokenLabel(ev, 64))
        .filter((ev): ev is string => ev !== null),
      requires: (Array.isArray(plugin.requires) ? plugin.requires : []).slice(0, 24).map((req) => ({
        plugin: sanitizeText(req.plugin, 120) || 'plugin',
        pluginId: req.pluginId && PLUGIN_ID.test(req.pluginId) ? req.pluginId : null,
        state:
          req.state === 'installed' || req.state === 'off' || req.state === 'missing'
            ? req.state
            : 'missing',
      })),
      provides: (Array.isArray(c.provides) ? c.provides : [])
        .slice(0, 32)
        .map((fn) => ({
          name: safeTokenLabel(fn.name, 80) ?? '',
          description: sanitizeText(fn.description, 200),
        }))
        .filter((fn) => fn.name.length > 0),
      address: safeTokenLabel(plugin.address, 120),
      whereRows: projectWhereRows(plugin, locale),
      actions,
      templates,
      activeMemoryLayers: (Array.isArray(plugin.activeMemoryLayers)
        ? plugin.activeMemoryLayers
        : []
      ).filter((layer) => layer === 'global' || layer === 'project' || layer === 'bot'),
      canRequestProjects: Array.isArray(c.permissions) && c.permissions.includes('projects.add'),
      projectAdds,
      projectConsents: consentData.items,
      projectConsentsRevision: consentData.revision,
    }
  }

  private async handleSetSetting(
    row: number,
    pluginId: string,
    key: string,
    value: PluginSettingValue,
  ): Promise<WirePluginControlsSnapshot & { key: string }> {
    const plugin = await this.findInstalledPlugin(pluginId)
    const decl = declaredSettings(plugin.contents).find((s) => s.key === key)
    if (!decl || decl.type === 'secret') throw new PreviewError('invalid_request')
    if (decl.type === 'agent' && typeof value === 'string' && value !== '' && !isRealAgent(value)) {
      throw new PreviewError('invalid_request')
    }
    const checked = checkSetting(decl, value)
    if ('error' in checked) throw new PreviewError('invalid_request')
    const updated = await this.ctx.port.request('plugins.setSetting', {
      pluginId,
      key,
      value: checked.value,
    })
    const snapshot = await this.buildSnapshot('controls.setSetting', row, updated)
    return { ...snapshot, key }
  }

  private async handleSetSecret(
    row: number,
    pluginId: string,
    key: string,
    value: string | null,
  ): Promise<WirePluginControlsSnapshot & { key: string; isSet: boolean }> {
    const plugin = await this.findInstalledPlugin(pluginId)
    const decl = declaredSettings(plugin.contents).find((s) => s.key === key && s.type === 'secret')
    if (!decl) throw new PreviewError('invalid_request')
    const updated = await this.ctx.port.request('plugins.setSecret', {
      pluginId,
      key,
      value,
    })
    const snapshot = await this.buildSnapshot('controls.setSecret', row, updated)
    const isSet = (updated.secretsSet ?? []).includes(key)
    return { ...snapshot, key, isSet }
  }

  private async handleCheckUpdates(
    row: number,
    pluginId: string,
  ): Promise<
    WirePluginControlsSnapshot & {
      outcome: 'up-to-date' | 'updated' | 'available' | 'held' | 'error'
    }
  > {
    const before = await this.findInstalledPlugin(pluginId)
    if (before.development || before.source.kind === 'local') {
      throw new PreviewError('operation_restricted')
    }
    if (before.source.kind === 'kettu' && !(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) {
      throw new PreviewError('operation_restricted')
    }
    const res = await this.ctx.port.request('plugins.checkUpdates', { pluginId })
    if (this.closing) throw new PreviewError('operation_restricted')
    const list = Array.isArray(res?.plugins) ? res.plugins : []
    const after = list.find((item) => item.id === pluginId)
    if (!after) throw new PreviewError('not_found')

    let outcome: 'up-to-date' | 'updated' | 'available' | 'held' | 'error' = 'up-to-date'
    if (after.updateError) {
      outcome = 'error'
    } else if (after.held) {
      outcome = 'held'
    } else if (after.availableUpdate) {
      outcome = 'available'
    } else if (after.revision !== before.revision) {
      outcome = 'updated'
    }
    const snapshot = await this.buildSnapshot('controls.checkUpdates', row, after)
    return { ...snapshot, outcome }
  }

  private async handleApplyUpdate(
    row: number,
    pluginId: string,
    reviewHandle: string,
    confirmed: boolean,
  ): Promise<WirePluginControlsSnapshot> {
    const staged = this.consumeReview(row, pluginId, reviewHandle)
    const current = await this.findInstalledPlugin(pluginId)
    if (current.development || current.source.kind === 'local') {
      throw new PreviewError('operation_restricted')
    }
    if (current.source.kind === 'kettu' && !(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) {
      throw new PreviewError('operation_restricted')
    }
    if (!current.held && !current.availableUpdate) {
      throw new PreviewError('conflict')
    }
    if (pluginUpdateReview(current) !== staged.expectedUpdate) {
      throw new PreviewError('conflict')
    }
    if (current.held && !confirmed) {
      throw new PreviewError('operation_restricted')
    }
    const updated = await this.ctx.port.request('plugins.applyUpdate', {
      pluginId,
      expectedUpdate: staged.expectedUpdate,
    })
    return this.buildSnapshot('controls.applyUpdate', row, updated)
  }

  private async handleDeclineUpdate(
    row: number,
    pluginId: string,
    reviewHandle: string,
  ): Promise<WirePluginControlsSnapshot> {
    const staged = this.consumeReview(row, pluginId, reviewHandle)
    const current = await this.findInstalledPlugin(pluginId)
    if (!current.held && !current.availableUpdate) {
      throw new PreviewError('conflict')
    }
    if (pluginUpdateReview(current) !== staged.expectedUpdate) {
      throw new PreviewError('conflict')
    }
    const updated = await this.ctx.port.request('plugins.declineUpdate', {
      pluginId,
      expectedUpdate: staged.expectedUpdate,
    })
    return this.buildSnapshot('controls.declineUpdate', row, updated)
  }

  private async handleRestoreUpdate(
    row: number,
    pluginId: string,
    reviewHandle: string,
  ): Promise<WirePluginControlsSnapshot> {
    const staged = this.consumeReview(row, pluginId, reviewHandle)
    const current = await this.findInstalledPlugin(pluginId)
    if (!current.skippedUpdate) {
      throw new PreviewError('conflict')
    }
    if (
      pluginUpdateReview(current) !== staged.expectedUpdate ||
      current.skippedUpdate.revision !== staged.skippedRevision
    ) {
      throw new PreviewError('conflict')
    }
    const updated = await this.ctx.port.request('plugins.restoreUpdate', { pluginId })
    return this.buildSnapshot('controls.restoreUpdate', row, updated)
  }

  private async handleRollBack(
    row: number,
    pluginId: string,
    reviewHandle: string,
  ): Promise<WirePluginControlsSnapshot> {
    const staged = this.consumeReview(row, pluginId, reviewHandle)
    const current = await this.findInstalledPlugin(pluginId)
    if (!current.previous) {
      throw new PreviewError('conflict')
    }
    if (pluginUpdateReview(current) !== staged.expectedUpdate) {
      throw new PreviewError('conflict')
    }
    const updated = await this.ctx.port.request('plugins.rollBack', {
      pluginId,
      expectedUpdate: staged.expectedUpdate,
    })
    return this.buildSnapshot('controls.rollBack', row, updated)
  }

  private async handleChangeProjectConsent(
    action: 'controls.allowProjectConsent' | 'controls.resetProjectConsent',
    handle: string,
    expectedRevision: number,
  ): Promise<{
    action: 'controls.allowProjectConsent' | 'controls.resetProjectConsent'
    revision: number
    items: WireControlProjectConsent[]
  }> {
    if (this.projectConsentsRevision === 0 || expectedRevision !== this.projectConsentsRevision) {
      throw new PreviewError('conflict')
    }
    const known = this.projectConsentByHandle.get(handle)
    if (!known) throw new PreviewError('not_found')
    const allow = action === 'controls.allowProjectConsent'
    if (allow && known.item.status === 'allowed') {
      throw new PreviewError('conflict')
    }

    const liveRaw = await this.ctx.port.request('projectConfig.consents', undefined)
    if (this.closing) throw new PreviewError('operation_restricted')
    const liveBound = bindProjectConsents(Array.isArray(liveRaw) ? liveRaw : [])
    const liveMatch = liveBound.find(
      (entry) => entry.item.handle === handle && entry.folder === known.folder,
    )
    if (!liveMatch) {
      this.projectConsentByHandle.clear()
      for (const entry of liveBound) this.projectConsentByHandle.set(entry.item.handle, entry)
      this.projectConsentsRevision += 1
      throw new PreviewError('not_found')
    }
    if (
      expectedRevision !== this.projectConsentsRevision ||
      this.projectConsentByHandle.get(handle) !== known ||
      JSON.stringify(liveMatch.item) !== JSON.stringify(known.item)
    ) {
      throw new PreviewError('conflict')
    }

    this.projectConsentByHandle.clear()
    if (allow) {
      await this.ctx.port.request('projectConfig.allow', { folder: liveMatch.folder })
    } else {
      await this.ctx.port.request('projectConfig.reset', { folder: liveMatch.folder })
    }
    const refreshed = await this.loadProjectConsents()
    return { action, revision: refreshed.revision, items: refreshed.items }
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('operation_restricted')
    const req = this.parseRequest(data)
    try {
      switch (req.action) {
        case 'controls.get': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          return await this.buildSnapshot('controls.get', id, plugin)
        }

        case 'controls.setEnabled': {
          await this.findInstalledPlugin(req.pluginId)
          const updated = await this.ctx.port.request('plugins.setEnabled', {
            pluginId: req.pluginId,
            enabled: req.enabled,
            ...(req.acceptRecall ? { acceptRecall: req.acceptRecall } : {}),
          })
          return await this.buildSnapshot('controls.setEnabled', id, updated)
        }

        case 'controls.setSetting':
          return await this.handleSetSetting(id, req.pluginId, req.key, req.value)

        case 'controls.setSecret':
          return await this.handleSetSecret(id, req.pluginId, req.key, req.value)

        case 'controls.setToolAgents': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          if (!plugin.contents.permissions.includes('tools')) {
            throw new PreviewError('operation_restricted')
          }
          const updated = await this.ctx.port.request('plugins.setToolAgents', {
            pluginId: req.pluginId,
            agents: req.agents,
          })
          return await this.buildSnapshot('controls.setToolAgents', id, updated)
        }

        case 'controls.setControls': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          if (!plugin.contents.script) throw new PreviewError('operation_restricted')
          const updated = await this.ctx.port.request('plugins.setControls', {
            pluginId: req.pluginId,
            controls: req.controls,
          })
          return await this.buildSnapshot('controls.setControls', id, updated)
        }

        case 'controls.setListenLan': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          if (!plugin.contents.permissions.includes('network.listen')) {
            throw new PreviewError('operation_restricted')
          }
          const updated = await this.ctx.port.request('plugins.setListenLan', {
            pluginId: req.pluginId,
            open: req.open,
          })
          return await this.buildSnapshot('controls.setListenLan', id, updated)
        }

        case 'controls.startProgram': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          if (!plugin.enabled || !plugin.program) {
            throw new PreviewError('operation_restricted')
          }
          const updated = await this.ctx.port.request('plugins.startProgram', {
            pluginId: req.pluginId,
          })
          return await this.buildSnapshot('controls.startProgram', id, updated)
        }

        case 'controls.logs': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          const { logs, limit } = await this.loadLogs(plugin.id, Boolean(plugin.contents.script))
          return { action: 'controls.logs', pluginId: plugin.id, logs, limit }
        }

        case 'controls.clearLogs': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          if (!plugin.contents.script) {
            return { action: 'controls.clearLogs', pluginId: plugin.id, logs: [], limit: MAX_LOGS }
          }
          await this.ctx.port.request('plugins.clearLogs', { pluginId: plugin.id })
          return { action: 'controls.clearLogs', pluginId: plugin.id, logs: [], limit: MAX_LOGS }
        }

        case 'controls.activity': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          const { supported, entries } = await this.loadActivity(plugin.id)
          return {
            action: 'controls.activity',
            pluginId: plugin.id,
            supported,
            entries,
          }
        }

        case 'controls.clearActivity': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          await this.ctx.port.request('plugins.clearActivity', { pluginId: plugin.id })
          return {
            action: 'controls.clearActivity',
            pluginId: plugin.id,
            supported: true,
            entries: [],
          }
        }

        case 'controls.reload': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          if (!plugin.development) throw new PreviewError('operation_restricted')
          const updated = await this.ctx.port.request('plugins.reload', {
            pluginId: req.pluginId,
          })
          return await this.buildSnapshot('controls.reload', id, updated)
        }

        case 'controls.checkUpdates':
          return await this.handleCheckUpdates(id, req.pluginId)

        case 'controls.applyUpdate':
          return await this.handleApplyUpdate(id, req.pluginId, req.reviewHandle, req.confirmed)

        case 'controls.declineUpdate':
          return await this.handleDeclineUpdate(id, req.pluginId, req.reviewHandle)

        case 'controls.restoreUpdate':
          return await this.handleRestoreUpdate(id, req.pluginId, req.reviewHandle)

        case 'controls.rollBack':
          return await this.handleRollBack(id, req.pluginId, req.reviewHandle)

        case 'controls.pendingProjectAdds': {
          const asks = await this.loadPendingProjectAdds(req.pluginId)
          return { action: 'controls.pendingProjectAdds', asks }
        }

        case 'controls.answerProjectAdd': {
          if (!this.knownProjectAdds.has(req.requestId)) {
            await this.loadPendingProjectAdds(req.pluginId)
            if (!this.knownProjectAdds.has(req.requestId)) {
              throw new PreviewError('not_found')
            }
          }
          this.knownProjectAdds.delete(req.requestId)
          try {
            await this.ctx.port.request('plugins.answerProjectAdd', {
              requestId: req.requestId,
              allow: req.allow,
            })
          } catch (error) {
            const code = toSafeErrorCode(error, 'request_failed')
            if (code !== 'not_found') throw new PreviewError(code)
          }
          const [asks, consents] = await Promise.all([
            this.loadPendingProjectAdds(req.pluginId),
            this.loadProjectConsents(),
          ])
          return {
            action: 'controls.answerProjectAdd',
            requestId: req.requestId,
            allow: req.allow,
            asks,
            projectConsents: consents.items,
            projectConsentsRevision: consents.revision,
          }
        }

        case 'controls.projectConsents': {
          const consents = await this.loadProjectConsents()
          return {
            action: 'controls.projectConsents',
            revision: consents.revision,
            items: consents.items,
          }
        }

        case 'controls.allowProjectConsent':
        case 'controls.resetProjectConsent':
          return await this.handleChangeProjectConsent(req.action, req.handle, req.revision)

        case 'controls.runAction': {
          const plugin = await this.findInstalledPlugin(req.pluginId)
          if (!plugin.enabled || !plugin.contents.script) {
            throw new PreviewError('operation_restricted')
          }
          const declared = (plugin.contents.actions ?? []).some((a) => a.id === req.actionId)
          if (!declared) throw new PreviewError('not_found')
          const result = await this.ctx.port.request('plugins.actionRun', {
            pluginId: req.pluginId,
            actionId: req.actionId,
          })
          if (result.ok) {
            return {
              action: 'controls.runAction',
              pluginId: req.pluginId,
              actionId: req.actionId,
              ok: true,
              message: result.notice ? sanitizeText(result.notice, 240) : null,
              openView: result.open?.view ? safeTokenLabel(result.open.view, 64) : null,
            }
          }
          return {
            action: 'controls.runAction',
            pluginId: req.pluginId,
            actionId: req.actionId,
            ok: false,
            errorCode: safeTokenLabel(result.error?.code, 40) ?? 'failed',
            message: result.error?.detail ? sanitizeLogMessage(result.error.detail) : null,
          }
        }
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private emitCoalesced(scope: 'plugins' | 'providers'): void {
    const nowMs = this.now()
    if (scope === 'plugins') {
      const elapsed = nowMs - this.lastPluginEmitAt
      if (elapsed >= EVENT_COALESCE_MS) {
        if (this.pluginEmitTimer !== null) {
          clearTimeout(this.pluginEmitTimer)
          this.pluginEmitTimer = null
        }
        this.lastPluginEmitAt = nowMs
        this.ctx.emit(0, { event: 'controls.changed', scope: 'plugins' })
      } else if (this.pluginEmitTimer === null) {
        this.pluginEmitTimer = setTimeout(() => {
          this.pluginEmitTimer = null
          if (this.closing) return
          this.lastPluginEmitAt = this.now()
          this.ctx.emit(0, { event: 'controls.changed', scope: 'plugins' })
        }, EVENT_COALESCE_MS - elapsed)
      }
      return
    }
    const elapsed = nowMs - this.lastProviderEmitAt
    if (elapsed >= EVENT_COALESCE_MS) {
      if (this.providerEmitTimer !== null) {
        clearTimeout(this.providerEmitTimer)
        this.providerEmitTimer = null
      }
      this.lastProviderEmitAt = nowMs
      this.ctx.emit(0, { event: 'controls.changed', scope: 'providers' })
    } else if (this.providerEmitTimer === null) {
      this.providerEmitTimer = setTimeout(() => {
        this.providerEmitTimer = null
        if (this.closing) return
        this.lastProviderEmitAt = this.now()
        this.ctx.emit(0, { event: 'controls.changed', scope: 'providers' })
      }, EVENT_COALESCE_MS - elapsed)
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    switch (event.type) {
      case 'plugins.changed': {
        this.emitCoalesced('plugins')
        break
      }
      case 'providers.changed':
      case 'agentProviders.changed': {
        this.emitCoalesced('providers')
        break
      }
      case 'plugins.projectAddAsked': {
        const ask = projectProjectAddAsk(event.ask)
        if (!ask) return
        this.knownProjectAdds.set(ask.requestId, ask.pluginId)
        this.ctx.emit(0, { event: 'controls.projectAddAsked', ask })
        break
      }
      case 'plugins.projectAddSettled': {
        if (typeof event.requestId !== 'string' || !REQUEST_ID_RE.test(event.requestId)) return
        this.knownProjectAdds.delete(event.requestId)
        this.ctx.emit(0, { event: 'controls.projectAddSettled', requestId: event.requestId })
        break
      }
      case 'projectConfig.consentsChanged': {
        if (this.projectConsentsRevision > 0) {
          this.projectConsentsRevision += 1
        }
        this.ctx.emit(0, { event: 'controls.projectConsentsChanged' })
        break
      }
    }
  }

  async close(): Promise<void> {
    this.closing = true
    if (this.pluginEmitTimer !== null) {
      clearTimeout(this.pluginEmitTimer)
      this.pluginEmitTimer = null
    }
    if (this.providerEmitTimer !== null) {
      clearTimeout(this.providerEmitTimer)
      this.providerEmitTimer = null
    }
    this.stagedReviews.clear()
    this.knownProjectAdds.clear()
    this.projectConsentByHandle.clear()
    this.projectConsentsRevision = 0
  }
}
