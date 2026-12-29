// Live plugin-views service sub-module for MarketService (GPUI --live mode).
// Validates all `views.*` actions at the service boundary, resolves session/project
// context from ServiceContext (never trusting raw paths or host method names from
// the wire), and proxies real plugin view, slot, action, and project-add calls.
import { createHash } from 'node:crypto'
import type { HostEvent } from '@shared/agent-host'
import { pluginSlotSearch, pluginSlotExport } from '../../../src/agent-host/validate/marketplace'
import {
  PLUGIN_BLOCK_ID,
  PLUGIN_PAGE_LIMITS,
  type PluginTableAsk,
  type PluginTableAsks,
} from '@shared/plugin-page'
import {
  PLUGIN_CODE_CHARS,
  type PluginSlotItems,
  type PluginSlotRunResult,
  type PluginSlotSubject,
  type PluginViewAbout,
} from '@shared/plugin-slot-content'
import {
  PLUGIN_SLOT_ENTRY_ID,
  PLUGIN_SLOT_LIMITS,
  type PluginBadges,
  type PluginSlotDecl,
} from '@shared/plugin-slots'
import { PLUGIN_FRAME_LIMITS } from '@shared/plugin-frame/policy'
import {
  isPluginViewIcon,
  isPluginViewKind,
  PLUGIN_ACTION_ID,
  PLUGIN_FIELD_KEY,
  PLUGIN_FRAME_ID,
  PLUGIN_VIEW_ID,
  PLUGIN_VIEW_LIMITS,
  PLUGIN_VIEW_PARAM_KEY,
  type PluginActionDecl,
  type PluginFormValues,
  type PluginFrameSaid,
  type PluginViewActionResult,
  type PluginViewContent,
  type PluginViewDecl,
  type PluginViewError,
  type PluginViewErrorCode,
  type PluginViewKind,
  type PluginViewParams,
  type PluginViewPlace,
  type PluginViewResult,
} from '@shared/plugin-views'
import {
  declaredSettings,
  missingSettings,
  PLUGIN_ID,
  pluginState,
  pluginText,
  pluginViewRevision,
  settingDescription,
  settingTitle,
  type InstalledKettuPlugin,
  type PluginProjectAddAsk,
  type PluginState,
} from '@shared/plugins'
import { PortRequestError } from '@shared/port-rpc'
import {
  MarketExportStore,
  parseSlotExportRequest,
  type MarketExportAction,
  type ParsedSlotExportRequest,
} from './live-market-export'
import { buildPluginFrameWindow, type PluginFrameThemeMode } from './live-market-views-frame'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const MAX_SESSION_INDEX = 10_000
const MAX_U32 = 0xffff_ffff
const MAX_REQUEST_ID_CHARS = 128
const MAX_COLUMN_KEY_CHARS = 64
const MAX_PICTURE_CACHES = 24
const MAX_CUSTOM_HTML_CHARS = 512 * 1024
const MAX_OPEN_FRAMES = 8
const EVENT_COALESCE_MS = 300

const SAFE_REQUEST_ID = /^[A-Za-z0-9_.:-]{1,128}$/
const SAFE_DATA_IMAGE_URL = /^data:image\/(?:png|jpeg|jpg|webp|gif);base64,[A-Za-z0-9+/=]+$/i
const VALID_ERROR_CODES = new Set<PluginViewErrorCode>([
  'not_found',
  'disabled',
  'crashed',
  'timeout',
  'unavailable',
  'failed',
  'invalid',
  'request_failed',
])

const LIST_KEYS = new Set(['action', 'pluginId'])
const DATA_KEYS = new Set([
  'action',
  'pluginId',
  'viewId',
  'params',
  'tables',
  'projectPath',
  'sessionId',
  'about',
])
const ACTION_KEYS = new Set([
  'action',
  'pluginId',
  'viewId',
  'params',
  'actionId',
  'block',
  'row',
  'values',
  'projectPath',
  'sessionId',
  'about',
])
const RUN_ACTION_KEYS = new Set(['action', 'pluginId', 'actionId', 'projectPath'])
const SLOT_RUN_KEYS = new Set(['action', 'pluginId', 'entryId', 'subject', 'sessionId'])
const SLOT_ITEMS_KEYS = new Set(['action', 'pluginId', 'entryId', 'fresh', 'sessionId'])
const PENDING_PROJECT_ADDS_KEYS = new Set(['action'])
const ANSWER_PROJECT_ADD_KEYS = new Set(['action', 'requestId', 'allow'])
const FRAME_OPEN_KEYS = new Set([
  'action',
  'pluginId',
  'viewId',
  'params',
  'theme',
  'locale',
  'projectPath',
  'sessionId',
  'about',
])
const FRAME_SAY_KEYS = new Set(['action', 'frame', 'message', 'clicked'])
const FRAME_LOG_KEYS = new Set(['action', 'frame', 'text'])
const FRAME_CLOSE_KEYS = new Set(['action', 'frame'])

export type MarketViewsAction =
  | 'views.list'
  | 'views.data'
  | 'views.action'
  | 'views.runAction'
  | 'views.slotRun'
  | 'views.slotItems'
  | 'views.slotSearch'
  | 'views.slotExport'
  | MarketExportAction
  | 'views.pendingProjectAdds'
  | 'views.answerProjectAdd'
  | 'views.frameOpen'
  | 'views.frameSay'
  | 'views.frameLog'
  | 'views.frameClose'

export function isMarketViewsAction(action: unknown): action is MarketViewsAction {
  return typeof action === 'string' && action.startsWith('views.')
}

export interface WirePluginMissingSetting {
  key: string
  title: string
}

export interface WirePluginViewDecl {
  id: string
  kind: PluginViewKind
  title: string
  description: string | null
  icon: string | null
  pane: boolean
  page: boolean
  fallback: string | null
}

export interface WirePluginActionDecl {
  id: string
  title: string
  description: string | null
  icon: string | null
}

export interface WirePluginSlotDecl {
  slot: string
  id: string
  title: string
  description: string | null
  icon: string | null
  view: string | null
}

export interface WirePluginSettingDecl {
  key: string
  title: string
  description: string | null
}

export interface WirePluginViewSurface {
  pluginId: string
  name: string
  title: string
  description: string
  version: string | null
  enabled: boolean
  state: PluginState
  scriptState: 'idle' | 'active' | 'disabled' | null
  status: string | null
  revision: string
  missingSettings: WirePluginMissingSetting[]
  settings: WirePluginSettingDecl[]
  views: WirePluginViewDecl[]
  actions: WirePluginActionDecl[]
  slots: WirePluginSlotDecl[]
}

export interface WireProjectAddAsk {
  requestId: string
  pluginId: string
  pluginName: string
  pluginTitle: string
  path: string
  folderName: string
  name: string
  customName: boolean
  reason: string | null
  hostName: string
  expiresAt: number
}

export interface WireViewsListResponse {
  action: 'views.list'
  locale: string
  plugins: WirePluginViewSurface[]
  badges: PluginBadges
  pendingProjectAdds: WireProjectAddAsk[]
}

export interface WireViewsDataResponse {
  action: 'views.data'
  pluginId: string
  viewId: string
  params: PluginViewParams
  ok: boolean
  view?: PluginViewContent
  fallbackViewId?: string | null
  error?: PluginViewError
}

export interface WireViewsActionResponse {
  action: 'views.action' | 'views.runAction' | 'views.slotRun'
  pluginId: string
  viewId?: string
  actionId?: string
  entryId?: string
  ok: boolean
  notice?: string
  open?: { view: string; params?: PluginViewParams }
  insert?: string
  replace?: string
  error?: PluginViewError
}

export interface WireViewsSlotItemsResponse {
  action: 'views.slotItems'
  pluginId: string
  entryId: string
  sessionId: string | null
  ok: boolean
  items?: PluginSlotItems['items']
  refreshSeconds?: number
  error?: PluginViewError
}

export interface WirePendingProjectAddsResponse {
  action: 'views.pendingProjectAdds'
  asks: WireProjectAddAsk[]
}

export interface WireAnswerProjectAddResponse {
  action: 'views.answerProjectAdd'
  requestId: string
  allow: boolean
  ok: true
  alreadySettled?: boolean
}

export interface WireFrameOpenResponse {
  action: 'views.frameOpen'
  pluginId: string
  viewId: string
  ok: boolean
  frame?: string
  pluginTitle?: string
  viewTitle?: string
  document?: string
  bridgeToken?: string
  fallbackViewId?: string | null
  error?: PluginViewError
}

export interface WireFrameSayResponse {
  action: 'views.frameSay'
  frame: string
  ok: boolean
  error?: PluginViewError
}

export interface WireFrameAckResponse {
  action: 'views.frameLog' | 'views.frameClose'
  frame: string
  ok: true
}

interface OpenFrameRecord {
  frame: string
  pluginId: string
  viewId: string
  params: PluginViewParams
  place: PluginViewPlace
  about?: PluginViewAbout
}

type ParsedRequest =
  | { action: 'views.slotSearch'; params: ReturnType<typeof pluginSlotSearch> }
  | { action: 'views.slotExport'; params: ReturnType<typeof pluginSlotExport> }
  | ParsedSlotExportRequest
  | { action: 'views.list'; pluginId?: string }
  | {
      action: 'views.data'
      pluginId: string
      viewId: string
      params: PluginViewParams
      tables?: PluginTableAsks
      projectPath?: string
      sessionId?: string
      about?: PluginViewAbout
    }
  | {
      action: 'views.action'
      pluginId: string
      viewId: string
      params: PluginViewParams
      actionId: string
      block?: string
      row?: string
      values?: PluginFormValues
      projectPath?: string
      sessionId?: string
      about?: PluginViewAbout
    }
  | {
      action: 'views.runAction'
      pluginId: string
      actionId: string
      projectPath?: string
    }
  | {
      action: 'views.slotRun'
      pluginId: string
      entryId: string
      subject: PluginSlotSubject
      sessionId?: string
    }
  | {
      action: 'views.slotItems'
      pluginId: string
      entryId: string
      fresh?: boolean
      sessionId?: string | null
    }
  | { action: 'views.pendingProjectAdds' }
  | { action: 'views.answerProjectAdd'; requestId: string; allow: boolean }
  | {
      action: 'views.frameOpen'
      pluginId: string
      viewId: string
      params: PluginViewParams
      theme: PluginFrameThemeMode
      locale?: string
      projectPath?: string
      sessionId?: string
      about?: PluginViewAbout
    }
  | { action: 'views.frameSay'; frame: string; message: string; clicked?: true }
  | { action: 'views.frameLog'; frame: string; text: string }
  | { action: 'views.frameClose'; frame: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function errorCodeOf(error: unknown): string | null {
  if (error instanceof PreviewError || error instanceof PortRequestError) return error.code
  if (isRecord(error) && typeof error.code === 'string') return error.code
  return null
}

function hasForbiddenChars(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if ((code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0d) || code === 0x7f) {
      return true
    }
    if (code >= 0xd800 && code <= 0xdfff) {
      if (code <= 0xdbff && i + 1 < text.length) {
        const next = text.charCodeAt(i + 1)
        if (next >= 0xdc00 && next <= 0xdfff) {
          i++
          continue
        }
      }
      return true
    }
  }
  return false
}

function sanitizeSingleLine(text: string, max: number): string {
  // eslint-disable-next-line no-control-regex
  const clean = text.replace(/[\u0000-\u001f\u007f-\u009f]+/g, ' ').trim()
  return clean.slice(0, max)
}

function assertAllowedKeys(record: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(record)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRowId(id: unknown): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_SESSION_INDEX) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseToken(token: unknown): number {
  if (typeof token !== 'number' || !Number.isInteger(token) || token < 0 || token > MAX_U32) {
    throw new PreviewError('invalid_token')
  }
  return token
}

function parsePluginId(value: unknown): string {
  if (typeof value !== 'string' || !PLUGIN_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseViewId(value: unknown): string {
  if (typeof value !== 'string' || !PLUGIN_VIEW_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseActionId(value: unknown): string {
  if (typeof value !== 'string' || !PLUGIN_ACTION_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseSlotEntryId(value: unknown): string {
  if (typeof value !== 'string' || !PLUGIN_SLOT_ENTRY_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseParams(value: unknown): PluginViewParams {
  if (value === undefined || value === null) return {}
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const keys = Object.keys(value)
  if (keys.length > PLUGIN_VIEW_LIMITS.params) throw new PreviewError('invalid_request')
  const out: PluginViewParams = {}
  for (const key of keys) {
    if (!PLUGIN_VIEW_PARAM_KEY.test(key)) throw new PreviewError('invalid_request')
    const item = value[key]
    if (
      typeof item !== 'string' ||
      item.length > PLUGIN_VIEW_LIMITS.paramValue ||
      hasForbiddenChars(item)
    ) {
      throw new PreviewError('invalid_request')
    }
    out[key] = item
  }
  return out
}

function parseTables(value: unknown): PluginTableAsks | undefined {
  if (value === undefined || value === null) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const keys = Object.keys(value)
  if (keys.length > PLUGIN_VIEW_LIMITS.tables) throw new PreviewError('invalid_request')
  const out: PluginTableAsks = {}
  for (const key of keys) {
    if (!PLUGIN_BLOCK_ID.test(key)) throw new PreviewError('invalid_request')
    const rawAsk = value[key]
    if (!isRecord(rawAsk)) throw new PreviewError('invalid_request')
    for (const k of Object.keys(rawAsk)) {
      if (k !== 'page' && k !== 'sort') throw new PreviewError('unexpected_field')
    }
    const ask: PluginTableAsk = {}
    if (rawAsk.page !== undefined) {
      if (
        typeof rawAsk.page !== 'number' ||
        !Number.isInteger(rawAsk.page) ||
        rawAsk.page < 1 ||
        rawAsk.page > PLUGIN_PAGE_LIMITS.tablePage
      ) {
        throw new PreviewError('invalid_request')
      }
      ask.page = rawAsk.page
    }
    if (rawAsk.sort !== undefined) {
      if (!isRecord(rawAsk.sort)) throw new PreviewError('invalid_request')
      for (const k of Object.keys(rawAsk.sort)) {
        if (k !== 'column' && k !== 'descending') throw new PreviewError('unexpected_field')
      }
      const { column, descending } = rawAsk.sort
      if (
        typeof column !== 'string' ||
        column.trim() === '' ||
        column.length > MAX_COLUMN_KEY_CHARS ||
        hasForbiddenChars(column) ||
        typeof descending !== 'boolean'
      ) {
        throw new PreviewError('invalid_request')
      }
      ask.sort = { column, descending }
    }
    out[key] = ask
  }
  return Object.keys(out).length > 0 ? out : undefined
}

function parseFormValues(value: unknown): PluginFormValues | undefined {
  if (value === undefined || value === null) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const keys = Object.keys(value)
  if (keys.length > PLUGIN_VIEW_LIMITS.formFields) throw new PreviewError('invalid_request')
  const out: PluginFormValues = {}
  for (const key of keys) {
    if (!PLUGIN_FIELD_KEY.test(key)) throw new PreviewError('invalid_request')
    const item = value[key]
    if (typeof item === 'boolean' || item === null) {
      out[key] = item
    } else if (typeof item === 'number') {
      if (!Number.isFinite(item)) throw new PreviewError('invalid_request')
      out[key] = item
    } else if (typeof item === 'string') {
      if (item.length > PLUGIN_VIEW_LIMITS.textValue || hasForbiddenChars(item)) {
        throw new PreviewError('invalid_request')
      }
      out[key] = item
    } else if (Array.isArray(item)) {
      if (item.length > PLUGIN_VIEW_LIMITS.options) throw new PreviewError('invalid_request')
      const choices: string[] = []
      for (const entry of item) {
        if (
          typeof entry !== 'string' ||
          entry.length > PLUGIN_VIEW_LIMITS.optionValue ||
          hasForbiddenChars(entry)
        ) {
          throw new PreviewError('invalid_request')
        }
        choices.push(entry)
      }
      out[key] = choices
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  return out
}

function parseOptionalProjectPath(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined
  if (typeof value !== 'string' || value.trim() === '' || value.length > 4096) {
    throw new PreviewError('invalid_path')
  }
  if (hasForbiddenChars(value)) throw new PreviewError('invalid_path')
  return value
}

function parseOptionalSessionId(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined
  if (typeof value !== 'string' || !SAFE_REQUEST_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseNullableSessionId(value: unknown): string | null | undefined {
  if (value === undefined) return undefined
  if (value === null) return null
  if (typeof value !== 'string' || !SAFE_REQUEST_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseAbout(value: unknown): PluginViewAbout | undefined {
  if (value === undefined || value === null) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entry = parseSlotEntryId(value.entry)
  switch (value.kind) {
    case 'card': {
      assertAllowedKeys(value, new Set(['kind', 'entry']))
      return { kind: 'card', entry }
    }
    case 'file': {
      assertAllowedKeys(value, new Set(['kind', 'entry', 'projectPath', 'path', 'sessionId']))
      const projectPath = parseOptionalProjectPath(value.projectPath)
      if (!projectPath) throw new PreviewError('invalid_path')
      if (
        typeof value.path !== 'string' ||
        value.path.trim() === '' ||
        value.path.length > 4096 ||
        hasForbiddenChars(value.path)
      ) {
        throw new PreviewError('invalid_path')
      }
      const sessionId = parseOptionalSessionId(value.sessionId)
      return {
        kind: 'file',
        entry,
        projectPath,
        path: value.path,
        ...(sessionId ? { sessionId } : {}),
      }
    }
    case 'code': {
      assertAllowedKeys(value, new Set(['kind', 'entry', 'language', 'code']))
      if (
        typeof value.language !== 'string' ||
        value.language.length > PLUGIN_PAGE_LIMITS.codeLanguage ||
        hasForbiddenChars(value.language) ||
        typeof value.code !== 'string' ||
        value.code.length > PLUGIN_CODE_CHARS
      ) {
        throw new PreviewError('invalid_request')
      }
      return { kind: 'code', entry, language: value.language, code: value.code }
    }
    case 'tool': {
      assertAllowedKeys(value, new Set(['kind', 'entry', 'sessionId', 'callId']))
      if (
        typeof value.sessionId !== 'string' ||
        !SAFE_REQUEST_ID.test(value.sessionId) ||
        typeof value.callId !== 'string' ||
        !SAFE_REQUEST_ID.test(value.callId)
      ) {
        throw new PreviewError('invalid_request')
      }
      return { kind: 'tool', entry, sessionId: value.sessionId, callId: value.callId }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function parseSlotSubject(value: unknown): PluginSlotSubject {
  if (value === undefined || value === null) return { kind: 'window' }
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  switch (value.kind) {
    case 'window':
      assertAllowedKeys(value, new Set(['kind']))
      return { kind: 'window' }
    case 'item': {
      assertAllowedKeys(value, new Set(['kind', 'id']))
      if (value.id === undefined) return { kind: 'item' }
      if (
        typeof value.id !== 'string' ||
        value.id.length === 0 ||
        value.id.length > 100 ||
        hasForbiddenChars(value.id)
      ) {
        throw new PreviewError('invalid_request')
      }
      return { kind: 'item', id: value.id }
    }
    case 'result':
    case 'session':
    case 'artifact': {
      assertAllowedKeys(value, new Set(['kind', 'id']))
      if (
        typeof value.id !== 'string' ||
        value.id.length === 0 ||
        value.id.length > 128 ||
        hasForbiddenChars(value.id)
      ) {
        throw new PreviewError('invalid_request')
      }
      return { kind: value.kind, id: value.id }
    }
    case 'project': {
      assertAllowedKeys(value, new Set(['kind', 'path']))
      const path = parseOptionalProjectPath(value.path)
      if (!path) throw new PreviewError('invalid_path')
      return { kind: 'project', path }
    }
    case 'page': {
      assertAllowedKeys(value, new Set(['kind', 'url', 'title']))
      if (
        typeof value.url !== 'string' ||
        value.url.length === 0 ||
        value.url.length > PLUGIN_SLOT_LIMITS.url ||
        hasForbiddenChars(value.url) ||
        typeof value.title !== 'string' ||
        value.title.length > PLUGIN_SLOT_LIMITS.subjectTitle ||
        hasForbiddenChars(value.title)
      ) {
        throw new PreviewError('invalid_request')
      }
      return { kind: 'page', url: value.url, title: value.title }
    }
    case 'text':
    case 'draft': {
      const draft = value.kind === 'draft'
      assertAllowedKeys(
        value,
        new Set(draft ? ['kind', 'text', 'cut', 'projectPath'] : ['kind', 'text', 'cut']),
      )
      const projectPath = draft ? parseOptionalProjectPath(value.projectPath) : undefined
      const project = projectPath ? { projectPath } : {}
      if (
        typeof value.text !== 'string' ||
        (value.cut !== undefined && typeof value.cut !== 'boolean')
      ) {
        throw new PreviewError('invalid_request')
      }
      const limit = PLUGIN_SLOT_LIMITS.text
      if (value.text.length > limit) {
        // Match upstream wholeText: never split a UTF-16 surrogate pair when truncating.
        const end = /[\ud800-\udbff]/.test(value.text[limit - 1] ?? '') ? limit - 1 : limit
        return { kind: value.kind, text: value.text.slice(0, end), cut: true, ...project }
      }
      return { kind: value.kind, text: value.text, ...(value.cut ? { cut: true } : {}), ...project }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const { action } = data
  if (!isMarketViewsAction(action)) throw new PreviewError('invalid_request')

  switch (action) {
    case 'views.list': {
      assertAllowedKeys(data, LIST_KEYS)
      const pluginId = data.pluginId === undefined ? undefined : parsePluginId(data.pluginId)
      return pluginId === undefined ? { action } : { action, pluginId }
    }
    case 'views.data': {
      assertAllowedKeys(data, DATA_KEYS)
      const pluginId = parsePluginId(data.pluginId)
      const viewId = parseViewId(data.viewId)
      const params = parseParams(data.params)
      const tables = parseTables(data.tables)
      const projectPath = parseOptionalProjectPath(data.projectPath)
      const sessionId = parseOptionalSessionId(data.sessionId)
      const about = parseAbout(data.about)
      return {
        action,
        pluginId,
        viewId,
        params,
        ...(tables ? { tables } : {}),
        ...(projectPath ? { projectPath } : {}),
        ...(sessionId ? { sessionId } : {}),
        ...(about ? { about } : {}),
      }
    }
    case 'views.action': {
      assertAllowedKeys(data, ACTION_KEYS)
      const pluginId = parsePluginId(data.pluginId)
      const viewId = parseViewId(data.viewId)
      const params = parseParams(data.params)
      const actionId = parseActionId(data.actionId)
      let block: string | undefined
      if (data.block !== undefined) {
        if (typeof data.block !== 'string' || !PLUGIN_BLOCK_ID.test(data.block)) {
          throw new PreviewError('invalid_request')
        }
        block = data.block
      }
      let row: string | undefined
      if (data.row !== undefined) {
        if (
          typeof data.row !== 'string' ||
          data.row.length === 0 ||
          data.row.length > PLUGIN_VIEW_LIMITS.rowId ||
          hasForbiddenChars(data.row)
        ) {
          throw new PreviewError('invalid_request')
        }
        row = data.row
      }
      const values = parseFormValues(data.values)
      const projectPath = parseOptionalProjectPath(data.projectPath)
      const sessionId = parseOptionalSessionId(data.sessionId)
      const about = parseAbout(data.about)
      return {
        action,
        pluginId,
        viewId,
        params,
        actionId,
        ...(block !== undefined ? { block } : {}),
        ...(row !== undefined ? { row } : {}),
        ...(values !== undefined ? { values } : {}),
        ...(projectPath ? { projectPath } : {}),
        ...(sessionId ? { sessionId } : {}),
        ...(about ? { about } : {}),
      }
    }
    case 'views.runAction': {
      assertAllowedKeys(data, RUN_ACTION_KEYS)
      const pluginId = parsePluginId(data.pluginId)
      const actionId = parseActionId(data.actionId)
      const projectPath = parseOptionalProjectPath(data.projectPath)
      return {
        action,
        pluginId,
        actionId,
        ...(projectPath ? { projectPath } : {}),
      }
    }
    case 'views.slotSearch':
    case 'views.slotExport': {
      assertAllowedKeys(
        data,
        new Set([
          'action',
          'pluginId',
          'entryId',
          ...(action === 'views.slotSearch' ? ['query'] : ['of', 'title', 'type', 'text']),
        ]),
      )
      try {
        return action === 'views.slotSearch'
          ? { action, params: pluginSlotSearch(data) }
          : { action, params: pluginSlotExport(data) }
      } catch {
        throw new PreviewError('invalid_request')
      }
    }
    case 'views.slotExportBegin':
    case 'views.slotExportChunk':
    case 'views.slotExportFinish':
    case 'views.slotExportRead':
    case 'views.slotExportAbort': {
      return parseSlotExportRequest(action, data)
    }
    case 'views.slotRun': {
      assertAllowedKeys(data, SLOT_RUN_KEYS)
      const sessionId = parseOptionalSessionId(data.sessionId)
      return {
        action,
        pluginId: parsePluginId(data.pluginId),
        entryId: parseSlotEntryId(data.entryId),
        subject: parseSlotSubject(data.subject),
        ...(sessionId ? { sessionId } : {}),
      }
    }
    case 'views.slotItems': {
      assertAllowedKeys(data, SLOT_ITEMS_KEYS)
      if (data.fresh !== undefined && typeof data.fresh !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      const sessionId = parseNullableSessionId(data.sessionId)
      return {
        action,
        pluginId: parsePluginId(data.pluginId),
        entryId: parseSlotEntryId(data.entryId),
        ...(data.fresh === true ? { fresh: true } : {}),
        ...(sessionId !== undefined ? { sessionId } : {}),
      }
    }
    case 'views.pendingProjectAdds': {
      assertAllowedKeys(data, PENDING_PROJECT_ADDS_KEYS)
      return { action }
    }
    case 'views.answerProjectAdd': {
      assertAllowedKeys(data, ANSWER_PROJECT_ADD_KEYS)
      if (
        typeof data.requestId !== 'string' ||
        data.requestId.length === 0 ||
        data.requestId.length > MAX_REQUEST_ID_CHARS ||
        !SAFE_REQUEST_ID.test(data.requestId) ||
        typeof data.allow !== 'boolean'
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action, requestId: data.requestId, allow: data.allow }
    }
    case 'views.frameOpen': {
      assertAllowedKeys(data, FRAME_OPEN_KEYS)
      const pluginId = parsePluginId(data.pluginId)
      const viewId = parseViewId(data.viewId)
      const params = parseParams(data.params)
      const theme: PluginFrameThemeMode =
        data.theme === undefined || data.theme === 'light'
          ? 'light'
          : data.theme === 'dark'
            ? 'dark'
            : (() => {
                throw new PreviewError('invalid_request')
              })()
      let locale: string | undefined
      if (data.locale !== undefined) {
        if (
          typeof data.locale !== 'string' ||
          data.locale.length === 0 ||
          data.locale.length > 32 ||
          hasForbiddenChars(data.locale)
        ) {
          throw new PreviewError('invalid_request')
        }
        locale = data.locale
      }
      const projectPath = parseOptionalProjectPath(data.projectPath)
      const sessionId = parseOptionalSessionId(data.sessionId)
      const about = parseAbout(data.about)
      return {
        action,
        pluginId,
        viewId,
        params,
        theme,
        ...(locale ? { locale } : {}),
        ...(projectPath ? { projectPath } : {}),
        ...(sessionId ? { sessionId } : {}),
        ...(about ? { about } : {}),
      }
    }
    case 'views.frameSay': {
      assertAllowedKeys(data, FRAME_SAY_KEYS)
      if (
        typeof data.frame !== 'string' ||
        !PLUGIN_FRAME_ID.test(data.frame) ||
        typeof data.message !== 'string' ||
        data.message.length > PLUGIN_FRAME_LIMITS.message
      ) {
        throw new PreviewError('invalid_request')
      }
      if (data.clicked !== undefined && typeof data.clicked !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      try {
        JSON.parse(data.message)
      } catch {
        throw new PreviewError('invalid_request')
      }
      return {
        action,
        frame: data.frame,
        message: data.message,
        ...(data.clicked === true ? { clicked: true } : {}),
      }
    }
    case 'views.frameLog': {
      assertAllowedKeys(data, FRAME_LOG_KEYS)
      if (
        typeof data.frame !== 'string' ||
        !PLUGIN_FRAME_ID.test(data.frame) ||
        typeof data.text !== 'string'
      ) {
        throw new PreviewError('invalid_request')
      }
      return {
        action,
        frame: data.frame,
        text: sanitizeSingleLine(data.text, PLUGIN_FRAME_LIMITS.logChars),
      }
    }
    case 'views.frameClose': {
      assertAllowedKeys(data, FRAME_CLOSE_KEYS)
      if (typeof data.frame !== 'string' || !PLUGIN_FRAME_ID.test(data.frame)) {
        throw new PreviewError('invalid_request')
      }
      return { action, frame: data.frame }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function localizedText(
  texts: Record<string, string> | undefined,
  fallback: string,
  locale: string,
): string {
  if (!texts) return fallback
  const first = Object.values(texts)[0] ?? fallback
  return pluginText(texts, first, locale)
}

function projectViewDecl(decl: PluginViewDecl, locale: string): WirePluginViewDecl {
  const kind: PluginViewKind = isPluginViewKind(decl.kind) ? decl.kind : 'list'
  const fallback = decl.fallback && PLUGIN_VIEW_ID.test(decl.fallback) ? decl.fallback : null
  return {
    id: decl.id,
    kind,
    title: sanitizeSingleLine(localizedText(decl.title, decl.id, locale), PLUGIN_VIEW_LIMITS.title),
    description: decl.description
      ? sanitizeSingleLine(
          localizedText(decl.description, '', locale),
          PLUGIN_VIEW_LIMITS.subtitle,
        ) || null
      : null,
    icon: isPluginViewIcon(decl.icon) ? decl.icon : null,
    pane: decl.pane === true,
    page: decl.page === true,
    fallback,
  }
}

function projectActionDecl(decl: PluginActionDecl, locale: string): WirePluginActionDecl {
  return {
    id: decl.id,
    title: sanitizeSingleLine(
      localizedText(decl.title, decl.id, locale),
      PLUGIN_VIEW_LIMITS.actionLabel,
    ),
    description: decl.description
      ? sanitizeSingleLine(
          localizedText(decl.description, '', locale),
          PLUGIN_VIEW_LIMITS.actionDescription,
        ) || null
      : null,
    icon: isPluginViewIcon(decl.icon) ? decl.icon : null,
  }
}

function projectSlotDecls(
  rawSlots: readonly PluginSlotDecl[] | undefined,
  locale: string,
): WirePluginSlotDecl[] {
  if (!rawSlots || rawSlots.length === 0) return []
  const out: WirePluginSlotDecl[] = []
  for (const item of rawSlots) {
    const slot = sanitizeSingleLine(item.slot, 64)
    if (!slot || !PLUGIN_SLOT_ENTRY_ID.test(item.id)) continue
    const view = item.view && PLUGIN_VIEW_ID.test(item.view) ? item.view : null
    out.push({
      slot,
      id: item.id,
      title: sanitizeSingleLine(
        localizedText(item.title, item.id, locale),
        PLUGIN_SLOT_LIMITS.title,
      ),
      description: item.description
        ? sanitizeSingleLine(
            localizedText(item.description, '', locale),
            PLUGIN_SLOT_LIMITS.description,
          ) || null
        : null,
      icon: isPluginViewIcon(item.icon) ? item.icon : null,
      view,
    })
  }
  return out
}

function projectPluginSurface(plugin: InstalledKettuPlugin, locale: string): WirePluginViewSurface {
  const { contents } = plugin
  const missing = missingSettings(plugin).map((setting) => ({
    key: setting.key,
    title: sanitizeSingleLine(settingTitle(setting, locale), 120),
  }))
  const settings: WirePluginSettingDecl[] = []
  for (const setting of declaredSettings(contents).slice(0, 100)) {
    const key = sanitizeSingleLine(setting.key, 80)
    const title = sanitizeSingleLine(settingTitle(setting, locale), 120)
    if (!key || !title) continue
    const desc = sanitizeSingleLine(settingDescription(setting, locale), 240) || null
    settings.push({ key, title, description: desc })
  }
  const views = (contents.views ?? [])
    .slice(0, PLUGIN_VIEW_LIMITS.views)
    .map((v) => projectViewDecl(v, locale))
  const actions = (contents.actions ?? [])
    .slice(0, PLUGIN_VIEW_LIMITS.searchActions)
    .map((a) => projectActionDecl(a, locale))
  const slots = projectSlotDecls(contents.slots, locale)
  return {
    pluginId: plugin.id,
    name: contents.name,
    title: sanitizeSingleLine(pluginText(contents.titles, contents.title, locale), 160),
    description: sanitizeSingleLine(
      pluginText(contents.descriptions, contents.description, locale),
      400,
    ),
    version: contents.version ?? null,
    enabled: plugin.enabled,
    state: pluginState(plugin),
    scriptState: plugin.scriptState ?? null,
    status: plugin.status ? sanitizeSingleLine(plugin.status, 120) : null,
    revision: createHash('sha256').update(pluginViewRevision(plugin)).digest('hex').slice(0, 16),
    missingSettings: missing,
    settings,
    views,
    actions,
    slots,
  }
}

function projectBadges(raw: PluginBadges | undefined): PluginBadges {
  if (!raw) return {}
  const out: PluginBadges = {}
  for (const [pluginId, entries] of Object.entries(raw)) {
    if (!PLUGIN_ID.test(pluginId) || !isRecord(entries)) continue
    const perPlugin: PluginBadges[string] = {}
    for (const [entryId, badge] of Object.entries(entries)) {
      if (!PLUGIN_SLOT_ENTRY_ID.test(entryId)) continue
      if (badge === true) {
        perPlugin[entryId] = true
      } else if (typeof badge === 'number' && Number.isFinite(badge) && badge >= 0) {
        perPlugin[entryId] = Math.min(PLUGIN_SLOT_LIMITS.badge, Math.floor(badge))
      }
    }
    if (Object.keys(perPlugin).length > 0) out[pluginId] = perPlugin
  }
  return out
}

function projectProjectAddAsk(ask: PluginProjectAddAsk): WireProjectAddAsk {
  return {
    requestId: ask.requestId,
    pluginId: ask.pluginId,
    pluginName: sanitizeSingleLine(ask.pluginName, 120),
    pluginTitle: sanitizeSingleLine(ask.pluginTitle, 160),
    path: ask.path,
    folderName: sanitizeSingleLine(ask.folderName, 200),
    name: sanitizeSingleLine(ask.name, 200),
    customName: ask.customName === true,
    reason: ask.reason ? sanitizeSingleLine(ask.reason, 500) : null,
    hostName: sanitizeSingleLine(ask.hostName, 120),
    expiresAt:
      typeof ask.expiresAt === 'number' && Number.isFinite(ask.expiresAt) ? ask.expiresAt : 0,
  }
}

function sanitizeViewError(error: PluginViewError | undefined): PluginViewError {
  if (!error || !VALID_ERROR_CODES.has(error.code)) {
    return { code: 'failed' }
  }
  const detail =
    typeof error.detail === 'string' && error.detail.trim() !== ''
      ? sanitizeSingleLine(error.detail, PLUGIN_VIEW_LIMITS.error)
      : undefined
  return detail ? { code: error.code, detail } : { code: error.code }
}

/** Caches safe base64 picture data URLs by hash per open view, mirroring upstream PagePictures. */
class PagePictureCache {
  private readonly byHash = new Map<string, string>()

  known(): string[] {
    return [...this.byHash.keys()]
  }

  fill(view: PluginViewContent): PluginViewContent {
    if (view.kind === 'custom') {
      return { ...view, html: view.html.slice(0, MAX_CUSTOM_HTML_CHARS) }
    }
    if (view.kind !== 'page') return view
    return {
      ...view,
      blocks: this.fillBlocks(view.blocks, 0),
    }
  }

  private fillBlocks<T>(blocks: T[], depth: number): T[] {
    if (depth > PLUGIN_PAGE_LIMITS.depth + 1) return []
    return blocks.map((block) => this.fillBlock(block, depth))
  }

  private fillBlock<T>(block: T, depth: number): T {
    if (!isRecord(block)) return block
    if (block.type === 'image' && isRecord(block.picture)) {
      const pic = block.picture
      const hash = typeof pic.hash === 'string' ? pic.hash : null
      if (hash) {
        if (typeof pic.src === 'string' && SAFE_DATA_IMAGE_URL.test(pic.src)) {
          this.remember(hash, pic.src)
          return block
        }
        const cached = this.byHash.get(hash)
        if (cached) {
          return { ...block, picture: { ...pic, src: cached } }
        }
        if (pic.src !== undefined) {
          // Strip unsafe non-image or non-data URLs from untrusted plugin payloads.
          const rest = { ...pic }
          delete rest.src
          return { ...block, picture: rest }
        }
      }
      return block
    }
    if (block.type === 'tabs' && Array.isArray(block.tabs)) {
      return {
        ...block,
        tabs: block.tabs.map((tab) =>
          isRecord(tab) && Array.isArray(tab.blocks)
            ? { ...tab, blocks: this.fillBlocks(tab.blocks, depth + 1) }
            : tab,
        ),
      }
    }
    if (block.type === 'columns' && Array.isArray(block.columns)) {
      return {
        ...block,
        columns: block.columns.map((col) =>
          isRecord(col) && Array.isArray(col.blocks)
            ? { ...col, blocks: this.fillBlocks(col.blocks, depth + 1) }
            : col,
        ),
      }
    }
    if (block.type === 'disclosure' && Array.isArray(block.blocks)) {
      return { ...block, blocks: this.fillBlocks(block.blocks, depth + 1) }
    }
    return block
  }

  private remember(hash: string, src: string): void {
    if (this.byHash.has(hash)) {
      this.byHash.delete(hash)
    } else if (this.byHash.size >= PLUGIN_VIEW_LIMITS.known) {
      const oldest = this.byHash.keys().next().value
      if (oldest !== undefined) this.byHash.delete(oldest)
    }
    this.byHash.set(hash, src)
  }
}

export class MarketViews {
  private readonly pictureCaches = new Map<string, PagePictureCache>()
  private readonly knownFallbacks = new Map<string, string>()
  private readonly knownTitles = new Map<
    string,
    { pluginTitle: string; views: Map<string, string> }
  >()
  private readonly openFrames = new Map<string, OpenFrameRecord>()
  private readonly exports: MarketExportStore
  private lastChangedEmitAt = 0
  private closing = false

  constructor(
    private readonly ctx: ServiceContext,
    settings?: LiveSettings,
  ) {
    void settings
    this.exports = new MarketExportStore(
      (params) => this.ctx.port.request('plugins.slotExport', params),
      (error) => sanitizeViewError(error),
    )
  }

  private getPictureCache(pluginId: string, viewId: string): PagePictureCache {
    const key = `${pluginId}:${viewId}`
    let cache = this.pictureCaches.get(key)
    if (cache) {
      this.pictureCaches.delete(key)
      this.pictureCaches.set(key, cache)
      return cache
    }
    if (this.pictureCaches.size >= MAX_PICTURE_CACHES) {
      const oldest = this.pictureCaches.keys().next().value
      if (oldest !== undefined) this.pictureCaches.delete(oldest)
    }
    cache = new PagePictureCache()
    this.pictureCaches.set(key, cache)
    return cache
  }

  private verifyProjectPath(requested: string): string {
    try {
      const verified = this.ctx.project(requested)
      if (typeof verified === 'string' && verified.length > 0) {
        return verified
      }
    } catch {
      throw new PreviewError('invalid_path')
    }
    throw new PreviewError('invalid_path')
  }

  private verifyListedSession(requested: string): string {
    if (!this.ctx.listed(requested)) {
      throw new PreviewError('invalid_request')
    }
    return requested
  }

  private verifyAbout(about: PluginViewAbout | undefined): PluginViewAbout | undefined {
    if (!about) return undefined
    if (about.kind === 'file') {
      const projectPath = this.verifyProjectPath(about.projectPath)
      const sessionId = about.sessionId ? this.verifyListedSession(about.sessionId) : undefined
      return {
        kind: 'file',
        entry: about.entry,
        projectPath,
        path: about.path,
        ...(sessionId ? { sessionId } : {}),
      }
    }
    if (about.kind === 'tool') {
      return {
        kind: 'tool',
        entry: about.entry,
        sessionId: this.verifyListedSession(about.sessionId),
        callId: about.callId,
      }
    }
    return about
  }

  private resolvePlace(
    rowId: number,
    requestedProjectPath?: string,
    requestedSessionId?: string,
  ): PluginViewPlace {
    if (requestedSessionId !== undefined) {
      const sessionId = this.verifyListedSession(requestedSessionId)
      if (requestedProjectPath !== undefined) {
        return { sessionId, projectPath: this.verifyProjectPath(requestedProjectPath) }
      }
      return { sessionId }
    }
    try {
      const sessionId = this.ctx.session(rowId)
      if (typeof sessionId === 'string' && sessionId.length > 0 && this.ctx.listed(sessionId)) {
        if (requestedProjectPath !== undefined) {
          return { sessionId, projectPath: this.verifyProjectPath(requestedProjectPath) }
        }
        return { sessionId }
      }
    } catch (error) {
      if (errorCodeOf(error) !== 'session_not_started') {
        throw error
      }
    }
    if (requestedProjectPath !== undefined) {
      return { projectPath: this.verifyProjectPath(requestedProjectPath) }
    }
    return {}
  }

  private recordFallbacks(plugins: readonly WirePluginViewSurface[]): void {
    for (const plugin of plugins) {
      const viewTitles = new Map<string, string>()
      for (const view of plugin.views) {
        const key = `${plugin.pluginId}:${view.id}`
        if (view.fallback) this.knownFallbacks.set(key, view.fallback)
        else this.knownFallbacks.delete(key)
        viewTitles.set(view.id, view.title)
      }
      this.knownTitles.set(plugin.pluginId, {
        pluginTitle: plugin.title,
        views: viewTitles,
      })
    }
  }

  private async resolvePluginAndViewTitles(
    pluginId: string,
    viewId: string,
    locale: string,
  ): Promise<{ pluginTitle: string; viewTitle: string }> {
    let entry = this.knownTitles.get(pluginId)
    if (!entry) {
      try {
        const { plugins } = await this.ctx.port.request('plugins.list', undefined)
        const projected = (plugins ?? []).map((p) => projectPluginSurface(p, locale))
        this.recordFallbacks(projected)
        entry = this.knownTitles.get(pluginId)
      } catch {
        // Fallback to ids if plugins.list is temporarily unavailable.
      }
    }
    return {
      pluginTitle: entry?.pluginTitle ?? pluginId,
      viewTitle: entry?.views.get(viewId) ?? viewId,
    }
  }

  private async registerOpenFrame(record: OpenFrameRecord): Promise<void> {
    await this.ctx.port.request('plugins.frameOpen', {
      frame: record.frame,
      pluginId: record.pluginId,
      viewId: record.viewId,
      ...(Object.keys(record.params).length > 0 ? { params: record.params } : {}),
      ...record.place,
      ...(record.about ? { about: record.about } : {}),
    })
  }

  private async fetchPendingProjectAdds(): Promise<WireProjectAddAsk[]> {
    try {
      const res = await this.ctx.port.request('plugins.pendingProjectAdds', undefined)
      return (res?.asks ?? []).map(projectProjectAddAsk)
    } catch {
      return []
    }
  }

  private async fetchBadges(): Promise<PluginBadges> {
    try {
      const res = await this.ctx.port.request('plugins.badges', undefined)
      return projectBadges(res?.badges)
    } catch {
      return {}
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseToken(token)
    const req = parseRequest(data)

    switch (req.action) {
      case 'views.list': {
        try {
          const locale = this.ctx.locale()
          const [{ plugins: rawPlugins }, badges, pendingProjectAdds] = await Promise.all([
            this.ctx.port.request('plugins.list', undefined),
            this.fetchBadges(),
            this.fetchPendingProjectAdds(),
          ])
          const projected = (rawPlugins ?? [])
            .filter((plugin) => (req.pluginId ? plugin.id === req.pluginId : true))
            .map((plugin) => projectPluginSurface(plugin, locale))
            .filter(
              (surface) =>
                req.pluginId !== undefined ||
                surface.views.length > 0 ||
                surface.actions.length > 0 ||
                surface.slots.length > 0 ||
                surface.settings.length > 0,
            )
          this.recordFallbacks(projected)
          const response: WireViewsListResponse = {
            action: 'views.list',
            locale,
            plugins: projected,
            badges,
            pendingProjectAdds,
          }
          return response
        } catch (error) {
          throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
        }
      }

      case 'views.data': {
        const about = this.verifyAbout(req.about)
        const place = this.resolvePlace(rowId, req.projectPath, req.sessionId)
        const cache = this.getPictureCache(req.pluginId, req.viewId)
        const known = cache.known()

        let result: PluginViewResult
        try {
          result = await this.ctx.port.request('plugins.viewData', {
            pluginId: req.pluginId,
            viewId: req.viewId,
            ...(Object.keys(req.params).length > 0 ? { params: req.params } : {}),
            ...place,
            ...(about ? { about } : {}),
            ...(req.tables ? { tables: req.tables } : {}),
            ...(known.length > 0 ? { known } : {}),
          })
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          const response: WireViewsDataResponse = {
            action: 'views.data',
            pluginId: req.pluginId,
            viewId: req.viewId,
            params: req.params,
            ok: false,
            error: { code: 'request_failed', detail: code },
          }
          return response
        }

        if (!result.ok) {
          const response: WireViewsDataResponse = {
            action: 'views.data',
            pluginId: req.pluginId,
            viewId: req.viewId,
            params: req.params,
            ok: false,
            error: sanitizeViewError(result.error),
          }
          return response
        }

        const view = cache.fill(result.view)
        const fallbackViewId = this.knownFallbacks.get(`${req.pluginId}:${req.viewId}`) ?? null
        const response: WireViewsDataResponse = {
          action: 'views.data',
          pluginId: req.pluginId,
          viewId: req.viewId,
          params: req.params,
          ok: true,
          view,
          ...(fallbackViewId ? { fallbackViewId } : {}),
        }
        return response
      }

      case 'views.action': {
        const about = this.verifyAbout(req.about)
        const place = this.resolvePlace(rowId, req.projectPath, req.sessionId)

        let result: PluginViewActionResult
        try {
          result = await this.ctx.port.request('plugins.viewAction', {
            pluginId: req.pluginId,
            viewId: req.viewId,
            ...(Object.keys(req.params).length > 0 ? { params: req.params } : {}),
            action: req.actionId,
            ...(req.block !== undefined ? { block: req.block } : {}),
            ...(req.row !== undefined ? { row: req.row } : {}),
            ...(req.values !== undefined ? { values: req.values } : {}),
            ...place,
            ...(about ? { about } : {}),
          })
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          const response: WireViewsActionResponse = {
            action: 'views.action',
            pluginId: req.pluginId,
            viewId: req.viewId,
            actionId: req.actionId,
            ok: false,
            error: { code: 'request_failed', detail: code },
          }
          return response
        }

        if (!result.ok) {
          const response: WireViewsActionResponse = {
            action: 'views.action',
            pluginId: req.pluginId,
            viewId: req.viewId,
            actionId: req.actionId,
            ok: false,
            error: sanitizeViewError(result.error),
          }
          return response
        }

        const response: WireViewsActionResponse = {
          action: 'views.action',
          pluginId: req.pluginId,
          viewId: req.viewId,
          actionId: req.actionId,
          ok: true,
          ...(result.notice
            ? { notice: sanitizeSingleLine(result.notice, PLUGIN_VIEW_LIMITS.notice) }
            : {}),
          ...(result.open ? { open: result.open } : {}),
        }
        return response
      }

      case 'views.runAction': {
        const place = this.resolvePlace(rowId, req.projectPath)

        let result: PluginViewActionResult
        try {
          result = await this.ctx.port.request('plugins.actionRun', {
            pluginId: req.pluginId,
            actionId: req.actionId,
            ...place,
          })
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          const response: WireViewsActionResponse = {
            action: 'views.runAction',
            pluginId: req.pluginId,
            actionId: req.actionId,
            ok: false,
            error: { code: 'request_failed', detail: code },
          }
          return response
        }

        if (!result.ok) {
          const response: WireViewsActionResponse = {
            action: 'views.runAction',
            pluginId: req.pluginId,
            actionId: req.actionId,
            ok: false,
            error: sanitizeViewError(result.error),
          }
          return response
        }

        const response: WireViewsActionResponse = {
          action: 'views.runAction',
          pluginId: req.pluginId,
          actionId: req.actionId,
          ok: true,
          ...(result.notice
            ? { notice: sanitizeSingleLine(result.notice, PLUGIN_VIEW_LIMITS.notice) }
            : {}),
          ...(result.open ? { open: result.open } : {}),
        }
        return response
      }

      case 'views.slotSearch': {
        const result = await this.ctx.port.request('plugins.slotSearch', req.params)
        return result.ok
          ? { action: req.action, ...result }
          : { action: req.action, ok: false, error: sanitizeViewError(result.error) }
      }
      case 'views.slotExport': {
        return this.exports.runSlotExport(rowId, 'views.slotExport', req.params)
      }
      case 'views.slotExportBegin':
      case 'views.slotExportChunk':
      case 'views.slotExportFinish':
      case 'views.slotExportRead':
      case 'views.slotExportAbort': {
        return this.exports.handle(rowId, req)
      }
      case 'views.slotRun': {
        const subject: PluginSlotSubject =
          req.subject.kind === 'project'
            ? { kind: 'project', path: this.verifyProjectPath(req.subject.path) }
            : req.subject
        const explicitSession =
          req.sessionId ?? (subject.kind === 'session' ? subject.id : undefined)
        const sessionId =
          explicitSession !== undefined
            ? this.verifyListedSession(explicitSession)
            : this.resolvePlace(rowId).sessionId
        if (subject.kind === 'draft' && subject.projectPath !== undefined) {
          if (sessionId) throw new PreviewError('invalid_request')
          subject.projectPath = this.verifyProjectPath(subject.projectPath)
        }
        let result: PluginSlotRunResult
        try {
          result = await this.ctx.port.request('plugins.slotRun', {
            pluginId: req.pluginId,
            entryId: req.entryId,
            subject,
            ...(sessionId ? { sessionId } : {}),
          })
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          return {
            action: 'views.slotRun',
            pluginId: req.pluginId,
            entryId: req.entryId,
            ok: false,
            error: { code: 'request_failed', detail: code },
          } satisfies WireViewsActionResponse
        }

        if (!result.ok) {
          return {
            action: 'views.slotRun',
            pluginId: req.pluginId,
            entryId: req.entryId,
            ok: false,
            error: sanitizeViewError(result.error),
          } satisfies WireViewsActionResponse
        }

        return {
          action: 'views.slotRun',
          pluginId: req.pluginId,
          entryId: req.entryId,
          ok: true,
          ...(result.notice
            ? { notice: sanitizeSingleLine(result.notice, PLUGIN_VIEW_LIMITS.notice) }
            : {}),
          ...(result.open ? { open: result.open } : {}),
          ...(typeof result.insert === 'string' ? { insert: result.insert } : {}),
          ...(typeof result.replace === 'string' ? { replace: result.replace } : {}),
        } satisfies WireViewsActionResponse
      }

      case 'views.slotItems': {
        const sessionId =
          req.sessionId === null
            ? undefined
            : req.sessionId !== undefined
              ? this.verifyListedSession(req.sessionId)
              : this.resolvePlace(rowId).sessionId
        try {
          const result = await this.ctx.port.request('plugins.slotItems', {
            pluginId: req.pluginId,
            entryId: req.entryId,
            ...(sessionId ? { sessionId } : {}),
            ...(req.fresh ? { fresh: true } : {}),
          })
          if (!result.ok) {
            return {
              action: 'views.slotItems',
              pluginId: req.pluginId,
              entryId: req.entryId,
              sessionId: sessionId ?? null,
              ok: false,
              error: sanitizeViewError(result.error),
            } satisfies WireViewsSlotItemsResponse
          }
          return {
            action: 'views.slotItems',
            pluginId: req.pluginId,
            entryId: req.entryId,
            sessionId: sessionId ?? null,
            ok: true,
            items: result.items,
            ...(typeof result.refreshSeconds === 'number'
              ? { refreshSeconds: result.refreshSeconds }
              : {}),
          } satisfies WireViewsSlotItemsResponse
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          return {
            action: 'views.slotItems',
            pluginId: req.pluginId,
            entryId: req.entryId,
            sessionId: sessionId ?? null,
            ok: false,
            error: { code: 'request_failed', detail: code },
          } satisfies WireViewsSlotItemsResponse
        }
      }

      case 'views.pendingProjectAdds': {
        const asks = await this.fetchPendingProjectAdds()
        const response: WirePendingProjectAddsResponse = {
          action: 'views.pendingProjectAdds',
          asks,
        }
        return response
      }

      case 'views.answerProjectAdd': {
        try {
          await this.ctx.port.request('plugins.answerProjectAdd', {
            requestId: req.requestId,
            allow: req.allow,
          })
          const response: WireAnswerProjectAddResponse = {
            action: 'views.answerProjectAdd',
            requestId: req.requestId,
            allow: req.allow,
            ok: true,
          }
          return response
        } catch (error) {
          if (errorCodeOf(error) === 'not_found') {
            const response: WireAnswerProjectAddResponse = {
              action: 'views.answerProjectAdd',
              requestId: req.requestId,
              allow: req.allow,
              ok: true,
              alreadySettled: true,
            }
            return response
          }
          throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
        }
      }

      case 'views.frameOpen': {
        const about = this.verifyAbout(req.about)
        const place = this.resolvePlace(rowId, req.projectPath, req.sessionId)
        const locale = req.locale ?? this.ctx.locale()

        let dataResult: PluginViewResult
        try {
          dataResult = await this.ctx.port.request('plugins.viewData', {
            pluginId: req.pluginId,
            viewId: req.viewId,
            ...(Object.keys(req.params).length > 0 ? { params: req.params } : {}),
            ...place,
            ...(about ? { about } : {}),
          })
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          return {
            action: 'views.frameOpen',
            pluginId: req.pluginId,
            viewId: req.viewId,
            ok: false,
            error: { code: 'request_failed', detail: code },
          } satisfies WireFrameOpenResponse
        }

        if (!dataResult.ok) {
          return {
            action: 'views.frameOpen',
            pluginId: req.pluginId,
            viewId: req.viewId,
            ok: false,
            error: sanitizeViewError(dataResult.error),
          } satisfies WireFrameOpenResponse
        }

        if (dataResult.view.kind !== 'custom') {
          return {
            action: 'views.frameOpen',
            pluginId: req.pluginId,
            viewId: req.viewId,
            ok: false,
            error: { code: 'invalid', detail: 'View is not a custom HTML page' },
          } satisfies WireFrameOpenResponse
        }

        const { pluginTitle, viewTitle } = await this.resolvePluginAndViewTitles(
          req.pluginId,
          req.viewId,
          locale,
        )
        const built = buildPluginFrameWindow({
          html: dataResult.view.html,
          pluginTitle,
          viewTitle,
          view: req.viewId,
          params: req.params,
          locale,
          theme: req.theme,
        })

        const record: OpenFrameRecord = {
          frame: built.frameId,
          pluginId: req.pluginId,
          viewId: req.viewId,
          params: req.params,
          place,
          ...(about ? { about } : {}),
        }

        try {
          await this.registerOpenFrame(record)
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          return {
            action: 'views.frameOpen',
            pluginId: req.pluginId,
            viewId: req.viewId,
            ok: false,
            error: { code: 'request_failed', detail: code },
          } satisfies WireFrameOpenResponse
        }

        if (this.openFrames.size >= MAX_OPEN_FRAMES) {
          const oldest = this.openFrames.keys().next().value
          if (oldest !== undefined) {
            this.openFrames.delete(oldest)
            void this.ctx.port.request('plugins.frameClose', { frame: oldest }).catch(() => {})
          }
        }
        this.openFrames.set(record.frame, record)

        const fallbackViewId = this.knownFallbacks.get(`${req.pluginId}:${req.viewId}`) ?? null
        return {
          action: 'views.frameOpen',
          pluginId: req.pluginId,
          viewId: req.viewId,
          ok: true,
          frame: built.frameId,
          pluginTitle,
          viewTitle,
          document: built.document,
          bridgeToken: built.bridgeToken,
          ...(fallbackViewId ? { fallbackViewId } : {}),
        } satisfies WireFrameOpenResponse
      }

      case 'views.frameSay': {
        const record = this.openFrames.get(req.frame)
        if (!record) {
          return {
            action: 'views.frameSay',
            frame: req.frame,
            ok: false,
            error: { code: 'not_found' },
          } satisfies WireFrameSayResponse
        }
        const ask = (): Promise<PluginFrameSaid> =>
          this.ctx.port.request('plugins.frameSay', {
            frame: req.frame,
            message: req.message,
            ...(req.clicked ? { clicked: true } : {}),
          })
        try {
          let result = await ask()
          // Re-register on reconnect if host forgot the frame, matching upstream plugin-frame.tsx.
          if (!result.ok && result.error.code === 'not_found') {
            await this.registerOpenFrame(record)
            result = await ask()
          }
          if (!result.ok) {
            return {
              action: 'views.frameSay',
              frame: req.frame,
              ok: false,
              error: sanitizeViewError(result.error),
            } satisfies WireFrameSayResponse
          }
          return {
            action: 'views.frameSay',
            frame: req.frame,
            ok: true,
          } satisfies WireFrameSayResponse
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          return {
            action: 'views.frameSay',
            frame: req.frame,
            ok: false,
            error: { code: 'request_failed', detail: code },
          } satisfies WireFrameSayResponse
        }
      }

      case 'views.frameLog': {
        if (!this.openFrames.has(req.frame)) {
          return {
            action: 'views.frameLog',
            frame: req.frame,
            ok: true,
          } satisfies WireFrameAckResponse
        }
        try {
          await this.ctx.port.request('plugins.frameLog', {
            frame: req.frame,
            text: req.text,
          })
        } catch {
          // Best-effort log forwarding never breaks the view.
        }
        return {
          action: 'views.frameLog',
          frame: req.frame,
          ok: true,
        } satisfies WireFrameAckResponse
      }

      case 'views.frameClose': {
        this.openFrames.delete(req.frame)
        try {
          await this.ctx.port.request('plugins.frameClose', { frame: req.frame })
        } catch {
          // Closing an already-closed frame is idempotent.
        }
        return {
          action: 'views.frameClose',
          frame: req.frame,
          ok: true,
        } satisfies WireFrameAckResponse
      }
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    switch (event.type) {
      case 'plugins.changed': {
        const now = Date.now()
        if (now - this.lastChangedEmitAt < EVENT_COALESCE_MS) return
        this.lastChangedEmitAt = now
        this.ctx.emit(0, { event: 'views.changed', pluginId: null, views: null })
        break
      }
      case 'plugins.viewChanged': {
        if (PLUGIN_ID.test(event.pluginId)) {
          this.ctx.emit(0, {
            event: 'views.changed',
            pluginId: event.pluginId,
            views: event.views,
          })
        }
        break
      }
      case 'plugins.badges': {
        this.ctx.emit(0, {
          event: 'views.badges',
          badges: projectBadges(event.badges),
        })
        break
      }
      case 'plugins.ui': {
        if (PLUGIN_ID.test(event.pluginId)) {
          this.ctx.emit(0, {
            event: 'views.ui',
            pluginId: event.pluginId,
            title: sanitizeSingleLine(event.title, 160),
            request: event.request,
          })
        }
        break
      }
      case 'plugins.items': {
        if (PLUGIN_ID.test(event.pluginId) && PLUGIN_SLOT_ENTRY_ID.test(event.entryId)) {
          this.ctx.emit(0, {
            event: 'views.slotItems',
            pluginId: event.pluginId,
            entryId: event.entryId,
            sessionId: event.sessionId,
            shows: event.shows,
            again: event.again === true,
          })
        }
        break
      }
      case 'plugins.frameTold': {
        const matched = event.frames.filter((id) => this.openFrames.has(id))
        if (matched.length > 0) {
          this.ctx.emit(0, {
            event: 'views.frameTold',
            frames: matched,
            message: event.message,
          })
        }
        break
      }
      case 'plugins.projectAddAsked': {
        this.ctx.emit(0, {
          event: 'views.projectAddAsked',
          ask: projectProjectAddAsk(event.ask),
        })
        break
      }
      case 'plugins.projectAddSettled': {
        this.ctx.emit(0, {
          event: 'views.projectAddSettled',
          requestId: event.requestId,
        })
        break
      }
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.exports.close()
    const frames = [...this.openFrames.keys()]
    this.openFrames.clear()
    this.pictureCaches.clear()
    this.knownFallbacks.clear()
    this.knownTitles.clear()
    if (frames.length > 0) {
      await Promise.allSettled(
        frames.map((frame) => this.ctx.port.request('plugins.frameClose', { frame })),
      )
    }
  }
}
