// Controlled Marketplace publishing, listing management, draft, source-draft, conversion,
// staging, and community reporting service for GPUI --live mode.
// All wire actions start with "publish." with flat top-level fields. Real filesystem paths for
// staged archives, local candidates, drafts, and listing origins stay encapsulated inside this
// service behind opaque handles so temporary staging roots never leak or escape disposal.
import { Buffer } from 'node:buffer'
import { randomBytes } from 'node:crypto'
import { lstat, readFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import type { HostEvent, PublishPlan } from '@shared/agent-host'
import { guessListingLanguage, UNKNOWN_LANGUAGE } from '@shared/listing-locale'
import { CATEGORIES } from '@shared/market-categories'
import type { PublishCandidate } from '@shared/market-inspect'
import { publishLanguages } from '@shared/market-listing-text'
import {
  CATEGORY_SLUG,
  HANDLE,
  LICENSE_ID,
  LISTING_ABOUT_CHARS,
  LISTING_CATEGORIES_MAX,
  LISTING_DESCRIPTION_CHARS,
  LISTING_EXAMPLES_MAX,
  LISTING_ID,
  LISTING_LINE_CHARS,
  LISTING_LOCALES_MAX,
  LISTING_NAME_CHARS,
  LISTING_NOTES_CHARS,
  LISTING_SCREENSHOTS,
  LOCALE_CODE,
  MARKET_ICON_TYPES,
  PIN_PATH,
  VERSION,
  isSpentDraft,
  lineProblem,
  marketAccountIdentity,
  reviewVersions,
  sameMarketAccount,
  toHandle,
  type GithubAccess,
  type ListingChange,
  type ListingLocales,
  type ListingScreenshot,
  type ListingSource,
  type ListingTextWrite,
  type ListingVisibility,
  type MarketAccount,
  type MarketIconType,
  type MarketLocaleText,
  type MarketProblem,
  type MarketPublished,
  type MarketPublisher,
  type MarketVersionFiles,
  type MineListing,
  type MineVersion,
  type PublishDraft,
  type PublishDraftEdits,
  type PublishKind,
  type PublishListingText,
  type PublishResult,
  type PublishVisibility,
  type PublishableKind,
  type SourceDraft,
  type SourceFollow,
  type VersionCheck,
  type VersionFinding,
  type VersionHoldReason,
  type VersionStatus,
} from '@shared/market-publish'
import {
  adoptConvertedPublishFlow,
  adoptPublishFlowPlan,
  closePublishFlowRecord,
  classifySheetPlan,
  createPublishFlow,
  markPublishFlowPublished,
  pickPublishFlowCandidate,
  publishFlowSourceLabel,
  startReviewFailureMessage,
  type PublishFlowCloseReason,
  type PublishFlowMap,
  type PublishFlowRecord,
} from '@shared/market-publish-flow'
import { skillTitle } from '@shared/marketplace'
import { reportActivity, reportEntriesOf, type PluginReportEntry } from '@shared/plugin-activity'
import type { ConvertFrom, PluginConversion, PluginConverted } from '@shared/plugin-convert'
import {
  PLUGIN_REPORT_CATEGORIES,
  PLUGIN_REPORT_REASON_CHARS,
  isPluginReportCategory,
  repositoryAddress,
  type PluginReportCategory,
} from '@shared/plugin-recalls'
import { PLUGIN_ID, pluginText, type InstalledKettuPlugin, type PluginTexts } from '@shared/plugins'
import { PortRequestError } from '@shared/port-rpc'
import { THEME_PACKAGE_MAX_BYTES } from '@shared/themes'
import type { MarketPublishAsk, MarketPublishChange } from '@shared/thread'
import type { WireWorkflowEntry } from '@shared/workflow'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { isDesktopMarketKind } from './live-market-add'
import { PreviewError, toSafeErrorCode } from './protocol'

function supportedPlan(plan: PublishPlan): PublishPlan {
  const candidates = plan.candidates?.filter((candidate) => isDesktopMarketKind(candidate.kind))
  if (plan.ask && plan.ask.item.kind !== 'plugin' && !isDesktopMarketKind(plan.ask.item.kind)) {
    return { stagedPath: plan.stagedPath, ask: null, problems: [] }
  }
  return { ...plan, candidates }
}

export const PUBLISH_REPORT_CATEGORIES = PLUGIN_REPORT_CATEGORIES
export type PublishReportCategory = PluginReportCategory
export const PUBLISH_REPORT_REASON_CHARS = PLUGIN_REPORT_REASON_CHARS

const FLOW_HANDLE_RE = /^pubflow_[0-9a-f]{32}$/
const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/
const SAFE_FILE_NAME_RE = /^[^/\\<>:"|?*]{1,200}\.zip$/i
const GITHUB_REPO_RE = /^[A-Za-z0-9_.-]{1,100}\/[A-Za-z0-9_.-]{1,100}$/
const COMMIT_SHA_RE = /^[0-9a-f]{7,64}$/i
const SHA256_HEX_RE = /^[0-9a-f]{64}$/
const SCREENSHOT_URL_RE =
  /^\/api\/v1\/marketplace\/listings\/[A-Za-z0-9_-]+\/screenshots\/[0-9a-f]{64}$/
const SCREENSHOT_DATA_URL_RE = /^data:image\/(?:png|jpeg|webp);base64,[A-Za-z0-9+/]+=*$/
const MAX_EXAMPLE_CHARS = 240
const MAX_PATH_CHARS = 4_096
const MAX_URL_CHARS = 512
const MAX_SUBPATH_CHARS = 512
const MAX_DRAFT_ID_CHARS = 128
const MAX_LOCAL_KEY_CHARS = 256
const MAX_VERSION_CHARS = 64
const MAX_TEXT_SNIPPET_CHARS = 500
const MAX_LISTINGS = 200
const MAX_DRAFTS = 100
const MAX_LOCAL_CANDIDATES = 120
const MAX_FILES_PREVIEW = 400
const MAX_DIFF_CHANGES = 60
const MAX_ACTIVE_FLOWS = 32
const MAX_WRITE_CATEGORIES = 40
const EVENT_COALESCE_MS = 300

const OVERVIEW_KEYS = new Set(['action', 'refresh'])
const SET_PUBLISHER_KEYS = new Set(['action', 'handle'])
const UPDATE_LISTING_KEYS = new Set([
  'action',
  'listingId',
  'name',
  'description',
  'about',
  'visibility',
  'category',
  'categories',
  'language',
  'locales',
  'homepage',
  'license',
  'examples',
  'screenshots',
])
const WITHDRAW_VERSION_KEYS = new Set(['action', 'listingId', 'version', 'confirmed'])
const DELETE_LISTING_KEYS = new Set(['action', 'listingId', 'confirmed'])
const VERSION_FILES_KEYS = new Set(['action', 'listingId', 'version'])
const DISCARD_DRAFT_KEYS = new Set(['action', 'draftId'])
const SAVE_DRAFT_EDITS_KEYS = new Set([
  'action',
  'flowId',
  'notes',
  'visibility',
  'name',
  'description',
  'about',
  'language',
  'locales',
  'categories',
])
const CHECK_FOLDER_KEYS = new Set([
  'action',
  'path',
  'localKey',
  'draftId',
  'originListingId',
  'releaseLocal',
])
const CHECK_GITHUB_KEYS = new Set(['action', 'url', 'subpath', 'commit', 'follow'])
const CHECK_ZIP_PATH_KEYS = new Set(['action', 'path'])
const CHECK_ZIP_KEYS = new Set(['action', 'fileName', 'dataBase64'])
const RELEASE_LOCAL_KEYS = new Set(['action', 'flowId', 'path'])
const PICK_CANDIDATE_KEYS = new Set(['action', 'flowId', 'subpath'])
const RECHECK_KEYS = new Set(['action', 'flowId'])
const CONVERT_KEYS = new Set(['action', 'flowId', 'listingId'])
const WRITE_LISTING_KEYS = new Set([
  'action',
  'flowId',
  'task',
  'name',
  'description',
  'language',
  'categories',
])
const WRITE_LISTING_TEXT_KEYS = new Set([
  'action',
  'listingId',
  'locale',
  'name',
  'description',
  'readme',
  'examples',
  'confirm',
])
const UPLOAD_SCREENSHOT_KEYS = new Set(['action', 'listingId', 'filePath', 'type', 'dataBase64'])
const GET_SCREENSHOT_KEYS = new Set(['action', 'url', 'sha256', 'type'])
const SUBMIT_KEYS = new Set([
  'action',
  'flowId',
  'confirmed',
  'visibility',
  'notes',
  'handle',
  'name',
  'description',
  'about',
  'category',
  'categories',
  'language',
  'locales',
  'homepage',
  'license',
  'examples',
])
const CLOSE_FLOW_KEYS = new Set(['action', 'flowId', 'reason'])
const CREATE_SOURCE_DRAFT_KEYS = new Set(['action', 'listingId'])
const CHECK_SOURCE_DRAFT_KEYS = new Set(['action', 'listingId', 'draftId'])
const DISMISS_SOURCE_DRAFT_KEYS = new Set(['action', 'listingId', 'draftId'])
const UNPIN_FIELD_KEYS = new Set(['action', 'listingId', 'path'])
const GITHUB_ACCESS_KEYS = new Set(['action', 'repository'])
const CLAIM_LISTING_KEYS = new Set(['action', 'listingId', 'confirmed'])
const REPORT_KEYS = new Set(['action', 'listingId', 'category', 'message'])
const PLUGIN_REPORT_INFO_KEYS = new Set(['action', 'pluginId'])
const REPORT_PLUGIN_KEYS = new Set([
  'action',
  'pluginId',
  'category',
  'reason',
  'attachActivity',
  'activity',
])

export interface WirePublishAccount {
  displayName: string
  initial: string
}

export interface WirePublishProblem {
  path: string | null
  message: string
  check: 'manifest' | 'secrets' | 'paths' | 'limits' | null
}

export interface WireVersionCheck {
  check: string
  target: string | null
  result: 'passed' | 'skipped'
  note: string | null
}

export interface WireVersionFinding {
  source: 'rules' | 'model' | 'review'
  rule: string | null
  path: string | null
  line: number | null
  reason: string
  excerpt: string | null
}

export interface WireMineVersion {
  version: string
  notes: string
  status: VersionStatus
  bytes: number
  files: number
  checks: WireVersionCheck[]
  agent: string | null
  session: string | null
  script: boolean
  permissions: string[]
  holdReason: VersionHoldReason | null
  findings: WireVersionFinding[]
  refusalReason: string | null
  refusalAt: string | null
  publishedAt: string
}

export interface WireListingSource {
  repository: string | null
  folder: string | null
  private: boolean
  follow: SourceFollow | null
  revoked: boolean
}

export interface WireSourceDraft {
  id: string
  reason: 'release' | 'request'
  tag: string | null
  commit: string | null
  notes: string | null
  createdAt: string
}

export interface WireLocaleText {
  name: string | null
  description: string | null
  readme: string | null
  origin: 'author' | 'machine' | null
  reviewed: boolean
}

export interface WireListingScreenshot {
  url: string
  sha256: string
  type: MarketIconType
}

export interface WirePluginReportInfo {
  pluginId: string
  name: string
  version: string | null
  sourceKind: 'kettu' | 'github' | 'local'
  listingId: string | null
  repository: string | null
  fingerprint: string | null
  hasRecall: boolean
  activity: PluginReportEntry[]
}

export interface WireMineListing {
  id: string
  handle: string
  slug: string
  name: string
  kind: PublishKind
  harness: 'claude-code' | 'codex' | null
  installable: boolean
  description: string
  about: string | null
  language: string | null
  category: string | null
  categories: string[]
  locales: Record<string, WireLocaleText>
  examples: string[]
  homepage: string | null
  license: string | null
  screenshots: WireListingScreenshot[]
  visibility: ListingVisibility
  official: boolean
  current: string | null
  versions: WireMineVersion[]
  installsTotal: number
  installsWeek: number
  installsDays: number[]
  takenDownReason: string | null
  takenDownAt: string | null
  createdAt: string
  updatedAt: string
  hasOrigin: boolean
  originLabel: string | null
  refusedVersion: string | null
  heldVersion: string | null
  source: WireListingSource | null
  sourceDrafts: WireSourceDraft[]
  pinned: string[]
}

export interface WirePublishDraft {
  id: string
  label: string
  slug: string
  name: string
  kind: PublishableKind
  description: string
  version: string
  notes: string | null
  visibility: PublishVisibility | null
  listingId: string | null
  sessionTitle: string | null
  agentId: string | null
  createdAt: number
  error: string | null
  problems: WirePublishProblem[]
}

export interface WireLocalPublishable {
  key: string
  kind: PublishKind
  name: string
  label: string
  listedId: string | null
  listedVisibility: ListingVisibility | null
  listedVersion: string | null
}

export interface WirePublishOverview {
  action: 'publish.overview'
  cloudEnabled: boolean
  account: WirePublishAccount | null
  publisher: MarketPublisher | null
  storage: { bytes: number; limit: number } | null
  listings: WireMineListing[]
  drafts: WirePublishDraft[]
  localCandidates: WireLocalPublishable[]
  error: string | null
}

export interface WirePublishCandidate {
  kind: PublishableKind
  name: string
  slug: string | null
  version: string | null
  description: string | null
  subpath: string
}

export interface WirePluginConversion {
  from: ConvertFrom
  carried: { label: string; items: string[] }[]
  leftOut: { kind: string; name: string; message: string }[]
  notes: { name: string; message: string }[]
}

export interface WirePublishDiffChange {
  path: string
  kind: 'added' | 'modified' | 'removed'
  added: number
  removed: number
}

export interface WirePublishAsk {
  name: string
  slug: string
  kind: PublishKind
  harness: 'claude-code' | 'codex' | null
  description: string
  about: string | null
  language: string
  availableLanguages: string[]
  locales: Record<string, WireLocaleText>
  category: string | null
  categories: string[]
  categoryRequired: boolean
  examples: string[]
  homepage: string | null
  license: string | null
  folderScreenshots: string[]
  readmes: Record<string, string>
  listingId: string | null
  version: string | null
  previous: string | null
  installs: number
  visibility: ListingVisibility
  notes: string | null
  adds: { label: string; items: string[] }[]
  runs: string[]
  manifest: string | null
  files: { path: string; size: number }[]
  bytes: number
  changes: WirePublishDiffChange[] | null
  suggestedHandle: string | null
  pluginScriptEntry: string | null
  pluginScriptApi: number | null
  pluginPermissions: string[]
  pluginNotes: string[]
  converted: WirePluginConversion | null
}

export interface WireSavedDraftEdits {
  language: string
  name: string
  description: string
  locales: Record<string, { name: string; description: string }>
  about: string | null
  categories: string[] | null
  notes: string | null
  visibility: PublishVisibility | null
}

export interface WirePublishFlow {
  flowId: string
  staged: boolean
  label: string
  draftId: string | null
  published: boolean
  ask: WirePublishAsk | null
  problems: WirePublishProblem[]
  convertible: ConvertFrom | null
  candidates: WirePublishCandidate[]
  savedEdits: WireSavedDraftEdits | null
}

export interface WirePublishResult {
  listing: WireMineListing
  held: string | null
  holdReason: VersionHoldReason | null
  version: string
  shareUrl: string | null
}

type ParsedRequest =
  | { action: 'publish.overview'; refresh: boolean }
  | { action: 'publish.setPublisher'; handle: string }
  | {
      action: 'publish.updateListing'
      listingId: string
      change: ListingChange
    }
  | { action: 'publish.withdrawVersion'; listingId: string; version: string; confirmed: boolean }
  | { action: 'publish.deleteListing'; listingId: string }
  | { action: 'publish.versionFiles'; listingId: string; version: string }
  | { action: 'publish.discardDraft'; draftId: string }
  | {
      action: 'publish.saveDraftEdits'
      flowId: string
      notes?: string
      visibility?: PublishVisibility
      name?: string
      description?: string
      about?: string
      language?: string
      locales?: Record<string, { name: string; description: string }>
      categories?: string[]
    }
  | {
      action: 'publish.checkFolder'
      path?: string
      localKey?: string
      draftId?: string
      originListingId?: string
      releaseLocal?: boolean
    }
  | {
      action: 'publish.checkGithub'
      url: string
      subpath?: string
      commit?: string
      follow?: SourceFollow
    }
  | { action: 'publish.checkZip'; path: string }
  | { action: 'publish.checkZip'; fileName: string; dataBase64: string }
  | { action: 'publish.releaseLocal'; flowId?: string; path?: string }
  | { action: 'publish.pickCandidate'; flowId: string; subpath: string }
  | { action: 'publish.recheck'; flowId: string }
  | { action: 'publish.convert'; flowId?: string; listingId?: string }
  | {
      action: 'publish.writeListing'
      flowId: string
      task: 'category'
      name: string
      description: string
      categories: string[]
    }
  | {
      action: 'publish.writeListing'
      flowId: string
      task: 'readme'
      name: string
      description: string
      language: string
    }
  | {
      action: 'publish.writeListingText'
      listingId: string
      locale: string
      text: ListingTextWrite
    }
  | {
      action: 'publish.uploadScreenshot'
      listingId: string
      filePath?: string
      type?: MarketIconType
      dataBase64?: string
    }
  | {
      action: 'publish.getScreenshot'
      url: string
      sha256: string
      type: MarketIconType
    }
  | {
      action: 'publish.submit'
      flowId: string
      visibility?: PublishVisibility
      notes?: string
      handle?: string
      listing: PublishListingText
    }
  | { action: 'publish.closeFlow'; flowId: string; reason: PublishFlowCloseReason }
  | { action: 'publish.createSourceDraft'; listingId: string }
  | { action: 'publish.checkSourceDraft'; listingId: string; draftId: string }
  | { action: 'publish.dismissSourceDraft'; listingId: string; draftId: string }
  | { action: 'publish.unpinField'; listingId: string; path: string }
  | { action: 'publish.githubAccess'; repository: string }
  | { action: 'publish.claimListing'; listingId: string }
  | {
      action: 'publish.report'
      listingId: string
      category: PluginReportCategory
      message: string
    }
  | { action: 'publish.pluginReportInfo'; pluginId: string }
  | {
      action: 'publish.reportPlugin'
      pluginId: string
      category: PluginReportCategory
      reason: string
      attachActivity: boolean
      activity?: PluginReportEntry[]
    }

interface OwnedFlow {
  rowId: number
  record: PublishFlowRecord<PublishPlan>
  releaseLocalPath: string | null
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function assertAllowedKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasForbiddenControlChars(value: string, allowNewlines = false): boolean {
  if (!value.isWellFormed()) return true
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (allowNewlines && (code === 0x0a || code === 0x0d || code === 0x09)) continue
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

function sanitizeLine(value: unknown, maxLen = MAX_TEXT_SNIPPET_CHARS): string {
  if (typeof value !== 'string') return ''
  return (
    value
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
      .replace(/\bBearer\s+\S+/gi, 'Bearer [redacted]')
      .replace(/\s+/g, ' ')
      .trim()
      .slice(0, maxLen)
  )
}

function sanitizeMultiline(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  return (
    value
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff]/g, '')
      .replace(/\bBearer\s+\S+/gi, 'Bearer [redacted]')
      .slice(0, maxLen)
  )
}

function sanitizeGithubUrl(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const parsed = URL.parse(value.trim())
  if (
    !parsed ||
    parsed.protocol !== 'https:' ||
    parsed.hostname.toLowerCase() !== 'github.com' ||
    parsed.username !== '' ||
    parsed.password !== ''
  ) {
    return null
  }
  return sanitizeLine(parsed.href, MAX_URL_CHARS)
}

function parseHttpsUrl(value: unknown): string {
  if (typeof value !== 'string' || hasForbiddenControlChars(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  if (!trimmed) return ''
  if (trimmed.length > MAX_URL_CHARS) throw new PreviewError('text_too_long')
  const parsed = URL.parse(trimmed)
  if (!parsed || parsed.protocol !== 'https:' || parsed.username !== '' || parsed.password !== '') {
    throw new PreviewError('invalid_request')
  }
  return parsed.href
}

function parseLocaleCode(value: unknown): string {
  if (typeof value !== 'string' || value.length > 35 || !LOCALE_CODE.test(value.trim())) {
    throw new PreviewError('invalid_request')
  }
  return value.trim()
}

function parseLocalesMap(value: unknown): ListingLocales {
  if (!isPlainObject(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length > LISTING_LOCALES_MAX) throw new PreviewError('invalid_request')
  const out: ListingLocales = {}
  for (const [rawCode, rawText] of entries) {
    const code = parseLocaleCode(rawCode)
    if (!isPlainObject(rawText)) throw new PreviewError('invalid_request')
    const item: { name?: string; description?: string } = {}
    if (rawText.name !== undefined) {
      if (typeof rawText.name !== 'string' || hasForbiddenControlChars(rawText.name)) {
        throw new PreviewError('invalid_request')
      }
      const trimmed = rawText.name.trim()
      if (trimmed.length > LISTING_NAME_CHARS) throw new PreviewError('text_too_long')
      if (trimmed) item.name = trimmed
    }
    if (rawText.description !== undefined) {
      if (
        typeof rawText.description !== 'string' ||
        hasForbiddenControlChars(rawText.description)
      ) {
        throw new PreviewError('invalid_request')
      }
      const trimmed = rawText.description.trim()
      if (trimmed && lineProblem(trimmed, null, LISTING_LINE_CHARS) !== null) {
        throw new PreviewError('invalid_request')
      }
      if (trimmed) item.description = trimmed
    }
    if (item.name || item.description) out[code] = item
  }
  return out
}

function detectScreenshotMime(bytes: Uint8Array): MarketIconType | null {
  if (bytes.length < 12) return null
  // PNG: 89 50 4E 47 0D 0A 1A 0A
  if (
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47 &&
    bytes[4] === 0x0d &&
    bytes[5] === 0x0a &&
    bytes[6] === 0x1a &&
    bytes[7] === 0x0a
  ) {
    return 'image/png'
  }
  // JPEG: FF D8 FF
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return 'image/jpeg'
  }
  // WebP: RIFF....WEBP
  if (
    bytes[0] === 0x52 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x46 &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    return 'image/webp'
  }
  return null
}

function projectLocalesMap(
  locales: Readonly<Record<string, MarketLocaleText>> | null | undefined,
): Record<string, WireLocaleText> {
  const out: Record<string, WireLocaleText> = {}
  if (!locales || typeof locales !== 'object') return out
  for (const [code, entry] of Object.entries(locales).slice(0, LISTING_LOCALES_MAX)) {
    if (!LOCALE_CODE.test(code) || !entry || typeof entry !== 'object') continue
    const rawName = entry.name ?? entry.title
    out[code] = {
      name: rawName ? sanitizeLine(rawName, LISTING_NAME_CHARS) : null,
      description: entry.description
        ? sanitizeLine(entry.description, LISTING_DESCRIPTION_CHARS)
        : null,
      readme: entry.readme
        ? sanitizeMultiline(entry.readme, LISTING_ABOUT_CHARS)
        : entry.about
          ? sanitizeMultiline(entry.about, LISTING_ABOUT_CHARS)
          : null,
      origin: entry.origin === 'author' || entry.origin === 'machine' ? entry.origin : null,
      reviewed: entry.reviewed === true,
    }
  }
  return out
}

function projectScreenshots(
  shots: readonly ListingScreenshot[] | null | undefined,
): WireListingScreenshot[] {
  if (!Array.isArray(shots)) return []
  const out: WireListingScreenshot[] = []
  for (const shot of shots.slice(0, LISTING_SCREENSHOTS.max)) {
    if (
      !shot ||
      typeof shot.url !== 'string' ||
      !SCREENSHOT_URL_RE.test(shot.url) ||
      typeof shot.sha256 !== 'string' ||
      !SHA256_HEX_RE.test(shot.sha256) ||
      !MARKET_ICON_TYPES.includes(shot.type)
    ) {
      continue
    }
    out.push({ url: shot.url, sha256: shot.sha256, type: shot.type })
  }
  return out
}

function parseOptionalMetadata(
  data: Record<string, unknown>,
  allowClear = false,
): {
  category?: string
  categories?: string[]
  homepage?: string | null
  license?: string | null
  examples?: string[]
} {
  const out: {
    category?: string
    categories?: string[]
    homepage?: string | null
    license?: string | null
    examples?: string[]
  } = {}
  if (data.category !== undefined) {
    if (typeof data.category !== 'string' || !CATEGORY_SLUG.test(data.category.trim())) {
      throw new PreviewError('invalid_request')
    }
    out.category = data.category.trim()
  }
  if (data.categories !== undefined) {
    if (!Array.isArray(data.categories) || data.categories.length > LISTING_CATEGORIES_MAX) {
      throw new PreviewError('invalid_request')
    }
    const clean: string[] = []
    for (const item of data.categories) {
      if (typeof item !== 'string' || !CATEGORY_SLUG.test(item.trim())) {
        throw new PreviewError('invalid_request')
      }
      const slug = item.trim()
      if (!clean.includes(slug)) clean.push(slug)
    }
    out.categories = clean
    if (clean[0] && out.category === undefined) out.category = clean[0]
  }
  if (data.homepage !== undefined) {
    if (data.homepage === null) {
      if (!allowClear) throw new PreviewError('invalid_request')
      out.homepage = null
    } else {
      const parsed = parseHttpsUrl(data.homepage)
      if (parsed === '') {
        if (allowClear) out.homepage = null
      } else {
        out.homepage = parsed
      }
    }
  }
  if (data.license !== undefined) {
    if (data.license === null) {
      if (!allowClear) throw new PreviewError('invalid_request')
      out.license = null
    } else {
      if (typeof data.license !== 'string' || hasForbiddenControlChars(data.license)) {
        throw new PreviewError('invalid_request')
      }
      const trimmed = data.license.trim()
      if (trimmed !== '' && !LICENSE_ID.test(trimmed)) {
        throw new PreviewError('invalid_request')
      }
      if (trimmed === '') {
        if (allowClear) out.license = null
      } else {
        out.license = trimmed
      }
    }
  }
  if (data.examples !== undefined) {
    if (!Array.isArray(data.examples) || data.examples.length > LISTING_EXAMPLES_MAX) {
      throw new PreviewError('invalid_request')
    }
    const clean: string[] = []
    for (const ex of data.examples) {
      if (typeof ex !== 'string' || hasForbiddenControlChars(ex)) {
        throw new PreviewError('invalid_request')
      }
      const line = ex.trim()
      if (!line) continue
      if (line.length > MAX_EXAMPLE_CHARS) throw new PreviewError('text_too_long')
      clean.push(line)
    }
    out.examples = clean
  }
  return out
}

function shortenPathLabel(rawPath: string): string {
  const clean = rawPath.trim()
  if (!clean) return ''
  const home = os.homedir()
  if (home) {
    const normalizedHome = home.replace(/[/\\]+$/, '')
    const normalizedPath = clean.replace(/\\/g, '/')
    const normalizedHomeSlash = normalizedHome.replace(/\\/g, '/')
    const matches =
      process.platform === 'win32'
        ? normalizedPath.toLowerCase() === normalizedHomeSlash.toLowerCase() ||
          normalizedPath.toLowerCase().startsWith(`${normalizedHomeSlash.toLowerCase()}/`)
        : normalizedPath === normalizedHomeSlash ||
          normalizedPath.startsWith(`${normalizedHomeSlash}/`)
    if (matches) {
      const suffix = normalizedPath.slice(normalizedHomeSlash.length)
      return sanitizeLine(`~${suffix}`, 240)
    }
  }
  return sanitizeLine(clean.replace(/\\/g, '/'), 240)
}

function parentFolderOf(filePath: string): string | null {
  const clean = filePath.trim()
  if (!clean) return null
  const dir = path.dirname(clean)
  return dir && dir !== clean ? dir : null
}

function samePath(a: string, b: string): boolean {
  const left = a.replace(/[/\\]+$/, '')
  const right = b.replace(/[/\\]+$/, '')
  return process.platform === 'win32' ? left.toLowerCase() === right.toLowerCase() : left === right
}

function isSafeSubpath(value: string): boolean {
  if (value.length > MAX_SUBPATH_CHARS || hasForbiddenControlChars(value)) return false
  const clean = value.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '')
  if (!clean) return true
  const parts = clean.split('/')
  return parts.every((segment) => segment !== '' && segment !== '.' && segment !== '..')
}

function isInsideFolder(root: string, candidate: string): boolean {
  const resolvedRoot = path.resolve(root)
  const resolvedCandidate = path.resolve(candidate)
  if (process.platform === 'win32') {
    const lr = resolvedRoot.toLowerCase()
    const lc = resolvedCandidate.toLowerCase()
    return lc === lr || lc.startsWith(`${lr}${path.sep}`)
  }
  return (
    resolvedCandidate === resolvedRoot || resolvedCandidate.startsWith(`${resolvedRoot}${path.sep}`)
  )
}

function nextFlowId(): string {
  return `pubflow_${randomBytes(16).toString('hex')}`
}

function isListingVisibility(value: unknown): value is ListingVisibility {
  return value === 'public' || value === 'link' || value === 'private' || value === 'unlisted'
}

function isPublishVisibility(value: unknown): value is PublishVisibility {
  return value === 'public' || value === 'link' || value === 'private'
}

export function isPublishFlowId(value: unknown): value is string {
  return typeof value === 'string' && FLOW_HANDLE_RE.test(value)
}

export function isPublishReportCategory(value: unknown): value is PublishReportCategory {
  return isPluginReportCategory(value)
}

export function isPublishAction(data: unknown): boolean {
  return (
    isPlainObject(data) && typeof data.action === 'string' && data.action.startsWith('publish.')
  )
}

function projectProblem(problem: MarketProblem): WirePublishProblem {
  return {
    path: problem.path ? sanitizeLine(problem.path, 240) : null,
    message: sanitizeLine(problem.text ?? problem.message, MAX_TEXT_SNIPPET_CHARS),
    check:
      problem.check === 'manifest' ||
      problem.check === 'secrets' ||
      problem.check === 'paths' ||
      problem.check === 'limits'
        ? problem.check
        : null,
  }
}

function projectVersionCheck(check: VersionCheck): WireVersionCheck {
  return {
    check: sanitizeLine(check.check, 64),
    target: check.target ? sanitizeLine(check.target, 160) : null,
    result: check.result === 'skipped' ? 'skipped' : 'passed',
    note: check.note ? sanitizeLine(check.note, 240) : null,
  }
}

function projectFinding(finding: VersionFinding): WireVersionFinding {
  return {
    source: finding.source === 'model' || finding.source === 'review' ? finding.source : 'rules',
    rule: finding.rule ? sanitizeLine(finding.rule, 120) : null,
    path: finding.path ? sanitizeLine(finding.path, 240) : null,
    line:
      typeof finding.line === 'number' && Number.isFinite(finding.line) && finding.line > 0
        ? Math.floor(finding.line)
        : null,
    reason: sanitizeLine(finding.reason, MAX_TEXT_SNIPPET_CHARS),
    excerpt: finding.excerpt ? sanitizeLine(finding.excerpt, 240) : null,
  }
}

function projectVersion(version: MineVersion): WireMineVersion {
  return {
    version: sanitizeLine(version.version, MAX_VERSION_CHARS),
    notes: sanitizeMultiline(version.notes ?? '', LISTING_NOTES_CHARS),
    status: version.status,
    bytes: Number.isFinite(version.bytes) && version.bytes >= 0 ? Math.floor(version.bytes) : 0,
    files: Number.isFinite(version.files) && version.files >= 0 ? Math.floor(version.files) : 0,
    checks: Array.isArray(version.checks)
      ? version.checks.slice(0, 32).map(projectVersionCheck)
      : [],
    agent: version.agent ? sanitizeLine(version.agent, 64) : null,
    session: version.session ? sanitizeLine(version.session, 160) : null,
    script: version.script === true,
    permissions: Array.isArray(version.permissions)
      ? version.permissions
          .slice(0, 40)
          .map((p) => sanitizeLine(p, 120))
          .filter(Boolean)
      : [],
    holdReason: version.holdReason ?? null,
    findings: Array.isArray(version.findings)
      ? version.findings.slice(0, 32).map(projectFinding)
      : [],
    refusalReason: version.refusal
      ? sanitizeLine(version.refusal.reason, MAX_TEXT_SNIPPET_CHARS)
      : null,
    refusalAt: version.refusal ? sanitizeLine(version.refusal.at, 64) : null,
    publishedAt: sanitizeLine(version.publishedAt, 64),
  }
}

function projectSource(source: ListingSource | undefined): WireListingSource | null {
  if (!source) return null
  const repoRaw = source.repository?.replace(/^https?:\/\/github\.com\//i, '') ?? null
  return {
    repository: source.private ? null : repoRaw ? sanitizeLine(repoRaw, 160) : null,
    folder: source.folder ? sanitizeLine(source.folder, 240) : null,
    private: source.private === true,
    follow: source.follow === 'release' || source.follow === 'branch' ? source.follow : null,
    revoked: source.authorization === 'revoked',
  }
}

function projectSourceDraft(draft: SourceDraft): WireSourceDraft {
  return {
    id: sanitizeLine(draft.id, MAX_DRAFT_ID_CHARS),
    reason: draft.reason === 'release' ? 'release' : 'request',
    tag: draft.tag ? sanitizeLine(draft.tag, 64) : null,
    commit: draft.commit ? sanitizeLine(draft.commit, 64) : null,
    notes: draft.notes ? sanitizeMultiline(draft.notes, LISTING_NOTES_CHARS) : null,
    createdAt: sanitizeLine(draft.createdAt, 64),
  }
}

function projectListing(listing: MineListing, originPath: string | null): WireMineListing {
  const reviews = reviewVersions(listing)
  const refused = reviews.find((v) => v.status === 'refused') ?? null
  const held = reviews.find((v) => v.status === 'held') ?? null
  const visibility: ListingVisibility = isListingVisibility(listing.visibility)
    ? listing.visibility
    : 'public'
  const rawCategories = Array.isArray(listing.categories)
    ? listing.categories
        .filter((c): c is string => typeof c === 'string' && CATEGORY_SLUG.test(c))
        .slice(0, LISTING_CATEGORIES_MAX)
    : listing.category && CATEGORY_SLUG.test(listing.category)
      ? [listing.category]
      : []
  return {
    id: sanitizeLine(listing.id, 32),
    handle: sanitizeLine(listing.handle, 64),
    slug: sanitizeLine(listing.slug, 64),
    name: sanitizeLine(listing.name, LISTING_NAME_CHARS),
    kind: listing.kind,
    harness: listing.harness ?? null,
    installable: listing.kind !== 'plugin' && listing.installable !== false,
    description: sanitizeLine(listing.description, LISTING_DESCRIPTION_CHARS),
    about: listing.about ? sanitizeMultiline(listing.about, LISTING_ABOUT_CHARS) : null,
    language:
      listing.language && LOCALE_CODE.test(listing.language)
        ? sanitizeLine(listing.language, 35)
        : null,
    category: rawCategories[0] ?? null,
    categories: rawCategories,
    locales: projectLocalesMap(listing.locales),
    examples: Array.isArray(listing.examples)
      ? listing.examples
          .slice(0, LISTING_EXAMPLES_MAX)
          .map((e) => sanitizeLine(e, MAX_EXAMPLE_CHARS))
          .filter(Boolean)
      : [],
    homepage: listing.homepage ? sanitizeLine(listing.homepage, MAX_URL_CHARS) : null,
    license: listing.license ? sanitizeLine(listing.license, 80) : null,
    screenshots: projectScreenshots(listing.screenshots),
    visibility,
    official: listing.official === true,
    current: listing.current ? sanitizeLine(listing.current, MAX_VERSION_CHARS) : null,
    versions: Array.isArray(listing.versions)
      ? listing.versions.slice(0, 60).map(projectVersion)
      : [],
    installsTotal: Math.max(0, Math.floor(listing.installs?.total ?? 0)),
    installsWeek: Math.max(0, Math.floor(listing.installs?.week ?? 0)),
    installsDays: Array.isArray(listing.installs?.days)
      ? listing.installs.days.slice(-30).map((n) => Math.max(0, Math.floor(Number(n) || 0)))
      : [],
    takenDownReason: listing.takenDown
      ? sanitizeLine(listing.takenDown.reason, MAX_TEXT_SNIPPET_CHARS)
      : null,
    takenDownAt: listing.takenDown ? sanitizeLine(listing.takenDown.at, 64) : null,
    createdAt: sanitizeLine(listing.createdAt, 64),
    updatedAt: sanitizeLine(listing.updatedAt, 64),
    hasOrigin: Boolean(originPath),
    originLabel: originPath ? shortenPathLabel(originPath) : null,
    refusedVersion: refused ? sanitizeLine(refused.version, MAX_VERSION_CHARS) : null,
    heldVersion: held ? sanitizeLine(held.version, MAX_VERSION_CHARS) : null,
    source: projectSource(listing.source ?? undefined),
    sourceDrafts: Array.isArray(listing.drafts)
      ? listing.drafts.slice(0, 20).map(projectSourceDraft)
      : [],
    pinned: Array.isArray(listing.pins)
      ? listing.pins
          .filter((p): p is string => typeof p === 'string' && PIN_PATH.test(p))
          .slice(0, 40)
      : [],
  }
}

function projectDraft(draft: PublishDraft): WirePublishDraft {
  return {
    id: sanitizeLine(draft.id, MAX_DRAFT_ID_CHARS),
    label: shortenPathLabel(draft.path),
    slug: sanitizeLine(draft.manifest.slug, 64),
    name: sanitizeLine(draft.manifest.name, LISTING_NAME_CHARS),
    kind: draft.manifest.kind,
    description: sanitizeLine(draft.manifest.description ?? '', LISTING_DESCRIPTION_CHARS),
    version: sanitizeLine(draft.manifest.version, MAX_VERSION_CHARS),
    notes: draft.manifest.notes
      ? sanitizeMultiline(draft.manifest.notes, LISTING_NOTES_CHARS)
      : null,
    visibility: isPublishVisibility(draft.manifest.visibility) ? draft.manifest.visibility : null,
    listingId: draft.listingId ? sanitizeLine(draft.listingId, 32) : null,
    sessionTitle: draft.sessionTitle ? sanitizeLine(draft.sessionTitle, 160) : null,
    agentId: draft.agentId ? sanitizeLine(draft.agentId, 64) : null,
    createdAt: Number.isFinite(draft.createdAt) ? draft.createdAt : 0,
    error: draft.error ? sanitizeLine(draft.error, MAX_TEXT_SNIPPET_CHARS) : null,
    problems: Array.isArray(draft.problems) ? draft.problems.slice(0, 32).map(projectProblem) : [],
  }
}

function projectConversion(conversion: PluginConversion): WirePluginConversion {
  return {
    from: conversion.from,
    carried: (conversion.carried ?? []).slice(0, 16).map((group) => ({
      label: sanitizeLine(group.label, 48),
      items: (group.items ?? []).slice(0, 40).map((item) => sanitizeLine(item, 120)),
    })),
    leftOut: (conversion.leftOut ?? []).slice(0, 40).map((item) => ({
      kind: sanitizeLine(item.kind, 32),
      name: sanitizeLine(item.name, 160),
      message: sanitizeLine(item.text ?? item.message, MAX_TEXT_SNIPPET_CHARS),
    })),
    notes: (conversion.notes ?? []).slice(0, 40).map((note) => ({
      name: sanitizeLine(note.name, 160),
      message: sanitizeLine(note.text ?? note.message, MAX_TEXT_SNIPPET_CHARS),
    })),
  }
}

function projectDiffChange(change: MarketPublishChange): WirePublishDiffChange {
  const pathText = sanitizeLine(change.path, 240)
  if (change.status === 'added') {
    return { path: pathText, kind: 'added', added: 0, removed: 0 }
  }
  if (change.status === 'removed') {
    return { path: pathText, kind: 'removed', added: 0, removed: 0 }
  }
  const diff = 'diff' in change && Array.isArray(change.diff) ? change.diff : []
  let added = 0
  let removed = 0
  for (const line of diff) {
    if (line.kind === 'add') added++
    else if (line.kind === 'del') removed++
  }
  return { path: pathText, kind: 'modified', added, removed }
}

function projectAsk(ask: MarketPublishAsk, plan: PublishPlan): WirePublishAsk {
  const facts = plan.listing
  const guessed =
    (facts?.language && LOCALE_CODE.test(facts.language) ? facts.language : null) ??
    guessListingLanguage(`${ask.item.name} ${ask.item.description}`) ??
    UNKNOWN_LANGUAGE
  const availableLanguages = publishLanguages(guessed).slice(0, LISTING_LOCALES_MAX)
  const rawCategory = facts?.category && CATEGORY_SLUG.test(facts.category) ? facts.category : null
  const readmes: Record<string, string> = {}
  if (plan.readmes && typeof plan.readmes === 'object') {
    for (const [code, text] of Object.entries(plan.readmes).slice(0, LISTING_LOCALES_MAX)) {
      if ((code === '' || LOCALE_CODE.test(code)) && typeof text === 'string' && text.trim()) {
        readmes[code] = sanitizeMultiline(text, LISTING_ABOUT_CHARS)
      }
    }
  }
  const rawExamples = (() => {
    const byLang = facts?.examples
    if (!byLang || typeof byLang !== 'object') return []
    const picked =
      (Array.isArray(byLang[guessed]) && byLang[guessed].length > 0 ? byLang[guessed] : null) ??
      Object.values(byLang).find((list) => Array.isArray(list) && list.length > 0) ??
      []
    return picked
      .slice(0, LISTING_EXAMPLES_MAX)
      .map((line) => sanitizeLine(line, MAX_EXAMPLE_CHARS))
      .filter(Boolean)
  })()
  const rawHomepage =
    facts?.homepage && facts.homepage.startsWith('https://')
      ? sanitizeLine(facts.homepage, MAX_URL_CHARS)
      : null
  const rawLicense =
    facts?.license && LICENSE_ID.test(facts.license.trim())
      ? sanitizeLine(facts.license.trim(), 80)
      : null
  return {
    name: sanitizeLine(ask.item.name, LISTING_NAME_CHARS),
    slug: sanitizeLine(ask.item.slug, 64),
    kind: ask.item.kind,
    harness: ask.item.harness ?? null,
    description: sanitizeLine(ask.item.description, LISTING_DESCRIPTION_CHARS),
    about: plan.about ? sanitizeMultiline(plan.about, LISTING_ABOUT_CHARS) : null,
    language: guessed,
    availableLanguages,
    locales: projectLocalesMap(facts?.locales ?? undefined),
    category: rawCategory,
    categories: rawCategory ? [rawCategory] : [],
    categoryRequired: true,
    examples: rawExamples,
    homepage: rawHomepage,
    license: rawLicense,
    folderScreenshots: (facts?.screenshots ?? [])
      .slice(0, LISTING_SCREENSHOTS.max)
      .map((s) => sanitizeLine(s, 240))
      .filter(Boolean),
    readmes,
    listingId: ask.listingId ? sanitizeLine(ask.listingId, 32) : null,
    version: ask.version ? sanitizeLine(ask.version, MAX_VERSION_CHARS) : null,
    previous: ask.previous ? sanitizeLine(ask.previous, MAX_VERSION_CHARS) : null,
    installs: Math.max(0, Math.floor(ask.installs ?? 0)),
    visibility: isListingVisibility(ask.visibility) ? ask.visibility : 'public',
    notes: ask.notes ? sanitizeMultiline(ask.notes, LISTING_NOTES_CHARS) : null,
    adds: (ask.adds ?? []).slice(0, 16).map((group) => ({
      label: sanitizeLine(group.label, 48),
      items: (group.items ?? []).slice(0, 40).map((item) => sanitizeLine(item, 120)),
    })),
    runs: (ask.runs ?? []).slice(0, 32).map((cmd) => sanitizeLine(cmd, 240)),
    manifest: ask.manifest ? sanitizeLine(ask.manifest, 120) : null,
    files: (ask.files ?? []).slice(0, MAX_FILES_PREVIEW).map((file) => ({
      path: sanitizeLine(file.path, 240),
      size: Math.max(0, Math.floor(file.size ?? 0)),
    })),
    bytes: Math.max(0, Math.floor(ask.bytes ?? 0)),
    changes: Array.isArray(ask.changes)
      ? ask.changes.slice(0, MAX_DIFF_CHANGES).map(projectDiffChange)
      : null,
    suggestedHandle: ask.publisher ? sanitizeLine(ask.publisher.suggested, 64) : null,
    pluginScriptEntry: ask.plugin?.script ? sanitizeLine(ask.plugin.script.entry, 160) : null,
    pluginScriptApi: ask.plugin?.script ? ask.plugin.script.api : null,
    pluginPermissions: (ask.plugin?.permissions ?? [])
      .slice(0, 40)
      .map((p) => sanitizeLine(p, 120)),
    pluginNotes: (ask.plugin?.notes ?? [])
      .slice(0, 20)
      .map((n) => sanitizeLine(n, MAX_TEXT_SNIPPET_CHARS)),
    converted: ask.converted ? projectConversion(ask.converted) : null,
  }
}

function projectCandidate(candidate: PublishCandidate): WirePublishCandidate {
  return {
    kind: candidate.kind,
    name: sanitizeLine(candidate.name, LISTING_NAME_CHARS),
    slug: candidate.slug ? sanitizeLine(candidate.slug, 64) : null,
    version: candidate.version ? sanitizeLine(candidate.version, MAX_VERSION_CHARS) : null,
    description: candidate.description
      ? sanitizeLine(candidate.description, LISTING_DESCRIPTION_CHARS)
      : null,
    subpath: sanitizeLine(candidate.subpath, MAX_SUBPATH_CHARS),
  }
}

function projectSavedEdits(
  edits: PublishDraftEdits | null | undefined,
): WireSavedDraftEdits | null {
  if (!edits) return null
  const locales: Record<string, { name: string; description: string }> = {}
  for (const [code, text] of Object.entries(edits.locales ?? {}).slice(0, LISTING_LOCALES_MAX)) {
    if (!LOCALE_CODE.test(code)) continue
    locales[code] = {
      name: sanitizeLine(text.name ?? '', LISTING_NAME_CHARS),
      description: sanitizeLine(text.description ?? '', LISTING_DESCRIPTION_CHARS),
    }
  }
  return {
    language: LOCALE_CODE.test(edits.language) ? edits.language : 'en',
    name: sanitizeLine(edits.name ?? '', LISTING_NAME_CHARS),
    description: sanitizeLine(edits.description ?? '', LISTING_DESCRIPTION_CHARS),
    locales,
    about: edits.about !== null ? sanitizeMultiline(edits.about, LISTING_ABOUT_CHARS) : null,
    categories: Array.isArray(edits.categories)
      ? edits.categories
          .filter((c): c is string => typeof c === 'string' && CATEGORY_SLUG.test(c))
          .slice(0, LISTING_CATEGORIES_MAX)
      : null,
    notes: edits.notes !== null ? sanitizeMultiline(edits.notes, LISTING_NOTES_CHARS) : null,
    visibility: isPublishVisibility(edits.visibility) ? edits.visibility : null,
  }
}

function projectFlow(
  record: PublishFlowRecord<PublishPlan>,
  savedEdits: PublishDraftEdits | null = null,
): WirePublishFlow {
  const plan = record.plan
  const label = publishFlowSourceLabel(record, record.staged ? 'Archive' : '')
  return {
    flowId: record.id,
    staged: record.staged,
    label: record.staged ? sanitizeLine(label, 240) : shortenPathLabel(label),
    draftId: record.draftId,
    published: record.published,
    ask: plan?.ask ? projectAsk(plan.ask, plan) : null,
    problems: (plan?.problems ?? []).slice(0, 40).map(projectProblem),
    convertible: plan?.convertible ?? null,
    candidates: (plan?.candidates ?? []).slice(0, 60).map(projectCandidate),
    savedEdits: projectSavedEdits(savedEdits),
  }
}

function isPortRequestErrorLike(
  error: unknown,
): error is { code: string; message: string; data?: unknown; details?: unknown } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

interface ExtractedDomainFailure {
  code: string
  message: string
  problems: WirePublishProblem[]
  installUrl: string | null
  existingListing: string | null
  claim: { listing: string; handle: string; slug: string } | null
}

function extractDomainFailure(error: unknown): ExtractedDomainFailure | null {
  if (isPortRequestErrorLike(error)) {
    const rawData = isPlainObject(error.data)
      ? error.data
      : isPlainObject(error.details)
        ? error.details
        : null
    const rawProblems = Array.isArray(rawData?.problems)
      ? (rawData.problems as MarketProblem[])
      : []
    const code = sanitizeLine(error.code, 64) || 'request_failed'
    if (
      code === 'auth_required' ||
      code === 'operation_restricted' ||
      code === 'unsupported_version'
    ) {
      return null
    }
    const installUrl = sanitizeGithubUrl(rawData?.installUrl)
    const existingListing =
      typeof rawData?.listing === 'string' && LISTING_ID.test(rawData.listing)
        ? rawData.listing
        : null
    const rawClaim = isPlainObject(rawData?.claim) ? rawData.claim : null
    const claim =
      rawClaim &&
      typeof rawClaim.listing === 'string' &&
      LISTING_ID.test(rawClaim.listing) &&
      typeof rawClaim.handle === 'string' &&
      typeof rawClaim.slug === 'string'
        ? {
            listing: rawClaim.listing,
            handle: sanitizeLine(rawClaim.handle, 64),
            slug: sanitizeLine(rawClaim.slug, 64),
          }
        : null
    return {
      code,
      message: sanitizeLine(error.message, MAX_TEXT_SNIPPET_CHARS) || 'Request failed.',
      problems: rawProblems.slice(0, 40).map(projectProblem),
      installUrl,
      existingListing,
      claim,
    }
  }
  return null
}

function projectAccount(account: MarketAccount | null): WirePublishAccount | null {
  if (!account) return null
  const id = marketAccountIdentity(account)
  if (!id.signedIn) return null
  const displayName = sanitizeLine(
    account.name?.trim() || account.email.split('@')[0] || 'Account',
    80,
  )
  const initial = (id.initial ?? displayName.charAt(0).toUpperCase()) || '?'
  return { displayName, initial }
}

export class MarketPublish {
  private readonly flows = new Map<string, OwnedFlow>()
  private readonly localPaths = new Map<string, string>()
  private readonly originPaths = new Map<string, string>()
  private readonly draftPaths = new Map<string, string>()
  private readonly draftEditsById = new Map<string, PublishDraftEdits>()
  private readonly listingDescriptions = new Map<string, string>()
  private readonly heldVersions = new Map<string, Set<string>>()
  private readonly releaseLocalPaths = new Set<string>()
  private lastAccount: MarketAccount | null = null
  private closing = false
  private lastEmitAt = 0

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings,
  ) {}

  private requireCloud(): void {
    if (!this.ctx.cloud()) {
      throw new PreviewError('operation_restricted')
    }
  }

  private recordListingMeta(listing: MineListing): void {
    this.listingDescriptions.set(listing.id, listing.description)
    const held = new Set<string>()
    for (const version of listing.versions ?? []) {
      if (version.status === 'held') held.add(version.version)
    }
    if (held.size > 0) this.heldVersions.set(listing.id, held)
    else this.heldVersions.delete(listing.id)
  }

  private flowMap(): PublishFlowMap<PublishPlan> {
    const map: PublishFlowMap<PublishPlan> = {}
    for (const [id, owned] of this.flows) {
      map[id] = owned.record
    }
    return map
  }

  private syncFlowMap(
    nextMap: PublishFlowMap<PublishPlan>,
    defaultRowId: number,
    newReleaseLocalPath: string | null = null,
  ): void {
    for (const id of [...this.flows.keys()]) {
      if (!(id in nextMap)) this.flows.delete(id)
    }
    for (const [id, record] of Object.entries(nextMap)) {
      const existing = this.flows.get(id)
      this.flows.set(id, {
        rowId: existing?.rowId ?? defaultRowId,
        record,
        releaseLocalPath: existing ? existing.releaseLocalPath : newReleaseLocalPath,
      })
    }
  }

  private async discardStagingQuiet(folder: string | null | undefined): Promise<boolean> {
    if (!folder) return false
    try {
      await this.ctx.port.request('market.discardPublishStaging', { path: folder })
      return true
    } catch {
      return false
    }
  }

  private async releaseLocalQuiet(folder: string | null | undefined): Promise<boolean> {
    if (!folder) return false
    this.releaseLocalPaths.delete(folder)
    try {
      await this.ctx.port.request('market.releaseLocal', { path: folder })
      return true
    } catch {
      return false
    }
  }

  private async discardAllUnpublishedFlows(): Promise<void> {
    const discardTargets = new Set<string>()
    const releaseTargets = new Set<string>(this.releaseLocalPaths)
    for (const owned of this.flows.values()) {
      if (owned.record.staged && !owned.record.published) {
        discardTargets.add(owned.record.stagingRoot ?? owned.record.folder)
      }
      if (owned.releaseLocalPath) {
        releaseTargets.add(owned.releaseLocalPath)
      }
    }
    this.flows.clear()
    this.releaseLocalPaths.clear()
    await Promise.allSettled([
      ...[...discardTargets].map((dir) => this.discardStagingQuiet(dir)),
      ...[...releaseTargets].map((dir) => this.releaseLocalQuiet(dir)),
    ])
  }

  private async evictOldestFlowIfNeeded(): Promise<void> {
    if (this.flows.size < MAX_ACTIVE_FLOWS) return
    const oldest = this.flows.keys().next().value
    if (!oldest) return
    const owned = this.flows.get(oldest)
    const closed = closePublishFlowRecord(this.flowMap(), oldest, 'cancel')
    this.syncFlowMap(closed.flows, 0)
    await this.discardStagingQuiet(closed.discardFolder)
    if (owned?.releaseLocalPath) {
      await this.releaseLocalQuiet(owned.releaseLocalPath)
    }
  }

  private getOwnedFlow(rowId: number, flowId: string): OwnedFlow {
    const owned = this.flows.get(flowId)
    if (!owned || owned.rowId !== rowId) {
      throw new PreviewError('not_found')
    }
    return owned
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isPlainObject(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    switch (data.action) {
      case 'publish.overview': {
        assertAllowedKeys(data, OVERVIEW_KEYS)
        if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.overview', refresh: data.refresh === true }
      }
      case 'publish.setPublisher': {
        assertAllowedKeys(data, SET_PUBLISHER_KEYS)
        if (typeof data.handle !== 'string' || hasForbiddenControlChars(data.handle)) {
          throw new PreviewError('invalid_request')
        }
        const handle = data.handle.trim().toLowerCase()
        if (!HANDLE.test(handle)) throw new PreviewError('invalid_request')
        return { action: 'publish.setPublisher', handle }
      }
      case 'publish.updateListing': {
        assertAllowedKeys(data, UPDATE_LISTING_KEYS)
        if (typeof data.listingId !== 'string' || !LISTING_ID.test(data.listingId)) {
          throw new PreviewError('invalid_request')
        }
        const change: ListingChange = {}
        if (data.name !== undefined) {
          if (typeof data.name !== 'string' || hasForbiddenControlChars(data.name)) {
            throw new PreviewError('invalid_request')
          }
          const trimmed = data.name.trim()
          if (!trimmed || trimmed.length > LISTING_NAME_CHARS) {
            throw new PreviewError('invalid_request')
          }
          change.name = trimmed
        }
        if (data.description !== undefined) {
          if (typeof data.description !== 'string' || hasForbiddenControlChars(data.description)) {
            throw new PreviewError('invalid_request')
          }
          const kept = this.listingDescriptions.get(data.listingId) ?? null
          if (lineProblem(data.description, kept) !== null) {
            throw new PreviewError('invalid_request')
          }
          change.description = data.description.trim()
        }
        if (data.about !== undefined) {
          if (typeof data.about !== 'string' || hasForbiddenControlChars(data.about, true)) {
            throw new PreviewError('invalid_request')
          }
          if (data.about.length > LISTING_ABOUT_CHARS) {
            throw new PreviewError('text_too_long')
          }
          change.about = data.about
        }
        if (data.visibility !== undefined) {
          if (!isListingVisibility(data.visibility)) {
            throw new PreviewError('invalid_request')
          }
          change.visibility = data.visibility
        }
        if (data.language !== undefined) {
          change.language = parseLocaleCode(data.language)
        }
        if (data.locales !== undefined) {
          change.locales = data.locales === null ? null : parseLocalesMap(data.locales)
        }
        if (data.screenshots !== undefined) {
          if (
            !Array.isArray(data.screenshots) ||
            data.screenshots.length > LISTING_SCREENSHOTS.max
          ) {
            throw new PreviewError('invalid_request')
          }
          const cleanShots: string[] = []
          for (const sha of data.screenshots) {
            if (typeof sha !== 'string' || !SHA256_HEX_RE.test(sha)) {
              throw new PreviewError('invalid_request')
            }
            if (!cleanShots.includes(sha)) cleanShots.push(sha)
          }
          change.screenshots = cleanShots
        }
        Object.assign(change, parseOptionalMetadata(data, true))
        if (Object.keys(change).length === 0) throw new PreviewError('invalid_request')
        return {
          action: 'publish.updateListing',
          listingId: data.listingId,
          change,
        }
      }
      case 'publish.withdrawVersion': {
        assertAllowedKeys(data, WITHDRAW_VERSION_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          typeof data.version !== 'string' ||
          data.version.length === 0 ||
          data.version.length > MAX_VERSION_CHARS ||
          !VERSION.test(data.version) ||
          (data.confirmed !== undefined && typeof data.confirmed !== 'boolean')
        ) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'publish.withdrawVersion',
          listingId: data.listingId,
          version: data.version,
          confirmed: data.confirmed === true,
        }
      }
      case 'publish.deleteListing': {
        assertAllowedKeys(data, DELETE_LISTING_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          data.confirmed !== true
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.deleteListing', listingId: data.listingId }
      }
      case 'publish.versionFiles': {
        assertAllowedKeys(data, VERSION_FILES_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          typeof data.version !== 'string' ||
          data.version.length === 0 ||
          data.version.length > MAX_VERSION_CHARS ||
          hasForbiddenControlChars(data.version)
        ) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'publish.versionFiles',
          listingId: data.listingId,
          version: data.version,
        }
      }
      case 'publish.discardDraft': {
        assertAllowedKeys(data, DISCARD_DRAFT_KEYS)
        if (
          typeof data.draftId !== 'string' ||
          data.draftId.trim().length === 0 ||
          data.draftId.length > MAX_DRAFT_ID_CHARS ||
          hasForbiddenControlChars(data.draftId)
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.discardDraft', draftId: data.draftId.trim() }
      }
      case 'publish.saveDraftEdits': {
        assertAllowedKeys(data, SAVE_DRAFT_EDITS_KEYS)
        if (!isPublishFlowId(data.flowId)) throw new PreviewError('invalid_request')
        let notes: string | undefined
        if (data.notes !== undefined) {
          if (typeof data.notes !== 'string' || hasForbiddenControlChars(data.notes, true)) {
            throw new PreviewError('invalid_request')
          }
          if (data.notes.length > LISTING_NOTES_CHARS) throw new PreviewError('text_too_long')
          notes = data.notes
        }
        let visibility: PublishVisibility | undefined
        if (data.visibility !== undefined) {
          if (!isPublishVisibility(data.visibility)) throw new PreviewError('invalid_request')
          visibility = data.visibility
        }
        let name: string | undefined
        if (data.name !== undefined) {
          if (typeof data.name !== 'string' || hasForbiddenControlChars(data.name)) {
            throw new PreviewError('invalid_request')
          }
          if (data.name.length > LISTING_NAME_CHARS) throw new PreviewError('text_too_long')
          name = data.name
        }
        let description: string | undefined
        if (data.description !== undefined) {
          if (typeof data.description !== 'string' || hasForbiddenControlChars(data.description)) {
            throw new PreviewError('invalid_request')
          }
          if (data.description.length > LISTING_DESCRIPTION_CHARS) {
            throw new PreviewError('text_too_long')
          }
          description = data.description
        }
        let about: string | undefined
        if (data.about !== undefined) {
          if (typeof data.about !== 'string' || hasForbiddenControlChars(data.about, true)) {
            throw new PreviewError('invalid_request')
          }
          if (data.about.length > LISTING_ABOUT_CHARS) throw new PreviewError('text_too_long')
          about = data.about
        }
        let language: string | undefined
        if (data.language !== undefined) {
          language = parseLocaleCode(data.language)
        }
        let locales: Record<string, { name: string; description: string }> | undefined
        if (data.locales !== undefined) {
          const parsed = parseLocalesMap(data.locales)
          locales = Object.fromEntries(
            Object.entries(parsed).map(([code, each]) => [
              code,
              { name: each.name ?? '', description: each.description ?? '' },
            ]),
          )
        }
        let categories: string[] | undefined
        if (data.categories !== undefined) {
          const meta = parseOptionalMetadata({ categories: data.categories })
          categories = meta.categories
        }
        return {
          action: 'publish.saveDraftEdits',
          flowId: data.flowId,
          ...(notes !== undefined ? { notes } : {}),
          ...(visibility !== undefined ? { visibility } : {}),
          ...(name !== undefined ? { name } : {}),
          ...(description !== undefined ? { description } : {}),
          ...(about !== undefined ? { about } : {}),
          ...(language !== undefined ? { language } : {}),
          ...(locales !== undefined ? { locales } : {}),
          ...(categories !== undefined ? { categories } : {}),
        }
      }
      case 'publish.checkFolder': {
        assertAllowedKeys(data, CHECK_FOLDER_KEYS)
        if (data.releaseLocal !== undefined && typeof data.releaseLocal !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const releaseLocal = data.releaseLocal === true
        const sources = [
          data.path !== undefined,
          data.localKey !== undefined,
          data.draftId !== undefined,
          data.originListingId !== undefined,
        ].filter(Boolean).length
        if (sources !== 1) throw new PreviewError('invalid_request')
        if (data.path !== undefined) {
          if (
            typeof data.path !== 'string' ||
            data.path.trim().length === 0 ||
            data.path.length > MAX_PATH_CHARS ||
            hasForbiddenControlChars(data.path)
          ) {
            throw new PreviewError('invalid_path')
          }
          return {
            action: 'publish.checkFolder',
            path: data.path.trim(),
            ...(releaseLocal ? { releaseLocal: true } : {}),
          }
        }
        if (data.localKey !== undefined) {
          if (
            typeof data.localKey !== 'string' ||
            data.localKey.length === 0 ||
            data.localKey.length > MAX_LOCAL_KEY_CHARS ||
            hasForbiddenControlChars(data.localKey)
          ) {
            throw new PreviewError('invalid_request')
          }
          return { action: 'publish.checkFolder', localKey: data.localKey }
        }
        if (data.draftId !== undefined) {
          if (
            typeof data.draftId !== 'string' ||
            data.draftId.trim().length === 0 ||
            data.draftId.length > MAX_DRAFT_ID_CHARS ||
            hasForbiddenControlChars(data.draftId)
          ) {
            throw new PreviewError('invalid_request')
          }
          return { action: 'publish.checkFolder', draftId: data.draftId.trim() }
        }
        if (typeof data.originListingId !== 'string' || !LISTING_ID.test(data.originListingId)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.checkFolder', originListingId: data.originListingId }
      }
      case 'publish.checkGithub': {
        assertAllowedKeys(data, CHECK_GITHUB_KEYS)
        if (
          typeof data.url !== 'string' ||
          data.url.trim().length === 0 ||
          data.url.length > MAX_URL_CHARS ||
          hasForbiddenControlChars(data.url)
        ) {
          throw new PreviewError('invalid_request')
        }
        let subpath: string | undefined
        if (data.subpath !== undefined) {
          if (typeof data.subpath !== 'string' || !isSafeSubpath(data.subpath)) {
            throw new PreviewError('invalid_path')
          }
          subpath = data.subpath.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '')
        }
        let commit: string | undefined
        if (data.commit !== undefined) {
          if (typeof data.commit !== 'string' || !COMMIT_SHA_RE.test(data.commit.trim())) {
            throw new PreviewError('invalid_request')
          }
          commit = data.commit.trim()
        }
        let follow: SourceFollow | undefined
        if (data.follow !== undefined) {
          if (data.follow !== 'release' && data.follow !== 'branch') {
            throw new PreviewError('invalid_request')
          }
          follow = data.follow
        }
        return {
          action: 'publish.checkGithub',
          url: data.url.trim(),
          ...(subpath !== undefined ? { subpath } : {}),
          ...(commit !== undefined ? { commit } : {}),
          ...(follow !== undefined ? { follow } : {}),
        }
      }
      case 'publish.checkZip': {
        if (data.path !== undefined) {
          assertAllowedKeys(data, CHECK_ZIP_PATH_KEYS)
          if (
            typeof data.path !== 'string' ||
            data.path.length > MAX_PATH_CHARS ||
            hasForbiddenControlChars(data.path) ||
            !SAFE_FILE_NAME_RE.test(path.basename(data.path))
          ) {
            throw new PreviewError('invalid_path')
          }
          return { action: 'publish.checkZip', path: data.path }
        }
        assertAllowedKeys(data, CHECK_ZIP_KEYS)
        if (
          typeof data.fileName !== 'string' ||
          hasForbiddenControlChars(data.fileName) ||
          !SAFE_FILE_NAME_RE.test(data.fileName)
        ) {
          throw new PreviewError('invalid_path')
        }
        if (typeof data.dataBase64 !== 'string' || data.dataBase64.length === 0) {
          throw new PreviewError('invalid_request')
        }
        const cleaned = data.dataBase64.replace(/\s+/g, '')
        const maxBase64Len = Math.ceil((THEME_PACKAGE_MAX_BYTES / 3) * 4) + 8
        if (cleaned.length > maxBase64Len) {
          throw new PreviewError('text_too_long')
        }
        if (!BASE64_RE.test(cleaned)) {
          throw new PreviewError('invalid_request')
        }
        const byteSize =
          Math.floor((cleaned.length * 3) / 4) -
          (cleaned.endsWith('==') ? 2 : cleaned.endsWith('=') ? 1 : 0)
        if (byteSize <= 0 || byteSize > THEME_PACKAGE_MAX_BYTES) {
          throw new PreviewError('text_too_long')
        }
        return { action: 'publish.checkZip', fileName: data.fileName, dataBase64: cleaned }
      }
      case 'publish.releaseLocal': {
        assertAllowedKeys(data, RELEASE_LOCAL_KEYS)
        const hasFlow = data.flowId !== undefined
        const hasPath = data.path !== undefined
        if (hasFlow === hasPath) throw new PreviewError('invalid_request')
        if (hasFlow) {
          if (!isPublishFlowId(data.flowId)) throw new PreviewError('invalid_request')
          return { action: 'publish.releaseLocal', flowId: data.flowId }
        }
        if (
          typeof data.path !== 'string' ||
          data.path.trim().length === 0 ||
          data.path.length > MAX_PATH_CHARS ||
          hasForbiddenControlChars(data.path)
        ) {
          throw new PreviewError('invalid_path')
        }
        return { action: 'publish.releaseLocal', path: data.path.trim() }
      }
      case 'publish.pickCandidate': {
        assertAllowedKeys(data, PICK_CANDIDATE_KEYS)
        if (!isPublishFlowId(data.flowId)) throw new PreviewError('invalid_request')
        if (typeof data.subpath !== 'string' || !isSafeSubpath(data.subpath)) {
          throw new PreviewError('invalid_path')
        }
        return {
          action: 'publish.pickCandidate',
          flowId: data.flowId,
          subpath: data.subpath.replace(/\\/g, '/').replace(/^\/+|\/+$/g, ''),
        }
      }
      case 'publish.recheck': {
        assertAllowedKeys(data, RECHECK_KEYS)
        if (!isPublishFlowId(data.flowId)) throw new PreviewError('invalid_request')
        return { action: 'publish.recheck', flowId: data.flowId }
      }
      case 'publish.convert': {
        assertAllowedKeys(data, CONVERT_KEYS)
        const hasFlow = data.flowId !== undefined
        const hasListing = data.listingId !== undefined
        if (hasFlow === hasListing) throw new PreviewError('invalid_request')
        if (hasFlow) {
          if (!isPublishFlowId(data.flowId)) throw new PreviewError('invalid_request')
          return { action: 'publish.convert', flowId: data.flowId }
        }
        if (typeof data.listingId !== 'string' || !LISTING_ID.test(data.listingId)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.convert', listingId: data.listingId }
      }
      case 'publish.writeListing': {
        assertAllowedKeys(data, WRITE_LISTING_KEYS)
        if (!isPublishFlowId(data.flowId)) throw new PreviewError('invalid_request')
        if (
          typeof data.name !== 'string' ||
          hasForbiddenControlChars(data.name) ||
          typeof data.description !== 'string' ||
          hasForbiddenControlChars(data.description)
        ) {
          throw new PreviewError('invalid_request')
        }
        const name = data.name.trim()
        const description = data.description.trim()
        if (!name || name.length > LISTING_NAME_CHARS) throw new PreviewError('invalid_request')
        if (description.length > LISTING_DESCRIPTION_CHARS) {
          throw new PreviewError('text_too_long')
        }
        if (data.task === 'readme') {
          const language = parseLocaleCode(data.language)
          return {
            action: 'publish.writeListing',
            flowId: data.flowId,
            task: 'readme',
            name,
            description: description || name,
            language,
          }
        }
        if (data.task !== 'category') throw new PreviewError('invalid_request')
        let categories: string[]
        if (data.categories === undefined) {
          categories = [...CATEGORIES]
        } else {
          if (
            !Array.isArray(data.categories) ||
            data.categories.length === 0 ||
            data.categories.length > MAX_WRITE_CATEGORIES
          ) {
            throw new PreviewError('invalid_request')
          }
          categories = []
          for (const item of data.categories) {
            if (typeof item !== 'string' || !CATEGORY_SLUG.test(item.trim())) {
              throw new PreviewError('invalid_request')
            }
            const slug = item.trim()
            if (!categories.includes(slug)) categories.push(slug)
          }
        }
        return {
          action: 'publish.writeListing',
          flowId: data.flowId,
          task: 'category',
          name,
          description,
          categories,
        }
      }
      case 'publish.writeListingText': {
        assertAllowedKeys(data, WRITE_LISTING_TEXT_KEYS)
        if (typeof data.listingId !== 'string' || !LISTING_ID.test(data.listingId)) {
          throw new PreviewError('invalid_request')
        }
        const locale = parseLocaleCode(data.locale)
        const text: ListingTextWrite = {}
        if (data.confirm !== undefined) {
          if (data.confirm !== true) throw new PreviewError('invalid_request')
          text.confirm = true
        }
        if (data.name !== undefined) {
          if (typeof data.name !== 'string' || hasForbiddenControlChars(data.name)) {
            throw new PreviewError('invalid_request')
          }
          const trimmed = data.name.trim()
          if (!trimmed || trimmed.length > LISTING_NAME_CHARS) {
            throw new PreviewError('invalid_request')
          }
          text.name = trimmed
        }
        if (data.description !== undefined) {
          if (typeof data.description !== 'string' || hasForbiddenControlChars(data.description)) {
            throw new PreviewError('invalid_request')
          }
          if (lineProblem(data.description, null, LISTING_LINE_CHARS) !== null) {
            throw new PreviewError('invalid_request')
          }
          text.description = data.description.trim()
        }
        if (data.readme !== undefined) {
          if (data.readme === null) {
            text.readme = null
          } else {
            if (typeof data.readme !== 'string' || hasForbiddenControlChars(data.readme, true)) {
              throw new PreviewError('invalid_request')
            }
            if (data.readme.length > LISTING_ABOUT_CHARS) throw new PreviewError('text_too_long')
            text.readme = data.readme.trim() || null
          }
        }
        if (data.examples !== undefined) {
          if (data.examples === null) {
            text.examples = null
          } else {
            const meta = parseOptionalMetadata({ examples: data.examples })
            text.examples = meta.examples ?? []
          }
        }
        if (Object.keys(text).length === 0) throw new PreviewError('invalid_request')
        return {
          action: 'publish.writeListingText',
          listingId: data.listingId,
          locale,
          text,
        }
      }
      case 'publish.uploadScreenshot': {
        assertAllowedKeys(data, UPLOAD_SCREENSHOT_KEYS)
        if (typeof data.listingId !== 'string' || !LISTING_ID.test(data.listingId)) {
          throw new PreviewError('invalid_request')
        }
        const hasPath = data.filePath !== undefined
        const hasData = data.dataBase64 !== undefined
        if (hasPath === hasData) throw new PreviewError('invalid_request')
        if (hasPath) {
          if (
            typeof data.filePath !== 'string' ||
            data.filePath.trim().length === 0 ||
            data.filePath.length > MAX_PATH_CHARS ||
            hasForbiddenControlChars(data.filePath)
          ) {
            throw new PreviewError('invalid_path')
          }
          return {
            action: 'publish.uploadScreenshot',
            listingId: data.listingId,
            filePath: data.filePath.trim(),
          }
        }
        if (!MARKET_ICON_TYPES.includes(data.type as MarketIconType)) {
          throw new PreviewError('invalid_request')
        }
        if (typeof data.dataBase64 !== 'string' || data.dataBase64.length === 0) {
          throw new PreviewError('invalid_request')
        }
        const cleaned = data.dataBase64.replace(/\s+/g, '')
        const maxBase64Len = Math.ceil((LISTING_SCREENSHOTS.bytes / 3) * 4) + 8
        if (cleaned.length > maxBase64Len) throw new PreviewError('text_too_long')
        if (!BASE64_RE.test(cleaned)) throw new PreviewError('invalid_request')
        const raw = Buffer.from(cleaned, 'base64')
        if (raw.length === 0 || raw.length > LISTING_SCREENSHOTS.bytes) {
          throw new PreviewError('text_too_long')
        }
        const detected = detectScreenshotMime(raw)
        if (detected !== data.type) throw new PreviewError('invalid_request')
        return {
          action: 'publish.uploadScreenshot',
          listingId: data.listingId,
          type: data.type as MarketIconType,
          dataBase64: cleaned,
        }
      }
      case 'publish.getScreenshot': {
        assertAllowedKeys(data, GET_SCREENSHOT_KEYS)
        if (
          typeof data.url !== 'string' ||
          !SCREENSHOT_URL_RE.test(data.url) ||
          typeof data.sha256 !== 'string' ||
          !SHA256_HEX_RE.test(data.sha256) ||
          !MARKET_ICON_TYPES.includes(data.type as MarketIconType)
        ) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'publish.getScreenshot',
          url: data.url,
          sha256: data.sha256,
          type: data.type as MarketIconType,
        }
      }
      case 'publish.submit': {
        assertAllowedKeys(data, SUBMIT_KEYS)
        if (!isPublishFlowId(data.flowId) || data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        let visibility: PublishVisibility | undefined
        if (data.visibility !== undefined) {
          if (!isPublishVisibility(data.visibility)) {
            throw new PreviewError('invalid_request')
          }
          visibility = data.visibility
        }
        let notes: string | undefined
        if (data.notes !== undefined) {
          if (typeof data.notes !== 'string' || hasForbiddenControlChars(data.notes, true)) {
            throw new PreviewError('invalid_request')
          }
          if (data.notes.length > LISTING_NOTES_CHARS) {
            throw new PreviewError('text_too_long')
          }
          notes = data.notes
        }
        let handle: string | undefined
        if (data.handle !== undefined) {
          if (typeof data.handle !== 'string' || hasForbiddenControlChars(data.handle)) {
            throw new PreviewError('invalid_request')
          }
          const h = data.handle.trim().toLowerCase()
          if (!HANDLE.test(h)) throw new PreviewError('invalid_request')
          handle = h
        }
        const listing: PublishListingText = {}
        if (data.name !== undefined) {
          if (typeof data.name !== 'string' || hasForbiddenControlChars(data.name)) {
            throw new PreviewError('invalid_request')
          }
          const trimmed = data.name.trim()
          if (!trimmed || trimmed.length > LISTING_NAME_CHARS) {
            throw new PreviewError('invalid_request')
          }
          listing.name = trimmed
        }
        if (data.description !== undefined) {
          if (typeof data.description !== 'string' || hasForbiddenControlChars(data.description)) {
            throw new PreviewError('invalid_request')
          }
          if (lineProblem(data.description, null, LISTING_LINE_CHARS) !== null) {
            throw new PreviewError('invalid_request')
          }
          listing.description = data.description.trim()
        }
        if (data.about !== undefined) {
          if (typeof data.about !== 'string' || hasForbiddenControlChars(data.about, true)) {
            throw new PreviewError('invalid_request')
          }
          if (data.about.length > LISTING_ABOUT_CHARS) {
            throw new PreviewError('text_too_long')
          }
          listing.about = data.about
        }
        if (data.language !== undefined) {
          listing.language = parseLocaleCode(data.language)
        }
        if (data.locales !== undefined) {
          const parsedLocales = parseLocalesMap(data.locales)
          if (Object.keys(parsedLocales).length > 0) listing.locales = parsedLocales
        }
        const meta = parseOptionalMetadata(data, false)
        if (meta.category !== undefined) listing.category = meta.category
        if (meta.categories !== undefined) listing.categories = meta.categories
        if (typeof meta.homepage === 'string') listing.homepage = meta.homepage
        if (typeof meta.license === 'string') listing.license = meta.license
        if (meta.examples !== undefined) listing.examples = meta.examples
        return {
          action: 'publish.submit',
          flowId: data.flowId,
          ...(visibility !== undefined ? { visibility } : {}),
          ...(notes !== undefined ? { notes } : {}),
          ...(handle !== undefined ? { handle } : {}),
          listing,
        }
      }
      case 'publish.closeFlow': {
        assertAllowedKeys(data, CLOSE_FLOW_KEYS)
        if (!isPublishFlowId(data.flowId)) throw new PreviewError('invalid_request')
        const reason = data.reason ?? 'cancel'
        if (reason !== 'cancel' && reason !== 'discard' && reason !== 'complete') {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.closeFlow', flowId: data.flowId, reason }
      }
      case 'publish.createSourceDraft': {
        assertAllowedKeys(data, CREATE_SOURCE_DRAFT_KEYS)
        if (typeof data.listingId !== 'string' || !LISTING_ID.test(data.listingId)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.createSourceDraft', listingId: data.listingId }
      }
      case 'publish.checkSourceDraft': {
        assertAllowedKeys(data, CHECK_SOURCE_DRAFT_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          typeof data.draftId !== 'string' ||
          data.draftId.trim().length === 0 ||
          data.draftId.length > MAX_DRAFT_ID_CHARS ||
          hasForbiddenControlChars(data.draftId)
        ) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'publish.checkSourceDraft',
          listingId: data.listingId,
          draftId: data.draftId.trim(),
        }
      }
      case 'publish.dismissSourceDraft': {
        assertAllowedKeys(data, DISMISS_SOURCE_DRAFT_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          typeof data.draftId !== 'string' ||
          data.draftId.trim().length === 0 ||
          data.draftId.length > MAX_DRAFT_ID_CHARS ||
          hasForbiddenControlChars(data.draftId)
        ) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'publish.dismissSourceDraft',
          listingId: data.listingId,
          draftId: data.draftId.trim(),
        }
      }
      case 'publish.unpinField': {
        assertAllowedKeys(data, UNPIN_FIELD_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          typeof data.path !== 'string' ||
          !PIN_PATH.test(data.path)
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.unpinField', listingId: data.listingId, path: data.path }
      }
      case 'publish.githubAccess': {
        assertAllowedKeys(data, GITHUB_ACCESS_KEYS)
        if (typeof data.repository !== 'string' || !GITHUB_REPO_RE.test(data.repository.trim())) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.githubAccess', repository: data.repository.trim() }
      }
      case 'publish.claimListing': {
        assertAllowedKeys(data, CLAIM_LISTING_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          (data.confirmed !== undefined && data.confirmed !== true)
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.claimListing', listingId: data.listingId }
      }
      case 'publish.report': {
        assertAllowedKeys(data, REPORT_KEYS)
        if (
          typeof data.listingId !== 'string' ||
          !LISTING_ID.test(data.listingId) ||
          !isPluginReportCategory(data.category) ||
          typeof data.message !== 'string' ||
          hasForbiddenControlChars(data.message, true)
        ) {
          throw new PreviewError('invalid_request')
        }
        const trimmed = data.message.trim()
        if (!trimmed) throw new PreviewError('empty_text')
        if (trimmed.length > PLUGIN_REPORT_REASON_CHARS) {
          throw new PreviewError('text_too_long')
        }
        return {
          action: 'publish.report',
          listingId: data.listingId,
          category: data.category,
          message: trimmed,
        }
      }
      case 'publish.pluginReportInfo': {
        assertAllowedKeys(data, PLUGIN_REPORT_INFO_KEYS)
        if (typeof data.pluginId !== 'string' || !PLUGIN_ID.test(data.pluginId)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'publish.pluginReportInfo', pluginId: data.pluginId }
      }
      case 'publish.reportPlugin': {
        assertAllowedKeys(data, REPORT_PLUGIN_KEYS)
        if (
          typeof data.pluginId !== 'string' ||
          !PLUGIN_ID.test(data.pluginId) ||
          !isPluginReportCategory(data.category) ||
          typeof data.reason !== 'string' ||
          hasForbiddenControlChars(data.reason, true)
        ) {
          throw new PreviewError('invalid_request')
        }
        const reason = data.reason.trim()
        if (!reason) throw new PreviewError('empty_text')
        if (reason.length > PLUGIN_REPORT_REASON_CHARS) {
          throw new PreviewError('text_too_long')
        }
        if (data.attachActivity !== undefined && typeof data.attachActivity !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const attachActivity = data.attachActivity === true
        let activity: PluginReportEntry[] | undefined
        if (data.activity !== undefined) {
          const parsed = reportEntriesOf(data.activity)
          if (parsed === null) throw new PreviewError('invalid_request')
          activity = parsed
        }
        return {
          action: 'publish.reportPlugin',
          pluginId: data.pluginId,
          category: data.category,
          reason,
          attachActivity,
          ...(activity !== undefined ? { activity } : {}),
        }
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }

  private async collectLocalCandidates(
    listings: readonly MineListing[],
    origins: Record<string, { path: string }>,
  ): Promise<WireLocalPublishable[]> {
    this.localPaths.clear()
    const locale = this.ctx.locale()
    const [pluginsRes, workflowsRes] = await Promise.allSettled([
      this.ctx.port.request('plugins.list', undefined),
      this.ctx.port.request('workflows.list', undefined),
    ])

    const findListed = (kind: PublishKind, slug: string, targetPath: string): MineListing | null =>
      listings.find((listing) => {
        const origin = origins[listing.id]
        return (
          listing.kind === kind &&
          ((origin && samePath(origin.path, targetPath)) || (slug && listing.slug === slug))
        )
      }) ?? null

    const out: WireLocalPublishable[] = []
    const addCandidate = (
      key: string,
      kind: PublishKind,
      name: string,
      slug: string,
      targetPath: string,
    ): void => {
      if (out.length >= MAX_LOCAL_CANDIDATES) return
      if (!targetPath || hasForbiddenControlChars(targetPath)) return
      const cleanName = sanitizeLine(name, LISTING_NAME_CHARS)
      if (!cleanName) return
      this.localPaths.set(key, targetPath)
      const listed = findListed(kind, slug, targetPath)
      out.push({
        key,
        kind,
        name: cleanName,
        label: shortenPathLabel(targetPath),
        listedId: listed?.id ?? null,
        listedVisibility: listed ? listed.visibility : null,
        listedVersion: listed?.current ?? null,
      })
    }

    if (pluginsRes.status === 'fulfilled' && Array.isArray(pluginsRes.value?.plugins)) {
      for (const plugin of pluginsRes.value.plugins as InstalledKettuPlugin[]) {
        if (plugin?.source?.kind !== 'local' || typeof plugin.source.path !== 'string') continue
        const contents = plugin.contents as {
          name: string
          title?: string | PluginTexts
          titles?: PluginTexts
        }
        const rawTitle = contents.title
        const title =
          typeof rawTitle === 'string'
            ? contents.titles
              ? pluginText(contents.titles, rawTitle, locale)
              : rawTitle
            : rawTitle && typeof rawTitle === 'object'
              ? pluginText(rawTitle, contents.name, locale)
              : contents.name
        addCandidate(
          `plugin:${sanitizeLine(plugin.id, 120)}`,
          'agent-plugin',
          title || contents.name,
          contents.name,
          plugin.source.path,
        )
      }
    }

    const skills = this.settings?.snapshot?.()?.marketplace?.skills ?? []
    for (const skill of skills) {
      if (skill.source !== 'local' || !skill.origin) continue
      addCandidate(
        `skill:${sanitizeLine(skill.id, 120)}`,
        'skill',
        skillTitle(skill),
        toHandle(skill.name),
        skill.origin,
      )
    }

    if (workflowsRes.status === 'fulfilled' && Array.isArray(workflowsRes.value)) {
      for (const entry of workflowsRes.value as WireWorkflowEntry[]) {
        if (!entry?.file) continue
        if (
          entry.origin?.kind === 'community' ||
          entry.origin?.kind === 'plugin' ||
          entry.origin?.kind === 'github'
        ) {
          continue
        }
        const folder = parentFolderOf(entry.file)
        if (!folder) continue
        const name = entry.workflow?.name || entry.name || entry.id
        addCandidate(
          `workflow:${sanitizeLine(entry.id, 120)}`,
          'workflow',
          name,
          toHandle(name),
          folder,
        )
      }
    }

    return out
  }

  private async loadOverview(): Promise<WirePublishOverview> {
    const cloudEnabled = this.ctx.cloud()
    if (!cloudEnabled) {
      this.lastAccount = null
      this.originPaths.clear()
      this.draftPaths.clear()
      this.draftEditsById.clear()
      this.listingDescriptions.clear()
      this.heldVersions.clear()
      this.localPaths.clear()
      await this.discardAllUnpublishedFlows()
      return {
        action: 'publish.overview',
        cloudEnabled: false,
        account: null,
        publisher: null,
        storage: null,
        listings: [],
        drafts: [],
        localCandidates: [],
        error: null,
      }
    }

    const { account } = await this.ctx.port.request('market.account', undefined)
    if (!account) {
      this.lastAccount = null
      this.originPaths.clear()
      this.draftPaths.clear()
      this.draftEditsById.clear()
      this.listingDescriptions.clear()
      this.heldVersions.clear()
      this.localPaths.clear()
      await this.discardAllUnpublishedFlows()
      return {
        action: 'publish.overview',
        cloudEnabled: true,
        account: null,
        publisher: null,
        storage: null,
        listings: [],
        drafts: [],
        localCandidates: [],
        error: null,
      }
    }

    if (this.lastAccount && !sameMarketAccount(this.lastAccount, account)) {
      await this.discardAllUnpublishedFlows()
    }
    this.lastAccount = account

    const published: MarketPublished = await this.ctx.port.request('market.published', undefined)
    const rawListings = (published.mine?.listings ?? []).filter(
      (listing) => listing.kind === 'plugin' || isDesktopMarketKind(listing.kind),
    )
    const origins = published.origins ?? {}
    this.originPaths.clear()
    this.listingDescriptions.clear()
    this.heldVersions.clear()
    for (const listing of rawListings.slice(0, MAX_LISTINGS)) {
      const originPath = origins[listing.id]?.path
      if (originPath) this.originPaths.set(listing.id, originPath)
      this.recordListingMeta(listing)
    }

    // Filter out spent drafts that only held edits already saved to their listing (upstream parity).
    this.draftPaths.clear()
    this.draftEditsById.clear()
    const activeDrafts = (published.drafts ?? [])
      .filter(
        (draft) => isDesktopMarketKind(draft.manifest.kind) && !isSpentDraft(draft, published.mine),
      )
      .slice(0, MAX_DRAFTS)
    for (const draft of activeDrafts) {
      if (draft.id && draft.path) this.draftPaths.set(draft.id, draft.path)
      if (draft.id && draft.edits) this.draftEditsById.set(draft.id, draft.edits)
    }

    const localCandidates = await this.collectLocalCandidates(rawListings, origins)
    const listings = rawListings
      .slice(0, MAX_LISTINGS)
      .map((listing) => projectListing(listing, origins[listing.id]?.path ?? null))
    const drafts = activeDrafts.map(projectDraft)

    return {
      action: 'publish.overview',
      cloudEnabled: true,
      account: projectAccount(published.account ?? account),
      publisher: published.mine?.publisher
        ? {
            handle: sanitizeLine(published.mine.publisher.handle, 64),
            since: sanitizeLine(published.mine.publisher.since, 64),
          }
        : null,
      storage: published.mine?.storage
        ? {
            bytes: Math.max(0, Math.floor(published.mine.storage.bytes)),
            limit: Math.max(0, Math.floor(published.mine.storage.limit)),
          }
        : null,
      listings,
      drafts,
      localCandidates,
      error: published.error ? sanitizeLine(published.error, MAX_TEXT_SNIPPET_CHARS) : null,
    }
  }

  private async resolveCheckFolderSource(req: {
    path?: string
    localKey?: string
    draftId?: string
    originListingId?: string
  }): Promise<{ folder: string; draftId: string | null }> {
    if (req.path) {
      return { folder: req.path, draftId: null }
    }
    if (req.localKey) {
      const found = this.localPaths.get(req.localKey)
      if (!found) throw new PreviewError('not_found')
      return { folder: found, draftId: null }
    }
    if (req.draftId) {
      let found = this.draftPaths.get(req.draftId)
      if (!found) {
        const res = await this.ctx.port.request('market.publishDrafts', undefined)
        for (const draft of res?.drafts ?? []) {
          if (!isDesktopMarketKind(draft.manifest.kind)) continue
          if (draft.id && draft.path) this.draftPaths.set(draft.id, draft.path)
          if (draft.id && draft.edits) this.draftEditsById.set(draft.id, draft.edits)
        }
        found = this.draftPaths.get(req.draftId)
      }
      if (!found) throw new PreviewError('not_found')
      return { folder: found, draftId: req.draftId }
    }
    if (req.originListingId) {
      const found = this.originPaths.get(req.originListingId)
      if (!found) throw new PreviewError('not_found')
      return { folder: found, draftId: null }
    }
    throw new PreviewError('invalid_request')
  }

  private async handleCheckFolder(
    rowId: number,
    req: {
      path?: string
      localKey?: string
      draftId?: string
      originListingId?: string
      releaseLocal?: boolean
    },
  ): Promise<unknown> {
    this.requireCloud()
    const { folder, draftId } = await this.resolveCheckFolderSource(req)
    const releaseLocalPath = req.releaseLocal === true ? folder : null
    if (releaseLocalPath) this.releaseLocalPaths.add(releaseLocalPath)
    await this.evictOldestFlowIfNeeded()

    let plan: PublishPlan
    try {
      plan = supportedPlan(
        await this.ctx.port.request('market.checkFolder', {
          path: folder,
          ...(draftId ? { draftId } : {}),
        }),
      )
    } catch (error) {
      if (releaseLocalPath) await this.releaseLocalQuiet(releaseLocalPath)
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.checkFolder',
          ok: false,
          errorCode: domain.code,
          message: domain.message,
          problems: domain.problems,
        }
      }
      throw error
    }

    if (this.closing) {
      await this.discardStagingQuiet(plan.stagedPath)
      if (releaseLocalPath) await this.releaseLocalQuiet(releaseLocalPath)
      throw new PreviewError('request_failed')
    }

    const keep =
      Boolean(plan.ask) ||
      Boolean(plan.convertible) ||
      Boolean(plan.candidates && plan.candidates.length > 0)
    if (!keep) {
      await this.discardStagingQuiet(plan.stagedPath)
      if (releaseLocalPath) await this.releaseLocalQuiet(releaseLocalPath)
      return {
        action: 'publish.checkFolder',
        ok: false,
        errorCode: 'not_publishable',
        message: sanitizeLine(
          startReviewFailureMessage(plan, 'Nothing publishable was found in this folder.'),
          MAX_TEXT_SNIPPET_CHARS,
        ),
        problems: (plan.problems ?? []).slice(0, 40).map(projectProblem),
      }
    }

    const flowId = nextFlowId()
    const staged = Boolean(plan.stagedPath)
    const created = createPublishFlow(this.flowMap(), flowId, {
      folder: plan.stagedPath ?? folder,
      staged,
      stagingRoot: staged ? (plan.stagedPath ?? null) : null,
      label: plan.sourceLabel ?? shortenPathLabel(folder),
      draftId,
      plan,
    })
    this.syncFlowMap(created.flows, rowId, releaseLocalPath)
    const savedEdits = draftId ? (this.draftEditsById.get(draftId) ?? null) : null
    return {
      action: 'publish.checkFolder',
      ok: true,
      flow: projectFlow(created.flow, savedEdits),
    }
  }

  private async handleCheckGithub(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'publish.checkGithub' }>,
  ): Promise<unknown> {
    this.requireCloud()
    await this.evictOldestFlowIfNeeded()

    let plan: PublishPlan
    try {
      plan = supportedPlan(
        await this.ctx.port.request('market.checkGithubPublish', {
          url: req.url,
          ...(req.subpath !== undefined ? { subpath: req.subpath } : {}),
          ...(req.commit !== undefined ? { commit: req.commit } : {}),
          ...(req.follow !== undefined ? { follow: req.follow } : {}),
        }),
      )
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.checkGithub',
          mode: 'failed',
          errorCode: domain.code,
          message: domain.message,
          problems: domain.problems,
        }
      }
      throw error
    }

    if (this.closing) {
      await this.discardStagingQuiet(plan.stagedPath)
      throw new PreviewError('request_failed')
    }

    const classified = classifySheetPlan(plan)
    if (classified.kind === 'review') {
      const flowId = nextFlowId()
      const created = createPublishFlow(this.flowMap(), flowId, classified.init)
      this.syncFlowMap(created.flows, rowId)
      return {
        action: 'publish.checkGithub',
        mode: 'review',
        flow: projectFlow(created.flow),
      }
    }
    if (classified.kind === 'github-candidates') {
      return {
        action: 'publish.checkGithub',
        mode: 'candidates',
        source: sanitizeLine(classified.source, 160),
        url: sanitizeLine(req.url, MAX_URL_CHARS),
        canonicalUrl: plan.github?.canonicalUrl
          ? sanitizeLine(plan.github.canonicalUrl, MAX_URL_CHARS)
          : null,
        commit: plan.github?.commit ? sanitizeLine(plan.github.commit, 64) : null,
        tag: plan.github?.tag ? sanitizeLine(plan.github.tag, 64) : null,
        follow:
          plan.github?.follow === 'release' || plan.github?.follow === 'branch'
            ? plan.github.follow
            : null,
        candidates: (classified.items as PublishCandidate[]).slice(0, 60).map(projectCandidate),
      }
    }
    await this.discardStagingQuiet(classified.discardFolder)
    return {
      action: 'publish.checkGithub',
      mode: 'failed',
      errorCode: 'not_publishable',
      message: sanitizeLine(
        startReviewFailureMessage(plan, 'Nothing publishable was found in this repository.'),
        MAX_TEXT_SNIPPET_CHARS,
      ),
      problems: (plan.problems ?? []).slice(0, 40).map(projectProblem),
    }
  }

  private async handleCheckZip(
    rowId: number,
    fileName: string,
    dataBase64: string,
  ): Promise<unknown> {
    this.requireCloud()
    await this.evictOldestFlowIfNeeded()

    let plan: PublishPlan
    try {
      plan = supportedPlan(
        await this.ctx.port.request('market.checkZipPublish', {
          fileName,
          dataBase64,
        }),
      )
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.checkZip',
          mode: 'failed',
          errorCode: domain.code,
          message: domain.message,
          problems: domain.problems,
        }
      }
      throw error
    }

    if (this.closing) {
      await this.discardStagingQuiet(plan.stagedPath)
      throw new PreviewError('request_failed')
    }

    const classified = classifySheetPlan(plan)
    if (classified.kind === 'review') {
      const flowId = nextFlowId()
      const created = createPublishFlow(this.flowMap(), flowId, classified.init)
      this.syncFlowMap(created.flows, rowId)
      return {
        action: 'publish.checkZip',
        mode: 'review',
        flow: projectFlow(created.flow),
      }
    }
    if (classified.kind === 'failed') {
      await this.discardStagingQuiet(classified.discardFolder)
    } else {
      await this.discardStagingQuiet(plan.stagedPath)
    }
    return {
      action: 'publish.checkZip',
      mode: 'failed',
      errorCode: 'not_publishable',
      message: sanitizeLine(
        startReviewFailureMessage(plan, 'Nothing publishable was found in this archive.'),
        MAX_TEXT_SNIPPET_CHARS,
      ),
      problems: (plan.problems ?? []).slice(0, 40).map(projectProblem),
    }
  }

  private async handleCheckSourceDraft(
    rowId: number,
    listingId: string,
    draftId: string,
  ): Promise<unknown> {
    this.requireCloud()
    await this.evictOldestFlowIfNeeded()

    let plan: PublishPlan
    try {
      plan = supportedPlan(
        await this.ctx.port.request('market.checkSourceDraft', {
          id: listingId,
          draft: draftId,
        }),
      )
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.checkSourceDraft',
          mode: 'failed',
          errorCode: domain.code,
          message: domain.message,
          problems: domain.problems,
        }
      }
      throw error
    }

    if (this.closing) {
      await this.discardStagingQuiet(plan.stagedPath)
      throw new PreviewError('request_failed')
    }

    const classified = classifySheetPlan(plan)
    if (classified.kind === 'review') {
      const flowId = nextFlowId()
      const created = createPublishFlow(this.flowMap(), flowId, classified.init)
      this.syncFlowMap(created.flows, rowId)
      return {
        action: 'publish.checkSourceDraft',
        mode: 'review',
        flow: projectFlow(created.flow),
      }
    }
    if (classified.kind === 'failed') {
      await this.discardStagingQuiet(classified.discardFolder)
    } else {
      await this.discardStagingQuiet(plan.stagedPath)
    }
    return {
      action: 'publish.checkSourceDraft',
      mode: 'failed',
      errorCode: 'not_publishable',
      message: sanitizeLine(
        startReviewFailureMessage(plan, 'Nothing publishable was found in this source draft.'),
        MAX_TEXT_SNIPPET_CHARS,
      ),
      problems: (plan.problems ?? []).slice(0, 40).map(projectProblem),
    }
  }

  private async handlePickCandidate(
    rowId: number,
    flowId: string,
    subpath: string,
  ): Promise<unknown> {
    this.requireCloud()
    const owned = this.getOwnedFlow(rowId, flowId)
    if (owned.record.published) throw new PreviewError('conflict')
    const candidates = owned.record.plan?.candidates ?? []
    const matched = candidates.find(
      (c) => c.subpath.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '') === subpath,
    )
    if (!matched) throw new PreviewError('not_found')

    const baseRoot = owned.record.stagingRoot ?? owned.record.folder
    const targetPath = matched.path
      ? path.resolve(matched.path)
      : path.resolve(owned.record.folder, ...subpath.split('/').filter(Boolean))
    if (!isInsideFolder(baseRoot, targetPath)) {
      throw new PreviewError('invalid_path')
    }

    const pickedFlows = pickPublishFlowCandidate(this.flowMap(), flowId, {
      path: targetPath,
      subpath,
      localLabel: owned.record.staged ? null : shortenPathLabel(targetPath),
    })
    this.syncFlowMap(pickedFlows, rowId)

    const plan = supportedPlan(
      await this.ctx.port.request('market.checkFolder', {
        path: targetPath,
        ...(owned.record.draftId ? { draftId: owned.record.draftId } : {}),
      }),
    )
    const adopted = adoptPublishFlowPlan(this.flowMap(), flowId, plan)
    this.syncFlowMap(adopted.flows, rowId)
    await this.discardStagingQuiet(adopted.discardFolder)
    const updated = this.getOwnedFlow(rowId, flowId)
    return {
      action: 'publish.pickCandidate',
      flow: projectFlow(updated.record),
    }
  }

  private async handleRecheck(rowId: number, flowId: string): Promise<unknown> {
    this.requireCloud()
    const owned = this.getOwnedFlow(rowId, flowId)
    if (owned.record.published) throw new PreviewError('conflict')

    const plan = supportedPlan(
      await this.ctx.port.request('market.checkFolder', {
        path: owned.record.folder,
        ...(owned.record.draftId ? { draftId: owned.record.draftId } : {}),
      }),
    )
    const adopted = adoptPublishFlowPlan(this.flowMap(), flowId, plan)
    this.syncFlowMap(adopted.flows, rowId)
    await this.discardStagingQuiet(adopted.discardFolder)
    const updated = this.getOwnedFlow(rowId, flowId)
    return {
      action: 'publish.recheck',
      flow: projectFlow(updated.record),
    }
  }

  private async handleConvert(
    rowId: number,
    req: { flowId?: string; listingId?: string },
  ): Promise<unknown> {
    this.requireCloud()
    if (req.flowId) {
      const owned = this.getOwnedFlow(rowId, req.flowId)
      if (owned.record.published) throw new PreviewError('conflict')
      const converted: PluginConverted = await this.ctx.port.request('market.convertFolder', {
        path: owned.record.folder,
      })
      const adopted = adoptConvertedPublishFlow(
        this.flowMap(),
        req.flowId,
        converted.path,
        shortenPathLabel(converted.path),
        converted.staged === true,
      )
      this.syncFlowMap(adopted.flows, rowId)
      await this.discardStagingQuiet(adopted.discardFolder)

      const updatedOwned = this.getOwnedFlow(rowId, req.flowId)
      const plan = supportedPlan(
        await this.ctx.port.request('market.checkFolder', {
          path: updatedOwned.record.folder,
        }),
      )
      const withPlan = adoptPublishFlowPlan(this.flowMap(), req.flowId, plan)
      this.syncFlowMap(withPlan.flows, rowId)
      await this.discardStagingQuiet(withPlan.discardFolder)

      const finalFlow = this.getOwnedFlow(rowId, req.flowId)
      return {
        action: 'publish.convert',
        flow: projectFlow(finalFlow.record),
        conversion: projectConversion(converted.conversion),
      }
    }

    if (req.listingId) {
      await this.evictOldestFlowIfNeeded()
      const converted: PluginConverted = await this.ctx.port.request('market.convertListing', {
        id: req.listingId,
      })
      if (this.closing) {
        if (converted.staged === true) await this.discardStagingQuiet(converted.path)
        throw new PreviewError('request_failed')
      }
      let plan: PublishPlan
      try {
        plan = supportedPlan(
          await this.ctx.port.request('market.checkFolder', {
            path: converted.path,
          }),
        )
      } catch (error) {
        if (converted.staged === true) await this.discardStagingQuiet(converted.path)
        throw error
      }
      if (this.closing) {
        await this.discardStagingQuiet(
          plan.stagedPath ?? (converted.staged ? converted.path : null),
        )
        throw new PreviewError('request_failed')
      }
      const flowId = nextFlowId()
      const staged = converted.staged === true || Boolean(plan.stagedPath)
      const created = createPublishFlow(this.flowMap(), flowId, {
        folder: plan.stagedPath ?? converted.path,
        staged,
        stagingRoot: staged ? (plan.stagedPath ?? converted.path) : null,
        label: converted.name || shortenPathLabel(converted.path),
        plan,
      })
      this.syncFlowMap(created.flows, rowId)
      return {
        action: 'publish.convert',
        flow: projectFlow(created.flow),
        conversion: projectConversion(converted.conversion),
      }
    }

    throw new PreviewError('invalid_request')
  }

  private async handleSaveDraftEdits(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'publish.saveDraftEdits' }>,
  ): Promise<unknown> {
    this.requireCloud()
    const owned = this.getOwnedFlow(rowId, req.flowId)
    if (owned.record.published || owned.record.staged) {
      return { action: 'publish.saveDraftEdits', saved: false }
    }
    const ask = owned.record.plan?.ask
    if (!ask || ask.item.kind === 'plugin') {
      return { action: 'publish.saveDraftEdits', saved: false }
    }
    const name = req.name?.trim() || ask.item.name
    const description = req.description?.trim() || ask.item.description
    const language =
      req.language ??
      owned.record.plan?.listing?.language ??
      guessListingLanguage(`${name} ${description}`) ??
      'en'
    const draft = await this.ctx.port.request('market.saveDraftEdits', {
      path: owned.record.folder,
      listingId: ask.listingId,
      manifest: {
        slug: ask.item.slug,
        name,
        kind: ask.item.kind,
        description,
        version: ask.version ?? '1.0.0',
      },
      edits: {
        language,
        name,
        description,
        locales: req.locales ?? {},
        about: req.about ?? null,
        categories: req.categories ?? null,
        notes: req.notes ?? null,
        visibility: req.visibility ?? null,
        updatedAt: Date.now(),
      },
    })
    if (draft?.id && draft?.path) this.draftPaths.set(draft.id, draft.path)
    if (draft?.id && draft?.edits) this.draftEditsById.set(draft.id, draft.edits)
    return {
      action: 'publish.saveDraftEdits',
      saved: true,
      draft: draft ? projectDraft(draft) : null,
    }
  }

  private async handleWriteListing(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'publish.writeListing' }>,
  ): Promise<unknown> {
    this.requireCloud()
    const owned = this.getOwnedFlow(rowId, req.flowId)
    if (owned.record.published) throw new PreviewError('conflict')
    try {
      if (req.task === 'category') {
        const written = await this.ctx.port.request('market.writeListing', {
          task: 'category',
          path: owned.record.folder,
          name: req.name,
          description: req.description,
          categories: req.categories,
        })
        const category =
          written?.category &&
          CATEGORY_SLUG.test(written.category) &&
          req.categories.includes(written.category)
            ? written.category
            : null
        return {
          action: 'publish.writeListing',
          ok: true,
          flowId: req.flowId,
          task: 'category',
          category,
        }
      }
      const written = await this.ctx.port.request('market.writeListing', {
        task: 'readme',
        path: owned.record.folder,
        name: req.name,
        description: req.description,
        language: req.language,
      })
      const readme = written?.readme ? sanitizeMultiline(written.readme, LISTING_ABOUT_CHARS) : null
      return {
        action: 'publish.writeListing',
        ok: true,
        flowId: req.flowId,
        task: 'readme',
        language: req.language,
        readme,
      }
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.writeListing',
          ok: false,
          flowId: req.flowId,
          task: req.task,
          errorCode: domain.code,
          message: domain.message,
        }
      }
      throw error
    }
  }

  private async handleWriteListingText(
    req: Extract<ParsedRequest, { action: 'publish.writeListingText' }>,
  ): Promise<unknown> {
    this.requireCloud()
    try {
      const updated = await this.ctx.port.request('market.writeListingText', {
        id: req.listingId,
        locale: req.locale,
        text: req.text,
      })
      this.listingDescriptions.set(updated.id, updated.description)
      return {
        action: 'publish.writeListingText',
        ok: true,
        listing: projectListing(updated, this.originPaths.get(updated.id) ?? null),
      }
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.writeListingText',
          ok: false,
          errorCode: domain.code,
          message: domain.message,
        }
      }
      throw error
    }
  }

  private async handleUploadScreenshot(
    req: Extract<ParsedRequest, { action: 'publish.uploadScreenshot' }>,
  ): Promise<unknown> {
    this.requireCloud()
    let type: MarketIconType
    let dataBase64: string
    if (req.filePath) {
      const info = await lstat(req.filePath).catch(() => null)
      if (!info || !info.isFile()) throw new PreviewError('invalid_path')
      if (info.size <= 0 || info.size > LISTING_SCREENSHOTS.bytes) {
        throw new PreviewError('text_too_long')
      }
      const bytes = await readFile(req.filePath).catch(() => {
        throw new PreviewError('invalid_path')
      })
      if (bytes.length === 0 || bytes.length > LISTING_SCREENSHOTS.bytes) {
        throw new PreviewError('text_too_long')
      }
      const detected = detectScreenshotMime(bytes)
      if (!detected) throw new PreviewError('invalid_request')
      type = detected
      dataBase64 = bytes.toString('base64')
    } else if (req.type && req.dataBase64) {
      type = req.type
      dataBase64 = req.dataBase64
    } else {
      throw new PreviewError('invalid_request')
    }

    try {
      const updated = await this.ctx.port.request('market.uploadScreenshot', {
        id: req.listingId,
        type,
        data: dataBase64,
      })
      return {
        action: 'publish.uploadScreenshot',
        ok: true,
        listing: projectListing(updated, this.originPaths.get(updated.id) ?? null),
      }
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.uploadScreenshot',
          ok: false,
          errorCode: domain.code,
          message: domain.message,
        }
      }
      throw error
    }
  }

  private async handleGetScreenshot(
    req: Extract<ParsedRequest, { action: 'publish.getScreenshot' }>,
  ): Promise<unknown> {
    this.requireCloud()
    const raw = await this.ctx.port.request('market.screenshot', {
      shot: { url: req.url, sha256: req.sha256, type: req.type },
    })
    const dataUrl =
      typeof raw === 'string' && SCREENSHOT_DATA_URL_RE.test(raw.trim()) ? raw.trim() : null
    return {
      action: 'publish.getScreenshot',
      sha256: req.sha256,
      dataUrl,
    }
  }

  private pluginDisplayName(plugin: InstalledKettuPlugin): string {
    const locale = this.ctx.locale()
    const contents = plugin.contents as {
      name: string
      title?: string | PluginTexts
      titles?: PluginTexts
    }
    const rawTitle = contents.title
    const title =
      typeof rawTitle === 'string'
        ? contents.titles
          ? pluginText(contents.titles, rawTitle, locale)
          : rawTitle
        : rawTitle && typeof rawTitle === 'object'
          ? pluginText(rawTitle, contents.name, locale)
          : contents.name
    return sanitizeLine(title || contents.name, LISTING_NAME_CHARS)
  }

  private async handlePluginReportInfo(pluginId: string): Promise<unknown> {
    const [pluginsRes, activityRes] = await Promise.allSettled([
      this.ctx.port.request('plugins.list', undefined),
      this.ctx.port.request('plugins.activity', { pluginId }),
    ])
    const plugins =
      pluginsRes.status === 'fulfilled' && Array.isArray(pluginsRes.value?.plugins)
        ? (pluginsRes.value.plugins as InstalledKettuPlugin[])
        : []
    const plugin = plugins.find((item) => item?.id === pluginId) ?? null
    if (!plugin) {
      return {
        action: 'publish.pluginReportInfo',
        found: false,
        info: null,
      }
    }
    const entries =
      activityRes.status === 'fulfilled' && Array.isArray(activityRes.value?.entries)
        ? activityRes.value.entries
        : []
    const redactedActivity = reportActivity(entries)
    const sourceKind =
      plugin.source.kind === 'kettu' || plugin.source.kind === 'github'
        ? plugin.source.kind
        : 'local'
    const repository = plugin.source.kind === 'github' ? repositoryAddress(plugin.source.url) : null
    const info: WirePluginReportInfo = {
      pluginId: plugin.id,
      name: this.pluginDisplayName(plugin),
      version: plugin.contents.version
        ? sanitizeLine(plugin.contents.version, MAX_VERSION_CHARS)
        : null,
      sourceKind,
      listingId:
        plugin.source.kind === 'kettu' && LISTING_ID.test(plugin.source.id)
          ? plugin.source.id
          : null,
      repository: repository ? sanitizeLine(repository, MAX_URL_CHARS) : null,
      fingerprint:
        typeof plugin.fingerprint === 'string' && SHA256_HEX_RE.test(plugin.fingerprint)
          ? plugin.fingerprint
          : null,
      hasRecall: plugin.recall !== undefined,
      activity: redactedActivity,
    }
    return {
      action: 'publish.pluginReportInfo',
      found: true,
      info,
    }
  }

  private async handleReportPlugin(
    req: Extract<ParsedRequest, { action: 'publish.reportPlugin' }>,
  ): Promise<unknown> {
    this.requireCloud()
    const listRes = await this.ctx.port.request('plugins.list', undefined)
    const plugin =
      (listRes?.plugins as InstalledKettuPlugin[] | undefined)?.find(
        (item) => item?.id === req.pluginId,
      ) ?? null
    if (!plugin) throw new PreviewError('not_found')

    let attachedActivity: PluginReportEntry[] = []
    if (req.attachActivity) {
      if (req.activity !== undefined) {
        attachedActivity = req.activity
      } else {
        const actRes = await this.ctx.port
          .request('plugins.activity', { pluginId: req.pluginId })
          .catch(() => null)
        attachedActivity = reportActivity(actRes?.entries ?? [])
      }
    }

    try {
      // Match upstream actions.ts::reportPlugin fallback for hosts without plugin recalls.
      if (plugin.recall === undefined && plugin.source.kind === 'kettu') {
        await this.ctx.port.request('market.reportCommunity', {
          id: plugin.source.id,
          message: req.reason,
          category: req.category,
        })
      } else {
        await this.ctx.port.request('plugins.report', {
          pluginId: plugin.id,
          category: req.category,
          reason: req.reason,
          ...(attachedActivity.length > 0 ? { activity: attachedActivity } : {}),
        })
      }
      return {
        action: 'publish.reportPlugin',
        ok: true,
        pluginId: req.pluginId,
        submitted: true,
        attachedCount: attachedActivity.length,
      }
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.reportPlugin',
          ok: false,
          errorCode: domain.code,
          message: domain.message,
        }
      }
      throw error
    }
  }

  private async handleSubmit(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'publish.submit' }>,
  ): Promise<unknown> {
    this.requireCloud()
    const owned = this.getOwnedFlow(rowId, req.flowId)
    if (owned.record.published) throw new PreviewError('conflict')
    const plan = owned.record.plan
    if (!plan?.ask || (plan.problems && plan.problems.length > 0)) {
      throw new PreviewError('conflict')
    }

    const isFirstPublish = plan.ask.listingId === null
    const hasListingEdits = isFirstPublish && Object.keys(req.listing).length > 0

    let result: PublishResult
    try {
      result = await this.ctx.port.request('market.publishFolder', {
        path: owned.record.folder,
        ...(owned.record.draftId ? { draftId: owned.record.draftId } : {}),
        ...(req.visibility ? { visibility: req.visibility } : {}),
        ...(req.notes !== undefined ? { notes: req.notes } : {}),
        ...(req.handle ? { handle: req.handle } : {}),
        ...(hasListingEdits ? { listing: req.listing } : {}),
      })
    } catch (error) {
      const domain = extractDomainFailure(error)
      if (domain) {
        return {
          action: 'publish.submit',
          ok: false,
          flowId: req.flowId,
          errorCode: domain.code,
          message: domain.message,
          problems: domain.problems,
          installUrl: domain.installUrl,
          existingListing: domain.existingListing,
          claim: domain.claim,
        }
      }
      throw error
    }

    const marked = markPublishFlowPublished(this.flowMap(), req.flowId)
    this.syncFlowMap(marked, rowId)
    if (owned.releaseLocalPath) {
      await this.releaseLocalQuiet(owned.releaseLocalPath)
    }

    const version = sanitizeLine(
      result.held ?? result.current ?? plan.ask.version ?? '1.0.0',
      MAX_VERSION_CHARS,
    )
    const shareUrl =
      result.held === undefined && (result.visibility === 'public' || result.visibility === 'link')
        ? `https://kettu.sh/marketplace/@${result.handle}/${result.slug}`
        : null
    const originPath = owned.record.staged || owned.releaseLocalPath ? null : owned.record.folder
    if (originPath) this.originPaths.set(result.id, originPath)
    this.recordListingMeta(result)

    return {
      action: 'publish.submit',
      ok: true,
      flowId: req.flowId,
      result: {
        listing: projectListing(result, originPath),
        held: result.held ? sanitizeLine(result.held, MAX_VERSION_CHARS) : null,
        holdReason: result.holdReason ?? null,
        version,
        shareUrl,
      } satisfies WirePublishResult,
    }
  }

  private async handleCloseFlow(
    rowId: number,
    flowId: string,
    reason: PublishFlowCloseReason,
  ): Promise<unknown> {
    const owned = this.flows.get(flowId)
    if (!owned || owned.rowId !== rowId) {
      return {
        action: 'publish.closeFlow',
        flowId,
        closed: false,
        discarded: false,
        releasedLocal: false,
      }
    }
    const releasePath = owned.releaseLocalPath
    const closed = closePublishFlowRecord(this.flowMap(), flowId, reason)
    this.syncFlowMap(closed.flows, rowId)
    const discarded = await this.discardStagingQuiet(closed.discardFolder)
    const releasedLocal = await this.releaseLocalQuiet(releasePath)
    return {
      action: 'publish.closeFlow',
      flowId,
      closed: closed.closed,
      discarded,
      releasedLocal,
    }
  }

  private async handleReleaseLocal(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'publish.releaseLocal' }>,
  ): Promise<unknown> {
    // Releasing a local unpacked archive copy must work even when signed out or cloud is off.
    if (req.flowId) {
      const owned = this.flows.get(req.flowId)
      if (!owned || owned.rowId !== rowId) {
        return { action: 'publish.releaseLocal', released: false }
      }
      const target = owned.releaseLocalPath ?? (!owned.record.staged ? owned.record.folder : null)
      const released = await this.releaseLocalQuiet(target)
      if (owned.releaseLocalPath) owned.releaseLocalPath = null
      return { action: 'publish.releaseLocal', flowId: req.flowId, released }
    }
    if (req.path) {
      const released = await this.releaseLocalQuiet(req.path)
      return { action: 'publish.releaseLocal', released }
    }
    throw new PreviewError('invalid_request')
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)
    try {
      switch (req.action) {
        case 'publish.overview':
          return await this.loadOverview()
        case 'publish.setPublisher': {
          this.requireCloud()
          try {
            const publisher = await this.ctx.port.request('market.setPublisher', {
              handle: req.handle,
            })
            return {
              action: 'publish.setPublisher',
              ok: true,
              publisher: {
                handle: sanitizeLine(publisher.handle, 64),
                since: sanitizeLine(publisher.since, 64),
              },
            }
          } catch (error) {
            const domain = extractDomainFailure(error)
            if (domain) {
              return {
                action: 'publish.setPublisher',
                ok: false,
                errorCode: domain.code,
                message: domain.message,
              }
            }
            throw error
          }
        }
        case 'publish.updateListing': {
          this.requireCloud()
          try {
            const updated = await this.ctx.port.request('market.updateListing', {
              id: req.listingId,
              change: req.change,
            })
            this.recordListingMeta(updated)
            const submittedForReview =
              (req.change.visibility === 'public' || req.change.visibility === 'link') &&
              updated.versions.some((version) => version.status === 'held')
            return {
              action: 'publish.updateListing',
              ok: true,
              listing: projectListing(updated, this.originPaths.get(updated.id) ?? null),
              submittedForReview,
            }
          } catch (error) {
            const domain = extractDomainFailure(error)
            if (domain) {
              return {
                action: 'publish.updateListing',
                ok: false,
                errorCode: domain.code,
                message: domain.message,
              }
            }
            throw error
          }
        }
        case 'publish.withdrawVersion': {
          this.requireCloud()
          // Upstream parity: withdrawing an in-review (`held`) version executes directly without
          // a confirmation modal (your-listings.tsx); withdrawing a live version requires explicit
          // confirmation (publish-dialogs.tsx).
          const isHeld = this.heldVersions.get(req.listingId)?.has(req.version) === true
          if (!req.confirmed && !isHeld) {
            throw new PreviewError('invalid_request')
          }
          const updated = await this.ctx.port.request('market.withdrawVersion', {
            id: req.listingId,
            version: req.version,
          })
          this.recordListingMeta(updated)
          return {
            action: 'publish.withdrawVersion',
            listing: projectListing(updated, this.originPaths.get(updated.id) ?? null),
          }
        }
        case 'publish.deleteListing': {
          this.requireCloud()
          await this.ctx.port.request('market.deleteListing', { id: req.listingId })
          this.originPaths.delete(req.listingId)
          this.listingDescriptions.delete(req.listingId)
          this.heldVersions.delete(req.listingId)
          return {
            action: 'publish.deleteListing',
            listingId: req.listingId,
          }
        }
        case 'publish.versionFiles': {
          this.requireCloud()
          const res: MarketVersionFiles = await this.ctx.port.request('market.versionFiles', {
            id: req.listingId,
            version: req.version,
          })
          const serverJson = res.server
            ? sanitizeMultiline(JSON.stringify(res.server, null, 2), 16_000)
            : null
          return {
            action: 'publish.versionFiles',
            listingId: req.listingId,
            version: req.version,
            files: (res.files ?? []).slice(0, MAX_FILES_PREVIEW).map((f) => ({
              path: sanitizeLine(f.path, 240),
              size: Math.max(0, Math.floor(f.size ?? 0)),
            })),
            serverJson,
          }
        }
        case 'publish.discardDraft': {
          this.requireCloud()
          await this.ctx.port.request('market.discardPublishDraft', { id: req.draftId })
          this.draftPaths.delete(req.draftId)
          this.draftEditsById.delete(req.draftId)
          for (const [flowId, owned] of [...this.flows.entries()]) {
            if (owned.record.draftId === req.draftId) {
              const releasePath = owned.releaseLocalPath
              const closed = closePublishFlowRecord(this.flowMap(), flowId, 'discard')
              this.syncFlowMap(closed.flows, owned.rowId)
              await this.discardStagingQuiet(closed.discardFolder)
              await this.releaseLocalQuiet(releasePath)
            }
          }
          return {
            action: 'publish.discardDraft',
            draftId: req.draftId,
          }
        }
        case 'publish.saveDraftEdits':
          return await this.handleSaveDraftEdits(id, req)
        case 'publish.checkFolder':
          return await this.handleCheckFolder(id, req)
        case 'publish.checkGithub':
          return await this.handleCheckGithub(id, req)
        case 'publish.checkZip':
          if ('path' in req) {
            this.requireCloud()
            const info = await lstat(req.path).catch(() => null)
            if (!info?.isFile()) throw new PreviewError('invalid_path')
            if (!info.size || info.size > THEME_PACKAGE_MAX_BYTES)
              throw new PreviewError('text_too_long')
            const bytes = await readFile(req.path).catch(() => {
              throw new PreviewError('invalid_path')
            })
            if (!bytes.length || bytes.length > THEME_PACKAGE_MAX_BYTES)
              throw new PreviewError('text_too_long')
            return await this.handleCheckZip(id, path.basename(req.path), bytes.toString('base64'))
          }
          return await this.handleCheckZip(id, req.fileName, req.dataBase64)
        case 'publish.releaseLocal':
          return await this.handleReleaseLocal(id, req)
        case 'publish.pickCandidate':
          return await this.handlePickCandidate(id, req.flowId, req.subpath)
        case 'publish.recheck':
          return await this.handleRecheck(id, req.flowId)
        case 'publish.convert':
          return await this.handleConvert(id, req)
        case 'publish.writeListing':
          return await this.handleWriteListing(id, req)
        case 'publish.writeListingText':
          return await this.handleWriteListingText(req)
        case 'publish.uploadScreenshot':
          return await this.handleUploadScreenshot(req)
        case 'publish.getScreenshot':
          return await this.handleGetScreenshot(req)
        case 'publish.submit':
          return await this.handleSubmit(id, req)
        case 'publish.closeFlow':
          return await this.handleCloseFlow(id, req.flowId, req.reason)
        case 'publish.createSourceDraft': {
          this.requireCloud()
          const draft = await this.ctx.port.request('market.createSourceDraft', {
            id: req.listingId,
          })
          return {
            action: 'publish.createSourceDraft',
            listingId: req.listingId,
            upToDate: draft === null,
            draft: draft ? projectSourceDraft(draft) : null,
          }
        }
        case 'publish.checkSourceDraft':
          return await this.handleCheckSourceDraft(id, req.listingId, req.draftId)
        case 'publish.dismissSourceDraft': {
          this.requireCloud()
          await this.ctx.port.request('market.dismissSourceDraft', {
            id: req.listingId,
            draft: req.draftId,
          })
          return {
            action: 'publish.dismissSourceDraft',
            listingId: req.listingId,
            draftId: req.draftId,
          }
        }
        case 'publish.unpinField': {
          this.requireCloud()
          const updated = await this.ctx.port.request('market.unpinField', {
            id: req.listingId,
            path: req.path,
          })
          return {
            action: 'publish.unpinField',
            listing: projectListing(updated, this.originPaths.get(updated.id) ?? null),
          }
        }
        case 'publish.githubAccess': {
          this.requireCloud()
          const raw: GithubAccess = await this.ctx.port.request('market.githubAccess', {
            repository: req.repository,
          })
          return {
            action: 'publish.githubAccess',
            repository: req.repository,
            state: sanitizeLine(raw?.state ?? 'unknown', 64),
            installUrl: sanitizeGithubUrl(raw?.installUrl),
          }
        }
        case 'publish.claimListing': {
          this.requireCloud()
          const updated = await this.ctx.port.request('market.claimListing', {
            id: req.listingId,
          })
          this.recordListingMeta(updated)
          return {
            action: 'publish.claimListing',
            listing: projectListing(updated, this.originPaths.get(updated.id) ?? null),
          }
        }
        case 'publish.report': {
          this.requireCloud()
          try {
            await this.ctx.port.request('market.reportCommunity', {
              id: req.listingId,
              message: req.message,
              category: req.category,
            })
            return {
              action: 'publish.report',
              ok: true,
              listingId: req.listingId,
              submitted: true,
            }
          } catch (error) {
            const domain = extractDomainFailure(error)
            if (domain) {
              return {
                action: 'publish.report',
                ok: false,
                errorCode: domain.code,
                message: domain.message,
              }
            }
            throw error
          }
        }
        case 'publish.pluginReportInfo':
          return await this.handlePluginReportInfo(req.pluginId)
        case 'publish.reportPlugin':
          return await this.handleReportPlugin(req)
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type !== 'market.publishedChanged') return
    const now = Date.now()
    if (now - this.lastEmitAt < EVENT_COALESCE_MS) return
    this.lastEmitAt = now
    this.ctx.emit(0, { event: 'changed', scope: 'publish' })
  }

  async close(): Promise<void> {
    this.closing = true
    this.lastAccount = null
    this.localPaths.clear()
    this.originPaths.clear()
    this.draftPaths.clear()
    this.draftEditsById.clear()
    this.listingDescriptions.clear()
    this.heldVersions.clear()
    await this.discardAllUnpublishedFlows()
  }
}
