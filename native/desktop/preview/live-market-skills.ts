// Independent Marketplace › Skills live service for GPUI --live mode.
// Covers catalog, Kettu Marketplace community, local folder (single & batch), GitHub URL,
// and external agent ("Found elsewhere") skill discovery/preview/install, per-agent configuration,
// built-in skill toggling, terminal CLI symlink sync, update checks/updates, 7-day rollbacks,
// reload, and uninstall with undo. Reuses live-kept-skills invariants and real AgentHost RPCs.
import { randomBytes } from 'node:crypto'
import { isAbsolute } from 'node:path'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { BUILTIN_SKILL_GROUP } from '@shared/kettu-builtin'
import {
  collectLocalSkillFolders,
  commonParentFolder,
  previewLocalSkillBatch,
  relativeSkillFolderLabel,
  runLocalSkillBatchInstall,
  type LocalSkillBatchItemOutcome,
  type LocalSkillBatchPreviewItem,
  type LocalSkillBatchStrategy,
} from '@shared/local-skill-batch'
import { redactLogText } from '@shared/log/process-log'
import {
  communityAbout,
  communityDescription,
  communityName,
  kettuId,
  listingIdOf,
  type CommunityItem,
  type CommunityStanding,
} from '@shared/market-community'
import { LISTING_ID } from '@shared/market-publish'
import {
  catalogSkillId,
  displayTitle,
  githubSkillUpdateUrl,
  SKILL_NAME,
  skillTitle,
  type BuiltinSkillInfo,
  type CatalogSkill,
  type ExternalSkillConflictStrategy,
  type LocalSkillPreview,
  type LocalSkillSource,
  type LocalSkillSyncItem,
  type MarketSkill,
  type MarketSkillUsageResult,
  type SkillFilesResult,
  type SkillRecentUpdate,
  type SkillSource,
  type SkillUpdateInfo,
} from '@shared/marketplace'
import {
  formatCatalogPublisher,
  inferSkillScenario,
  summarizeListDescription,
  type SkillScenario,
} from '@shared/marketplace-discover'
import { asksBeforeGetting, skillTrust, type GetTrust } from '@shared/marketplace-get'
import { collectExternalSkills, homeShort } from '@shared/marketplace-import'
import { communityUpdateVersion } from '@shared/marketplace-updates'
import { pluginItem, pluginText } from '@shared/plugins'
import { PortRequestError } from '@shared/port-rpc'
import {
  applyListEdit,
  marketplaceCatalogEnabled,
  type ListEdit,
  type SettingsFile,
  type SettingsPatch,
} from '@shared/settings'
import type { SkillTerminalRow } from '@shared/skill-terminal'
import {
  evaluateSkillUsage,
  isWithinRecentUpdateWindow,
  type SkillUsageStatusKind,
} from '@shared/skill-usage'
import { parseGithubInput } from '../../../src/agent-host/marketplace/inspect'
import {
  allowedTools as extractAllowedTools,
  SKILL_MD_BYTES,
  skillLicense as extractSkillLicense,
} from '../../../src/agent-host/marketplace/skill-catalog'
import { PRUNE_GRACE_MS } from '../../../src/agent-host/marketplace/skills'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import type { RemoteMarketAdmin } from './live-market-servers'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const EXTERNAL_HANDLE_RE = /^extskill_[0-9a-f]{32}$/
const UNDO_TOKEN_RE = /^skillundo_[0-9a-f]{32}$/
const NO_SKILLS_EDIT_RE = /Unknown setting "marketplace\.skillsEdit"/
// Upstream skill-catalog.ts & agent-host/marketplace/skills.ts limits.
const MAX_SKILL_MD_BYTES = SKILL_MD_BYTES // 256 KiB
const MAX_ABOUT_BYTES = SKILL_MD_BYTES // 256 KiB (covers upstream DRAFT_ABOUT_CHARS=20_000 and rich readmes)
const DETAIL_INLINE_MD_BYTES = 64 * 1024 // Initial chunk in skills.detail; remainder streams via skills.detailChunk
const DETAIL_CHUNK_MD_BYTES = 64 * 1024
const DETAIL_INLINE_FILES = 200
const DETAIL_CHUNK_FILES_MAX = 250
const DETAIL_CACHE_LIMIT = 8
const MAX_FILES = 1_000 // Upstream SKILL_LIMITS.files = 1_000 (skillFiles returns up to MAX_TREE_FILES = 500)
const MAX_FILE_PATH_CHARS = 512 // Upstream skills.ts MAX_PATH = 512
const MAX_DESC_CHARS = 1_024 // Upstream skill-catalog.ts DESCRIPTION_CHARS = 1024
const MAX_LICENSE_CHARS = 512 // Upstream skills.ts MAX_LICENSE = 512
const MAX_TOOLS = 64 // Upstream skill-catalog.ts TOOLS = 64
const MAX_TOOL_CHARS = 200 // Upstream skill-catalog.ts TOOL_CHARS = 200
const MAX_TITLE_CHARS = 240 // Upstream skills.ts MAX_SKILL_DISPLAY_NAME * 2 = 240
const MAX_DISPLAY_CHARS = 240
const MAX_PROBLEM_CHARS = 1_024
const MAX_ID_CHARS = 512
const MAX_URL_CHARS = 2_048
const MAX_PATH_CHARS = 4_096
const MAX_VERSION_CHARS = 256
const MAX_BATCH_FOLDERS = 256 // Upstream skills.ts MAX_CHILD_SKILL_SCAN = 256
const MAX_BATCH_IDS = 1_000
const MAX_AGENTS = 256
const MAX_TERMINAL_CONFLICTS = 1_000
const MAX_EXTERNAL_HANDLES = 1_000
const MAX_UNDO_ENTRIES = 32
const EVENT_COALESCE_MS = 350

const DETAIL_KINDS = new Set(['installed', 'catalog', 'community', 'builtin'] as const)
export type SkillDetailKind = 'installed' | 'catalog' | 'community' | 'builtin'
export type SkillUseGroup = SkillScenario | 'other'
export type SkillGetTrust = GetTrust

const ACTION_KEYS: Record<string, ReadonlySet<string>> = {
  'skills.state': new Set(['action', 'refresh']),
  'skills.detail': new Set(['action', 'kind', 'id']),
  'skills.detailChunk': new Set([
    'action',
    'kind',
    'id',
    'markdownOffset',
    'filesOffset',
    'filesLimit',
  ]),
  'skills.installCatalog': new Set(['action', 'skillId', 'agents', 'confirm']),
  'skills.installCommunity': new Set(['action', 'listingId', 'agents', 'confirm']),
  'skills.inspectGithub': new Set(['action', 'url']),
  'skills.installGithub': new Set(['action', 'url', 'agents', 'confirm']),
  'skills.inspectLocal': new Set(['action', 'path', 'folders']),
  'skills.installLocal': new Set(['action', 'folders', 'agents', 'conflict', 'newName', 'confirm']),
  'skills.importExternal': new Set(['action', 'handle', 'agents', 'conflict', 'newName']),
  'skills.importExternalAll': new Set(['action', 'agents', 'conflict']),
  'skills.localSources': new Set(['action', 'skillIds']),
  'skills.syncLocal': new Set(['action', 'items']),
  'skills.setEnabled': new Set(['action', 'skillId', 'enabled']),
  'skills.setEnabledBatch': new Set(['action', 'skillIds', 'enabled']),
  'skills.setAgents': new Set(['action', 'skillId', 'agents']),
  'skills.setBuiltinEnabled': new Set(['action', 'name', 'enabled']),
  'skills.listTerminal': new Set(['action']),
  'skills.setTerminalSync': new Set(['action', 'agentId', 'on']),
  'skills.checkUpdates': new Set(['action', 'skillIds']),
  'skills.update': new Set(['action', 'skillId']),
  'skills.reload': new Set(['action', 'skillId']),
  'skills.rollBack': new Set(['action', 'skillId']),
  'skills.uninstall': new Set(['action', 'skillId', 'confirm']),
  'skills.undoUninstall': new Set(['action', 'undoToken']),
}

export function isMarketSkillsAction(action: unknown): action is string {
  return typeof action === 'string' && action.startsWith('skills.')
}

export interface WireSkillAgentOption {
  id: string
  harness: string
  name: string
}

export interface WireSkillUsage {
  observable: boolean
  kind: SkillUsageStatusKind
  unusedIn30Days: boolean
  lastUsedAt: number | null
  disabledAt: number | null
}

export interface WireSkillUpdateInfo {
  current: string | null
  latest: string | null
  hasUpdate: boolean
  error: string | null
}

export interface WireSkillRecentUpdate {
  id: string
  name: string
  fromVersion: string | null
  toVersion: string | null
  updatedAt: number
  automatic: boolean
}

export interface WireLocalSkillSource {
  state: 'same' | 'changed' | 'missing' | 'unreadable'
  problem: string | null
}

export interface WireLocalSkillSyncAsk {
  id: string
  name: string
  title: string
  tools: string[]
  digest: string
}

export interface WireLocalSkillSyncFailure {
  id: string
  name: string
  title: string
  reason: string
}

export interface WireInstalledSkill {
  id: string
  name: string
  title: string
  description: string
  source: MarketSkill['source']
  originLabel: string
  version: string | null
  rawVersion: string | null
  agents: 'all' | string[]
  on: boolean
  pluginId: string | null
  pluginName: string | null
  pluginOff: boolean
  canRemove: boolean
  canUpdate: boolean
  canReload: boolean
  publisher: string
  verified: boolean
  useGroup: SkillUseGroup
  usage: WireSkillUsage
  update: WireSkillUpdateInfo | null
  recentUpdate: WireSkillRecentUpdate | null
  localSource: WireLocalSkillSource | null
}

export interface WireBuiltinSkillItem {
  name: string
  title: string
  description: string
  enabled: boolean
  group: string | null
  disabledByGroup: boolean
}

export interface WireExternalSkillItem {
  handle: string
  name: string
  title: string
  description: string
  folderShort: string
  agents: string[]
}

export interface WireSkillTerminalRow {
  agentId: string
  dirShort: string
  on: boolean
  syncedCount: number
  conflicts: string[]
  error: string | null
}

export interface WireSkillFileEntry {
  path: string
  size: number
}

export interface WireSkillConflict {
  existing: {
    id: string
    name: string
    originLabel: string
    description: string
    skillMd: string
  }
  incoming: {
    name: string
    description: string
    pathShort: string
    skillMd: string
  }
}

export interface WireSkillConfirmRequest {
  sourceKind: 'catalog' | 'kettu' | 'github' | 'local'
  targetId: string
  name: string
  title: string
  sourceLabel: string
  trust: SkillGetTrust
  allowedTools: string[]
}

export interface WireSkillsStateResponse {
  action: 'skills.state'
  generatedAt: number
  cloudEnabled: boolean
  canEdit: boolean
  trackedSince: number | null
  unusedCount: number
  updatesCount: number
  rollbacksCount: number
  localChangedCount: number
  installed: WireInstalledSkill[]
  builtin: WireBuiltinSkillItem[]
  external: WireExternalSkillItem[]
  terminal: WireSkillTerminalRow[]
  recentUpdates: WireSkillRecentUpdate[]
  agents: WireSkillAgentOption[]
  errors: {
    catalog: boolean
    usage: boolean
    terminal: boolean
    builtin: boolean
    localSources: boolean
  }
}

export interface WireSkillDetailResponse {
  action: 'skills.detail'
  kind: SkillDetailKind
  id: string
  missing: boolean
  name: string
  title: string
  description: string
  publisher: string
  official: boolean
  trust: SkillGetTrust
  sourceKind: 'catalog' | 'kettu' | 'github' | 'local' | 'plugin' | 'builtin'
  sourceLabel: string
  version: string | null
  license: string | null
  allowedTools: string[]
  markdown: string
  markdownTotalBytes: number
  markdownLoadedBytes: number
  hasMoreMarkdown: boolean
  about: string | null
  files: WireSkillFileEntry[]
  filesTotalCount: number
  hasMoreFiles: boolean
  truncated: boolean
  installed: WireInstalledSkill | null
  builtin: WireBuiltinSkillItem | null
  nameConflict: { id: string; name: string; originLabel: string } | null
  asksBeforeInstall: boolean
  canInstall: boolean
  update: WireSkillUpdateInfo | null
  recentUpdate: WireSkillRecentUpdate | null
  localSource: WireLocalSkillSource | null
  agents: WireSkillAgentOption[]
}

export interface WireSkillDetailChunkResponse {
  action: 'skills.detailChunk'
  kind: SkillDetailKind
  id: string
  markdownChunk: string
  markdownOffset: number
  markdownLoadedBytes: number
  markdownTotalBytes: number
  hasMoreMarkdown: boolean
  files: WireSkillFileEntry[]
  filesOffset: number
  filesTotalCount: number
  hasMoreFiles: boolean
  truncated: boolean
}

interface CachedSkillDetailContent {
  markdown: string
  markdownBytes: number
  files: WireSkillFileEntry[]
  truncated: boolean
}

export interface WireGithubInspectItem {
  key: string
  name: string
  title: string
  slug: string | null
  description: string
  subpath: string
  githubUrl: string | null
  version: string | null
  valid: boolean
  problem: string | null
}

export interface WireGithubInspectResponse {
  action: 'skills.inspectGithub'
  owner: string
  repo: string
  ref: string | null
  canonicalUrl: string
  items: WireGithubInspectItem[]
  otherKindsCount: number
}

export interface WireLocalPreviewItem {
  folder: string
  folderShort: string
  relativeLabel: string
  status: 'ready' | 'error'
  name: string | null
  title: string | null
  displayName: string | null
  needsName: boolean
  description: string
  license: string | null
  allowedTools: string[]
  files: WireSkillFileEntry[]
  totalBytes: number
  conflictKind: 'none' | 'existing' | 'batch-duplicate' | 'both'
  conflict: WireSkillConflict | null
  error: string | null
}

export interface WireLocalInspectResponse {
  action: 'skills.inspectLocal'
  pathShort: string
  commonParentShort: string | null
  items: WireLocalPreviewItem[]
  readyCount: number
  errorCount: number
  existingConflictCount: number
  batchDuplicateCount: number
  hasAnyConflict: boolean
  totalFiles: number
  totalBytes: number
  uniqueAllowedTools: string[]
  otherKindsCount: number
}

interface StagedExternal {
  folder: string
  name: string
}

interface UndoRecord {
  skill: MarketSkill
  expiresAt: number
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

// Rejects C0/C1 control characters and lone UTF-16 surrogates while preserving valid surrogate pairs
// (emoji, non-BMP CJK, multilingual scripts).
function hasForbiddenChars(value: string): boolean {
  return (
    // eslint-disable-next-line no-control-regex
    /[\u0000-\u001f\u007f-\u009f]/.test(value) ||
    /(?:[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF])/.test(value)
  )
}

const LONE_SURROGATE_RE =
  /(?:[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF])/g

const SENSITIVE_QUERY_KEY_RE =
  /^(?:access[_-]?token|id[_-]?token|refresh[_-]?token|auth(?:[_-]?token)?|token|api[_-]?key|apikey|key|secret|client[_-]?secret|password|passwd|pwd|sig|signature|x-amz-security-token|x-amz-signature|x-amz-credential|sas|private[_-]?token|oauth[_-]?token|gh[_-]?token|pat|jwt|bearer|session[_-]?id|credential)$/i

const SECRET_TOKEN_VALUE_RE =
  /^(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|sk-[A-Za-z0-9_-]{16,}|(?:AKIA|ASIA)[0-9A-Z]{16}|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})$/

const INLINE_URL_RE = /\bhttps?:\/\/[^\s<>"'`)\]}]+/gi

const PRIVATE_KEY_RE =
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)/g
const AUTH_SCHEME_RE = /\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}/gi
const INLINE_SECRET_RE =
  /\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{16,}|(?:AKIA|ASIA)[0-9A-Z]{16}\b|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})/g

function scrubUrlParams(raw: string): string {
  const parts = raw.split('&')
  const kept: string[] = []
  let changed = false
  for (const part of parts) {
    if (!part) continue
    const eq = part.indexOf('=')
    const rawKey = eq >= 0 ? part.slice(0, eq) : part
    const rawVal = eq >= 0 ? part.slice(eq + 1) : ''
    let decodedKey = rawKey
    let decodedVal = rawVal
    try {
      decodedKey = decodeURIComponent(rawKey)
    } catch {
      // keep raw key
    }
    try {
      decodedVal = decodeURIComponent(rawVal)
    } catch {
      // keep raw value
    }
    if (SENSITIVE_QUERY_KEY_RE.test(decodedKey) || SECRET_TOKEN_VALUE_RE.test(decodedVal)) {
      changed = true
      continue
    }
    kept.push(part)
  }
  return changed ? kept.join('&') : raw
}

function scrubUrlCredentials(rawUrl: string): string {
  // Trim trailing sentence punctuation so URL parsing does not absorb prose delimiters.
  let suffix = ''
  let candidate = rawUrl
  while (candidate.length > 0 && /[.,;:!?]$/.test(candidate)) {
    suffix = candidate.slice(-1) + suffix
    candidate = candidate.slice(0, -1)
  }
  const parsed = URL.parse(candidate)
  if (!parsed || (parsed.protocol !== 'https:' && parsed.protocol !== 'http:')) {
    return rawUrl
  }
  let changed = false
  if (parsed.username || parsed.password) {
    parsed.username = ''
    parsed.password = ''
    changed = true
  }
  if (parsed.search.length > 1) {
    const nextSearch = scrubUrlParams(parsed.search.slice(1))
    const formatted = nextSearch ? `?${nextSearch}` : ''
    if (formatted !== parsed.search) {
      parsed.search = formatted
      changed = true
    }
  }
  if (parsed.hash.length > 1) {
    const rawHash = parsed.hash.slice(1)
    if (rawHash.includes('=')) {
      const nextHash = scrubUrlParams(rawHash)
      const formatted = nextHash ? `#${nextHash}` : ''
      if (formatted !== parsed.hash) {
        parsed.hash = formatted
        changed = true
      }
    } else if (SECRET_TOKEN_VALUE_RE.test(rawHash)) {
      parsed.hash = ''
      changed = true
    }
  }
  return changed ? `${parsed.toString()}${suffix}` : rawUrl
}

// Preserves readable Markdown, multilingual text, emoji, and normal documentation links while
// stripping embedded URL credentials/tokens and standalone bearer/API secrets.
function scrubCredentials(text: string): string {
  return text
    .replace(INLINE_URL_RE, (match) => scrubUrlCredentials(match))
    .replace(PRIVATE_KEY_RE, '[redacted]')
    .replace(AUTH_SCHEME_RE, (_, scheme: string) => `${scheme} [redacted]`)
    .replace(INLINE_SECRET_RE, '[redacted]')
}

function sliceCodePoints(
  text: string,
  maxCodePoints: number,
): { text: string; truncated: boolean } {
  if (text.length <= maxCodePoints) return { text, truncated: false }
  let count = 0
  let i = 0
  while (i < text.length && count < maxCodePoints) {
    const cp = text.codePointAt(i)!
    i += cp > 0xffff ? 2 : 1
    count++
  }
  if (i >= text.length) return { text, truncated: false }
  return { text: text.slice(0, i).trimEnd() + '…', truncated: true }
}

function sliceUtf8Bytes(
  text: string,
  maxBytes: number,
): { text: string; bytes: number; truncated: boolean } {
  const totalBytes = Buffer.byteLength(text, 'utf8')
  if (totalBytes <= maxBytes) {
    return { text, bytes: totalBytes, truncated: false }
  }
  let bytes = 0
  let i = 0
  while (i < text.length) {
    const cp = text.codePointAt(i)!
    const step = cp > 0xffff ? 2 : 1
    const cpBytes = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4
    if (bytes + cpBytes > maxBytes) break
    bytes += cpBytes
    i += step
  }
  return { text: text.slice(0, i), bytes, truncated: true }
}

function sliceUtf8Chunk(
  text: string,
  byteOffset: number,
  maxChunkBytes: number,
): { chunk: string; endByte: number } {
  const totalBytes = Buffer.byteLength(text, 'utf8')
  if (byteOffset >= totalBytes) {
    return { chunk: '', endByte: totalBytes }
  }
  let bytes = 0
  let startIdx = 0
  while (startIdx < text.length && bytes < byteOffset) {
    const cp = text.codePointAt(startIdx)!
    const step = cp > 0xffff ? 2 : 1
    const cpBytes = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4
    if (bytes + cpBytes > byteOffset) break
    bytes += cpBytes
    startIdx += step
  }
  const chunkStartBytes = bytes
  let endIdx = startIdx
  let lastNewlineIdx = -1
  let lastNewlineBytes = chunkStartBytes
  while (endIdx < text.length) {
    const cp = text.codePointAt(endIdx)!
    const step = cp > 0xffff ? 2 : 1
    const cpBytes = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4
    if (bytes - chunkStartBytes + cpBytes > maxChunkBytes) break
    bytes += cpBytes
    endIdx += step
    if (cp === 0x0a) {
      lastNewlineIdx = endIdx
      lastNewlineBytes = bytes
    }
  }
  // Prefer splitting on a newline boundary when the chunk does not reach EOF so Markdown blocks stay intact.
  if (
    endIdx < text.length &&
    lastNewlineIdx > startIdx &&
    lastNewlineBytes - chunkStartBytes >= maxChunkBytes / 2
  ) {
    return { chunk: text.slice(startIdx, lastNewlineIdx), endByte: lastNewlineBytes }
  }
  return { chunk: text.slice(startIdx, endIdx), endByte: bytes }
}

function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  const clean = scrubCredentials(
    value
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u001f\u007f-\u009f]/g, ' ')
      .replace(LONE_SURROGATE_RE, ''),
  )
    .replace(/\s+/g, ' ')
    .trim()
  return sliceCodePoints(clean, maxLen).text
}

function sanitizeMultiline(
  value: unknown,
  maxBytes: number,
): { text: string; bytes: number; truncated: boolean } {
  if (typeof value !== 'string') return { text: '', bytes: 0, truncated: false }
  const clean = scrubCredentials(
    value
      .replace(/\r\n?/g, '\n')
      // Preserve tabs (\u0009) and newlines (\u000a) for Markdown/code indentation; strip other controls and lone surrogates only.
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/g, '')
      .replace(LONE_SURROGATE_RE, ''),
  ).trim()
  return sliceUtf8Bytes(clean, maxBytes)
}

function stripFrontmatter(md: string): string {
  return md.replace(/^\uFEFF?---\r?\n[\s\S]*?\r?\n---(?:\r?\n)+/, '')
}

function shortVersion(value: string | null | undefined): string | null {
  if (
    !value ||
    value.length > MAX_VERSION_CHARS ||
    !/^[a-z0-9][a-z0-9_.+-]*$/i.test(value) ||
    redactLogText(value) !== value
  ) {
    return null
  }
  return /^[a-f0-9]{40,64}$/i.test(value) ? value.slice(0, 7) : value
}

function safeToken(value: unknown, maxLen = MAX_DISPLAY_CHARS): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen || hasForbiddenChars(trimmed)) return null
  return scrubCredentials(trimmed)
}

function isRealAgent(value: unknown): value is AgentId {
  return typeof value === 'string' && isAgentId(value) && harnessOf(value) !== 'fake-agent'
}

function parseAgentsChoice(value: unknown, defaultAll = true): 'all' | AgentId[] {
  if (value === undefined && defaultAll) return 'all'
  if (value === 'all') return 'all'
  if (!Array.isArray(value) || value.length > MAX_AGENTS) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<AgentId>()
  const out: AgentId[] = []
  for (const item of value) {
    if (!isRealAgent(item)) throw new PreviewError('invalid_request')
    if (!seen.has(item)) {
      seen.add(item)
      out.push(item)
    }
  }
  return out
}

function parseSkillId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    !value ||
    value.length > MAX_ID_CHARS ||
    hasForbiddenChars(value) ||
    value.includes('..') ||
    value.includes('\\') ||
    /\s/.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parsePathInput(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > MAX_PATH_CHARS || hasForbiddenChars(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseGithubUrl(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > MAX_URL_CHARS || hasForbiddenChars(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  if (/^https?:\/\//i.test(trimmed)) {
    const parsed = URL.parse(trimmed)
    if (
      !parsed ||
      parsed.protocol !== 'https:' ||
      parsed.hostname.toLowerCase() !== 'github.com' ||
      parsed.username ||
      parsed.password ||
      parsed.search ||
      parsed.hash
    ) {
      throw new PreviewError('invalid_request')
    }
  } else if (trimmed.includes('?') || trimmed.includes('#') || trimmed.includes('@')) {
    if (!/^(?:github\.com\/)?[^/\s@]+\/[^/\s@]+\/releases\/tag\/[^?#]+$/i.test(trimmed)) {
      throw new PreviewError('invalid_request')
    }
  }
  const gh = parseGithubInput(trimmed)
  if (!gh) {
    throw new PreviewError('invalid_request')
  }
  if (/^https:\/\/github\.com\//i.test(trimmed)) return trimmed
  if (/^github\.com\//i.test(trimmed)) return `https://${trimmed}`
  return gh.canonicalUrl
}

function parseConflictStrategy(
  value: unknown,
  fallback: ExternalSkillConflictStrategy = 'check',
): ExternalSkillConflictStrategy {
  if (value === undefined) return fallback
  if (value === 'check' || value === 'replace' || value === 'rename') return value
  throw new PreviewError('invalid_request')
}

function assertExactKeys(data: Record<string, unknown>, action: string): void {
  const allowed = ACTION_KEYS[action]
  if (!allowed) throw new PreviewError('invalid_request')
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function asksBeforeGettingSkill(
  source: 'catalog' | 'kettu' | 'github' | 'local',
  trust: SkillGetTrust,
  allowedToolsCount: number,
): boolean {
  return asksBeforeGetting({
    kind: 'skill',
    source,
    trust,
    allowedTools: allowedToolsCount,
  })
}

const COMMUNITY_CATEGORY_TO_SCENARIO: Readonly<Record<string, SkillScenario>> = {
  documents: 'docs',
  docs: 'docs',
  frontend: 'frontend',
  design: 'frontend',
  backend: 'backend',
  cloud: 'backend',
  mobile: 'mobile',
  development: 'dev',
  dev: 'dev',
  automation: 'dev',
  research: 'docs',
  security: 'security',
}

function skillSourceFor(skill: MarketSkill): SkillSource | null {
  switch (skill.source) {
    case 'catalog':
      return { kind: 'catalog', id: skill.id }
    case 'github':
      return { kind: 'github', url: githubSkillUpdateUrl(skill) }
    case 'kettu': {
      const listingId = listingIdOf(skill.id)
      return listingId ? { kind: 'kettu', id: listingId } : null
    }
    case 'local':
      return { kind: 'local', path: skill.origin }
    default:
      return null
  }
}

function normalizeSkillForSettings(skill: MarketSkill): MarketSkill {
  const agents: 'all' | AgentId[] =
    skill.agents === 'all' ? 'all' : skill.agents.filter((id): id is AgentId => isRealAgent(id))
  return {
    ...skill,
    agents,
  }
}

function applySkillsPut(
  current: SettingsFile,
  items: readonly MarketSkill[],
  removeIds: readonly string[] = [],
): SettingsFile {
  const normalized = items.map((item) => normalizeSkillForSettings(item))
  const edit: { put?: MarketSkill[]; remove?: string[] } = {}
  if (normalized.length > 0) edit.put = normalized
  if (removeIds.length > 0) edit.remove = [...removeIds]
  return mergeSettings(current, validateSettingsPatch({ marketplace: { skillsEdit: edit } }))
}

function formatOriginLabel(
  skill: MarketSkill,
  catalogById: ReadonlyMap<string, CatalogSkill>,
): string {
  if (skill.source === 'catalog') {
    const cat = catalogById.get(skill.id)
    if (cat?.publisher) return formatCatalogPublisher(cat.publisher) || cat.publisher
    const parsed = catalogSkillId(skill.id)
    return parsed?.repository ?? skill.origin
  }
  if (skill.source === 'github') {
    const src = parseGithubInput(skill.origin)
    return src ? `${src.owner}/${src.repo}${src.path ? `/${src.path}` : ''}` : 'GitHub'
  }
  if (skill.source === 'kettu') {
    return sanitizeText(skill.origin, MAX_DISPLAY_CHARS) || 'Kettu Marketplace'
  }
  if (skill.source === 'plugin') {
    return sanitizeText(skill.origin, MAX_DISPLAY_CHARS) || 'Plugin'
  }
  return skill.origin ? homeShort(skill.origin) : 'Local folder'
}

function formatHarnessLabel(agentId: AgentId): string {
  const harness = harnessOf(agentId)
  const suffix = agentId.includes('~') ? agentId.slice(agentId.indexOf('~') + 1) : ''
  const base =
    harness === 'claude-code'
      ? 'Claude Code'
      : harness === 'codex'
        ? 'Codex'
        : harness === 'opencode'
          ? 'OpenCode'
          : harness === 'pi'
            ? 'Pi'
            : harness === 'gemini'
              ? 'Gemini CLI'
              : harness === 'cursor'
                ? 'Cursor'
                : harness === 'cline'
                  ? 'Cline'
                  : harness === 'deepseek'
                    ? 'DeepSeek'
                    : displayTitle(harness)
  return suffix ? `${base} (${suffix})` : base
}

function projectFiles(raw: SkillFilesResult['files'] | undefined): {
  files: WireSkillFileEntry[]
  truncated: boolean
} {
  if (!Array.isArray(raw)) return { files: [], truncated: false }
  const truncated = raw.length > MAX_FILES
  const out: WireSkillFileEntry[] = []
  for (const entry of raw.slice(0, MAX_FILES)) {
    if (!entry || typeof entry.path !== 'string') continue
    const clean = entry.path.trim().replaceAll('\\', '/')
    if (!clean || clean.length > MAX_FILE_PATH_CHARS || hasForbiddenChars(clean)) continue
    const size =
      typeof entry.size === 'number' && Number.isFinite(entry.size) && entry.size >= 0
        ? Math.floor(entry.size)
        : 0
    out.push({ path: clean, size })
  }
  return { files: out, truncated }
}

function projectAllowedTools(raw: readonly unknown[] | undefined): string[] {
  if (!Array.isArray(raw)) return []
  const out: string[] = []
  for (const tool of raw) {
    if (out.length >= MAX_TOOLS) break
    const clean = safeToken(tool, MAX_TOOL_CHARS)
    if (clean && !out.includes(clean)) out.push(clean)
  }
  return out
}

function projectConflict(
  existing: {
    id: string
    name: string
    origin: string
    description: string
    skillMd: string
  },
  incoming: {
    name: string
    description: string
    path: string
    skillMd: string
  },
): WireSkillConflict {
  const originLabel = existing.origin.startsWith('http')
    ? sanitizeText(existing.origin, MAX_FILE_PATH_CHARS)
    : existing.origin.startsWith('@')
      ? sanitizeText(existing.origin, MAX_DISPLAY_CHARS)
      : homeShort(existing.origin)
  return {
    existing: {
      id: existing.id,
      name: existing.name,
      originLabel,
      description: sanitizeText(existing.description, MAX_DESC_CHARS),
      skillMd: sanitizeMultiline(existing.skillMd, MAX_SKILL_MD_BYTES).text,
    },
    incoming: {
      name: incoming.name,
      description: sanitizeText(incoming.description, MAX_DESC_CHARS),
      pathShort: homeShort(incoming.path),
      skillMd: sanitizeMultiline(incoming.skillMd, MAX_SKILL_MD_BYTES).text,
    },
  }
}

function classifyError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  if (error instanceof PortRequestError) {
    if (error.code === 'conflict') return new PreviewError('conflict')
    if (error.code === 'not_found') return new PreviewError('not_found')
    if (error.code === 'invalid_params') return new PreviewError('invalid_request')
    if (error.code === 'auth_required') return new PreviewError('auth_required')
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function settled<T>(result: PromiseSettledResult<T>): { ok: boolean; value: T | null } {
  return result.status === 'fulfilled'
    ? { ok: true, value: result.value }
    : { ok: false, value: null }
}

function projectLocalSource(raw: LocalSkillSource | undefined): WireLocalSkillSource | null {
  if (!raw || typeof raw !== 'object') return null
  if (
    raw.state !== 'same' &&
    raw.state !== 'changed' &&
    raw.state !== 'missing' &&
    raw.state !== 'unreadable'
  ) {
    return null
  }
  return {
    state: raw.state,
    problem: raw.problem ? sanitizeText(raw.problem, MAX_PROBLEM_CHARS) : null,
  }
}

export class MarketSkills {
  private closing = false
  private writeChain: Promise<void> = Promise.resolve()
  private readonly externalHandles = new Map<string, StagedExternal>()
  private readonly undoRecords = new Map<string, UndoRecord>()
  private readonly detailContentCache = new Map<string, CachedSkillDetailContent>()
  private cachedCatalog = new Map<string, CatalogSkill>()
  private cachedCommunity = new Map<string, CommunityItem>()
  private cachedStandings: Record<string, CommunityStanding> = {}
  private cachedUpdates: Record<string, SkillUpdateInfo> = {}
  private cachedRecentUpdates: SkillRecentUpdate[] = []
  private cachedLocalSources: Record<string, WireLocalSkillSource> = {}
  private readonly cachedPlugins = new Map<string, { enabled: boolean; name: string }>()
  private readonly lastEmitAt = new Map<string, number>()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings,
    private readonly remoteAdmin?: RemoteMarketAdmin,
  ) {}

  private serializeWrite<T>(work: () => Promise<T>): Promise<T> {
    const run = this.writeChain.then(work, work)
    this.writeChain = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }

  private canEditSkills(): boolean {
    if (this.closing) return false
    if (this.settings) {
      return typeof this.ctx.profile === 'string' && isAbsolute(this.ctx.profile)
    }
    return Boolean(this.remoteAdmin)
  }

  private requireCanEdit(): void {
    if (!this.canEditSkills()) {
      throw new PreviewError('operation_restricted')
    }
  }

  private async persistSkillsEdit(
    put: readonly MarketSkill[],
    removeIds: readonly string[] = [],
  ): Promise<void> {
    this.requireCanEdit()
    const normalized = put.map((skill) => ({
      ...skill,
      agents:
        skill.agents === 'all'
          ? ('all' as const)
          : skill.agents.filter((id): id is AgentId => isRealAgent(id)),
    }))
    if (this.settings) {
      await this.settings.mutate((current) => applySkillsPut(current, normalized, removeIds))
      return
    }
    if (!this.remoteAdmin) throw new PreviewError('operation_restricted')
    const edit: ListEdit<MarketSkill> = {
      ...(normalized.length > 0 ? { put: normalized } : {}),
      ...(removeIds.length > 0 ? { remove: [...removeIds] } : {}),
    }
    try {
      await this.remoteAdmin.updateSettings({
        marketplace: { skillsEdit: edit },
      } as SettingsPatch)
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      if (!NO_SKILLS_EDIT_RE.test(message)) throw error
      const current = await this.remoteAdmin.getSettings()
      const next = applyListEdit(current.marketplace?.skills ?? [], edit)
      await this.remoteAdmin.updateSettings({
        marketplace: { skills: next },
      } as SettingsPatch)
    }
  }

  private async readKeptSkills(file: SettingsFile | null): Promise<readonly MarketSkill[]> {
    if (file) return file.marketplace.skills
    if (this.remoteAdmin) {
      try {
        const remote = await this.remoteAdmin.getSettings()
        return remote.marketplace?.skills ?? []
      } catch {
        return []
      }
    }
    return []
  }

  private requireSettings(): LiveSettings {
    if (this.closing || !this.settings) {
      throw new PreviewError('operation_restricted')
    }
    if (typeof this.ctx.profile !== 'string' || !isAbsolute(this.ctx.profile)) {
      throw new PreviewError('operation_restricted')
    }
    return this.settings
  }

  private nextHandle(prefix: 'extskill' | 'skillundo'): string {
    return `${prefix}_${randomBytes(16).toString('hex')}`
  }

  private emitCoalesced(event: string, extra?: Record<string, unknown>): void {
    if (this.closing) return
    const now = Date.now()
    const prev = this.lastEmitAt.get(event) ?? 0
    if (now - prev < EVENT_COALESCE_MS) return
    this.lastEmitAt.set(event, now)
    this.ctx.emit(0, { event, ...extra })
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'market.skillTerminalChanged') {
      this.emitCoalesced('skillsTerminalChanged')
    } else if (event.type === 'plugins.changed') {
      this.cachedPlugins.clear()
      this.invalidateDetailCache()
      this.emitCoalesced('skillsPluginsChanged')
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.externalHandles.clear()
    this.undoRecords.clear()
    this.detailContentCache.clear()
    this.cachedCatalog.clear()
    this.cachedCommunity.clear()
    this.cachedStandings = {}
    this.cachedUpdates = {}
    this.cachedRecentUpdates = []
    this.cachedLocalSources = {}
    this.cachedPlugins.clear()
    this.lastEmitAt.clear()
    await this.writeChain
  }

  private setDetailCache(key: string, entry: CachedSkillDetailContent): void {
    this.detailContentCache.delete(key)
    if (this.detailContentCache.size >= DETAIL_CACHE_LIMIT) {
      const oldest = this.detailContentCache.keys().next().value
      if (oldest !== undefined) this.detailContentCache.delete(oldest)
    }
    this.detailContentCache.set(key, entry)
  }

  private invalidateDetailCache(skillId?: string): void {
    if (!skillId) {
      this.detailContentCache.clear()
      return
    }
    for (const key of [...this.detailContentCache.keys()]) {
      if (key.endsWith(`:${skillId}`)) {
        this.detailContentCache.delete(key)
      }
    }
  }

  private stageDetailContent(
    kind: SkillDetailKind,
    id: string,
    files: SkillFilesResult | null | undefined,
  ): {
    markdown: string
    markdownTotalBytes: number
    markdownLoadedBytes: number
    hasMoreMarkdown: boolean
    files: WireSkillFileEntry[]
    filesTotalCount: number
    hasMoreFiles: boolean
    truncated: boolean
  } {
    const rawMd = files?.skillMd ?? ''
    const bodyRaw = stripFrontmatter(rawMd) || rawMd
    const sanitized = sanitizeMultiline(bodyRaw, MAX_SKILL_MD_BYTES)
    const projectedFiles = projectFiles(files?.files)
    const truncated = sanitized.truncated || projectedFiles.truncated || files?.truncated === true
    const cached: CachedSkillDetailContent = {
      markdown: sanitized.text,
      markdownBytes: sanitized.bytes,
      files: projectedFiles.files,
      truncated,
    }
    if (
      sanitized.bytes > DETAIL_INLINE_MD_BYTES ||
      projectedFiles.files.length > DETAIL_INLINE_FILES
    ) {
      this.setDetailCache(`${kind}:${id}`, cached)
    } else {
      this.detailContentCache.delete(`${kind}:${id}`)
    }
    const mdInitial =
      sanitized.bytes > DETAIL_INLINE_MD_BYTES
        ? sliceUtf8Chunk(sanitized.text, 0, DETAIL_INLINE_MD_BYTES)
        : { chunk: sanitized.text, endByte: sanitized.bytes }
    const initialFiles = projectedFiles.files.slice(0, DETAIL_INLINE_FILES)
    return {
      markdown: mdInitial.chunk,
      markdownTotalBytes: sanitized.bytes,
      markdownLoadedBytes: mdInitial.endByte,
      hasMoreMarkdown: mdInitial.endByte < sanitized.bytes,
      files: initialFiles,
      filesTotalCount: projectedFiles.files.length,
      hasMoreFiles: initialFiles.length < projectedFiles.files.length,
      truncated,
    }
  }

  private async refreshPluginStates(kept: readonly MarketSkill[]): Promise<void> {
    const hasPluginSkill = kept.some(
      (skill) => skill.source === 'plugin' || pluginItem(skill.id) !== null,
    )
    if (!hasPluginSkill) {
      this.cachedPlugins.clear()
      return
    }
    try {
      const res = await this.ctx.port.request('plugins.list', undefined)
      const locale = this.ctx.locale()
      this.cachedPlugins.clear()
      for (const plugin of res?.plugins ?? []) {
        if (!plugin || typeof plugin.id !== 'string') continue
        const label =
          sanitizeText(
            pluginText(
              plugin.contents.titles,
              plugin.contents.title || plugin.contents.name,
              locale,
            ),
            MAX_DISPLAY_CHARS,
          ) || plugin.id
        this.cachedPlugins.set(plugin.id, {
          enabled: plugin.enabled !== false,
          name: label,
        })
      }
    } catch {
      // Hosts without plugin listing keep cached plugin state or fallback origin labels.
    }
  }

  private isSkillPluginOff(skill: MarketSkill): boolean {
    const pItem = pluginItem(skill.id)
    if (!pItem) return false
    return this.cachedPlugins.get(pItem.pluginId)?.enabled === false
  }

  private async readSettingsFile(): Promise<SettingsFile | null> {
    if (!this.settings) return null
    try {
      return await this.settings.readTrustedSnapshot()
    } catch {
      return this.settings.snapshot()
    }
  }

  private async loadAgentOptions(file: SettingsFile | null): Promise<WireSkillAgentOption[]> {
    const disabled = new Set(file?.disabledAgents ?? [])
    const byId = new Map<string, WireSkillAgentOption>()
    try {
      const list = await this.ctx.port.request('agents.list', undefined)
      if (Array.isArray(list)) {
        for (const agent of list) {
          if (!agent || !isRealAgent(agent.id)) continue
          if (agent.disabled === true || disabled.has(agent.id)) continue
          const label = sanitizeText(agent.name, MAX_DISPLAY_CHARS) || formatHarnessLabel(agent.id)
          byId.set(agent.id, {
            id: agent.id,
            harness: harnessOf(agent.id),
            name: label,
          })
        }
      }
    } catch {
      // Fall back to settings-declared agents when agents.list is unavailable.
    }
    if (byId.size === 0 && file) {
      for (const id of Object.keys(file.agents)) {
        if (!isRealAgent(id) || disabled.has(id)) continue
        byId.set(id, {
          id,
          harness: harnessOf(id),
          name: formatHarnessLabel(id),
        })
      }
      for (const added of file.addedAgents ?? []) {
        if (!isRealAgent(added.id) || disabled.has(added.id)) continue
        byId.set(added.id, {
          id: added.id,
          harness: harnessOf(added.id),
          name: sanitizeText(added.name, MAX_DISPLAY_CHARS) || formatHarnessLabel(added.id),
        })
      }
    }
    return [...byId.values()].sort((a, b) => a.name.localeCompare(b.name))
  }

  private projectInstalledSkill(
    skill: MarketSkill,
    enabledAgentIds: readonly AgentId[],
    usageSnapshot: MarketSkillUsageResult | null,
    now: number,
  ): WireInstalledSkill {
    const cat = skill.source === 'catalog' ? this.cachedCatalog.get(skill.id) : undefined
    const listingId = skill.source === 'kettu' ? listingIdOf(skill.id) : null
    const comm = listingId ? this.cachedCommunity.get(listingId) : undefined
    const pItem = pluginItem(skill.id)
    const pluginInfo = pItem ? this.cachedPlugins.get(pItem.pluginId) : undefined
    const pluginName = pItem
      ? (pluginInfo?.name ?? (sanitizeText(skill.origin, MAX_DISPLAY_CHARS) || null))
      : skill.source === 'plugin'
        ? sanitizeText(skill.origin, MAX_DISPLAY_CHARS) || null
        : null
    const pluginOff = pluginInfo?.enabled === false

    let publisher: string
    let verified = false
    if (cat) {
      verified = Boolean(cat.official || cat.trust === 'official' || cat.trust === 'verified')
      publisher = formatCatalogPublisher(cat.publisher) || cat.publisher
    } else if (comm) {
      verified = comm.official === true
      publisher =
        verified && (comm.handle === 'kettu' || comm.handle === 'kettu-labs')
          ? 'Kettu'
          : `@${comm.handle}`
    } else if (skill.source === 'catalog') {
      const parsed = catalogSkillId(skill.id)
      const owner = parsed?.repository.split('/')[0] ?? ''
      publisher = formatCatalogPublisher(owner) || owner || 'Catalog'
    } else if (skill.source === 'kettu') {
      const match = /^@([^/]+)/.exec(skill.origin)
      publisher = match?.[1] ? `@${match[1]}` : 'Kettu Marketplace'
    } else if (skill.source === 'github') {
      const match = /github\.com\/([^/]+)/i.exec(skill.origin)
      const owner = match?.[1] ?? ''
      publisher = formatCatalogPublisher(owner) || owner || 'GitHub'
    } else if (skill.source === 'plugin') {
      publisher = pluginName || sanitizeText(skill.origin, MAX_DISPLAY_CHARS) || 'Plugin'
    } else {
      publisher = 'You'
    }

    let useGroup: SkillUseGroup = 'other'
    if (cat) {
      useGroup = inferSkillScenario(cat)
    } else if (comm?.category && COMMUNITY_CATEGORY_TO_SCENARIO[comm.category]) {
      useGroup = COMMUNITY_CATEGORY_TO_SCENARIO[comm.category]!
    }

    const evaluated = evaluateSkillUsage(
      skill,
      usageSnapshot?.usage[skill.id],
      enabledAgentIds,
      now,
      usageSnapshot?.trackedSince,
    )

    const rawUpdate = this.cachedUpdates[skill.id]
    const standingNext = listingId
      ? communityUpdateVersion(this.cachedStandings[listingId], skill.version)
      : null
    let update: WireSkillUpdateInfo | null = null
    if (standingNext && standingNext !== skill.version) {
      update = {
        current: shortVersion(skill.version),
        latest: shortVersion(standingNext) ?? standingNext,
        hasUpdate: true,
        error: null,
      }
    } else if (rawUpdate) {
      update = {
        current: shortVersion(rawUpdate.current),
        latest: shortVersion(rawUpdate.latest),
        hasUpdate: rawUpdate.hasUpdate === true,
        error: rawUpdate.error ? sanitizeText(rawUpdate.error, MAX_PROBLEM_CHARS) : null,
      }
    }

    const rawRecent = (usageSnapshot?.recentUpdates ?? this.cachedRecentUpdates).find(
      (entry) => entry.id === skill.id && isWithinRecentUpdateWindow(entry.updatedAt, now),
    )
    const recentUpdate: WireSkillRecentUpdate | null = rawRecent
      ? {
          id: rawRecent.id,
          name: rawRecent.name,
          fromVersion: shortVersion(rawRecent.fromVersion),
          toVersion: shortVersion(rawRecent.toVersion),
          updatedAt: rawRecent.updatedAt,
          automatic: rawRecent.automatic === true,
        }
      : null

    const fromPlugin = skill.source === 'plugin' || pItem !== null
    return {
      id: skill.id,
      name: skill.name,
      title: sanitizeText(skillTitle(skill), MAX_TITLE_CHARS) || skill.name,
      description: sanitizeText(
        summarizeListDescription(skill.description) ?? skill.description,
        MAX_DESC_CHARS,
      ),
      source: skill.source,
      originLabel: formatOriginLabel(skill, this.cachedCatalog),
      version: shortVersion(skill.version),
      rawVersion: skill.version,
      agents:
        skill.agents === 'all'
          ? 'all'
          : skill.agents.filter((id): id is AgentId => isRealAgent(id)),
      on: skill.on === true,
      pluginId: pItem?.pluginId ?? null,
      pluginName,
      pluginOff,
      canRemove: !fromPlugin,
      canUpdate: !fromPlugin && skill.source !== 'local',
      canReload: !fromPlugin,
      publisher: sanitizeText(publisher, MAX_DISPLAY_CHARS) || 'Skill',
      verified,
      useGroup,
      usage: {
        observable: evaluated.observable,
        kind: evaluated.kind,
        unusedIn30Days: evaluated.unusedIn30Days,
        lastUsedAt: evaluated.lastUsedAt,
        disabledAt: evaluated.disabledAt,
      },
      update,
      recentUpdate,
      localSource: skill.source === 'local' ? (this.cachedLocalSources[skill.id] ?? null) : null,
    }
  }

  private projectBuiltinSkills(
    raw: readonly BuiltinSkillInfo[] | undefined,
    file: SettingsFile | null,
  ): WireBuiltinSkillItem[] {
    if (!Array.isArray(raw)) return []
    const disabledList = new Set(file?.marketplace.disabledBuiltinSkills ?? [])
    const disabledGroups = new Set(file?.mcp.kettu.disabledGroups ?? [])
    const out: WireBuiltinSkillItem[] = []
    for (const item of raw) {
      if (!item || typeof item.name !== 'string' || !SKILL_NAME.test(item.name)) continue
      const group = item.group ?? BUILTIN_SKILL_GROUP[item.name] ?? null
      const disabledByGroup =
        item.disabledByGroup === true || (group !== null && disabledGroups.has(group))
      const enabled = !disabledByGroup && !disabledList.has(item.name) && item.enabled !== false
      out.push({
        name: item.name,
        title: sanitizeText(displayTitle(item.name), MAX_TITLE_CHARS) || item.name,
        description: sanitizeText(item.description, MAX_DESC_CHARS),
        enabled,
        group,
        disabledByGroup,
      })
    }
    return out
  }

  private projectTerminalRows(
    raw: readonly SkillTerminalRow[] | undefined,
  ): WireSkillTerminalRow[] {
    if (!Array.isArray(raw)) return []
    const out: WireSkillTerminalRow[] = []
    for (const row of raw) {
      if (!row || !isRealAgent(row.agentId)) continue
      out.push({
        agentId: row.agentId,
        dirShort: homeShort(row.dir),
        on: row.on === true,
        syncedCount:
          typeof row.syncedCount === 'number' &&
          Number.isFinite(row.syncedCount) &&
          row.syncedCount >= 0
            ? Math.floor(row.syncedCount)
            : 0,
        conflicts: Array.isArray(row.conflicts)
          ? row.conflicts
              .slice(0, MAX_TERMINAL_CONFLICTS)
              .map((name: unknown) => safeToken(name, MAX_DISPLAY_CHARS))
              .filter((name: string | null): name is string => name !== null)
          : [],
        error: row.error ? sanitizeText(row.error, MAX_PROBLEM_CHARS) : null,
      })
    }
    return out
  }

  private stageExternalSkills(
    own: readonly import('@shared/marketplace').AgentOwnSkill[] | undefined,
    kept: readonly MarketSkill[],
  ): WireExternalSkillItem[] {
    this.externalHandles.clear()
    const candidates = collectExternalSkills(own, kept)
    const out: WireExternalSkillItem[] = []
    for (const item of candidates.slice(0, MAX_EXTERNAL_HANDLES)) {
      const realAgents = item.agents.filter((id) => isRealAgent(id))
      if (realAgents.length === 0) continue
      const handle = this.nextHandle('extskill')
      this.externalHandles.set(handle, { folder: item.folder, name: item.name })
      out.push({
        handle,
        name: item.name,
        title: sanitizeText(displayTitle(item.name), MAX_TITLE_CHARS) || item.name,
        description: sanitizeText(item.description, MAX_DESC_CHARS),
        folderShort: item.folderShort,
        agents: realAgents,
      })
    }
    return out
  }

  private async handleState(refresh: boolean): Promise<WireSkillsStateResponse> {
    const file = await this.readSettingsFile()
    const kept = await this.readKeptSkills(file)
    const cloudEnabled = this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()

    const [
      skillsRes,
      builtinRes,
      terminalRes,
      usageRes,
      updatesRes,
      communityRes,
      localSourcesRes,
      agents,
    ] = await Promise.all([
      this.ctx.port
        .request('market.skills', { refresh, cached: !refresh })
        .then((value) => ({ ok: true, value }))
        .catch(() => ({ ok: false, value: null })),
      this.ctx.port
        .request('market.builtinSkills', undefined)
        .then((value) => ({ ok: true, value }))
        .catch(() => ({ ok: false, value: null })),
      this.ctx.port
        .request('market.skillTerminal', undefined)
        .then((value) => ({ ok: true, value }))
        .catch(() => ({ ok: false, value: null })),
      this.ctx.port
        .request('market.skillUsage', undefined)
        .then((value) => ({ ok: true, value }))
        .catch(() => ({ ok: false, value: null })),
      refresh && kept.length > 0
        ? this.ctx.port
            .request('market.checkSkillUpdates', {})
            .then((value) => ({ ok: true, value }))
            .catch(() => ({ ok: false, value: null }))
        : Promise.resolve({ ok: true, value: null }),
      cloudEnabled && kept.some((skill) => skill.source === 'kettu')
        ? this.ctx.port
            .request('market.communityInstalled', { refresh })
            .then((value) => ({ ok: true, value }))
            .catch(() => ({ ok: false, value: null }))
        : Promise.resolve({ ok: true, value: null }),
      kept.some((skill) => skill.source === 'local')
        ? this.ctx.port
            .request('market.localSkillSources', {})
            .then((value) => ({ ok: true, value }))
            .catch(() => ({ ok: false, value: null }))
        : Promise.resolve({ ok: true, value: { sources: {} } }),
      this.loadAgentOptions(file),
      this.refreshPluginStates(kept),
    ])

    if (skillsRes.ok && skillsRes.value) {
      this.cachedCatalog.clear()
      for (const item of skillsRes.value.catalog ?? []) {
        this.cachedCatalog.set(item.id, item)
      }
    }
    if (updatesRes.ok && updatesRes.value) {
      this.cachedUpdates = { ...updatesRes.value.updates }
    }
    if (communityRes.ok && communityRes.value?.standings) {
      this.cachedStandings = { ...communityRes.value.standings }
    }
    if (usageRes.ok && usageRes.value) {
      this.cachedRecentUpdates = usageRes.value.recentUpdates ?? []
    }
    if (localSourcesRes.ok && localSourcesRes.value?.sources) {
      const nextLocal: Record<string, WireLocalSkillSource> = {}
      for (const [id, raw] of Object.entries(localSourcesRes.value.sources)) {
        const projected = projectLocalSource(raw)
        if (projected) nextLocal[id] = projected
      }
      this.cachedLocalSources = nextLocal
    }

    const now = Date.now()
    const enabledAgentIds = agents.map((a) => a.id as AgentId)
    const installed = kept.map((skill) =>
      this.projectInstalledSkill(skill, enabledAgentIds, usageRes.value, now),
    )
    const builtin = this.projectBuiltinSkills(builtinRes.value?.skills, file)
    const external = this.stageExternalSkills(skillsRes.value?.own, kept)
    const terminal = this.projectTerminalRows(terminalRes.value ?? undefined)
    const recentUpdates: WireSkillRecentUpdate[] = (usageRes.value?.recentUpdates ?? [])
      .filter((entry) => isWithinRecentUpdateWindow(entry.updatedAt, now))
      .map((entry) => ({
        id: entry.id,
        name: entry.name,
        fromVersion: shortVersion(entry.fromVersion),
        toVersion: shortVersion(entry.toVersion),
        updatedAt: entry.updatedAt,
        automatic: entry.automatic === true,
      }))

    return {
      action: 'skills.state',
      generatedAt: now,
      cloudEnabled,
      canEdit: this.canEditSkills(),
      trackedSince: usageRes.value?.trackedSince ?? null,
      unusedCount: installed.filter((item) => item.usage.unusedIn30Days).length,
      updatesCount: installed.filter((item) => item.update?.hasUpdate === true).length,
      rollbacksCount: recentUpdates.length,
      localChangedCount: installed.filter((item) => item.localSource?.state === 'changed').length,
      installed,
      builtin,
      external,
      terminal,
      recentUpdates,
      agents,
      errors: {
        catalog: !skillsRes.ok,
        usage: !usageRes.ok,
        terminal: !terminalRes.ok,
        builtin: !builtinRes.ok,
        localSources: !localSourcesRes.ok,
      },
    }
  }

  private async handleDetail(kind: SkillDetailKind, id: string): Promise<WireSkillDetailResponse> {
    const file = await this.readSettingsFile()
    const kept = file?.marketplace.skills ?? []
    const agents = await this.loadAgentOptions(file)
    const enabledAgentIds = agents.map((a) => a.id as AgentId)
    const now = Date.now()

    if (kind === 'builtin') {
      if (!SKILL_NAME.test(id)) throw new PreviewError('invalid_request')
      const [builtinRes, filesRes] = await Promise.allSettled([
        this.ctx.port.request('market.builtinSkills', undefined),
        this.ctx.port.request('market.skillFiles', { id, kind: 'builtin' }),
      ])
      const list = this.projectBuiltinSkills(settled(builtinRes).value?.skills, file)
      const builtin = list.find((s) => s.name === id) ?? null
      const files = settled(filesRes).value
      if (!builtin && !files) {
        return this.missingDetail(kind, id, agents)
      }
      const staged = this.stageDetailContent(kind, id, files)
      const tools = files?.skillMd ? projectAllowedTools(extractAllowedTools(files.skillMd)) : []
      return {
        action: 'skills.detail',
        kind,
        id,
        missing: false,
        name: id,
        title: builtin?.title ?? displayTitle(id),
        description: builtin?.description ?? sanitizeText(files?.description, MAX_DESC_CHARS),
        publisher: 'Kettu',
        official: true,
        trust: 'official',
        sourceKind: 'builtin',
        sourceLabel: 'Built into Kettu',
        version: null,
        license: null,
        allowedTools: tools,
        markdown: staged.markdown,
        markdownTotalBytes: staged.markdownTotalBytes,
        markdownLoadedBytes: staged.markdownLoadedBytes,
        hasMoreMarkdown: staged.hasMoreMarkdown,
        about: null,
        files: staged.files,
        filesTotalCount: staged.filesTotalCount,
        hasMoreFiles: staged.hasMoreFiles,
        truncated: staged.truncated,
        installed: null,
        builtin,
        nameConflict: null,
        asksBeforeInstall: false,
        canInstall: false,
        update: null,
        recentUpdate: null,
        localSource: null,
        agents,
      }
    }

    if (kind === 'community') {
      if (!LISTING_ID.test(id)) throw new PreviewError('invalid_request')
      if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()))
        throw new PreviewError('operation_restricted')
      const [listingRes, usageRes] = await Promise.allSettled([
        this.ctx.port.request('market.communityListing', { id }),
        this.ctx.port.request('market.skillUsage', undefined),
      ])
      const listingState = settled(listingRes).value
      if (
        !listingState ||
        listingState.state !== 'listed' ||
        listingState.listing.kind !== 'skill'
      ) {
        return this.missingDetail(kind, id, agents)
      }
      const listing = listingState.listing
      const locale = this.ctx.locale()
      const keptId = kettuId(listing.id)
      const matchedKept = kept.find((s) => s.id === keptId) ?? null
      const nameConflictEntry = !matchedKept
        ? (kept.find((s) => s.name === listing.slug && s.id !== keptId) ?? null)
        : null
      let files: SkillFilesResult | null = null
      if (matchedKept) {
        files = await this.ctx.port
          .request('market.skillFiles', { id: matchedKept.id, kind: 'installed' })
          .catch(() => null)
      }
      const trust = skillTrust({
        official: listing.official,
        visibility: listing.visibility,
      })
      const installed = matchedKept
        ? this.projectInstalledSkill(matchedKept, enabledAgentIds, settled(usageRes).value, now)
        : null
      const staged = this.stageDetailContent(kind, id, files)
      const aboutRaw = communityAbout(listing, locale)
      const about = aboutRaw ? sanitizeMultiline(aboutRaw, MAX_ABOUT_BYTES).text : null
      const tools = files?.skillMd ? projectAllowedTools(extractAllowedTools(files.skillMd)) : []
      const publisher =
        listing.official && (listing.handle === 'kettu' || listing.handle === 'kettu-labs')
          ? 'Kettu'
          : `@${listing.handle}`
      return {
        action: 'skills.detail',
        kind,
        id,
        missing: false,
        name: listing.slug,
        title: sanitizeText(communityName(listing, locale), MAX_TITLE_CHARS) || listing.slug,
        description: sanitizeText(communityDescription(listing, locale) ?? '', MAX_DESC_CHARS),
        publisher,
        official: listing.official === true,
        trust,
        sourceKind: 'kettu',
        sourceLabel: `@${listing.handle}/${listing.slug}`,
        version: shortVersion(listing.version),
        license: safeToken(listing.license, MAX_LICENSE_CHARS),
        allowedTools: tools,
        markdown: staged.markdown,
        markdownTotalBytes: staged.markdownTotalBytes,
        markdownLoadedBytes: staged.markdownLoadedBytes,
        hasMoreMarkdown: staged.hasMoreMarkdown,
        about,
        files: staged.files,
        filesTotalCount: staged.filesTotalCount,
        hasMoreFiles: staged.hasMoreFiles,
        truncated: staged.truncated,
        installed,
        builtin: null,
        nameConflict: nameConflictEntry
          ? {
              id: nameConflictEntry.id,
              name: nameConflictEntry.name,
              originLabel: formatOriginLabel(nameConflictEntry, this.cachedCatalog),
            }
          : null,
        asksBeforeInstall: asksBeforeGettingSkill('kettu', trust, tools.length),
        canInstall:
          Boolean(this.settings) &&
          !matchedKept &&
          !nameConflictEntry &&
          listing.installable !== false,
        update: installed?.update ?? null,
        recentUpdate: installed?.recentUpdate ?? null,
        localSource: null,
        agents,
      }
    }

    // kind === 'installed' or kind === 'catalog'
    if (kind === 'catalog' && !catalogSkillId(id)) {
      throw new PreviewError('invalid_request')
    }

    const [skillsRes, filesRes, usageRes] = await Promise.allSettled([
      this.ctx.port.request('market.skills', { cached: true }),
      this.ctx.port.request('market.skillFiles', { id, kind: 'installed' }),
      this.ctx.port.request('market.skillUsage', undefined),
    ])
    const skillsData = settled(skillsRes).value
    if (skillsData) {
      for (const item of skillsData.catalog ?? []) {
        this.cachedCatalog.set(item.id, item)
      }
    }
    const matchedKept = kept.find((s) => s.id === id) ?? null
    const cat = this.cachedCatalog.get(id) ?? null
    if (!matchedKept && !cat) {
      return this.missingDetail(kind, id, agents)
    }

    if (matchedKept?.source === 'local') {
      const localRes = await this.ctx.port
        .request('market.localSkillSources', { ids: [matchedKept.id] })
        .catch(() => null)
      const projected = projectLocalSource(localRes?.sources?.[matchedKept.id])
      if (projected) this.cachedLocalSources[matchedKept.id] = projected
    }
    if (matchedKept && (matchedKept.source === 'plugin' || pluginItem(matchedKept.id) !== null)) {
      await this.refreshPluginStates([matchedKept])
    }

    const files = settled(filesRes).value
    const usage = settled(usageRes).value
    const installed = matchedKept
      ? this.projectInstalledSkill(matchedKept, enabledAgentIds, usage, now)
      : null
    const name = matchedKept?.name ?? cat!.name
    const trust = cat ? skillTrust(cat) : 'community'
    const allowedTools = Array.isArray(cat?.allowedTools)
      ? projectAllowedTools(cat.allowedTools)
      : files?.skillMd
        ? projectAllowedTools(extractAllowedTools(files.skillMd))
        : []
    const extractedLicense =
      cat?.license ?? (files?.skillMd ? extractSkillLicense(files.skillMd, [], null) : null)
    const nameConflictEntry =
      !matchedKept && cat
        ? (kept.find((s) => s.name === cat.name && s.id !== cat.id) ?? null)
        : null
    const staged = this.stageDetailContent(kind, id, files)
    const sourceKind = matchedKept ? matchedKept.source : 'catalog'
    const sourceLabel = cat
      ? formatCatalogPublisher(cat.publisher) || cat.publisher
      : (installed?.originLabel ?? '')

    return {
      action: 'skills.detail',
      kind,
      id,
      missing: false,
      name,
      title: installed?.title ?? displayTitle(name),
      description: sanitizeText(cat?.description ?? matchedKept?.description ?? '', MAX_DESC_CHARS),
      publisher:
        installed?.publisher ??
        (cat ? formatCatalogPublisher(cat.publisher) || cat.publisher : 'Skill'),
      official: cat ? Boolean(cat.official || cat.trust === 'official') : false,
      trust,
      sourceKind,
      sourceLabel,
      version: shortVersion(matchedKept?.version ?? cat?.version ?? null),
      license: safeToken(extractedLicense, MAX_LICENSE_CHARS),
      allowedTools,
      markdown: staged.markdown,
      markdownTotalBytes: staged.markdownTotalBytes,
      markdownLoadedBytes: staged.markdownLoadedBytes,
      hasMoreMarkdown: staged.hasMoreMarkdown,
      about: null,
      files: staged.files,
      filesTotalCount: staged.filesTotalCount,
      hasMoreFiles: staged.hasMoreFiles,
      truncated: staged.truncated,
      installed,
      builtin: null,
      nameConflict: nameConflictEntry
        ? {
            id: nameConflictEntry.id,
            name: nameConflictEntry.name,
            originLabel: formatOriginLabel(nameConflictEntry, this.cachedCatalog),
          }
        : null,
      asksBeforeInstall:
        sourceKind === 'plugin'
          ? false
          : asksBeforeGettingSkill(sourceKind, trust, allowedTools.length),
      canInstall: Boolean(this.settings) && !matchedKept && Boolean(cat) && !nameConflictEntry,
      update: installed?.update ?? null,
      recentUpdate: installed?.recentUpdate ?? null,
      localSource: installed?.localSource ?? null,
      agents,
    }
  }

  private async handleDetailChunk(
    kind: SkillDetailKind,
    id: string,
    markdownOffset: number | undefined,
    filesOffset: number | undefined,
    filesLimit: number | undefined,
  ): Promise<WireSkillDetailChunkResponse> {
    if (kind === 'builtin' && !SKILL_NAME.test(id)) throw new PreviewError('invalid_request')
    if (kind === 'community' && !LISTING_ID.test(id)) throw new PreviewError('invalid_request')
    if (kind === 'catalog' && !catalogSkillId(id)) throw new PreviewError('invalid_request')

    const cacheKey = `${kind}:${id}`
    let cached = this.detailContentCache.get(cacheKey)
    if (!cached) {
      const rpcId = kind === 'community' ? kettuId(id) : id
      const rpcKind = kind === 'builtin' ? 'builtin' : 'installed'
      const files = await this.ctx.port
        .request('market.skillFiles', { id: rpcId, kind: rpcKind })
        .catch(() => null)
      if (!files) throw new PreviewError('not_found')
      const rawMd = files.skillMd ?? ''
      const sanitized = sanitizeMultiline(stripFrontmatter(rawMd) || rawMd, MAX_SKILL_MD_BYTES)
      const projectedFiles = projectFiles(files.files)
      cached = {
        markdown: sanitized.text,
        markdownBytes: sanitized.bytes,
        files: projectedFiles.files,
        truncated: sanitized.truncated || projectedFiles.truncated || files.truncated === true,
      }
      this.setDetailCache(cacheKey, cached)
    }

    let markdownChunk = ''
    let mdOffsetOut = markdownOffset ?? cached.markdownBytes
    let mdLoadedBytes = cached.markdownBytes
    if (markdownOffset !== undefined) {
      const clampedOffset = Math.max(0, Math.min(markdownOffset, cached.markdownBytes))
      const slice = sliceUtf8Chunk(cached.markdown, clampedOffset, DETAIL_CHUNK_MD_BYTES)
      markdownChunk = slice.chunk
      mdOffsetOut = clampedOffset
      mdLoadedBytes = slice.endByte
    }

    let filesSlice: WireSkillFileEntry[] = []
    let fOffsetOut = filesOffset ?? cached.files.length
    if (filesOffset !== undefined) {
      const clampedOffset = Math.max(0, Math.min(filesOffset, cached.files.length))
      const limit = Math.max(1, Math.min(filesLimit ?? DETAIL_INLINE_FILES, DETAIL_CHUNK_FILES_MAX))
      filesSlice = cached.files.slice(clampedOffset, clampedOffset + limit)
      fOffsetOut = clampedOffset
    }

    return {
      action: 'skills.detailChunk',
      kind,
      id,
      markdownChunk,
      markdownOffset: mdOffsetOut,
      markdownLoadedBytes: mdLoadedBytes,
      markdownTotalBytes: cached.markdownBytes,
      hasMoreMarkdown: mdLoadedBytes < cached.markdownBytes,
      files: filesSlice,
      filesOffset: fOffsetOut,
      filesTotalCount: cached.files.length,
      hasMoreFiles: fOffsetOut + filesSlice.length < cached.files.length,
      truncated: cached.truncated,
    }
  }

  private missingDetail(
    kind: SkillDetailKind,
    id: string,
    agents: WireSkillAgentOption[],
  ): WireSkillDetailResponse {
    return {
      action: 'skills.detail',
      kind,
      id,
      missing: true,
      name: id,
      title: id,
      description: '',
      publisher: '',
      official: false,
      trust: 'community',
      sourceKind: kind === 'builtin' ? 'builtin' : kind === 'community' ? 'kettu' : 'catalog',
      sourceLabel: '',
      version: null,
      license: null,
      allowedTools: [],
      markdown: '',
      markdownTotalBytes: 0,
      markdownLoadedBytes: 0,
      hasMoreMarkdown: false,
      about: null,
      files: [],
      filesTotalCount: 0,
      hasMoreFiles: false,
      truncated: false,
      installed: null,
      builtin: null,
      nameConflict: null,
      asksBeforeInstall: false,
      canInstall: false,
      update: null,
      recentUpdate: null,
      localSource: null,
      agents,
    }
  }

  private async ensureCatalogSkill(skillId: string): Promise<CatalogSkill | null> {
    const existing = this.cachedCatalog.get(skillId)
    if (existing) return existing
    const res = await this.ctx.port.request('market.skills', { cached: true }).catch(() => null)
    if (res) {
      for (const item of res.catalog ?? []) this.cachedCatalog.set(item.id, item)
    }
    const found = this.cachedCatalog.get(skillId)
    if (found) return found
    const parsed = catalogSkillId(skillId)
    if (!parsed) return null
    const repo = await this.ctx.port
      .request('market.skillRepository', { id: parsed.repository, refresh: false })
      .catch(() => null)
    if (repo) {
      for (const item of repo.skills ?? []) this.cachedCatalog.set(item.id, item)
    }
    return this.cachedCatalog.get(skillId) ?? null
  }

  private async handleInstallCatalog(
    skillId: string,
    agents: 'all' | AgentId[],
    confirm: boolean,
  ): Promise<unknown> {
    if (!catalogSkillId(skillId)) throw new PreviewError('invalid_request')
    this.requireCanEdit()
    const entry = await this.ensureCatalogSkill(skillId)
    if (!entry) throw new PreviewError('not_found')

    const trust = skillTrust(entry)
    const tools = projectAllowedTools(entry.allowedTools)

    if (asksBeforeGettingSkill('catalog', trust, tools.length) && !confirm) {
      const request: WireSkillConfirmRequest = {
        sourceKind: 'catalog',
        targetId: skillId,
        name: entry.name,
        title: displayTitle(entry.name),
        sourceLabel: formatCatalogPublisher(entry.publisher) || entry.publisher,
        trust,
        allowedTools: tools,
      }
      return { action: 'skills.installCatalog', status: 'confirm', confirmRequest: request }
    }

    const added = await this.ctx.port.request('market.addSkill', {
      source: { kind: 'catalog', id: skillId },
    })
    const installedSkill: MarketSkill = { ...added, agents, on: true }
    await this.persistSkillsEdit([installedSkill])

    const file = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(file)
    return {
      action: 'skills.installCatalog',
      status: 'installed',
      skill: this.projectInstalledSkill(
        installedSkill,
        agentOptions.map((a) => a.id as AgentId),
        null,
        Date.now(),
      ),
    }
  }

  private async handleInstallCommunity(
    listingId: string,
    agents: 'all' | AgentId[],
    confirm: boolean,
  ): Promise<unknown> {
    if (!LISTING_ID.test(listingId)) throw new PreviewError('invalid_request')
    if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()))
      throw new PreviewError('operation_restricted')
    this.requireCanEdit()

    const res = await this.ctx.port.request('market.communityListing', { id: listingId })
    if (
      res.state !== 'listed' ||
      res.listing.kind !== 'skill' ||
      res.listing.installable === false
    ) {
      throw new PreviewError('not_found')
    }
    const listing = res.listing
    const trust = skillTrust({
      official: listing.official,
      visibility: listing.visibility,
    })
    if (asksBeforeGettingSkill('kettu', trust, 0) && !confirm) {
      const request: WireSkillConfirmRequest = {
        sourceKind: 'kettu',
        targetId: listingId,
        name: listing.slug,
        title:
          sanitizeText(communityName(listing, this.ctx.locale()), MAX_TITLE_CHARS) || listing.slug,
        sourceLabel: `@${listing.handle}/${listing.slug}`,
        trust,
        allowedTools: [],
      }
      return { action: 'skills.installCommunity', status: 'confirm', confirmRequest: request }
    }

    const added = await this.ctx.port.request('market.addSkill', {
      source: { kind: 'kettu', id: listingId },
    })
    const installedSkill: MarketSkill = { ...added, agents, on: true }
    await this.persistSkillsEdit([installedSkill])

    const file = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(file)
    return {
      action: 'skills.installCommunity',
      status: 'installed',
      skill: this.projectInstalledSkill(
        installedSkill,
        agentOptions.map((a) => a.id as AgentId),
        null,
        Date.now(),
      ),
    }
  }

  private async handleInspectGithub(url: string): Promise<WireGithubInspectResponse> {
    const inspected = await this.ctx.port.request('market.inspectGithub', { url })
    const allItems = Array.isArray(inspected.items) ? inspected.items : []
    const skillItems = allItems.filter((item) => item.kind === 'skill')
    const otherKindsCount = allItems.length - skillItems.length
    const items: WireGithubInspectItem[] = skillItems.slice(0, MAX_BATCH_FOLDERS).map((item) => ({
      key: safeToken(item.key, MAX_FILE_PATH_CHARS) ?? item.name,
      name: sanitizeText(item.name, MAX_DISPLAY_CHARS) || 'skill',
      title: sanitizeText(displayTitle(item.slug ?? item.name), MAX_TITLE_CHARS) || item.name,
      slug: safeToken(item.slug, MAX_DISPLAY_CHARS),
      description: sanitizeText(item.description, MAX_DESC_CHARS),
      subpath: sanitizeText(item.subpath, MAX_FILE_PATH_CHARS),
      githubUrl:
        typeof item.githubUrl === 'string' && parseGithubInput(item.githubUrl)
          ? item.githubUrl
          : null,
      version: shortVersion(item.version),
      valid: item.valid === true,
      problem: item.problem ? sanitizeText(item.problem, MAX_PROBLEM_CHARS) : null,
    }))
    return {
      action: 'skills.inspectGithub',
      owner: sanitizeText(inspected.owner, MAX_DISPLAY_CHARS),
      repo: sanitizeText(inspected.repo, MAX_DISPLAY_CHARS),
      ref: safeToken(inspected.ref, MAX_DISPLAY_CHARS),
      canonicalUrl: inspected.canonicalUrl,
      items,
      otherKindsCount,
    }
  }

  private async handleInstallGithub(
    url: string,
    agents: 'all' | AgentId[],
    confirm: boolean,
  ): Promise<unknown> {
    this.requireCanEdit()
    const parsed = parseGithubInput(url)
    if (!parsed) throw new PreviewError('invalid_request')
    const sourceLabel = `${parsed.owner}/${parsed.repo}${parsed.path ? `/${parsed.path}` : ''}`
    if (!confirm) {
      const fallbackName = parsed.path ? parsed.path.split('/').pop() || parsed.repo : parsed.repo
      const request: WireSkillConfirmRequest = {
        sourceKind: 'github',
        targetId: url,
        name: fallbackName,
        title: displayTitle(fallbackName),
        sourceLabel,
        trust: 'community',
        allowedTools: [],
      }
      return { action: 'skills.installGithub', status: 'confirm', confirmRequest: request }
    }

    const added = await this.ctx.port.request('market.addSkill', {
      source: { kind: 'github', url },
    })
    const installedSkill: MarketSkill = { ...added, agents, on: true }
    await this.persistSkillsEdit([installedSkill])

    const file = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(file)
    return {
      action: 'skills.installGithub',
      status: 'installed',
      skill: this.projectInstalledSkill(
        installedSkill,
        agentOptions.map((a) => a.id as AgentId),
        null,
        Date.now(),
      ),
    }
  }

  private async handleInspectLocal(
    targetPath: string | null,
    explicitFolders?: readonly string[],
  ): Promise<WireLocalInspectResponse> {
    this.requireCanEdit()
    let folders: string[] = []
    let otherKindsCount = 0

    if (explicitFolders && explicitFolders.length > 0) {
      folders = [...new Set(explicitFolders)].slice(0, MAX_BATCH_FOLDERS)
    } else if (targetPath) {
      try {
        const inspected = await this.ctx.port.request('market.inspectLocal', { path: targetPath })
        const allItems = Array.isArray(inspected.items) ? inspected.items : []
        folders = collectLocalSkillFolders(allItems).slice(0, MAX_BATCH_FOLDERS)
        otherKindsCount = allItems.filter((item) => item.kind !== 'skill').length
      } catch {
        // Fall back to direct single-folder preview so clear SKILL.md errors surface.
      }

      if (folders.length === 0) {
        folders = [targetPath]
      }
    } else {
      throw new PreviewError('invalid_request')
    }

    const summary = await previewLocalSkillBatch(
      folders,
      (folder) => this.ctx.port.request('market.previewLocalSkill', { path: folder }),
      {
        formatError: (err) => {
          const message = err instanceof Error ? err.message : String(err)
          return sanitizeText(message, MAX_PROBLEM_CHARS) || 'Could not inspect local skill folder.'
        },
      },
    )

    const parent = commonParentFolder(folders)
    const items: WireLocalPreviewItem[] = summary.items.map((item) =>
      this.projectLocalPreviewItem(item, parent),
    )

    return {
      action: 'skills.inspectLocal',
      pathShort: homeShort(targetPath ?? parent ?? folders[0] ?? ''),
      commonParentShort: parent ? homeShort(parent) : null,
      items,
      readyCount: summary.readyItems.length,
      errorCount: summary.errorItems.length,
      existingConflictCount: summary.existingConflictCount,
      batchDuplicateCount: summary.batchDuplicateCount,
      hasAnyConflict: summary.hasAnyConflict,
      totalFiles: summary.totalFiles,
      totalBytes: summary.totalBytes,
      uniqueAllowedTools: summary.uniqueAllowedTools.slice(0, MAX_TOOLS),
      otherKindsCount,
    }
  }

  private projectLocalPreviewItem(
    item: LocalSkillBatchPreviewItem,
    parent: string | null,
  ): WireLocalPreviewItem {
    const preview = item.preview
    const conflict: WireSkillConflict | null = preview?.conflict
      ? projectConflict(preview.conflict, {
          name: preview.name,
          description: preview.description,
          path: preview.path,
          skillMd: preview.skillMd,
        })
      : null
    const displayName = preview ? safeToken(preview.displayName, MAX_TITLE_CHARS) : null
    const title = preview
      ? (displayName ?? (sanitizeText(displayTitle(preview.name), MAX_TITLE_CHARS) || preview.name))
      : null
    return {
      folder: item.folder,
      folderShort: homeShort(preview?.unpackedFrom ?? item.folder),
      relativeLabel: relativeSkillFolderLabel(item.folder, parent),
      status: item.status,
      name: preview?.name ? preview.name : null,
      title,
      displayName,
      needsName: preview?.needsName === true,
      description: preview ? sanitizeText(preview.description, MAX_DESC_CHARS) : '',
      license: preview ? safeToken(preview.license, MAX_LICENSE_CHARS) : null,
      allowedTools: preview ? projectAllowedTools(preview.allowedTools) : [],
      files: projectFiles(preview?.files).files,
      totalBytes: item.totalBytes,
      conflictKind: item.conflictKind,
      conflict,
      error: item.error ? sanitizeText(item.error, MAX_PROBLEM_CHARS) : null,
    }
  }

  private async importOneLocalSkill(
    folder: string,
    agents: 'all' | AgentId[],
    conflict: ExternalSkillConflictStrategy,
    newName?: string,
  ): Promise<
    | { status: 'imported'; skill: MarketSkill; replacedId?: string }
    | { status: 'conflict'; conflict: WireSkillConflict }
  > {
    this.requireCanEdit()
    const preview: LocalSkillPreview = await this.ctx.port.request('market.previewLocalSkill', {
      path: folder,
    })

    if (preview.conflict && conflict === 'check') {
      return {
        status: 'conflict',
        conflict: projectConflict(preview.conflict, {
          name: preview.name,
          description: preview.description,
          path: preview.path,
          skillMd: preview.skillMd,
        }),
      }
    }

    if (!preview.conflict && conflict === 'check' && !newName && !preview.needsName) {
      const added = await this.ctx.port.request('market.addSkill', {
        source: { kind: 'local', path: preview.path },
      })
      const installedSkill: MarketSkill = { ...added, agents, on: true }
      await this.persistSkillsEdit([installedSkill])
      return { status: 'imported', skill: installedSkill }
    }

    const res = await this.ctx.port.request('market.importExternalSkill', {
      path: preview.path,
      agents,
      conflict,
      ...(newName ? { newName } : {}),
    })
    if (res.status === 'conflict') {
      return {
        status: 'conflict',
        conflict: projectConflict(res.existing, res.incoming),
      }
    }

    const entry: MarketSkill = { ...res.skill, agents, on: true }
    const removeIds = res.replacedId && res.replacedId !== entry.id ? [res.replacedId] : []
    await this.persistSkillsEdit([entry], removeIds)
    return {
      status: 'imported',
      skill: entry,
      ...(res.replacedId ? { replacedId: res.replacedId } : {}),
    }
  }

  private async handleInstallLocal(
    folders: readonly string[],
    agents: 'all' | AgentId[],
    conflict: ExternalSkillConflictStrategy,
    newName: string | undefined,
    confirm: boolean,
  ): Promise<unknown> {
    if (!confirm) throw new PreviewError('operation_restricted')
    this.requireCanEdit()
    if (folders.length === 0 || folders.length > MAX_BATCH_FOLDERS) {
      throw new PreviewError('invalid_request')
    }

    if (folders.length === 1) {
      const outcome = await this.importOneLocalSkill(folders[0]!, agents, conflict, newName)
      if (outcome.status === 'conflict') {
        return {
          action: 'skills.installLocal',
          status: 'conflict',
          conflict: outcome.conflict,
        }
      }
      const file = await this.readSettingsFile()
      const agentOptions = await this.loadAgentOptions(file)
      return {
        action: 'skills.installLocal',
        status: 'installed',
        installedCount: 1,
        failedCount: 0,
        renamedCount: 0,
        replacedCount: outcome.replacedId ? 1 : 0,
        skill: this.projectInstalledSkill(
          outcome.skill,
          agentOptions.map((a) => a.id as AgentId),
          null,
          Date.now(),
        ),
        outcomes: [
          {
            folder: folders[0]!,
            originalName: outcome.skill.name,
            status: 'installed',
            skillId: outcome.skill.id,
            installedName: outcome.skill.name,
            replaced: Boolean(outcome.replacedId),
            renamed: false,
          } satisfies LocalSkillBatchItemOutcome,
        ],
      }
    }

    const summary = await previewLocalSkillBatch(folders, (folder) =>
      this.ctx.port.request('market.previewLocalSkill', { path: folder }),
    )
    const chosenStrategy: LocalSkillBatchStrategy | undefined =
      conflict === 'replace' || conflict === 'rename'
        ? conflict
        : summary.existingConflictCount === 0 && summary.batchDuplicateCount > 0
          ? 'rename'
          : undefined

    const result = await runLocalSkillBatchInstall({
      items: summary.readyItems,
      agents,
      chosenStrategy,
      importSkill: async (req) => {
        const res = await this.importOneLocalSkill(req.path, req.agents, req.conflict)
        if (res.status === 'conflict') {
          return {
            status: 'conflict',
            existing: {
              id: res.conflict.existing.id,
              name: res.conflict.existing.name,
              description: res.conflict.existing.description,
              origin: res.conflict.existing.originLabel,
              skillMd: res.conflict.existing.skillMd,
            },
            incoming: {
              name: res.conflict.incoming.name,
              description: res.conflict.incoming.description,
              path: req.path,
              skillMd: res.conflict.incoming.skillMd,
            },
          }
        }
        return {
          status: 'imported',
          skill: res.skill,
          ...(res.replacedId ? { replacedId: res.replacedId } : {}),
        }
      },
      formatError: (err) =>
        sanitizeText(err instanceof Error ? err.message : String(err), MAX_PROBLEM_CHARS),
    })

    return {
      action: 'skills.installLocal',
      status:
        result.failedCount === 0 ? 'installed' : result.installedCount > 0 ? 'partial' : 'failed',
      installedCount: result.installedCount,
      failedCount: result.failedCount + summary.errorItems.length,
      renamedCount: result.renamedCount,
      replacedCount: result.replacedCount,
      conflictFailureCount: result.conflictFailureCount,
      toastKind: result.toastKind,
      outcomes: result.outcomes.map((outcome) =>
        outcome.status === 'installed'
          ? {
              folderShort: homeShort(outcome.folder),
              originalName: outcome.originalName,
              status: 'installed' as const,
              skillId: outcome.skillId,
              installedName: outcome.installedName,
              replaced: outcome.replaced,
              renamed: outcome.renamed,
            }
          : {
              folderShort: homeShort(outcome.folder),
              originalName: outcome.originalName,
              status: 'failed' as const,
              reason: outcome.reason,
              error: sanitizeText(outcome.error, MAX_PROBLEM_CHARS),
            },
      ),
    }
  }

  private async handleImportExternal(
    handle: string,
    agents: 'all' | AgentId[],
    conflict: ExternalSkillConflictStrategy,
    newName: string | undefined,
  ): Promise<unknown> {
    if (!EXTERNAL_HANDLE_RE.test(handle)) throw new PreviewError('invalid_request')
    this.requireSettings()
    const staged = this.externalHandles.get(handle)
    if (!staged) throw new PreviewError('conflict')

    const outcome = await this.importOneLocalSkill(staged.folder, agents, conflict, newName)
    if (outcome.status === 'conflict') {
      return {
        action: 'skills.importExternal',
        status: 'conflict',
        handle,
        conflict: outcome.conflict,
      }
    }

    this.externalHandles.delete(handle)
    const file = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(file)
    return {
      action: 'skills.importExternal',
      status: 'imported',
      handle,
      skill: this.projectInstalledSkill(
        outcome.skill,
        agentOptions.map((a) => a.id as AgentId),
        null,
        Date.now(),
      ),
    }
  }

  private async handleImportExternalAll(
    agents: 'all' | AgentId[],
    conflict: 'replace' | 'rename',
  ): Promise<unknown> {
    this.requireSettings()
    const folders = [...this.externalHandles.values()].map((item) => item.folder)
    if (folders.length === 0) {
      return {
        action: 'skills.importExternalAll',
        status: 'installed',
        installedCount: 0,
        failedCount: 0,
        renamedCount: 0,
        replacedCount: 0,
      }
    }
    let installedCount = 0
    let failedCount = 0
    let renamedCount = 0
    let replacedCount = 0
    for (let i = 0; i < folders.length; i += MAX_BATCH_FOLDERS) {
      const batch = folders.slice(i, i + MAX_BATCH_FOLDERS)
      const res = (await this.handleInstallLocal(
        batch,
        agents,
        conflict,
        undefined,
        true,
      )) as Record<string, unknown>
      installedCount += typeof res.installedCount === 'number' ? res.installedCount : 0
      failedCount += typeof res.failedCount === 'number' ? res.failedCount : 0
      renamedCount += typeof res.renamedCount === 'number' ? res.renamedCount : 0
      replacedCount += typeof res.replacedCount === 'number' ? res.replacedCount : 0
    }
    this.externalHandles.clear()
    return {
      action: 'skills.importExternalAll',
      status: failedCount === 0 ? 'installed' : installedCount > 0 ? 'partial' : 'failed',
      installedCount,
      failedCount,
      renamedCount,
      replacedCount,
    }
  }

  private async handleSetEnabled(skillId: string, enabled: boolean): Promise<unknown> {
    const settings = this.requireSettings()
    const snapshot = await this.readSettingsFile()
    const existingPre = snapshot?.marketplace.skills.find((s) => s.id === skillId)
    if (existingPre && (existingPre.source === 'plugin' || pluginItem(existingPre.id) !== null)) {
      await this.refreshPluginStates([existingPre])
      if (this.isSkillPluginOff(existingPre)) {
        throw new PreviewError('operation_restricted')
      }
    }
    let updatedSkill!: MarketSkill
    await settings.mutate((current) => {
      const existing = current.marketplace.skills.find((s) => s.id === skillId)
      if (!existing) throw new PreviewError('not_found')
      if (this.isSkillPluginOff(existing)) {
        throw new PreviewError('operation_restricted')
      }
      updatedSkill = { ...existing, on: enabled }
      return applySkillsPut(current, [updatedSkill])
    })
    return {
      action: 'skills.setEnabled',
      skillId,
      enabled: updatedSkill.on,
    }
  }

  private async handleSetEnabledBatch(
    skillIds: readonly string[],
    enabled: boolean,
  ): Promise<unknown> {
    const settings = this.requireSettings()
    if (skillIds.length === 0 || skillIds.length > MAX_BATCH_IDS) {
      throw new PreviewError('invalid_request')
    }
    const idSet = new Set(skillIds)
    const snapshot = await this.readSettingsFile()
    const targets = (snapshot?.marketplace.skills ?? []).filter((s) => idSet.has(s.id))
    if (targets.some((s) => s.source === 'plugin' || pluginItem(s.id) !== null)) {
      await this.refreshPluginStates(targets)
    }
    let changedCount = 0
    await settings.mutate((current) => {
      const changed = current.marketplace.skills
        .filter((s) => idSet.has(s.id) && s.on !== enabled && !this.isSkillPluginOff(s))
        .map((s) => ({ ...s, on: enabled }))
      changedCount = changed.length
      if (changed.length === 0) return current
      return applySkillsPut(current, changed)
    })
    return {
      action: 'skills.setEnabledBatch',
      enabled,
      changedCount,
    }
  }

  private async handleSetAgents(skillId: string, agents: 'all' | AgentId[]): Promise<unknown> {
    const settings = this.requireSettings()
    await settings.mutate((current) => {
      const existing = current.marketplace.skills.find((s) => s.id === skillId)
      if (!existing) throw new PreviewError('not_found')
      return applySkillsPut(current, [{ ...existing, agents }])
    })
    return {
      action: 'skills.setAgents',
      skillId,
      agents,
    }
  }

  private async handleSetBuiltinEnabled(name: string, enabled: boolean): Promise<unknown> {
    if (!SKILL_NAME.test(name)) throw new PreviewError('invalid_request')
    const settings = this.requireSettings()
    const reviewed = await settings.readTrustedSnapshot()
    const { skills } = await this.ctx.port.request('market.builtinSkills', undefined)
    const skill = skills.find((s) => s.name === name)
    if (!skill || skill.disabledByGroup) throw new PreviewError('operation_restricted')
    await settings.mutate((current) => {
      if (current.marketplace !== reviewed.marketplace || current.mcp !== reviewed.mcp) {
        throw new PreviewError('conflict')
      }
      if (skill.group && current.mcp.kettu.disabledGroups?.includes(skill.group)) {
        throw new PreviewError('operation_restricted')
      }
      const off = new Set(current.marketplace.disabledBuiltinSkills ?? [])
      if (enabled) off.delete(name)
      else off.add(name)
      return mergeSettings(
        current,
        validateSettingsPatch({ marketplace: { disabledBuiltinSkills: [...off] } }),
      )
    })
    return {
      action: 'skills.setBuiltinEnabled',
      name,
      enabled,
    }
  }

  private async handleListTerminal(): Promise<unknown> {
    const rows = await this.ctx.port.request('market.skillTerminal', undefined)
    return {
      action: 'skills.listTerminal',
      rows: this.projectTerminalRows(rows),
    }
  }

  private async handleSetTerminalSync(agentId: AgentId, on: boolean): Promise<unknown> {
    this.requireSettings()
    const rows = await this.ctx.port.request('market.setSkillTerminal', { agentId, on })
    return {
      action: 'skills.setTerminalSync',
      agentId,
      on,
      rows: this.projectTerminalRows(rows),
    }
  }

  private async handleCheckUpdates(skillIds?: readonly string[]): Promise<unknown> {
    const file = await this.readSettingsFile()
    const kept = file?.marketplace.skills ?? []
    const [updatesRes, usageRes, communityRes] = await Promise.allSettled([
      this.ctx.port.request('market.checkSkillUpdates', skillIds ? { ids: [...skillIds] } : {}),
      this.ctx.port.request('market.skillUsage', undefined),
      (this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()) &&
      kept.some((s) => s.source === 'kettu')
        ? this.ctx.port.request('market.communityInstalled', { refresh: true })
        : Promise.resolve(null),
    ])
    const updatesData = settled(updatesRes).value
    if (!updatesData) throw new PreviewError('request_failed')
    this.cachedUpdates = { ...this.cachedUpdates, ...updatesData.updates }
    const communityData = settled(communityRes).value
    if (communityData?.standings) {
      this.cachedStandings = { ...communityData.standings }
    }
    const usageData = settled(usageRes).value
    if (usageData) {
      this.cachedRecentUpdates = usageData.recentUpdates ?? []
    }
    const projected: Record<string, WireSkillUpdateInfo> = {}
    for (const [id, info] of Object.entries(updatesData.updates)) {
      projected[id] = {
        current: shortVersion(info.current),
        latest: shortVersion(info.latest),
        hasUpdate: info.hasUpdate === true,
        error: info.error ? sanitizeText(info.error, MAX_PROBLEM_CHARS) : null,
      }
    }
    const now = Date.now()
    return {
      action: 'skills.checkUpdates',
      updates: projected,
      recentUpdates: (usageData?.recentUpdates ?? [])
        .filter((entry) => isWithinRecentUpdateWindow(entry.updatedAt, now))
        .map((entry) => ({
          id: entry.id,
          name: entry.name,
          fromVersion: shortVersion(entry.fromVersion),
          toVersion: shortVersion(entry.toVersion),
          updatedAt: entry.updatedAt,
          automatic: entry.automatic === true,
        })),
    }
  }

  private async handleUpdate(skillId: string): Promise<unknown> {
    this.requireCanEdit()
    const beforeFile = await this.readSettingsFile()
    const beforeKept = await this.readKeptSkills(beforeFile)
    const prior = beforeKept.find((s) => s.id === skillId)
    if (!prior) throw new PreviewError('not_found')
    if (prior.source === 'plugin' || prior.source === 'local' || pluginItem(prior.id) !== null) {
      throw new PreviewError('operation_restricted')
    }
    const source = skillSourceFor(prior)
    if (!source || source.kind === 'local') throw new PreviewError('operation_restricted')
    if (
      source.kind === 'kettu' &&
      !(beforeFile
        ? marketplaceCatalogEnabled(beforeFile.cloud)
        : (this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()))
    ) {
      throw new PreviewError('operation_restricted')
    }

    if (source.kind === 'catalog') {
      const parsed = catalogSkillId(source.id)
      if (!parsed) throw new PreviewError('operation_restricted')
      await this.ctx.port.request('market.skillRepository', {
        id: parsed.repository,
        refresh: true,
      })
    }

    // Run market.addSkill outside LiveSettings.serializeWrite to avoid deadlocking
    // against agent-host's saveSkill -> host:settings-call -> applyHostMarketplaceEdit.
    const fresh = await this.ctx.port.request('market.addSkill', { source })
    const updatedSkill: MarketSkill = { ...fresh, on: prior.on, agents: prior.agents }
    await this.persistSkillsEdit([updatedSkill])

    delete this.cachedUpdates[skillId]
    this.invalidateDetailCache(skillId)
    const usage = await this.ctx.port.request('market.skillUsage', undefined).catch(() => null)
    if (usage) this.cachedRecentUpdates = usage.recentUpdates ?? []
    const file = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(file)
    return {
      action: 'skills.update',
      skillId,
      skill: this.projectInstalledSkill(
        updatedSkill,
        agentOptions.map((a) => a.id as AgentId),
        usage,
        Date.now(),
      ),
    }
  }

  private async handleReload(skillId: string): Promise<unknown> {
    const settings = this.requireSettings()
    const file = await this.readSettingsFile()
    const existing = file?.marketplace.skills.find((s) => s.id === skillId)
    if (!existing) throw new PreviewError('not_found')
    if (existing.source === 'plugin' || pluginItem(existing.id) !== null) {
      throw new PreviewError('operation_restricted')
    }

    const reloaded = await this.ctx.port.request('market.reloadSkill', { id: skillId })
    const merged: MarketSkill = { ...reloaded, on: existing.on, agents: existing.agents }
    await settings.mutate((current) => applySkillsPut(current, [merged]))
    this.invalidateDetailCache(skillId)

    const nextFile = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(nextFile)
    return {
      action: 'skills.reload',
      skillId,
      skill: this.projectInstalledSkill(
        merged,
        agentOptions.map((a) => a.id as AgentId),
        null,
        Date.now(),
      ),
    }
  }

  private async handleRollBack(skillId: string): Promise<unknown> {
    const settings = this.requireSettings()
    const file = await this.readSettingsFile()
    const existing = file?.marketplace.skills.find((s) => s.id === skillId)
    if (!existing) throw new PreviewError('not_found')

    const restored = await this.ctx.port.request('market.rollBackSkill', { id: skillId })
    const merged: MarketSkill = { ...restored, on: existing.on, agents: existing.agents }
    await settings.mutate((current) => applySkillsPut(current, [merged]))

    delete this.cachedUpdates[skillId]
    this.invalidateDetailCache(skillId)

    const usage = await this.ctx.port.request('market.skillUsage', undefined).catch(() => null)
    if (usage) this.cachedRecentUpdates = usage.recentUpdates ?? []
    const nextFile = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(nextFile)
    return {
      action: 'skills.rollBack',
      skillId,
      skill: this.projectInstalledSkill(
        merged,
        agentOptions.map((a) => a.id as AgentId),
        usage,
        Date.now(),
      ),
    }
  }

  private async handleUninstall(skillId: string, confirm: boolean): Promise<unknown> {
    if (!confirm) throw new PreviewError('operation_restricted')
    const settings = this.requireSettings()
    let removed!: MarketSkill
    await settings.mutate((current) => {
      const found = current.marketplace.skills.find((s) => s.id === skillId)
      if (!found) throw new PreviewError('not_found')
      if (found.source === 'plugin' || pluginItem(found.id) !== null) {
        throw new PreviewError('operation_restricted')
      }
      removed = structuredClone(found)
      return mergeSettings(
        current,
        validateSettingsPatch({ marketplace: { skillsEdit: { remove: [skillId] } } }),
      )
    })

    delete this.cachedUpdates[skillId]
    this.invalidateDetailCache(skillId)
    if (this.undoRecords.size >= MAX_UNDO_ENTRIES) {
      const oldest = this.undoRecords.keys().next().value
      if (oldest) this.undoRecords.delete(oldest)
    }
    const undoToken = this.nextHandle('skillundo')
    this.undoRecords.set(undoToken, {
      skill: removed,
      expiresAt: Date.now() + PRUNE_GRACE_MS,
    })

    return {
      action: 'skills.uninstall',
      skillId,
      title: displayTitle(removed.name),
      undoToken,
    }
  }

  private async handleLocalSources(skillIds?: readonly string[]): Promise<unknown> {
    const res = await this.ctx.port.request(
      'market.localSkillSources',
      skillIds ? { ids: [...skillIds] } : {},
    )
    const sources: Record<string, WireLocalSkillSource> = {}
    for (const [id, raw] of Object.entries(res?.sources ?? {})) {
      const projected = projectLocalSource(raw)
      if (projected) {
        sources[id] = projected
        this.cachedLocalSources[id] = projected
      }
    }
    return {
      action: 'skills.localSources',
      sources,
    }
  }

  private async handleSyncLocal(items: readonly LocalSkillSyncItem[]): Promise<unknown> {
    this.requireSettings()
    if (items.length === 0 || items.length > MAX_BATCH_IDS) {
      throw new PreviewError('invalid_request')
    }
    const file = await this.readSettingsFile()
    const keptById = new Map((file?.marketplace.skills ?? []).map((skill) => [skill.id, skill]))
    const res = await this.ctx.port.request('market.syncLocalSkills', {
      items: items.map((item) => ({ ...item })),
    })

    const syncedIds: string[] = []
    const sameIds: string[] = []
    const asks: WireLocalSkillSyncAsk[] = []
    const failed: WireLocalSkillSyncFailure[] = []

    for (const entry of res?.results ?? []) {
      const skill = keptById.get(entry.id)
      const name = skill?.name ?? entry.id
      const title = skill
        ? sanitizeText(skillTitle(skill), MAX_TITLE_CHARS) || skill.name
        : displayTitle(name)
      if (entry.status === 'synced') {
        syncedIds.push(entry.id)
        this.cachedLocalSources[entry.id] = { state: 'same', problem: null }
        this.invalidateDetailCache(entry.id)
      } else if (entry.status === 'same') {
        sameIds.push(entry.id)
        this.cachedLocalSources[entry.id] = { state: 'same', problem: null }
      } else if (entry.status === 'confirm') {
        const digest = safeToken(entry.digest, 256)
        if (!digest) {
          failed.push({ id: entry.id, name, title, reason: 'Invalid sync confirmation digest.' })
          continue
        }
        const tools = projectAllowedTools(entry.tools)
        asks.push({ id: entry.id, name, title, tools, digest })
      } else {
        failed.push({
          id: entry.id,
          name,
          title,
          reason: sanitizeText(entry.reason, MAX_PROBLEM_CHARS) || 'Sync failed.',
        })
      }
    }

    return {
      action: 'skills.syncLocal',
      syncedIds,
      sameIds,
      asks,
      failed,
    }
  }

  private async handleUndoUninstall(undoToken: string): Promise<unknown> {
    if (!UNDO_TOKEN_RE.test(undoToken)) throw new PreviewError('invalid_request')
    const settings = this.requireSettings()
    const record = this.undoRecords.get(undoToken)
    if (!record) throw new PreviewError('not_found')
    this.undoRecords.delete(undoToken)

    let restored = record.skill
    let hostRestored = false
    try {
      const fromHost = await this.ctx.port.request('market.restoreSkill', {
        id: restored.id,
      })
      if (fromHost && typeof fromHost.id === 'string') {
        restored = { ...fromHost, agents: restored.agents, on: restored.on }
        hostRestored = true
      }
    } catch {
      // Host restore may be unavailable or expired; fall back cleanly below.
    }

    if (hostRestored || Date.now() < record.expiresAt) {
      await settings.mutate((current) => applySkillsPut(current, [restored]))
    } else {
      const source = skillSourceFor(restored)
      if (!source || source.kind === 'local') {
        throw new PreviewError('conflict')
      }
      const added = await this.ctx.port.request('market.addSkill', { source })
      restored = { ...added, agents: restored.agents, on: restored.on }
      await settings.mutate((current) => applySkillsPut(current, [restored]))
    }

    this.invalidateDetailCache(restored.id)
    const file = await this.readSettingsFile()
    const agentOptions = await this.loadAgentOptions(file)
    return {
      action: 'skills.undoUninstall',
      skillId: restored.id,
      skill: this.projectInstalledSkill(
        restored,
        agentOptions.map((a) => a.id as AgentId),
        null,
        Date.now(),
      ),
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || typeof data.action !== 'string' || !data.action.startsWith('skills.')) {
      throw new PreviewError('invalid_request')
    }
    const { action } = data
    assertExactKeys(data, action)

    try {
      switch (action) {
        case 'skills.state': {
          if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          return await this.handleState(data.refresh === true)
        }
        case 'skills.detail': {
          if (typeof data.kind !== 'string' || !DETAIL_KINDS.has(data.kind as SkillDetailKind)) {
            throw new PreviewError('invalid_request')
          }
          return await this.handleDetail(data.kind as SkillDetailKind, parseSkillId(data.id))
        }
        case 'skills.detailChunk': {
          if (typeof data.kind !== 'string' || !DETAIL_KINDS.has(data.kind as SkillDetailKind)) {
            throw new PreviewError('invalid_request')
          }
          let markdownOffset: number | undefined
          if (data.markdownOffset !== undefined) {
            if (
              typeof data.markdownOffset !== 'number' ||
              !Number.isInteger(data.markdownOffset) ||
              data.markdownOffset < 0 ||
              data.markdownOffset > MAX_SKILL_MD_BYTES
            ) {
              throw new PreviewError('invalid_request')
            }
            markdownOffset = data.markdownOffset
          }
          let filesOffset: number | undefined
          if (data.filesOffset !== undefined) {
            if (
              typeof data.filesOffset !== 'number' ||
              !Number.isInteger(data.filesOffset) ||
              data.filesOffset < 0 ||
              data.filesOffset > MAX_FILES
            ) {
              throw new PreviewError('invalid_request')
            }
            filesOffset = data.filesOffset
          }
          let filesLimit: number | undefined
          if (data.filesLimit !== undefined) {
            if (
              typeof data.filesLimit !== 'number' ||
              !Number.isInteger(data.filesLimit) ||
              data.filesLimit < 1 ||
              data.filesLimit > DETAIL_CHUNK_FILES_MAX
            ) {
              throw new PreviewError('invalid_request')
            }
            filesLimit = data.filesLimit
          }
          if (markdownOffset === undefined && filesOffset === undefined) {
            throw new PreviewError('invalid_request')
          }
          return await this.handleDetailChunk(
            data.kind as SkillDetailKind,
            parseSkillId(data.id),
            markdownOffset,
            filesOffset,
            filesLimit,
          )
        }
        case 'skills.installCatalog': {
          const skillId = parseSkillId(data.skillId)
          const agents = parseAgentsChoice(data.agents, true)
          if (data.confirm !== undefined && typeof data.confirm !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          return await this.serializeWrite(() =>
            this.handleInstallCatalog(skillId, agents, data.confirm === true),
          )
        }
        case 'skills.installCommunity': {
          if (typeof data.listingId !== 'string' || !LISTING_ID.test(data.listingId)) {
            throw new PreviewError('invalid_request')
          }
          const agents = parseAgentsChoice(data.agents, true)
          if (data.confirm !== undefined && typeof data.confirm !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          return await this.serializeWrite(() =>
            this.handleInstallCommunity(data.listingId as string, agents, data.confirm === true),
          )
        }
        case 'skills.inspectGithub': {
          const url = parseGithubUrl(data.url)
          return await this.handleInspectGithub(url)
        }
        case 'skills.installGithub': {
          const url = parseGithubUrl(data.url)
          const agents = parseAgentsChoice(data.agents, true)
          if (typeof data.confirm !== 'boolean') throw new PreviewError('invalid_request')
          const confirmed = data.confirm
          return await this.serializeWrite(() => this.handleInstallGithub(url, agents, confirmed))
        }
        case 'skills.inspectLocal': {
          if (data.folders !== undefined) {
            if (
              !Array.isArray(data.folders) ||
              data.folders.length === 0 ||
              data.folders.length > MAX_BATCH_FOLDERS
            ) {
              throw new PreviewError('invalid_request')
            }
            const folders = data.folders.map((entry) => parsePathInput(entry))
            return await this.handleInspectLocal(null, folders)
          }
          const path = parsePathInput(data.path)
          return await this.handleInspectLocal(path)
        }
        case 'skills.installLocal': {
          if (
            !Array.isArray(data.folders) ||
            data.folders.length === 0 ||
            data.folders.length > MAX_BATCH_FOLDERS
          ) {
            throw new PreviewError('invalid_request')
          }
          const folders = data.folders.map((entry) => parsePathInput(entry))
          const agents = parseAgentsChoice(data.agents, true)
          const conflict = parseConflictStrategy(data.conflict, 'check')
          let newName: string | undefined
          if (data.newName !== undefined) {
            if (typeof data.newName !== 'string' || !SKILL_NAME.test(data.newName)) {
              throw new PreviewError('invalid_request')
            }
            newName = data.newName
          }
          if (typeof data.confirm !== 'boolean') throw new PreviewError('invalid_request')
          const confirmed = data.confirm
          return await this.serializeWrite(() =>
            this.handleInstallLocal(folders, agents, conflict, newName, confirmed),
          )
        }
        case 'skills.importExternal': {
          if (typeof data.handle !== 'string') throw new PreviewError('invalid_request')
          const handle = data.handle
          const agents = parseAgentsChoice(data.agents, true)
          const conflict = parseConflictStrategy(data.conflict, 'check')
          let newName: string | undefined
          if (data.newName !== undefined) {
            if (typeof data.newName !== 'string' || !SKILL_NAME.test(data.newName)) {
              throw new PreviewError('invalid_request')
            }
            newName = data.newName
          }
          return await this.serializeWrite(() =>
            this.handleImportExternal(handle, agents, conflict, newName),
          )
        }
        case 'skills.importExternalAll': {
          const agents = parseAgentsChoice(data.agents, true)
          const conflict = data.conflict === 'replace' ? 'replace' : 'rename'
          if (
            data.conflict !== undefined &&
            data.conflict !== 'replace' &&
            data.conflict !== 'rename'
          ) {
            throw new PreviewError('invalid_request')
          }
          return await this.serializeWrite(() => this.handleImportExternalAll(agents, conflict))
        }
        case 'skills.localSources': {
          let skillIds: string[] | undefined
          if (data.skillIds !== undefined) {
            if (!Array.isArray(data.skillIds) || data.skillIds.length > MAX_BATCH_IDS) {
              throw new PreviewError('invalid_request')
            }
            skillIds = data.skillIds.map((entry) => parseSkillId(entry))
          }
          return await this.handleLocalSources(skillIds)
        }
        case 'skills.syncLocal': {
          if (
            !Array.isArray(data.items) ||
            data.items.length === 0 ||
            data.items.length > MAX_BATCH_IDS
          ) {
            throw new PreviewError('invalid_request')
          }
          const items: LocalSkillSyncItem[] = []
          for (const rawItem of data.items) {
            if (!isRecord(rawItem)) throw new PreviewError('invalid_request')
            for (const key of Object.keys(rawItem)) {
              if (key !== 'id' && key !== 'confirmed') throw new PreviewError('unexpected_field')
            }
            const id = parseSkillId(rawItem.id)
            let confirmed: string | undefined
            if (rawItem.confirmed !== undefined) {
              const digest = safeToken(rawItem.confirmed, 256)
              if (!digest) throw new PreviewError('invalid_request')
              confirmed = digest
            }
            items.push({ id, ...(confirmed !== undefined ? { confirmed } : {}) })
          }
          return await this.serializeWrite(() => this.handleSyncLocal(items))
        }
        case 'skills.setEnabled': {
          const skillId = parseSkillId(data.skillId)
          if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
          const enabled = data.enabled
          return await this.serializeWrite(() => this.handleSetEnabled(skillId, enabled))
        }
        case 'skills.setEnabledBatch': {
          if (
            !Array.isArray(data.skillIds) ||
            data.skillIds.length === 0 ||
            data.skillIds.length > MAX_BATCH_IDS
          ) {
            throw new PreviewError('invalid_request')
          }
          const skillIds = data.skillIds.map((entry) => parseSkillId(entry))
          if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
          const enabled = data.enabled
          return await this.serializeWrite(() => this.handleSetEnabledBatch(skillIds, enabled))
        }
        case 'skills.setAgents': {
          const skillId = parseSkillId(data.skillId)
          const agents = parseAgentsChoice(data.agents, false)
          return await this.serializeWrite(() => this.handleSetAgents(skillId, agents))
        }
        case 'skills.setBuiltinEnabled': {
          if (
            typeof data.name !== 'string' ||
            !SKILL_NAME.test(data.name) ||
            typeof data.enabled !== 'boolean'
          ) {
            throw new PreviewError('invalid_request')
          }
          const name = data.name
          const enabled = data.enabled
          return await this.serializeWrite(() => this.handleSetBuiltinEnabled(name, enabled))
        }
        case 'skills.listTerminal': {
          return await this.handleListTerminal()
        }
        case 'skills.setTerminalSync': {
          if (!isRealAgent(data.agentId) || typeof data.on !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          const agentId = data.agentId
          const on = data.on
          return await this.serializeWrite(() => this.handleSetTerminalSync(agentId, on))
        }
        case 'skills.checkUpdates': {
          let skillIds: string[] | undefined
          if (data.skillIds !== undefined) {
            if (!Array.isArray(data.skillIds) || data.skillIds.length > MAX_BATCH_IDS) {
              throw new PreviewError('invalid_request')
            }
            skillIds = data.skillIds.map((entry) => parseSkillId(entry))
          }
          return await this.handleCheckUpdates(skillIds)
        }
        case 'skills.update': {
          const skillId = parseSkillId(data.skillId)
          return await this.serializeWrite(() => this.handleUpdate(skillId))
        }
        case 'skills.reload': {
          const skillId = parseSkillId(data.skillId)
          return await this.serializeWrite(() => this.handleReload(skillId))
        }
        case 'skills.rollBack': {
          const skillId = parseSkillId(data.skillId)
          return await this.serializeWrite(() => this.handleRollBack(skillId))
        }
        case 'skills.uninstall': {
          const skillId = parseSkillId(data.skillId)
          if (typeof data.confirm !== 'boolean') throw new PreviewError('invalid_request')
          const confirmed = data.confirm
          return await this.serializeWrite(() => this.handleUninstall(skillId, confirmed))
        }
        case 'skills.undoUninstall': {
          if (typeof data.undoToken !== 'string') throw new PreviewError('invalid_request')
          const undoToken = data.undoToken
          return await this.serializeWrite(() => this.handleUndoUninstall(undoToken))
        }
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw classifyError(error)
    }
  }
}
