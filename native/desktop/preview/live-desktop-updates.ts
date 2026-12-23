// Desktop application updater for Ariember/Kettu native GPUI releases.
// All release endpoints, asset names, SHA-256 verification and installer launches stay on the
// local host. No URL, repository, filesystem path, or raw error string crosses the UI pipe.
import { execFile, spawn } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { createReadStream, createWriteStream } from 'node:fs'
import { lstat, mkdir, readdir, readFile, rename, rm, stat, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { pipeline } from 'node:stream/promises'
import { promisify } from 'node:util'
import { version as appVersion } from '../../../package.json'
import type { BusySession, BusyTerminal } from '@shared/host-control'
import type { Locale } from '@shared/locale'
import { redactLogText, writeLog } from '@shared/log/process-log'
import {
  formatReleaseEyebrowDate,
  parseInlineMarkdown,
  parseReleaseNotes,
} from '@shared/release-notes-parser'
import {
  normalizeUpdateResumeSessions,
  UPDATE_RESUME_FILE,
  type UpdateResumeFile,
  type UpdateResumeSession,
} from '@shared/update-resume'
import {
  BETA_VOTE_REASON_MAX,
  compareReleaseVersions,
  DEFAULT_BETA_PROMPT_SNOOZE_MINUTES,
  GITHUB_RELEASES_LIST_API_URL,
  isAdjacentPatchUpgrade,
  isBetaVerdict,
  isBetaVotingClosedError,
  isBetaVotingOpen,
  isPrereleaseVersion,
  isUpdateSkipped,
  normalizeReleaseVersion,
  parseReleaseVersion,
  releaseApiUrl,
  RELEASES_URL,
  releaseUrl,
  restartWaitsFor,
  skipTarget,
  type BetaVerificationSnapshot,
  type BetaVerificationStatus,
  type BetaVoteInput,
  type BetaVoteRequest,
  type UpdateChannel,
} from '@shared/updates'
import { proxyFetch, type Fetch } from '../../../src/agent-host/proxy-fetch'
import { applyProxy } from '../../../src/agent-host/shell-env'
import { AccountServiceError } from '../../../src/host-services/account/service'
import { NotSignedIn } from '../../../src/host-services/account'
import {
  normalizeEtag,
  normalizePublishedAt,
  RELEASE_NOTES_CACHE_FILE,
  RELEASE_NOTES_CACHE_LIMIT,
  RELEASE_NOTES_MAX_BYTES,
  type CachedReleaseNotesEntry,
} from '../../../src/host-services/release-notes-cache'
import { DOWNLOADS_URL, type SourceChoice } from '../../../src/host-services/update-sources'
import { checkStore } from './live-account'
import { revealLocalPath } from './live-file-actions'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

declare const __KETTU_GPUI_PACKAGED__: boolean
const DEFAULT_PACKAGED =
  typeof __KETTU_GPUI_PACKAGED__ !== 'undefined' && __KETTU_GPUI_PACKAGED__ === true

const execFileAsync = promisify(execFile)

const GITHUB_LATEST_RELEASE_API_URL = `${GITHUB_RELEASES_LIST_API_URL}/latest`
const GITHUB_RELEASES_BETA_API_URL = `${GITHUB_RELEASES_LIST_API_URL}?per_page=10`
const UPSTREAM_ELECTRON_HOST = new URL(DOWNLOADS_URL).hostname
const CHECK_TIMEOUT_MS = 15_000
const CHECKSUM_TIMEOUT_MS = 15_000
const DOWNLOAD_TIMEOUT_MS = 10 * 60_000
const STARTUP_CHECK_DELAY_MS = 15_000
const DEFAULT_AUTO_RESTART_DELAY_MS = 1_500
const DEFAULT_AUTO_RESTART_POLL_MS = 3_000
const DEFAULT_AUTO_RESTART_IDLE_CHECKS = 2
const BUSY_QUERY_TIMEOUT_MS = 2_000
const UPDATE_RESUME_TIMEOUT_MS = 5_000
const RELEASE_NOTES_FRESH_MS = 15 * 60_000
const RELEASE_NOTES_TIMEOUT_MS = 12_000
const RELEASE_NOTES_RANGE_DEFAULT_LIMIT = 20
const RELEASE_NOTES_RANGE_MAX_LIMIT = 50
const RELEASE_NOTES_LIST_PER_PAGE = 50
const RELEASE_NOTES_LIST_MAX_PAGES = 5
const RELEASE_NOTES_MAX_MIRROR_PROBES = 5
const RELEASE_NOTES_MAX_CACHE_BYTES = 24 * 1024 * 1024
const BETA_TICK_INTERVAL_MS = 60_000
const BETA_INITIAL_FETCH_DELAY_MS = 30_000
const BETA_PROMPT_REVALIDATE_AGE_MS = 60_000
const BETA_RETRY_DELAY_MS = 2 * 60_000
const BETA_CACHE_TTL_MS = 10 * 60_000
const PROGRESS_EMIT_MS = 200
const MAX_API_BYTES = 2 * 1024 * 1024
const MAX_CHECKSUMS_BYTES = 128 * 1024
const MAX_INSTALLER_BYTES = 512 * 1024 * 1024
const MAX_REDIRECTS = 5
const SHA256_HEX_RE = /^[0-9a-f]{64}$/i
const SOURCE_ID_RE = /^[a-z0-9-]{1,32}$/
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308])
const ASSET_REDIRECT_HOSTS = new Set([
  'release-assets.githubusercontent.com',
  'objects.githubusercontent.com',
])
const COMMANDS = new Set([
  'status',
  'check',
  'download',
  'cancel',
  'install',
  'reveal',
  'skip',
  'unskip',
  'syncPreferences',
  'dismissUpdated',
  'releaseNotes',
  'betaStatus',
  'betaVote',
  'betaDismiss',
  'betaSnooze',
])
const STATE_FILE = 'desktop-updates-state.json'

export type DesktopUpdatePhase =
  'idle' | 'checking' | 'available' | 'downloading' | 'ready' | 'error'

export type DesktopUpdateErrorCode = 'network' | 'checksum' | 'install'

export type DesktopUpdateAutomatic = 'download' | 'restart' | 'notify' | 'off'

export type DesktopAutoRestartState = 'scheduled' | 'waiting_idle' | 'triggered'

export interface DesktopUpdateMirrorSource {
  /** Sanitized source identifier (`^[a-z0-9-]{1,32}$`), never `'github'`. */
  id: string
  /**
   * HTTPS base URL hosting Ariember/Kettu native GPUI releases:
   * - stable metadata: `<baseUrl>/latest.json`
   * - beta metadata: `<baseUrl>/releases.json`
   * - versioned assets: `<baseUrl>/download/v<version>/<fileName>`
   */
  baseUrl: string
}

export interface DesktopBusyQueryResult<T> {
  ok: boolean
  items: T[]
}

export interface DesktopBusySummary {
  sessions: number
  waitableSessions: number
  terminals: number
}

export interface DesktopBetaVerificationAccess {
  isSignedIn(): boolean
  /** Lazily loads persisted sign-in state when checking beta verification in the background. */
  ensureSignedIn?: () => Promise<boolean>
  fetchStatus(version: string): Promise<BetaVerificationStatus>
  submitVote(input: BetaVoteInput): Promise<BetaVerificationStatus>
  submitDiagnosticReport?: (description: string) => Promise<string | null>
}

export interface DesktopUpdatesRuntime {
  queryBusySessions?: (timeoutMs: number) => Promise<DesktopBusyQueryResult<BusySession>>
  queryBusyTerminals?: (timeoutMs: number) => Promise<DesktopBusyQueryResult<BusyTerminal>>
  queryUpdateResumeSessions?: (timeoutMs: number) => Promise<UpdateResumeSession[]>
  betaVerification?: DesktopBetaVerificationAccess
}

export interface DesktopBetaSummary {
  version: string
  activeMinutes: number
  minActiveMinutes: number
  gateStatus: string | null
  approves: number
  minVoters: number
  approvalRate: number
  gateMet: boolean
  approvePoints: number
  blockPoints: number
  myVerdict: 'approve' | 'block' | null
  myReportId: string | null
  settlementStatus: 'pending' | 'settled' | null
  settledPoints: number | null
  canVote: boolean
  eligible: boolean
  showPrompt: boolean
  signedIn: boolean
  cloudEnabled: boolean
  hasBackend: boolean
  error: string | null
}

export interface DesktopReleaseNotesItem {
  category: 'added' | 'improved' | 'fixed'
  area: string | null
  lead: string | null
  body: string
  prs: number[]
}

export interface DesktopReleaseNotesEntry {
  version: string
  stale: boolean
  date: string | null
  highlight: { title: string | null; line: string | null } | null
  intro: string | null
  lines: string[]
  items: DesktopReleaseNotesItem[]
}

export interface DesktopReleaseNotesRange {
  action: 'releaseNotes'
  version: string
  fromVersion: string | null
  toVersion: string
  development?: boolean
  partial?: boolean
  truncated?: boolean
  stale?: boolean
  releases: DesktopReleaseNotesEntry[]
}

export interface DesktopUpdateSnapshot {
  action: 'desktopUpdate'
  revision: number
  current: string
  updatedFrom: string | null
  development: boolean
  channel: UpdateChannel
  source: SourceChoice
  effectiveSource: SourceChoice
  resolvedSourceId: string | null
  hasMirrors: boolean
  automatic: DesktopUpdateAutomatic
  phase: DesktopUpdatePhase
  mode: 'install' | 'link'
  checked: boolean
  target: string | null
  progress: number | null
  skippedVersion: string | null
  skipped: boolean
  autoRestart: DesktopAutoRestartState | null
  busySummary: DesktopBusySummary | null
  betaStatus: DesktopBetaSummary | null
  canCheck: boolean
  canDownload: boolean
  canInstall: boolean
  canCancel: boolean
  canReveal: boolean
  canSkip: boolean
  canUnskip: boolean
  errorCode: DesktopUpdateErrorCode | null
  shouldQuit?: boolean
}

export interface DesktopUpdatesOptions {
  profile: string
  settings: Pick<LiveSettings, 'snapshot'>
  onChanged: () => void
  version?: string
  platform?: NodeJS.Platform
  arch?: string
  packaged?: boolean
  fetch?: Fetch
  /** Optional host runtime hooks for busy queries, update-resume capture, and beta verification. */
  runtime?: DesktopUpdatesRuntime | (() => DesktopUpdatesRuntime | null)
  /** Optional Ariember/Kettu native release mirrors tried before GitHub when `updates.source === 'auto'`. */
  mirrors?: readonly DesktopUpdateMirrorSource[]
  /** Returns true when no active work blocks an automatic restart under `updates.automatic === 'restart'`. */
  canAutoRestart?: () => Promise<boolean> | boolean
  /** Override initial delay before checking idle for `automatic === 'restart'` (tests). */
  autoRestartDelayMs?: number
  /** Override poll interval while waiting for idle under `automatic === 'restart'` (tests). */
  autoRestartPollMs?: number
  /** Consecutive idle observations required before auto-restarting (default 2). */
  autoRestartIdleChecks?: number
  /** Override clock for tests. */
  now?: () => number
  /** Override beta active-minute tick interval for tests. */
  betaTickIntervalMs?: number
  /** Override lazy initial beta status fetch delay for tests (negative disables timer). */
  betaInitialFetchDelayMs?: number
  /** Override beta verification cache TTL for tests. */
  betaCacheTtlMs?: number
  launchInstaller?: (
    filePath: string,
    platform: NodeJS.Platform,
  ) => Promise<{ shouldQuit: boolean }>
  revealInstaller?: (filePath: string) => Promise<boolean>
}

interface ReleaseAssetRecord {
  name: string
  digest: string | null
}

interface CandidateRelease {
  version: string
  installerName: string | null
  apiDigest: string | null
  hasChecksums: boolean
  sourceId: string
}

interface ResolvedEndpoint {
  id: string
  /** Null for GitHub Releases; validated HTTPS base URL for Ariember/Kettu native mirrors. */
  mirrorBaseUrl: string | null
}

/** Matches `tools/workflow/release.mjs:installerArtifact`. */
export function desktopInstallerAsset(
  platform: NodeJS.Platform,
  arch: string,
  version: string,
): string | null {
  const normalized = normalizeReleaseVersion(version)
  if (!normalized) return null
  switch (`${platform}-${arch}`) {
    case 'win32-x64':
      return `Kettu-${normalized}-x64-setup.exe`
    case 'win32-arm64':
      return `Kettu-${normalized}-arm64-setup.exe`
    case 'darwin-arm64':
      return `Kettu-${normalized}-arm64.dmg`
    case 'darwin-x64':
      return `Kettu-${normalized}-x64.dmg`
    case 'linux-x64':
      return `Kettu-${normalized}-amd64.deb`
    case 'linux-arm64':
      return `Kettu-${normalized}-arm64.deb`
    default:
      return null
  }
}

export function parseSha256ForAsset(checksumsText: string, fileName: string): string | null {
  for (const rawLine of checksumsText.split(/\r?\n/)) {
    const line = rawLine.trim()
    if (!line) continue
    const match = /^(\S+)\s+(.+)$/.exec(line)
    if (!match) continue
    const [, hash, listed] = match
    if (!hash || !listed) continue
    if ((listed === fileName || listed === `*${fileName}`) && SHA256_HEX_RE.test(hash)) {
      return hash.toLowerCase()
    }
  }
  return null
}

function parseApiSha256Digest(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const match = /^sha256:([0-9a-f]{64})$/i.exec(raw.trim())
  return match ? match[1]!.toLowerCase() : null
}

function normalizeMirrorSources(
  raw?: readonly DesktopUpdateMirrorSource[],
): DesktopUpdateMirrorSource[] {
  if (!raw || raw.length === 0) return []
  const seen = new Set<string>()
  const out: DesktopUpdateMirrorSource[] = []
  for (const item of raw) {
    if (!item || typeof item.id !== 'string' || typeof item.baseUrl !== 'string') continue
    const id = item.id.trim()
    const baseUrl = item.baseUrl.trim()
    if (!SOURCE_ID_RE.test(id) || id === 'github' || seen.has(id)) continue
    if (!baseUrl || baseUrl.endsWith('/') || /[\s\\?#]/.test(baseUrl)) continue
    const parsed = URL.parse(baseUrl)
    if (
      !parsed ||
      parsed.protocol !== 'https:' ||
      !parsed.hostname ||
      parsed.username ||
      parsed.password ||
      parsed.port ||
      parsed.search ||
      parsed.hash
    ) {
      continue
    }
    // Never allow upstream KettuAI Electron download host into the native GPUI updater.
    if (parsed.hostname.toLowerCase() === UPSTREAM_ELECTRON_HOST) continue
    if (parsed.hostname.toLowerCase() === 'github.com') continue
    seen.add(id)
    out.push({ id, baseUrl })
  }
  return out
}

function allowedGithubApiUrl(raw: string): boolean {
  if (raw === GITHUB_LATEST_RELEASE_API_URL || raw === GITHUB_RELEASES_BETA_API_URL) return true
  if (raw.startsWith(`${GITHUB_RELEASES_LIST_API_URL}/tags/v`)) {
    const version = decodeURIComponent(raw.slice(`${GITHUB_RELEASES_LIST_API_URL}/tags/v`.length))
    return normalizeReleaseVersion(version) !== null
  }
  const listPrefix = `${GITHUB_RELEASES_LIST_API_URL}?per_page=${RELEASE_NOTES_LIST_PER_PAGE}&page=`
  if (raw.startsWith(listPrefix)) {
    const page = Number(raw.slice(listPrefix.length))
    return Number.isSafeInteger(page) && page >= 1 && page <= RELEASE_NOTES_LIST_MAX_PAGES
  }
  return false
}

export function updateResumePath(profile: string): string {
  return join(profile, UPDATE_RESUME_FILE)
}

/**
 * Atomically persists running user sessions interrupted by an immediate update restart into
 * `<profile>/update-resume.json` so `AgentHost` can mark them interrupted on startup and
 * auto-resume them when `general.autoResumeAfterUpdate` is enabled.
 */
export async function saveUpdateResume(
  profile: string,
  params: {
    fromVersion: string
    sessions: readonly UpdateResumeSession[]
    now?: number
  },
): Promise<boolean> {
  const sessions = normalizeUpdateResumeSessions(params.sessions)
  if (sessions.length === 0) {
    await clearUpdateResume(profile)
    return false
  }
  const payload: UpdateResumeFile = {
    version: 1,
    createdAt: params.now ?? Date.now(),
    fromVersion: params.fromVersion,
    sessions,
  }
  const file = updateResumePath(profile)
  const tmp = `${file}.${process.pid}.${randomUUID()}.tmp`
  await checkStore(file)
  await checkStore(tmp)
  try {
    await writeFile(tmp, `${JSON.stringify(payload, null, 2)}\n`, {
      encoding: 'utf8',
      mode: 0o600,
    })
    await rename(tmp, file)
  } catch (error) {
    await rm(tmp, { force: true }).catch(() => {})
    throw error
  }
  return true
}

/** Removes any pending update-resume manifest so cancelled, idle, or failed restarts never falsely resume. */
export async function clearUpdateResume(profile: string): Promise<void> {
  await rm(updateResumePath(profile), { force: true }).catch(() => {})
}

/** Parses and validates untrusted beta verification vote inputs (aligned with upstream `parseBetaVoteRequest`). */
export function parseBetaVoteRequest(raw: unknown): BetaVoteRequest {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new PreviewError('invalid_request')
  }
  const input = raw as Record<string, unknown>
  if (!isBetaVerdict(input.verdict)) {
    throw new PreviewError('invalid_request')
  }
  let reason: string | null = null
  if (input.reason !== undefined && input.reason !== null) {
    if (typeof input.reason !== 'string') {
      throw new PreviewError('invalid_request')
    }
    const trimmed = input.reason.trim()
    if (trimmed.length > BETA_VOTE_REASON_MAX) {
      throw new PreviewError('invalid_request')
    }
    reason = trimmed.length > 0 ? trimmed : null
  }
  if (input.verdict === 'block' && !reason) {
    throw new PreviewError('invalid_request')
  }
  const attachReport = input.attachReport === true
  return {
    verdict: input.verdict,
    reason: input.verdict === 'block' ? reason : null,
    attachReport: input.verdict === 'block' ? attachReport : false,
  }
}

function displayReleaseText(value: string | null): string | null {
  if (!value) return null
  const text = parseInlineMarkdown(value)
    .map((part) => part.text)
    .join('')
  return (
    redactLogText(text)
      .replace(/[\p{Cf}\p{Cc}]/gu, ' ')
      .trim() || null
  )
}

function projectReleaseNotesEntry(
  entry: CachedReleaseNotesEntry,
  locale: Locale,
  stale: boolean,
): DesktopReleaseNotesEntry {
  const notes = parseReleaseNotes(entry.body, locale)
  const items: DesktopReleaseNotesItem[] = notes.items.map((item) => ({
    category: item.category,
    area: displayReleaseText(item.area),
    lead: displayReleaseText(item.lead),
    body: displayReleaseText(item.body) ?? '',
    prs: item.prs
      .map((pr) => pr.number)
      .filter((n) => Number.isSafeInteger(n) && n > 0 && n <= 0xffff_ffff),
  }))
  return {
    version: entry.version,
    stale,
    date: formatReleaseEyebrowDate(entry.publishedAt, locale),
    highlight: notes.highlight
      ? {
          title: displayReleaseText(notes.highlight.title),
          line: displayReleaseText(notes.highlight.line),
        }
      : null,
    intro: displayReleaseText(notes.intro),
    lines:
      notes.mode === 'markdown'
        ? notes.markdown
            .split('\n')
            .map((line) => displayReleaseText(line))
            .filter((s): s is string => !!s)
        : [],
    items,
  }
}

function parseReleaseNotesPayload(
  raw: unknown,
  expectedVersion: string | null,
  etag: string | null,
  now: number,
  source: 'github' | 'manifest' = 'github',
): CachedReleaseNotesEntry | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const record = raw as Record<string, unknown>
  if (record.draft === true) return null
  const version = normalizeReleaseVersion(record.tag_name ?? record.version)
  if (!version) return null
  if (expectedVersion && version !== expectedVersion) return null
  if (typeof record.body !== 'string' || !record.body.trim()) return null
  if (Buffer.byteLength(record.body, 'utf8') > RELEASE_NOTES_MAX_BYTES) return null
  return {
    version,
    body: redactLogText(record.body),
    htmlUrl: releaseUrl(version),
    publishedAt: normalizePublishedAt(record.published_at ?? record.publishedAt ?? null),
    etag: normalizeEtag(etag),
    source,
    updatedAt: now,
  }
}

interface PersistedDesktopUpdatesState {
  skippedVersion: string | null
  lastRunVersion: string | null
  versionActiveMinutes: { version: string; minutes: number } | null
  dismissedBetaPromptVersion: string | null
  snoozedBetaPrompt: { version: string; untilMinutes: number } | null
}

function allowedGithubDownloadUrl(raw: string, redirected: boolean): boolean {
  const url = URL.parse(raw)
  if (!url || url.protocol !== 'https:' || url.username || url.password || url.port || url.hash) {
    return false
  }
  if (redirected) return ASSET_REDIRECT_HOSTS.has(url.hostname)
  return (
    url.origin === 'https://github.com' &&
    url.pathname.startsWith('/Ariember/Kettu/releases/download/')
  )
}

function allowedMirrorUrl(raw: string, mirrorBaseUrl: string): boolean {
  const base = URL.parse(mirrorBaseUrl)
  const url = URL.parse(raw)
  if (!base || !url) return false
  if (url.protocol !== 'https:' || url.username || url.password || url.port || url.hash) {
    return false
  }
  if (url.hostname.toLowerCase() === UPSTREAM_ELECTRON_HOST) return false
  return url.origin === base.origin && url.pathname.startsWith(`${base.pathname}/`)
}

function releaseAssetUrl(endpoint: ResolvedEndpoint, version: string, fileName: string): string {
  const base = endpoint.mirrorBaseUrl ?? RELEASES_URL
  return `${base}/download/v${encodeURIComponent(version)}/${encodeURIComponent(fileName)}`
}

function metadataUrl(endpoint: ResolvedEndpoint, channel: UpdateChannel): string {
  if (endpoint.mirrorBaseUrl) {
    return `${endpoint.mirrorBaseUrl}/${channel === 'beta' ? 'releases.json' : 'latest.json'}`
  }
  return channel === 'beta' ? GITHUB_RELEASES_BETA_API_URL : GITHUB_LATEST_RELEASE_API_URL
}

async function readBoundedBytes(response: Response, maxBytes: number): Promise<Buffer> {
  if (!response.body) throw new Error('empty_body')
  const rawLength = response.headers.get('content-length')
  if (rawLength !== null) {
    const declared = Number(rawLength.trim())
    if (Number.isFinite(declared) && declared > maxBytes) {
      await response.body.cancel()
      throw new Error('response_too_large')
    }
  }
  const reader = response.body.getReader()
  const chunks: Uint8Array[] = []
  let size = 0
  while (true) {
    const { done, value } = await reader.read()
    if (done) break
    size += value.byteLength
    if (size > maxBytes) {
      await reader.cancel()
      throw new Error('response_too_large')
    }
    chunks.push(value)
  }
  return Buffer.concat(chunks)
}

function extractReleaseRecord(
  raw: unknown,
  allowPrerelease: boolean,
  platform: NodeJS.Platform,
  arch: string,
  sourceId: string,
): CandidateRelease | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const item = raw as Record<string, unknown>
  if (item.draft === true) return null
  if (!allowPrerelease && item.prerelease === true) return null
  const version = normalizeReleaseVersion(item.tag_name)
  if (!version) return null
  const expectedAsset = desktopInstallerAsset(platform, arch, version)
  const assets: ReleaseAssetRecord[] = Array.isArray(item.assets)
    ? item.assets
        .filter((a): a is Record<string, unknown> => !!a && typeof a === 'object')
        .map((a) => ({
          name: typeof a.name === 'string' ? a.name : '',
          digest: parseApiSha256Digest(a.digest),
        }))
    : []
  const matchedAsset = expectedAsset ? assets.find((a) => a.name === expectedAsset) : undefined
  const hasChecksums = assets.some((a) => a.name === 'sha256sums.txt')
  return {
    version,
    installerName: matchedAsset ? matchedAsset.name : null,
    apiDigest: matchedAsset?.digest ?? null,
    hasChecksums,
    sourceId,
  }
}

async function hashFileSha256(filePath: string): Promise<string> {
  const info = await lstat(filePath)
  if (
    !info.isFile() ||
    info.isSymbolicLink() ||
    info.size <= 0 ||
    info.size > MAX_INSTALLER_BYTES
  ) {
    throw new Error('invalid_file')
  }
  const hash = createHash('sha256')
  const stream = createReadStream(filePath)
  for await (const chunk of stream) {
    hash.update(chunk)
  }
  return hash.digest('hex')
}

async function defaultLaunchInstaller(
  filePath: string,
  platform: NodeJS.Platform,
  signal: AbortSignal,
): Promise<{ shouldQuit: boolean }> {
  if (platform === 'win32') {
    const child = spawn(filePath, [], {
      detached: true,
      stdio: 'ignore',
      shell: false,
      windowsHide: false,
    })
    await new Promise<void>((resolve, reject) => {
      child.once('error', reject)
      child.once('spawn', () => resolve())
    })
    child.unref()
    return { shouldQuit: true }
  }
  if (platform === 'darwin') {
    await execFileAsync('/usr/bin/open', [filePath], { signal, timeout: 15_000 })
    return { shouldQuit: false }
  }
  const ok = await revealLocalPath(filePath, false, { signal })
  if (!ok) throw new Error('reveal_failed')
  return { shouldQuit: false }
}

const GITHUB_ENDPOINT: ResolvedEndpoint = { id: 'github', mirrorBaseUrl: null }

export class DesktopUpdates {
  private readonly updatesDir: string
  private readonly stateFile: string
  private readonly notesCacheFile: string
  private readonly current: string
  private readonly development: boolean
  private readonly platform: NodeJS.Platform
  private readonly arch: string
  private readonly fetchImpl: Fetch
  private readonly mirrors: readonly DesktopUpdateMirrorSource[]
  private readonly canAutoRestartCustom?: () => Promise<boolean> | boolean
  private readonly now: () => number
  private readonly autoRestartDelayMs: number
  private readonly autoRestartPollMs: number
  private readonly autoRestartIdleChecks: number
  private readonly betaTickIntervalMs: number
  private readonly betaInitialFetchDelayMs: number
  private readonly betaCacheTtlMs: number
  private readonly launchImpl: (
    filePath: string,
    platform: NodeJS.Platform,
  ) => Promise<{ shouldQuit: boolean }>
  private readonly revealImpl: (filePath: string) => Promise<boolean>
  private readonly shutdown = new AbortController()
  private startupTimer?: ReturnType<typeof setTimeout>
  private autoRestartTimer?: ReturnType<typeof setTimeout>
  private betaInitialTimer?: ReturnType<typeof setTimeout>
  private betaTickTimer?: ReturnType<typeof setInterval>
  private betaLastAttemptAt: number | null = null
  private lastKnownCloudEnabled: boolean
  private autoRestartRun = 0
  private activeRequest?: AbortController
  private activeSourceId: string | null = null
  private revision = 1
  private phase: DesktopUpdatePhase = 'idle'
  private checked = false
  private checkedChannel: UpdateChannel | null = null
  private lastErrorGithubOnly = false
  private candidate: CandidateRelease | null = null
  private progress: number | null = null
  private errorCode: DesktopUpdateErrorCode | null = null
  private downloaded: {
    version: string
    filePath: string
    sha256: string
    sourceId: string
  } | null = null
  private skippedVersion: string | null = null
  private lastRunVersion: string | null = null
  private updatedFrom: string | null = null
  private versionActiveMinutes: { version: string; minutes: number } | null = null
  private dismissedBetaPromptVersion: string | null = null
  private snoozedBetaPrompt: { version: string; untilMinutes: number } | null = null
  private betaCached: {
    version: string
    status: BetaVerificationStatus | null
    fetchedAt: number
  } | null = null
  private betaLastError: string | null = null
  private betaInflight: Promise<BetaVerificationSnapshot> | null = null
  private notesCacheEntries: Map<string, CachedReleaseNotesEntry> | null = null
  private notesCacheSaveQueue: Promise<void> = Promise.resolve()
  private stateLoaded = false
  private stateLoadPromise?: Promise<void>
  private stateSaveQueue: Promise<void> = Promise.resolve()
  private autoRestartState: DesktopAutoRestartState | null = null
  private autoRestartHandledVersion: string | null = null
  private busySummary: DesktopBusySummary | null = null
  private pendingQuit = false
  private lastKnownChannel: UpdateChannel
  private lastKnownAutomatic: DesktopUpdateAutomatic
  private lastKnownEffectiveSource: SourceChoice
  private closed = false

  constructor(private readonly opts: DesktopUpdatesOptions) {
    this.updatesDir = join(opts.profile, 'desktop-updates')
    this.stateFile = join(opts.profile, STATE_FILE)
    this.notesCacheFile = join(opts.profile, RELEASE_NOTES_CACHE_FILE)
    this.current = normalizeReleaseVersion(opts.version ?? appVersion) ?? '0.0.0'
    const packaged = opts.packaged ?? DEFAULT_PACKAGED
    this.development = !packaged || this.current === '0.0.0'
    this.platform = opts.platform ?? process.platform
    this.arch = opts.arch ?? process.arch
    this.mirrors = normalizeMirrorSources(opts.mirrors)
    this.canAutoRestartCustom = opts.canAutoRestart
    this.now = opts.now ?? Date.now
    this.autoRestartDelayMs = Math.max(0, opts.autoRestartDelayMs ?? DEFAULT_AUTO_RESTART_DELAY_MS)
    this.autoRestartPollMs = Math.max(10, opts.autoRestartPollMs ?? DEFAULT_AUTO_RESTART_POLL_MS)
    this.autoRestartIdleChecks = Math.max(
      1,
      opts.autoRestartIdleChecks ?? DEFAULT_AUTO_RESTART_IDLE_CHECKS,
    )
    this.betaTickIntervalMs = Math.max(10, opts.betaTickIntervalMs ?? BETA_TICK_INTERVAL_MS)
    this.betaInitialFetchDelayMs = opts.betaInitialFetchDelayMs ?? BETA_INITIAL_FETCH_DELAY_MS
    this.betaCacheTtlMs = Math.max(10, opts.betaCacheTtlMs ?? BETA_CACHE_TTL_MS)
    const proxyPlatform =
      this.platform === 'win32' || this.platform === 'darwin' ? this.platform : 'linux'
    this.fetchImpl =
      opts.fetch ??
      proxyFetch(
        () => applyProxy(process.env, opts.settings.snapshot().proxy, proxyPlatform),
        proxyPlatform,
      )
    this.launchImpl =
      opts.launchInstaller ??
      ((filePath, plat) => defaultLaunchInstaller(filePath, plat, this.shutdown.signal))
    this.revealImpl =
      opts.revealInstaller ??
      ((filePath) => revealLocalPath(filePath, false, { signal: this.shutdown.signal }))
    this.lastKnownChannel = this.channel()
    this.lastKnownAutomatic = this.automatic()
    this.lastKnownEffectiveSource = this.effectiveSource()
    this.lastKnownCloudEnabled = this.cloudEnabled()
  }

  private runtime(): DesktopUpdatesRuntime | null {
    const raw = this.opts.runtime
    if (!raw) return null
    return typeof raw === 'function' ? raw() : raw
  }

  private cloudEnabled(): boolean {
    const snap = this.opts.settings.snapshot() as { cloud?: { enabled?: boolean } }
    return snap.cloud?.enabled !== false
  }

  start(): void {
    if (this.closed || this.development) return
    void this.ensureStateLoaded().catch(() => {})
    if (!this.betaTickTimer) {
      this.betaTickTimer = setInterval(() => {
        if (!this.closed) void this.recordBetaActiveMinute()
      }, this.betaTickIntervalMs)
      this.betaTickTimer.unref?.()
    }
    if (!this.betaInitialTimer && this.betaInitialFetchDelayMs >= 0) {
      this.betaInitialTimer = setTimeout(() => {
        this.betaInitialTimer = undefined
        if (this.closed || !this.cloudEnabled()) return
        const access = this.runtime()?.betaVerification
        if (!access) return
        void Promise.resolve(access.ensureSignedIn ? access.ensureSignedIn() : access.isSignedIn())
          .then((signedIn) => {
            if (!this.closed && signedIn) void this.getBetaStatus(true)
          })
          .catch(() => {})
      }, this.betaInitialFetchDelayMs)
      this.betaInitialTimer.unref?.()
    }
    if (this.automatic() === 'off') return
    this.startupTimer = setTimeout(() => {
      this.startupTimer = undefined
      if (this.closed || this.phase !== 'idle' || this.automatic() === 'off') return
      void this.performCheck(false).catch(() => {})
    }, STARTUP_CHECK_DELAY_MS)
    this.startupTimer.unref?.()
  }

  close(): void {
    this.closed = true
    if (this.startupTimer) {
      clearTimeout(this.startupTimer)
      this.startupTimer = undefined
    }
    if (this.betaInitialTimer) {
      clearTimeout(this.betaInitialTimer)
      this.betaInitialTimer = undefined
    }
    if (this.betaTickTimer) {
      clearInterval(this.betaTickTimer)
      this.betaTickTimer = undefined
    }
    this.clearAutoRestartTimer()
    this.activeRequest?.abort()
    this.activeRequest = undefined
    this.activeSourceId = null
    this.shutdown.abort()
  }

  private channel(): UpdateChannel {
    return this.opts.settings.snapshot().updates.channel === 'beta' ? 'beta' : 'stable'
  }

  private automatic(): DesktopUpdateAutomatic {
    const raw = this.opts.settings.snapshot().updates.automatic
    if (raw === 'restart' || raw === 'notify' || raw === 'off') return raw
    return 'download'
  }

  private configuredSource(): SourceChoice {
    return this.opts.settings.snapshot().updates.source === 'github' ? 'github' : 'auto'
  }

  private effectiveSource(): SourceChoice {
    const snapshot = this.opts.settings.snapshot() as {
      cloud?: { enabled?: boolean }
      updates: { source?: SourceChoice }
    }
    if (snapshot.cloud?.enabled === false) return 'github'
    return snapshot.updates.source === 'github' ? 'github' : 'auto'
  }

  private endpointsFor(source: SourceChoice): ResolvedEndpoint[] {
    if (source === 'github' || this.mirrors.length === 0) {
      return [GITHUB_ENDPOINT]
    }
    return [
      ...this.mirrors.map((mirror) => ({ id: mirror.id, mirrorBaseUrl: mirror.baseUrl })),
      GITHUB_ENDPOINT,
    ]
  }

  private isSkipped(version: string | null | undefined): boolean {
    return isUpdateSkipped({ skipped: this.skippedVersion }, version)
  }

  private modeFor(candidate: CandidateRelease | null): 'install' | 'link' {
    if (
      !this.development &&
      candidate &&
      candidate.installerName !== null &&
      candidate.hasChecksums
    ) {
      return 'install'
    }
    return 'link'
  }

  private bump(emit = true): void {
    this.revision += 1
    if (emit && !this.closed) this.opts.onChanged()
  }

  private async ensureStateLoaded(): Promise<void> {
    if (this.stateLoaded) return
    if (!this.stateLoadPromise) {
      this.stateLoadPromise = (async () => {
        try {
          await checkStore(this.stateFile)
          const text = await readFile(this.stateFile, 'utf8').catch(
            (error: NodeJS.ErrnoException) => {
              if (error.code === 'ENOENT') return null
              throw error
            },
          )
          const raw: unknown = text ? JSON.parse(text) : null
          const record =
            raw && typeof raw === 'object' && !Array.isArray(raw)
              ? (raw as Record<string, unknown>)
              : null
          const storedSkip = record ? record.skippedVersion : null
          const normalizedSkip = skipTarget(storedSkip, this.current)
          this.skippedVersion = normalizedSkip

          const storedLastRun = record ? normalizeReleaseVersion(record.lastRunVersion) : null
          if (!this.development && storedLastRun) {
            if (compareReleaseVersions(this.current, storedLastRun) > 0) {
              this.updatedFrom = storedLastRun
            }
          }
          this.lastRunVersion = this.development ? storedLastRun : this.current

          const rawMinutes = record?.versionActiveMinutes
          if (
            rawMinutes &&
            typeof rawMinutes === 'object' &&
            !Array.isArray(rawMinutes) &&
            normalizeReleaseVersion((rawMinutes as Record<string, unknown>).version) ===
              this.current &&
            typeof (rawMinutes as Record<string, unknown>).minutes === 'number' &&
            Number.isFinite((rawMinutes as Record<string, unknown>).minutes) &&
            ((rawMinutes as Record<string, unknown>).minutes as number) >= 0
          ) {
            this.versionActiveMinutes = {
              version: this.current,
              minutes: Math.floor((rawMinutes as Record<string, unknown>).minutes as number),
            }
          } else {
            this.versionActiveMinutes = { version: this.current, minutes: 0 }
          }

          const rawDismissed = record
            ? normalizeReleaseVersion(record.dismissedBetaPromptVersion)
            : null
          this.dismissedBetaPromptVersion = rawDismissed === this.current ? this.current : null

          const rawSnooze = record?.snoozedBetaPrompt
          if (
            rawSnooze &&
            typeof rawSnooze === 'object' &&
            !Array.isArray(rawSnooze) &&
            normalizeReleaseVersion((rawSnooze as Record<string, unknown>).version) ===
              this.current &&
            typeof (rawSnooze as Record<string, unknown>).untilMinutes === 'number' &&
            Number.isFinite((rawSnooze as Record<string, unknown>).untilMinutes)
          ) {
            this.snoozedBetaPrompt = {
              version: this.current,
              untilMinutes: Math.max(
                0,
                Math.floor((rawSnooze as Record<string, unknown>).untilMinutes as number),
              ),
            }
          } else {
            this.snoozedBetaPrompt = null
          }

          const needsPersist =
            (storedSkip !== null && storedSkip !== undefined && normalizedSkip === null) ||
            (!this.development && storedLastRun !== this.current)
          if (needsPersist) {
            await this.persistState()
          }
        } catch {
          this.skippedVersion = null
          this.versionActiveMinutes = { version: this.current, minutes: 0 }
        } finally {
          this.stateLoaded = true
        }
      })()
    }
    await this.stateLoadPromise
  }

  private persistState(): Promise<void> {
    const payload: PersistedDesktopUpdatesState = {
      skippedVersion: this.skippedVersion,
      lastRunVersion: this.lastRunVersion,
      versionActiveMinutes: this.versionActiveMinutes,
      dismissedBetaPromptVersion: this.dismissedBetaPromptVersion,
      snoozedBetaPrompt: this.snoozedBetaPrompt,
    }
    this.stateSaveQueue = this.stateSaveQueue
      .then(async () => {
        if (this.closed) return
        const tmpFile = `${this.stateFile}.${process.pid}.${randomUUID()}.tmp`
        await checkStore(this.stateFile)
        await checkStore(tmpFile)
        try {
          await writeFile(tmpFile, `${JSON.stringify(payload)}\n`, {
            encoding: 'utf8',
            mode: 0o600,
          })
          await rename(tmpFile, this.stateFile)
        } catch (error) {
          await rm(tmpFile, { force: true }).catch(() => {})
          throw error
        }
      })
      .catch(() => {
        writeLog('warn', 'desktop-updates', 'state_save_failed')
      })
    return this.stateSaveQueue
  }

  private persistSkippedVersion(version: string | null): Promise<void> {
    this.skippedVersion = version
    return this.persistState()
  }

  private async evaluateIdleForAutoRestart(): Promise<boolean> {
    if (this.canAutoRestartCustom) {
      this.busySummary = null
      try {
        return Boolean(await this.canAutoRestartCustom())
      } catch {
        return false
      }
    }
    const rt = this.runtime()
    if (!rt?.queryBusySessions && !rt?.queryBusyTerminals) {
      this.busySummary = null
      return true
    }
    try {
      const [sessRes, termRes] = await Promise.all([
        rt.queryBusySessions
          ? rt.queryBusySessions(BUSY_QUERY_TIMEOUT_MS)
          : Promise.resolve<DesktopBusyQueryResult<BusySession>>({ ok: true, items: [] }),
        rt.queryBusyTerminals
          ? rt.queryBusyTerminals(BUSY_QUERY_TIMEOUT_MS)
          : Promise.resolve<DesktopBusyQueryResult<BusyTerminal>>({ ok: true, items: [] }),
      ])
      if (!sessRes.ok || !termRes.ok) {
        return false
      }
      if (sessRes.items.length === 0 && termRes.items.length === 0) {
        this.busySummary = null
        return true
      }
      this.busySummary = {
        sessions: sessRes.items.length,
        waitableSessions: sessRes.items.filter(restartWaitsFor).length,
        terminals: termRes.items.length,
      }
      return false
    } catch {
      return false
    }
  }

  private clearAutoRestartTimer(): void {
    this.autoRestartRun += 1
    if (this.autoRestartTimer) {
      clearTimeout(this.autoRestartTimer)
      this.autoRestartTimer = undefined
    }
  }

  private cancelAutoRestart(rememberVersion: boolean): boolean {
    const wasActive =
      this.autoRestartState === 'scheduled' || this.autoRestartState === 'waiting_idle'
    this.clearAutoRestartTimer()
    if (rememberVersion && this.downloaded) {
      this.autoRestartHandledVersion = this.downloaded.version
    }
    if (this.autoRestartState !== 'triggered') {
      this.autoRestartState = null
    }
    return wasActive
  }

  private scheduleAutoRestart(version: string): void {
    if (
      this.closed ||
      this.development ||
      this.phase !== 'ready' ||
      !this.downloaded ||
      this.downloaded.version !== version ||
      this.automatic() !== 'restart' ||
      this.isSkipped(version) ||
      this.autoRestartHandledVersion === version
    ) {
      return
    }
    this.clearAutoRestartTimer()
    const run = this.autoRestartRun
    this.autoRestartState = 'scheduled'
    this.bump()

    let idleStreak = 0
    const tick = async (): Promise<void> => {
      if (this.closed || run !== this.autoRestartRun) return
      if (
        this.phase !== 'ready' ||
        !this.downloaded ||
        this.downloaded.version !== version ||
        this.automatic() !== 'restart' ||
        this.isSkipped(version)
      ) {
        this.autoRestartState = null
        this.bump()
        return
      }
      const prevBusyKey = JSON.stringify(this.busySummary)
      const idle = await this.evaluateIdleForAutoRestart()
      if (this.closed || run !== this.autoRestartRun) return
      if (!idle) {
        idleStreak = 0
        const nextBusyKey = JSON.stringify(this.busySummary)
        if (this.autoRestartState !== 'waiting_idle' || prevBusyKey !== nextBusyKey) {
          this.autoRestartState = 'waiting_idle'
          this.bump()
        }
        this.autoRestartTimer = setTimeout(() => {
          this.autoRestartTimer = undefined
          void tick()
        }, this.autoRestartPollMs)
        this.autoRestartTimer.unref?.()
        return
      }
      idleStreak += 1
      if (idleStreak < this.autoRestartIdleChecks) {
        this.autoRestartTimer = setTimeout(() => {
          this.autoRestartTimer = undefined
          void tick()
        }, this.autoRestartPollMs)
        this.autoRestartTimer.unref?.()
        return
      }
      this.autoRestartHandledVersion = version
      try {
        // Wait-for-idle automatic restarts are confirmed idle; never write an interruption resume manifest.
        await clearUpdateResume(this.opts.profile)
        const { shouldQuit } = await this.executeVerifiedInstall(this.downloaded, false)
        if (this.closed || run !== this.autoRestartRun) return
        this.autoRestartState = 'triggered'
        this.busySummary = null
        this.pendingQuit = shouldQuit
        this.bump()
      } catch {
        if (this.closed || run !== this.autoRestartRun) return
        this.autoRestartState = null
      }
    }

    this.autoRestartTimer = setTimeout(() => {
      this.autoRestartTimer = undefined
      void tick()
    }, this.autoRestartDelayMs)
    this.autoRestartTimer.unref?.()
  }

  /**
   * Reconciles live updater state with the latest `updates.{channel,automatic,source}` and
   * `cloud.enabled` settings. Safe to call after any settings patch or external sync.
   */
  syncPreferences(): void {
    if (this.closed) return
    const nextChannel = this.channel()
    const nextAuto = this.automatic()
    const nextEffectiveSource = this.effectiveSource()
    const nextCloudEnabled = this.cloudEnabled()
    const channelChanged = nextChannel !== this.lastKnownChannel
    const autoChanged = nextAuto !== this.lastKnownAutomatic
    const sourceChanged = nextEffectiveSource !== this.lastKnownEffectiveSource
    const cloudChanged = nextCloudEnabled !== this.lastKnownCloudEnabled

    this.lastKnownChannel = nextChannel
    this.lastKnownAutomatic = nextAuto
    this.lastKnownEffectiveSource = nextEffectiveSource
    this.lastKnownCloudEnabled = nextCloudEnabled

    if (cloudChanged) {
      this.betaCached = null
      this.betaLastAttemptAt = null
      this.betaLastError = null
      if (!this.development && nextCloudEnabled) {
        void this.getBetaStatus(true).catch(() => {})
      }
    } else if (channelChanged && nextChannel === 'beta' && !this.development && nextCloudEnabled) {
      const cached = this.betaCached?.version === this.current ? this.betaCached : null
      if (!cached || cached.status === null || cached.status.gateStatus === null) {
        void this.getBetaStatus(true).catch(() => {})
      }
    }

    if (nextAuto === 'off' && this.startupTimer) {
      clearTimeout(this.startupTimer)
      this.startupTimer = undefined
    }
    if (nextAuto !== 'restart') {
      this.cancelAutoRestart(false)
    } else if (autoChanged && this.downloaded) {
      // Explicitly switching back to Automatic::Restart re-arms auto-restart for the ready version.
      this.autoRestartHandledVersion = null
    }

    if (channelChanged) {
      if (this.activeRequest) {
        this.activeRequest.abort()
        this.activeRequest = undefined
        this.activeSourceId = null
      }
      this.cancelAutoRestart(false)
      this.candidate = null
      this.downloaded = null
      this.checked = false
      this.checkedChannel = null
      this.phase = 'idle'
      this.progress = null
      this.errorCode = null
      this.bump()
      if (!this.development && nextAuto !== 'off') {
        void this.performCheck(false).catch(() => {})
      }
      return
    }

    if (sourceChanged) {
      if (
        nextEffectiveSource === 'github' &&
        this.activeRequest &&
        this.activeSourceId &&
        this.activeSourceId !== 'github'
      ) {
        const resumeDownload = this.phase === 'downloading' ? this.candidate : null
        this.activeRequest.abort()
        this.activeRequest = undefined
        this.activeSourceId = null
        if (resumeDownload && !this.isSkipped(resumeDownload.version)) {
          this.phase = 'available'
          this.progress = null
          this.bump()
          void this.performDownload(resumeDownload).catch(() => {})
          return
        }
        this.phase = this.candidate ? 'available' : 'idle'
        this.progress = null
        this.bump()
        void this.performCheck(false).catch(() => {})
        return
      }
      if (
        nextEffectiveSource === 'auto' &&
        this.mirrors.length > 0 &&
        this.phase === 'error' &&
        this.errorCode === 'network' &&
        this.lastErrorGithubOnly
      ) {
        this.bump()
        void this.performCheck(false).catch(() => {})
        return
      }
    }

    if (channelChanged || autoChanged || sourceChanged) {
      this.bump()
    }

    if (!this.development) {
      if (
        (nextAuto === 'download' || nextAuto === 'restart') &&
        this.phase === 'available' &&
        this.candidate &&
        this.modeFor(this.candidate) === 'install' &&
        !this.isSkipped(this.candidate.version)
      ) {
        void this.performDownload(this.candidate).catch(() => {})
        return
      }
      if (
        nextAuto === 'restart' &&
        this.phase === 'ready' &&
        this.downloaded &&
        !this.isSkipped(this.downloaded.version) &&
        this.autoRestartState === null
      ) {
        this.scheduleAutoRestart(this.downloaded.version)
      }
    }
  }

  snapshot(extra?: { shouldQuit?: boolean }): DesktopUpdateSnapshot {
    const channel = this.channel()
    const source = this.configuredSource()
    const effectiveSource = this.effectiveSource()
    const automatic = this.automatic()
    const target = this.downloaded?.version ?? this.candidate?.version ?? null
    const skipped = this.isSkipped(target)
    const mode = this.downloaded ? 'install' : this.modeFor(this.candidate)
    const canCheck = this.phase !== 'checking' && this.phase !== 'downloading'
    const canDownload =
      !this.development &&
      mode === 'install' &&
      !!target &&
      (this.phase === 'available' || this.phase === 'error')
    const canInstall =
      !this.development && this.phase === 'ready' && !!this.downloaded && mode === 'install'
    const canCancel =
      this.phase === 'downloading' ||
      this.autoRestartState === 'scheduled' ||
      this.autoRestartState === 'waiting_idle'
    const canReveal = this.phase === 'ready' && !!this.downloaded
    const canSkip =
      !!target &&
      !skipped &&
      (this.phase === 'available' || this.phase === 'ready') &&
      skipTarget(target, this.current) !== null
    const canUnskip = this.skippedVersion !== null
    const resolvedSourceId = this.downloaded?.sourceId ?? this.candidate?.sourceId ?? null
    const shouldQuit = Boolean(extra?.shouldQuit || this.pendingQuit)
    return {
      action: 'desktopUpdate',
      revision: this.revision,
      current: this.current,
      updatedFrom: this.updatedFrom,
      development: this.development,
      channel,
      source,
      effectiveSource,
      resolvedSourceId,
      hasMirrors: this.mirrors.length > 0,
      automatic,
      phase: this.phase,
      mode,
      checked: this.checked && this.checkedChannel === channel,
      target,
      progress: this.phase === 'downloading' ? this.progress : null,
      skippedVersion: this.skippedVersion,
      skipped,
      autoRestart: this.autoRestartState,
      busySummary: this.autoRestartState === 'waiting_idle' ? this.busySummary : null,
      betaStatus: this.betaSummary(),
      canCheck,
      canDownload,
      canInstall,
      canCancel,
      canReveal,
      canSkip,
      canUnskip,
      errorCode: this.phase === 'error' ? this.errorCode : null,
      ...(shouldQuit ? { shouldQuit: true } : {}),
    }
  }

  async handle(
    data: Record<string, unknown>,
    locale: Locale = 'en',
  ): Promise<DesktopUpdateSnapshot | DesktopReleaseNotesRange | BetaVerificationSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    await this.ensureStateLoaded()
    const command = data.command
    if (typeof command !== 'string' || !COMMANDS.has(command)) {
      throw new PreviewError('invalid_request')
    }
    if (command === 'releaseNotes') {
      return this.handleReleaseNotes(data, locale)
    }
    if (
      command === 'betaStatus' ||
      command === 'betaVote' ||
      command === 'betaDismiss' ||
      command === 'betaSnooze'
    ) {
      return this.handleBeta(data)
    }
    const allowedKeys = new Set(['action', 'command', 'revision', 'confirmed', 'version'])
    if (Object.keys(data).some((key) => !allowedKeys.has(key))) {
      throw new PreviewError('unexpected_field')
    }
    if (command === 'dismissUpdated') {
      if (this.updatedFrom !== null) {
        this.updatedFrom = null
        this.bump()
      }
      return this.snapshot()
    }
    if (command === 'syncPreferences') {
      this.syncPreferences()
      return this.snapshot()
    }
    if (command === 'status') {
      this.syncPreferences()
      return this.snapshot()
    }
    if (command === 'check') {
      await this.performCheck(true)
      return this.snapshot()
    }
    if (command === 'cancel') {
      let changed = false
      if (this.phase === 'downloading' && this.activeRequest) {
        this.activeRequest.abort()
        this.activeRequest = undefined
        this.activeSourceId = null
        this.phase = this.candidate ? 'available' : 'idle'
        this.progress = null
        this.errorCode = null
        changed = true
      }
      if (this.cancelAutoRestart(true)) {
        this.busySummary = null
        changed = true
      }
      await clearUpdateResume(this.opts.profile)
      if (changed) this.bump()
      return this.snapshot()
    }

    const rev = data.revision
    if (typeof rev !== 'number' || rev !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (command === 'skip') {
      if (this.phase === 'checking' || this.phase === 'downloading') {
        throw new PreviewError('conflict')
      }
      const rawTarget =
        data.version !== undefined
          ? data.version
          : (this.downloaded?.version ?? this.candidate?.version)
      const normalized = skipTarget(rawTarget, this.current)
      if (!normalized) throw new PreviewError('invalid_request')
      this.cancelAutoRestart(false)
      this.busySummary = null
      await clearUpdateResume(this.opts.profile)
      await this.persistSkippedVersion(normalized)
      this.bump()
      return this.snapshot()
    }
    if (command === 'unskip') {
      if (this.skippedVersion !== null) {
        await this.persistSkippedVersion(null)
        this.autoRestartHandledVersion = null
        this.bump()
        this.syncPreferences()
      }
      return this.snapshot()
    }
    if (command === 'download') {
      if (data.confirmed !== true) throw new PreviewError('operation_restricted')
      if (this.development || !this.candidate || this.modeFor(this.candidate) !== 'install') {
        throw new PreviewError('operation_restricted')
      }
      if (this.phase !== 'available' && this.phase !== 'error') {
        throw new PreviewError('conflict')
      }
      if (this.isSkipped(this.candidate.version)) {
        await this.persistSkippedVersion(null)
      }
      void this.performDownload(this.candidate).catch(() => {})
      return this.snapshot()
    }
    if (command === 'reveal') {
      if (this.phase !== 'ready' || !this.downloaded) throw new PreviewError('operation_restricted')
      const ok = await this.revealImpl(this.downloaded.filePath)
      if (!ok) throw new PreviewError('request_failed')
      return this.snapshot()
    }
    // command === 'install'
    if (data.confirmed !== true) throw new PreviewError('operation_restricted')
    if (this.development || this.phase !== 'ready' || !this.downloaded) {
      throw new PreviewError('operation_restricted')
    }
    if (this.isSkipped(this.downloaded.version)) {
      await this.persistSkippedVersion(null)
    }
    this.clearAutoRestartTimer()
    this.busySummary = null
    this.autoRestartHandledVersion = this.downloaded.version
    const { shouldQuit } = await this.executeVerifiedInstall(this.downloaded, true)
    this.pendingQuit = shouldQuit
    return this.snapshot({ shouldQuit })
  }

  private async executeVerifiedInstall(
    staged: {
      version: string
      filePath: string
      sha256: string
    },
    captureResume: boolean,
  ): Promise<{ shouldQuit: boolean }> {
    let wroteResume = false
    try {
      await checkStore(staged.filePath)
      const actualSha256 = await hashFileSha256(staged.filePath)
      if (actualSha256 !== staged.sha256) {
        await clearUpdateResume(this.opts.profile)
        this.downloaded = null
        this.phase = 'error'
        this.errorCode = 'checksum'
        this.bump()
        throw new PreviewError('request_failed')
      }
      if (captureResume) {
        const queryResume = this.runtime()?.queryUpdateResumeSessions
        if (queryResume) {
          try {
            const sessions = await queryResume(UPDATE_RESUME_TIMEOUT_MS)
            wroteResume = await saveUpdateResume(this.opts.profile, {
              fromVersion: this.current,
              sessions,
              now: this.now(),
            })
          } catch {
            writeLog('warn', 'desktop-updates', 'update_resume_capture_failed')
            await clearUpdateResume(this.opts.profile)
          }
        }
      }
      const result = await this.launchImpl(staged.filePath, this.platform)
      // On platforms where launching the installer does not quit the app immediately (e.g. DMG/deb),
      // clear the manifest so a later manual restart does not falsely resume old sessions.
      if (wroteResume && !result.shouldQuit) {
        await clearUpdateResume(this.opts.profile)
      }
      return result
    } catch (error) {
      if (wroteResume) {
        await clearUpdateResume(this.opts.profile)
      }
      if (error instanceof PreviewError) throw error
      writeLog('warn', 'desktop-updates', 'installer_launch_failed')
      this.phase = 'error'
      this.errorCode = 'install'
      this.bump()
      throw new PreviewError('request_failed')
    }
  }

  // ---- Cross-version release notes (Ariember/Kettu GitHub + cache + mirror fallback) ----

  private async loadNotesCache(): Promise<Map<string, CachedReleaseNotesEntry>> {
    if (this.notesCacheEntries) return this.notesCacheEntries
    const entries = new Map<string, CachedReleaseNotesEntry>()
    try {
      await checkStore(this.notesCacheFile)
      const fileStat = await stat(this.notesCacheFile).catch((e: NodeJS.ErrnoException) => {
        if (e.code === 'ENOENT') return null
        throw e
      })
      if (fileStat && fileStat.size <= RELEASE_NOTES_MAX_CACHE_BYTES) {
        const text = await readFile(this.notesCacheFile, 'utf8')
        const parsed: unknown = JSON.parse(text)
        if (
          parsed &&
          typeof parsed === 'object' &&
          !Array.isArray(parsed) &&
          (parsed as Record<string, unknown>).version === 1 &&
          Array.isArray((parsed as Record<string, unknown>).entries)
        ) {
          for (const raw of (parsed as { entries: unknown[] }).entries) {
            if (!raw || typeof raw !== 'object' || Array.isArray(raw)) continue
            const rec = raw as Record<string, unknown>
            const ver = normalizeReleaseVersion(rec.version)
            if (!ver || typeof rec.body !== 'string' || !rec.body.trim()) continue
            if (Buffer.byteLength(rec.body, 'utf8') > RELEASE_NOTES_MAX_BYTES) continue
            entries.set(ver, {
              version: ver,
              body: redactLogText(rec.body),
              htmlUrl: releaseUrl(ver),
              publishedAt: normalizePublishedAt(rec.publishedAt ?? null),
              etag: normalizeEtag(rec.etag ?? null),
              source: rec.source === 'manifest' ? 'manifest' : 'github',
              updatedAt:
                typeof rec.updatedAt === 'number' && Number.isFinite(rec.updatedAt)
                  ? rec.updatedAt
                  : 0,
            })
          }
        }
      }
    } catch {
      writeLog('warn', 'desktop-updates', 'release_notes_cache_unavailable')
    }
    this.notesCacheEntries = entries
    return entries
  }

  private async saveNotesCacheEntry(entry: CachedReleaseNotesEntry): Promise<void> {
    const entries = await this.loadNotesCache()
    entries.delete(entry.version)
    entries.set(entry.version, entry)
    while (entries.size > RELEASE_NOTES_CACHE_LIMIT) {
      const oldest = entries.keys().next().value
      if (!oldest) break
      entries.delete(oldest)
    }
    const snapshot = [...entries.values()]
    this.notesCacheSaveQueue = this.notesCacheSaveQueue
      .then(async () => {
        if (this.closed) return
        const tmp = `${this.notesCacheFile}.${process.pid}.${randomUUID()}.tmp`
        await checkStore(this.notesCacheFile)
        await checkStore(tmp)
        try {
          await writeFile(tmp, `${JSON.stringify({ version: 1, entries: snapshot })}\n`, {
            encoding: 'utf8',
            mode: 0o600,
          })
          await rename(tmp, this.notesCacheFile)
        } catch (error) {
          await rm(tmp, { force: true }).catch(() => {})
          throw error
        }
      })
      .catch(() => {
        writeLog('warn', 'desktop-updates', 'release_notes_cache_save_failed')
      })
    await this.notesCacheSaveQueue
  }

  private async fetchSingleReleaseNotes(
    version: string,
    refresh: boolean,
  ): Promise<{ entry: CachedReleaseNotesEntry; stale: boolean }> {
    const cache = await this.loadNotesCache()
    const cached = cache.get(version) ?? null
    const now = this.now()
    if (
      cached &&
      !refresh &&
      cached.updatedAt <= now &&
      now - cached.updatedAt < RELEASE_NOTES_FRESH_MS
    ) {
      return { entry: cached, stale: false }
    }
    const headers: Record<string, string> = {
      Accept: 'application/vnd.github+json',
      'X-GitHub-Api-Version': '2022-11-28',
      'User-Agent': `Kettu/${this.current} (${this.platform}; ${this.arch})`,
    }
    if (cached?.etag && !refresh) headers['If-None-Match'] = cached.etag
    try {
      const url = releaseApiUrl(version)
      if (!allowedGithubApiUrl(url)) throw new Error('disallowed_api_url')
      const response = await this.fetchImpl(url, {
        headers,
        redirect: 'error',
        credentials: 'omit',
        referrerPolicy: 'no-referrer',
        signal: AbortSignal.any([
          this.shutdown.signal,
          AbortSignal.timeout(RELEASE_NOTES_TIMEOUT_MS),
        ]),
      })
      if (response.status === 304 && cached && headers['If-None-Match']) {
        const refreshed = { ...cached, updatedAt: this.now() }
        await this.saveNotesCacheEntry(refreshed)
        return { entry: refreshed, stale: false }
      }
      if (!response.ok) {
        await response.body?.cancel()
        throw new Error(`release_notes_status_${response.status}`)
      }
      const bytes = await readBoundedBytes(response, MAX_API_BYTES)
      const parsed = parseReleaseNotesPayload(
        JSON.parse(bytes.toString('utf8')),
        version,
        response.headers.get('etag'),
        this.now(),
        'github',
      )
      if (!parsed) throw new Error('invalid_release_notes')
      await this.saveNotesCacheEntry(parsed)
      return { entry: parsed, stale: false }
    } catch {
      if (this.effectiveSource() === 'auto' && this.mirrors.length > 0) {
        const mirrorEntry = await this.fetchMirrorReleaseNotes(version).catch(() => null)
        if (mirrorEntry) {
          await this.saveNotesCacheEntry(mirrorEntry)
          return { entry: mirrorEntry, stale: false }
        }
      }
      if (cached) return { entry: cached, stale: true }
      throw new PreviewError('request_failed')
    }
  }

  private async fetchMirrorReleaseNotes(version: string): Promise<CachedReleaseNotesEntry | null> {
    for (const mirror of this.mirrors) {
      const url = `${mirror.baseUrl}/notes/v${encodeURIComponent(version)}.json`
      if (!allowedMirrorUrl(url, mirror.baseUrl)) continue
      try {
        const response = await this.fetchImpl(url, {
          headers: {
            Accept: 'application/json',
            'User-Agent': `Kettu/${this.current} (${this.platform}; ${this.arch})`,
          },
          redirect: 'error',
          credentials: 'omit',
          referrerPolicy: 'no-referrer',
          signal: AbortSignal.any([
            this.shutdown.signal,
            AbortSignal.timeout(RELEASE_NOTES_TIMEOUT_MS),
          ]),
        })
        if (!response.ok) {
          await response.body?.cancel()
          continue
        }
        const bytes = await readBoundedBytes(response, MAX_API_BYTES)
        const parsed = parseReleaseNotesPayload(
          JSON.parse(bytes.toString('utf8')),
          version,
          response.headers.get('etag'),
          this.now(),
          'manifest',
        )
        if (parsed) return parsed
      } catch {
        continue
      }
    }
    return null
  }

  async handleReleaseNotes(
    data: Record<string, unknown>,
    locale: Locale = 'en',
  ): Promise<DesktopReleaseNotesRange> {
    if (this.closed) throw new PreviewError('operation_restricted')
    await this.ensureStateLoaded()
    const allowedKeys = new Set([
      'action',
      'command',
      'fromVersion',
      'toVersion',
      'refresh',
      'limit',
      'range',
    ])
    if (Object.keys(data).some((key) => !allowedKeys.has(key))) {
      throw new PreviewError('unexpected_field')
    }
    if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    if (data.range !== undefined && typeof data.range !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const refresh = data.refresh === true
    const rawLimit = data.limit
    if (rawLimit !== undefined && (typeof rawLimit !== 'number' || !Number.isFinite(rawLimit))) {
      throw new PreviewError('invalid_request')
    }
    const limit =
      typeof rawLimit === 'number' && rawLimit > 0
        ? Math.max(1, Math.min(RELEASE_NOTES_RANGE_MAX_LIMIT, Math.floor(rawLimit)))
        : RELEASE_NOTES_RANGE_DEFAULT_LIMIT

    const defaultTo = this.downloaded?.version ?? this.candidate?.version ?? this.current
    const rawTo = data.toVersion !== undefined ? data.toVersion : defaultTo
    const toVersion = normalizeReleaseVersion(rawTo)
    if (!toVersion) throw new PreviewError('invalid_request')
    if (toVersion === '0.0.0') {
      return {
        action: 'releaseNotes',
        version: '0.0.0',
        fromVersion: null,
        toVersion: '0.0.0',
        development: true,
        releases: [],
      }
    }

    let rawFrom: unknown = data.fromVersion
    if (rawFrom === undefined && toVersion === this.current) {
      rawFrom = this.updatedFrom
    }
    if (rawFrom !== undefined && rawFrom !== null && typeof rawFrom !== 'string') {
      throw new PreviewError('invalid_request')
    }
    const normalizedFrom = rawFrom ? normalizeReleaseVersion(rawFrom) : null
    if (rawFrom && !normalizedFrom) throw new PreviewError('invalid_request')
    const fromVersion =
      normalizedFrom && compareReleaseVersions(normalizedFrom, toVersion) < 0
        ? normalizedFrom
        : null

    if (!fromVersion || isAdjacentPatchUpgrade(fromVersion, toVersion)) {
      const { entry, stale } = await this.fetchSingleReleaseNotes(toVersion, refresh)
      return {
        action: 'releaseNotes',
        version: toVersion,
        fromVersion,
        toVersion,
        ...(stale ? { stale: true } : {}),
        releases: [projectReleaseNotesEntry(entry, locale, stale)],
      }
    }

    const includePrerelease = isPrereleaseVersion(toVersion)
    const byVersion = new Map<string, { entry: CachedReleaseNotesEntry; stale: boolean }>()
    let truncated = false
    let listFailed = false
    let reachedFrom = false

    try {
      for (let page = 1; page <= RELEASE_NOTES_LIST_MAX_PAGES; page++) {
        const url = `${GITHUB_RELEASES_LIST_API_URL}?per_page=${RELEASE_NOTES_LIST_PER_PAGE}&page=${page}`
        if (!allowedGithubApiUrl(url)) throw new Error('disallowed_api_url')
        const response = await this.fetchImpl(url, {
          headers: {
            Accept: 'application/vnd.github+json',
            'X-GitHub-Api-Version': '2022-11-28',
            'User-Agent': `Kettu/${this.current} (${this.platform}; ${this.arch})`,
          },
          redirect: 'error',
          credentials: 'omit',
          referrerPolicy: 'no-referrer',
          signal: AbortSignal.any([
            this.shutdown.signal,
            AbortSignal.timeout(RELEASE_NOTES_TIMEOUT_MS),
          ]),
        })
        if (!response.ok) {
          await response.body?.cancel()
          throw new Error(`release_list_status_${response.status}`)
        }
        const bytes = await readBoundedBytes(response, MAX_API_BYTES)
        const list: unknown = JSON.parse(bytes.toString('utf8'))
        if (!Array.isArray(list) || list.length === 0) break

        for (const item of list) {
          const entry = parseReleaseNotesPayload(item, null, null, this.now(), 'github')
          if (!entry) continue
          if (!includePrerelease && isPrereleaseVersion(entry.version)) continue
          if (compareReleaseVersions(entry.version, fromVersion) <= 0) {
            reachedFrom = true
            continue
          }
          if (compareReleaseVersions(entry.version, toVersion) > 0) continue
          if (!byVersion.has(entry.version)) {
            byVersion.set(entry.version, { entry, stale: false })
            await this.saveNotesCacheEntry(entry)
          }
        }
        if (byVersion.size > limit) {
          truncated = true
          break
        }
        if (reachedFrom || list.length < RELEASE_NOTES_LIST_PER_PAGE) break
      }

      if (!byVersion.has(toVersion)) {
        const single = await this.fetchSingleReleaseNotes(toVersion, refresh).catch(() => null)
        if (single) byVersion.set(single.entry.version, single)
      }
    } catch {
      listFailed = true
    }

    if (listFailed || byVersion.size === 0) {
      const cache = await this.loadNotesCache()
      for (const entry of cache.values()) {
        if (!includePrerelease && isPrereleaseVersion(entry.version)) continue
        if (compareReleaseVersions(entry.version, toVersion) > 0) continue
        if (compareReleaseVersions(entry.version, fromVersion) <= 0) continue
        if (!byVersion.has(entry.version)) {
          byVersion.set(entry.version, { entry, stale: true })
        }
      }
      if (!byVersion.has(toVersion) || refresh) {
        const single = await this.fetchSingleReleaseNotes(toVersion, refresh).catch(() => null)
        if (single) byVersion.set(single.entry.version, single)
      }
      if (this.effectiveSource() === 'auto' && this.mirrors.length > 0) {
        const fromParsed = parseReleaseVersion(fromVersion)
        const toParsed = parseReleaseVersion(toVersion)
        if (
          fromParsed &&
          toParsed &&
          fromParsed.pre.length === 0 &&
          toParsed.pre.length === 0 &&
          fromParsed.major === toParsed.major &&
          fromParsed.minor === toParsed.minor &&
          toParsed.patch > fromParsed.patch
        ) {
          const missing: string[] = []
          for (
            let patch = toParsed.patch - 1;
            patch > fromParsed.patch && missing.length < RELEASE_NOTES_MAX_MIRROR_PROBES;
            patch--
          ) {
            const candidate = `${toParsed.major}.${toParsed.minor}.${patch}`
            if (!byVersion.has(candidate)) missing.push(candidate)
          }
          const probed = await Promise.all(
            missing.map((ver) => this.fetchMirrorReleaseNotes(ver).catch(() => null)),
          )
          for (const entry of probed) {
            if (entry) {
              await this.saveNotesCacheEntry(entry)
              byVersion.set(entry.version, { entry, stale: false })
            }
          }
        }
      }
    }

    if (byVersion.size === 0) {
      throw new PreviewError('request_failed')
    }

    const sorted = [...byVersion.values()].sort((a, b) =>
      compareReleaseVersions(b.entry.version, a.entry.version),
    )
    if (sorted.length > limit) truncated = true
    const limited = sorted.slice(0, limit)
    const stale = limited.some((item) => item.stale)
    const partial = listFailed && !reachedFrom
    return {
      action: 'releaseNotes',
      version: toVersion,
      fromVersion,
      toVersion,
      ...(partial ? { partial: true } : {}),
      ...(truncated ? { truncated: true } : {}),
      ...(stale ? { stale: true } : {}),
      releases: limited.map((item) => projectReleaseNotesEntry(item.entry, locale, item.stale)),
    }
  }

  // ---- Fork-safe Beta Verification Voting (requires explicit betaVerification access provider) ----

  private betaActiveMinutes(): number {
    if (this.versionActiveMinutes?.version === this.current) {
      return this.versionActiveMinutes.minutes
    }
    return 0
  }

  private betaSnoozedUntil(): number | null {
    if (this.snoozedBetaPrompt?.version === this.current) {
      return this.snoozedBetaPrompt.untilMinutes
    }
    return null
  }

  private betaSummary(): DesktopBetaSummary | null {
    if (this.development) return null
    const cloudEnabled = this.cloudEnabled()
    if (!cloudEnabled) return null
    const access = this.runtime()?.betaVerification
    const hasBackend = Boolean(access)
    const signedIn = Boolean(access?.isSignedIn())
    const status =
      signedIn && this.betaCached?.version === this.current ? this.betaCached.status : null
    const activeMinutes = this.betaActiveMinutes()
    if (!status) {
      if (this.channel() !== 'beta' || !hasBackend) return null
      return {
        version: this.current,
        activeMinutes,
        minActiveMinutes: 0,
        gateStatus: null,
        approves: 0,
        minVoters: 0,
        approvalRate: 0,
        gateMet: false,
        approvePoints: 0,
        blockPoints: 0,
        myVerdict: null,
        myReportId: null,
        settlementStatus: null,
        settledPoints: null,
        canVote: false,
        eligible: false,
        showPrompt: false,
        signedIn,
        cloudEnabled,
        hasBackend,
        error: signedIn ? this.betaLastError : null,
      }
    }
    const votingOpen = isBetaVotingOpen(status)
    const isSettled = status.myVote?.settlementStatus === 'settled'
    const canVote = votingOpen && !isSettled
    const eligible = activeMinutes >= status.minActiveMinutes
    const dismissed = this.dismissedBetaPromptVersion === this.current
    const threshold = Math.max(status.minActiveMinutes, this.betaSnoozedUntil() ?? 0)
    const showPrompt =
      votingOpen && !dismissed && status.myVote === null && activeMinutes >= threshold
    return {
      version: status.version || this.current,
      activeMinutes,
      minActiveMinutes: status.minActiveMinutes,
      gateStatus: status.gateStatus,
      approves: status.summary.approves,
      minVoters: status.summary.minVoters,
      approvalRate: Math.round(
        status.summary.approvalRate > 1
          ? status.summary.approvalRate
          : status.summary.approvalRate * 100,
      ),
      gateMet: status.summary.gateMet,
      approvePoints: status.rewards.approveAccuratePoints,
      blockPoints: status.rewards.blockAccuratePoints,
      myVerdict: status.myVote?.verdict ?? null,
      myReportId: status.myVote?.reportId ?? null,
      settlementStatus: status.myVote?.settlementStatus ?? null,
      settledPoints: status.myVote?.settledPoints ?? null,
      canVote,
      eligible,
      showPrompt,
      signedIn,
      cloudEnabled,
      hasBackend,
      error: null,
    }
  }

  betaSnapshot(): BetaVerificationSnapshot {
    const cloudEnabled = this.cloudEnabled()
    const access = this.runtime()?.betaVerification
    const signedIn = !this.development && cloudEnabled && Boolean(access?.isSignedIn())
    const status =
      signedIn && this.betaCached?.version === this.current ? this.betaCached.status : null
    return {
      version: this.current,
      activeMinutes: this.betaActiveMinutes(),
      dismissedPrompt: this.dismissedBetaPromptVersion === this.current,
      snoozedUntilMinutes: this.betaSnoozedUntil(),
      signedIn,
      cloudEnabled,
      status,
      ...(signedIn && this.betaLastError ? { error: this.betaLastError } : {}),
    }
  }

  private shouldRevalidateBetaCache(cached: {
    version: string
    status: BetaVerificationStatus | null
    fetchedAt: number
  }): boolean {
    if (isBetaVotingOpen(cached.status)) return true
    return (
      this.channel() === 'beta' && (cached.status === null || cached.status.gateStatus === null)
    )
  }

  async recordBetaActiveMinute(): Promise<BetaVerificationSnapshot> {
    await this.ensureStateLoaded()
    const prevMinutes = this.betaActiveMinutes()
    const nextMinutes = prevMinutes + 1
    this.versionActiveMinutes = { version: this.current, minutes: nextMinutes }
    await this.persistState()
    const access = this.runtime()?.betaVerification
    const canFetch = !this.closed && !this.development && this.cloudEnabled() && Boolean(access)
    const cached = this.betaCached?.version === this.current ? this.betaCached : null
    if (canFetch && access) {
      const signedIn = access.isSignedIn()
      if (signedIn) {
        if (!cached) {
          if (
            this.betaLastAttemptAt === null ||
            this.now() - this.betaLastAttemptAt >= BETA_RETRY_DELAY_MS
          ) {
            void this.getBetaStatus(true)
          }
        } else if (isBetaVotingOpen(cached.status)) {
          const ageMs = this.now() - cached.fetchedAt
          const expired = ageMs >= this.betaCacheTtlMs
          const dismissed = this.dismissedBetaPromptVersion === this.current
          const promptThreshold = Math.max(
            cached.status!.minActiveMinutes,
            this.betaSnoozedUntil() ?? 0,
          )
          const crossingThreshold =
            !dismissed &&
            cached.status!.myVote === null &&
            prevMinutes < promptThreshold &&
            nextMinutes >= promptThreshold
          if (crossingThreshold && (expired || ageMs >= BETA_PROMPT_REVALIDATE_AGE_MS)) {
            this.betaCached = null
            void this.getBetaStatus(true)
            return this.betaSnapshot()
          }
          if (expired) {
            void this.getBetaStatus(true)
          }
        } else if (
          this.now() - cached.fetchedAt >= this.betaCacheTtlMs &&
          this.shouldRevalidateBetaCache(cached)
        ) {
          void this.getBetaStatus(true)
        }
      }
    }
    const snap = this.betaSnapshot()
    if (this.betaSummary()?.showPrompt) this.bump()
    return snap
  }

  async getBetaStatus(revalidate = false): Promise<BetaVerificationSnapshot> {
    await this.ensureStateLoaded()
    const access = this.runtime()?.betaVerification
    if (this.development || !this.cloudEnabled() || !access) {
      this.betaCached = null
      this.betaLastError = null
      return this.betaSnapshot()
    }
    const signedIn = access.ensureSignedIn ? await access.ensureSignedIn() : access.isSignedIn()
    if (!signedIn) {
      this.betaCached = null
      this.betaLastError = null
      return this.betaSnapshot()
    }
    const now = this.now()
    if (
      !revalidate &&
      this.betaCached &&
      this.betaCached.version === this.current &&
      now - this.betaCached.fetchedAt < this.betaCacheTtlMs
    ) {
      return this.betaSnapshot()
    }
    if (this.betaInflight) return this.betaInflight
    this.betaLastAttemptAt = now
    let run: Promise<BetaVerificationSnapshot> | null = null
    run = (async () => {
      try {
        const status = await access.fetchStatus(this.current)
        if (this.closed) return this.betaSnapshot()
        this.betaCached = { version: this.current, status, fetchedAt: this.now() }
        this.betaLastError = null
        this.bump()
        return this.betaSnapshot()
      } catch (error) {
        if (this.closed) return this.betaSnapshot()
        if (error instanceof NotSignedIn) {
          this.betaCached = null
          this.betaLastError = null
          return this.betaSnapshot()
        }
        // Fork builds querying a backend that does not track this version receive 404 -> stay silent.
        const isNotFound =
          (error instanceof AccountServiceError && error.status === 404) ||
          (typeof error === 'object' &&
            error !== null &&
            (error as { name?: unknown }).name === 'AccountServiceError' &&
            (error as { status?: unknown }).status === 404)
        if (isNotFound) {
          this.betaCached = { version: this.current, status: null, fetchedAt: this.now() }
          this.betaLastError = null
          this.bump()
          return this.betaSnapshot()
        }
        this.betaLastError = error instanceof Error ? error.message : String(error)
        this.bump()
        return this.betaSnapshot()
      } finally {
        if (this.betaInflight === run) this.betaInflight = null
      }
    })()
    this.betaInflight = run
    return run
  }

  async handleBeta(data: Record<string, unknown>): Promise<BetaVerificationSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    await this.ensureStateLoaded()
    const command = data.command
    if (command === 'betaStatus' || command === 'status') {
      const allowed = new Set(['action', 'command', 'revalidate'])
      if (Object.keys(data).some((k) => !allowed.has(k))) throw new PreviewError('unexpected_field')
      if (data.revalidate !== undefined && typeof data.revalidate !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return this.getBetaStatus(data.revalidate === true)
    }
    if (command === 'betaDismiss' || command === 'dismiss') {
      const allowed = new Set(['action', 'command'])
      if (Object.keys(data).some((k) => !allowed.has(k))) throw new PreviewError('unexpected_field')
      this.dismissedBetaPromptVersion = this.current
      this.snoozedBetaPrompt = null
      await this.persistState()
      this.bump()
      return this.betaSnapshot()
    }
    if (command === 'betaSnooze' || command === 'snooze') {
      const allowed = new Set(['action', 'command', 'minutes'])
      if (Object.keys(data).some((k) => !allowed.has(k))) throw new PreviewError('unexpected_field')
      const minutes =
        data.minutes === undefined
          ? DEFAULT_BETA_PROMPT_SNOOZE_MINUTES
          : typeof data.minutes === 'number' && Number.isFinite(data.minutes) && data.minutes >= 1
            ? Math.min(24 * 60, Math.floor(data.minutes))
            : null
      if (minutes === null) throw new PreviewError('invalid_request')
      this.snoozedBetaPrompt = {
        version: this.current,
        untilMinutes: this.betaActiveMinutes() + minutes,
      }
      await this.persistState()
      this.bump()
      return this.betaSnapshot()
    }
    if (command === 'betaVote' || command === 'vote') {
      const allowed = new Set(['action', 'command', 'verdict', 'reason', 'attachReport'])
      if (Object.keys(data).some((k) => !allowed.has(k))) throw new PreviewError('unexpected_field')
      const input = parseBetaVoteRequest(data)
      const access = this.runtime()?.betaVerification
      if (this.development || !this.cloudEnabled() || !access) {
        throw new PreviewError('operation_restricted')
      }
      const signedIn = access.ensureSignedIn ? await access.ensureSignedIn() : access.isSignedIn()
      if (!signedIn) {
        throw new PreviewError('operation_restricted')
      }
      let reportId: string | null = null
      if (
        input.verdict === 'block' &&
        input.attachReport &&
        input.reason &&
        access.submitDiagnosticReport
      ) {
        try {
          reportId = await access.submitDiagnosticReport(input.reason)
        } catch {
          reportId = null
        }
      }
      try {
        const status = await access.submitVote({
          version: this.current,
          verdict: input.verdict,
          os: this.platform,
          arch: this.arch,
          activeMinutes: this.betaActiveMinutes(),
          reason: input.reason,
          reportId,
        })
        this.betaCached = { version: this.current, status, fetchedAt: this.now() }
        this.betaLastError = null
        this.snoozedBetaPrompt = null
        this.bump()
        return this.betaSnapshot()
      } catch (error) {
        const looksClosed = isBetaVotingClosedError(error)
        const statusCode =
          error instanceof AccountServiceError
            ? error.status
            : typeof error === 'object' &&
                error !== null &&
                (error as { name?: unknown }).name === 'AccountServiceError' &&
                typeof (error as { status?: unknown }).status === 'number'
              ? (error as { status: number }).status
              : null
        const isClientRejection =
          statusCode === 400 ||
          statusCode === 403 ||
          statusCode === 404 ||
          statusCode === 409 ||
          statusCode === 410
        if (looksClosed || isClientRejection) {
          this.betaCached = null
          const refreshed = await this.getBetaStatus(true)
          if (looksClosed || (!refreshed.error && !isBetaVotingOpen(refreshed.status))) {
            throw new PreviewError('conflict')
          }
        }
        throw new PreviewError('request_failed')
      }
    }
    throw new PreviewError('invalid_request')
  }

  private async fetchMetadata(
    endpoint: ResolvedEndpoint,
    channel: UpdateChannel,
    signal: AbortSignal,
  ): Promise<unknown> {
    const url = metadataUrl(endpoint, channel)
    if (endpoint.mirrorBaseUrl) {
      if (!allowedMirrorUrl(url, endpoint.mirrorBaseUrl)) throw new Error('disallowed_mirror_url')
    } else if (!allowedGithubApiUrl(url)) {
      throw new Error('disallowed_api_url')
    }
    const headers: Record<string, string> = {
      'User-Agent': `Kettu/${this.current} (${this.platform}; ${this.arch})`,
    }
    if (!endpoint.mirrorBaseUrl) {
      headers.Accept = 'application/vnd.github+json'
      headers['X-GitHub-Api-Version'] = '2022-11-28'
    } else {
      headers.Accept = 'application/json'
    }
    const response = await this.fetchImpl(url, {
      headers,
      redirect: 'error',
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      signal: AbortSignal.any([signal, AbortSignal.timeout(CHECK_TIMEOUT_MS)]),
    })
    if (!response.ok) {
      await response.body?.cancel()
      throw new Error(`api_status_${response.status}`)
    }
    const bytes = await readBoundedBytes(response, MAX_API_BYTES)
    return JSON.parse(bytes.toString('utf8'))
  }

  private async fetchDownload(
    endpoint: ResolvedEndpoint,
    initialUrl: string,
    signal: AbortSignal,
    timeoutMs: number,
  ): Promise<Response> {
    if (endpoint.mirrorBaseUrl) {
      if (!allowedMirrorUrl(initialUrl, endpoint.mirrorBaseUrl)) {
        throw new Error('disallowed_mirror_download_url')
      }
    } else if (!allowedGithubDownloadUrl(initialUrl, false)) {
      throw new Error('disallowed_download_url')
    }
    let currentUrl = initialUrl
    const visited = new Set<string>([currentUrl])
    const combinedSignal = AbortSignal.any([signal, AbortSignal.timeout(timeoutMs)])
    for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
      const response = await this.fetchImpl(currentUrl, {
        headers: {
          'User-Agent': `Kettu/${this.current} (${this.platform}; ${this.arch})`,
        },
        redirect: 'manual',
        credentials: 'omit',
        referrerPolicy: 'no-referrer',
        signal: combinedSignal,
      })
      if (!REDIRECT_STATUSES.has(response.status)) return response
      const location = response.headers.get('location')
      await response.body?.cancel()
      if (hop === MAX_REDIRECTS || !location) throw new Error('invalid_redirect')
      const resolved = URL.parse(location.trim(), currentUrl)?.href
      const redirectAllowed = endpoint.mirrorBaseUrl
        ? Boolean(resolved && allowedMirrorUrl(resolved, endpoint.mirrorBaseUrl))
        : Boolean(resolved && allowedGithubDownloadUrl(resolved, true))
      if (!resolved || visited.has(resolved) || !redirectAllowed) {
        throw new Error('disallowed_redirect')
      }
      visited.add(resolved)
      currentUrl = resolved
    }
    throw new Error('too_many_redirects')
  }

  private async checkEndpoint(
    endpoint: ResolvedEndpoint,
    channel: UpdateChannel,
    signal: AbortSignal,
  ): Promise<CandidateRelease | null> {
    this.activeSourceId = endpoint.id
    if (channel === 'beta') {
      const list = await this.fetchMetadata(endpoint, channel, signal)
      if (!Array.isArray(list)) throw new Error('invalid_release_list')
      let best: CandidateRelease | null = null
      for (const item of list) {
        const parsed = extractReleaseRecord(item, true, this.platform, this.arch, endpoint.id)
        if (!parsed) continue
        if (!best || compareReleaseVersions(parsed.version, best.version) > 0) {
          best = parsed
        }
      }
      return best
    }
    const latest = await this.fetchMetadata(endpoint, channel, signal)
    return extractReleaseRecord(latest, false, this.platform, this.arch, endpoint.id)
  }

  private async performCheck(manual: boolean): Promise<void> {
    if (this.closed || this.phase === 'checking' || this.phase === 'downloading') return
    await this.ensureStateLoaded()
    const channel = this.channel()
    const sourceChoice = this.effectiveSource()
    const endpoints = this.endpointsFor(sourceChoice)
    const controller = new AbortController()
    this.activeRequest = controller
    const signal = AbortSignal.any([this.shutdown.signal, controller.signal])
    this.phase = 'checking'
    this.errorCode = null
    this.progress = null
    this.bump()
    try {
      let best: CandidateRelease | null = null
      let succeeded = false
      let lastError: unknown = null
      for (const endpoint of endpoints) {
        if (signal.aborted || this.closed) return
        try {
          best = await this.checkEndpoint(endpoint, channel, signal)
          succeeded = true
          break
        } catch (error) {
          lastError = error
          if (signal.aborted || this.closed) return
        }
      }
      if (!succeeded) throw lastError ?? new Error('all_sources_failed')
      if (signal.aborted || this.closed) return

      this.checked = true
      this.checkedChannel = channel
      this.lastErrorGithubOnly = false
      const isNewer = best !== null && compareReleaseVersions(best.version, this.current) > 0
      if (!isNewer || !best) {
        this.candidate = null
        this.downloaded = null
        this.cancelAutoRestart(false)
        this.phase = 'idle'
        this.bump()
        return
      }

      this.candidate = best
      if (this.downloaded && this.downloaded.version === best.version) {
        this.phase = 'ready'
        this.bump()
        if (!manual && this.automatic() === 'restart' && !this.isSkipped(best.version)) {
          this.scheduleAutoRestart(best.version)
        }
        return
      }
      this.downloaded = null
      this.cancelAutoRestart(false)
      this.phase = 'available'
      this.bump()

      const auto = this.automatic()
      if (
        !manual &&
        !this.development &&
        !this.isSkipped(best.version) &&
        this.modeFor(best) === 'install' &&
        (auto === 'download' || auto === 'restart')
      ) {
        void this.performDownload(best).catch(() => {})
      }
    } catch {
      if (signal.aborted || this.closed) return
      writeLog('warn', 'desktop-updates', 'check_failed')
      this.lastErrorGithubOnly = sourceChoice === 'github'
      this.phase = 'error'
      this.errorCode = 'network'
      this.bump()
    } finally {
      if (this.activeRequest === controller) {
        this.activeRequest = undefined
        this.activeSourceId = null
      }
    }
  }

  private async downloadFromEndpoint(
    endpoint: ResolvedEndpoint,
    candidate: CandidateRelease,
    finalPath: string,
    partPath: string,
    signal: AbortSignal,
  ): Promise<{ sha256: string }> {
    this.activeSourceId = endpoint.id
    const sumsResponse = await this.fetchDownload(
      endpoint,
      releaseAssetUrl(endpoint, candidate.version, 'sha256sums.txt'),
      signal,
      CHECKSUM_TIMEOUT_MS,
    )
    if (!sumsResponse.ok) {
      await sumsResponse.body?.cancel()
      throw new Error(`checksums_status_${sumsResponse.status}`)
    }
    const sumsBytes = await readBoundedBytes(sumsResponse, MAX_CHECKSUMS_BYTES)
    const expectedSha256 = parseSha256ForAsset(sumsBytes.toString('utf8'), candidate.installerName!)
    if (!expectedSha256 || (candidate.apiDigest && candidate.apiDigest !== expectedSha256)) {
      throw Object.assign(new Error('checksum_mismatch'), { checksumError: true })
    }

    const dirInfo = await lstat(this.updatesDir).catch((error: NodeJS.ErrnoException) => {
      if (error.code === 'ENOENT') return null
      throw error
    })
    if (dirInfo && (!dirInfo.isDirectory() || dirInfo.isSymbolicLink())) {
      throw new Error('invalid_updates_dir')
    }
    await mkdir(join(this.updatesDir, candidate.version), { recursive: true })
    await checkStore(finalPath)

    // Reuse already verified installer if present on disk.
    const existingSha = await hashFileSha256(finalPath).catch(() => null)
    if (existingSha === expectedSha256) {
      return { sha256: expectedSha256 }
    }

    const response = await this.fetchDownload(
      endpoint,
      releaseAssetUrl(endpoint, candidate.version, candidate.installerName!),
      signal,
      DOWNLOAD_TIMEOUT_MS,
    )
    if (!response.ok || !response.body) {
      await response.body?.cancel()
      throw new Error(`installer_status_${response.status}`)
    }
    const rawLength = response.headers.get('content-length')
    const totalBytes = rawLength ? Number(rawLength.trim()) : Number.NaN
    if (Number.isFinite(totalBytes) && totalBytes > MAX_INSTALLER_BYTES) {
      await response.body.cancel()
      throw new Error('installer_too_large')
    }

    await checkStore(partPath)
    const hash = createHash('sha256')
    let downloadedBytes = 0
    let lastEmit = Date.now()
    const reader = response.body.getReader()
    const fileStream = createWriteStream(partPath, { mode: 0o600 })

    async function* bodyChunks(
      onChunk: (size: number) => void,
    ): AsyncGenerator<Uint8Array, void, void> {
      while (true) {
        const { done, value } = await reader.read()
        if (done) break
        downloadedBytes += value.byteLength
        if (downloadedBytes > MAX_INSTALLER_BYTES) {
          await reader.cancel()
          throw new Error('installer_too_large')
        }
        hash.update(value)
        onChunk(downloadedBytes)
        yield value
      }
    }

    try {
      await pipeline(
        bodyChunks((bytes) => {
          if (Number.isFinite(totalBytes) && totalBytes > 0) {
            const pct = Math.min(99, Math.floor((bytes / totalBytes) * 100))
            const now = Date.now()
            if (pct !== this.progress && now - lastEmit >= PROGRESS_EMIT_MS) {
              this.progress = pct
              lastEmit = now
              this.bump()
            }
          }
        }),
        fileStream,
        { signal },
      )
    } catch (err) {
      await rm(partPath, { force: true }).catch(() => {})
      throw err
    }

    const actualSha256 = hash.digest('hex')
    if (actualSha256 !== expectedSha256) {
      await rm(partPath, { force: true }).catch(() => {})
      throw Object.assign(new Error('checksum_mismatch'), { checksumError: true })
    }

    await rename(partPath, finalPath)
    await this.pruneOldVersions(candidate.version)
    return { sha256: expectedSha256 }
  }

  private async performDownload(candidate: CandidateRelease): Promise<void> {
    if (
      this.closed ||
      this.development ||
      !candidate.installerName ||
      !candidate.hasChecksums ||
      this.phase === 'downloading'
    ) {
      return
    }
    const sourceChoice = this.effectiveSource()
    const allEndpoints = this.endpointsFor(sourceChoice)
    const preferred = allEndpoints.find((e) => e.id === candidate.sourceId)
    const endpoints = preferred
      ? [preferred, ...allEndpoints.filter((e) => e.id !== preferred.id)]
      : allEndpoints
    const controller = new AbortController()
    this.activeRequest = controller
    const signal = AbortSignal.any([this.shutdown.signal, controller.signal])
    this.phase = 'downloading'
    this.progress = 0
    this.errorCode = null
    this.bump()

    const versionDir = join(this.updatesDir, candidate.version)
    const finalPath = join(versionDir, candidate.installerName)
    const partPath = `${finalPath}.part`

    try {
      let result: { sha256: string; sourceId: string } | null = null
      let sawChecksumFailure = false
      for (const endpoint of endpoints) {
        if (signal.aborted || this.closed) return
        try {
          const downloaded = await this.downloadFromEndpoint(
            endpoint,
            candidate,
            finalPath,
            partPath,
            signal,
          )
          result = { sha256: downloaded.sha256, sourceId: endpoint.id }
          break
        } catch (error) {
          await rm(partPath, { force: true }).catch(() => {})
          if (signal.aborted || this.closed) return
          if (error && typeof error === 'object' && 'checksumError' in error) {
            sawChecksumFailure = true
          }
        }
      }
      if (!result) {
        this.phase = 'error'
        this.errorCode = sawChecksumFailure ? 'checksum' : 'network'
        this.progress = null
        this.bump()
        return
      }
      this.downloaded = {
        version: candidate.version,
        filePath: finalPath,
        sha256: result.sha256,
        sourceId: result.sourceId,
      }
      this.phase = 'ready'
      this.progress = null
      this.bump()

      if (this.automatic() === 'restart' && !this.isSkipped(candidate.version)) {
        this.scheduleAutoRestart(candidate.version)
      }
    } catch {
      await rm(partPath, { force: true }).catch(() => {})
      if (signal.aborted || this.closed) return
      writeLog('warn', 'desktop-updates', 'download_failed')
      this.phase = 'error'
      this.errorCode = 'network'
      this.progress = null
      this.bump()
    } finally {
      if (this.activeRequest === controller) {
        this.activeRequest = undefined
        this.activeSourceId = null
      }
    }
  }

  private async pruneOldVersions(keepVersion: string): Promise<void> {
    const entries = await readdir(this.updatesDir, { withFileTypes: true }).catch(() => [])
    for (const entry of entries) {
      if (entry.name === keepVersion) continue
      await rm(join(this.updatesDir, entry.name), { recursive: true, force: true }).catch(() => {})
    }
  }
}
