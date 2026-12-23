// Controlled plugin discovery/inspect/install/discard/uninstall/restore lifecycle for MarketService.
// Host plan tokens (including required dependency tokens) never leave Node: clients receive opaque
// one-shot random handles. Aligned with upstream src/shared/plugin-contract.ts and plugin-install.tsx.
import { randomBytes } from 'node:crypto'
import { lstat, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { redactLogText } from '@shared/log/process-log'
import type { MarketInspectItem } from '@shared/market-inspect'
import type { MarketListing } from '@shared/market-publish'
import { LISTING_ID } from '@shared/market-publish'
import type { Platform } from '@shared/platform'
import {
  isFolderProgram,
  programName,
  type PlannedProgram,
  type PluginNative,
  type PluginProgram,
} from '@shared/plugin-native'
import { recallText, type PluginRecallNotice } from '@shared/plugin-recalls'
import {
  declaredSettings,
  describePermission,
  isPluginHookEvent,
  PLUGIN_ID,
  PLUGIN_TOKEN,
  pluginText,
  settingTitle,
  type InstalledKettuPlugin,
  type PermissionRisk,
  type PluginPlan,
  type PluginServer,
  type PluginSource,
} from '@shared/plugins'
import { PortRequestError } from '@shared/port-rpc'
import { modeOf } from '../../../src/agent-host/marketplace/community'
import { parseGithubInput, readSafeZipFiles } from '../../../src/agent-host/marketplace/inspect'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import { MANIFEST_FILE, PACKAGE_LIMITS } from '../../../src/agent-host/plugins/package'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const PLAN_HANDLE_RE = /^plan_[0-9a-f]{32}$/
const CANDIDATE_HANDLE_RE = /^cand_[0-9a-f]{32}$/
const PLAN_TTL_MS = 10 * 60_000
const CANDIDATE_TTL_MS = 10 * 60_000
const MAX_VERIFIED_LISTINGS = 200
const MAX_STAGED_PLANS = 4
const MAX_CANDIDATES = 64
const MAX_REQUIRED_PLANS = 16
const MAX_PREVIEW_ITEMS = 40
const MAX_VERSION_CHARS = 48
const MAX_RECALL_ID_CHARS = 128
const MAX_PATH_CHARS = 4_096
const MAX_URL_CHARS = 2_048
const MAX_COMMAND_PREVIEW_CHARS = 200
const RM_DIR = { recursive: true, force: true, maxRetries: 3, retryDelay: 50 } as const

const SAFE_PERMISSION_TOKEN = /^[a-z][a-z0-9._:-]{0,127}$/
const SAFE_EVENT_TOKEN = /^[a-z][a-z0-9._-]{0,63}$/
const GITHUB_SHORTHAND_RE = /^([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+)$/
const RUNS_PROGRAMS_PERMISSION = 'process.run'

const RISK_ORDER: Readonly<Record<PermissionRisk, number>> = {
  normal: 0,
  caution: 1,
  high: 2,
}

const INLINE_SECRET_ASSIGN_RE =
  /(--?(?:api[-_]?key|apikey|token|access[-_]?token|auth[-_]?token|secret|password|passwd|pwd|key|bearer|authorization|cookie)\s*[=\s]\s*)([^\s'"]+)/gi
const AUTH_SCHEME_TOKEN_RE = /\b(Bearer|Basic)\s+[^\s'"]+/gi

export type PluginPreviewRefusalReason =
  'incomplete_plan' | 'unrenderable_executable' | 'host_blocked'

export type PluginInspectTarget =
  | { kind: 'kettu'; id: string }
  | { kind: 'github'; url: string }
  | { kind: 'local'; path: string }
  | { kind: 'candidate'; handle: string }

export interface PluginInspectMeta {
  publisher?: string | null
  official?: boolean
  title?: string | null
}

export interface InspectPluginOptions {
  meta?: PluginInspectMeta
}

export interface InstallPluginOptions {
  listingId?: string | null
  version?: string | null
  /** Must match `preview.recall.id` when confirming install of a recalled package. */
  acceptRecall?: string | null
  /** Whether to install staged required dependency plugins alongside the main package (default true). */
  includeRequired?: boolean
}

export interface UninstallPluginOptions {
  version?: string | null
  /** When true, asks host to retain folder/data/secrets briefly so `restorePlugin` can undo. */
  undoable?: boolean
}

export interface WirePluginPreviewPermission {
  permission: string
  risk: PermissionRisk
  isNetwork: boolean
  domain: string | null
  nameKey: string | null
  descriptionKey: string | null
  unknown: boolean
}

export interface WirePluginPreviewServer {
  name: string
  serverType: 'streamable-http' | 'sse' | 'stdio'
  /** For HTTP/SSE: host[:port]. For stdio: sanitized command summary for legacy renderers. */
  host: string
  command: string | null
  risk: 'normal' | 'high'
}

export interface WirePluginPreviewGroup {
  label: string
  items: string[]
}

export interface WirePluginSkippedSkill {
  name: string
  from: string
}

export interface WirePluginRecallNotice {
  id: string
  reason: string
  advice: string | null
  recalledAt: number
}

export interface WirePluginProgramPreview {
  bar: 'system' | 'screen' | null
  name: string | null
  sizeBytes: number | null
  fromFolder: boolean
  start: 'auto' | 'demand' | null
  headless: boolean
  hostedBuild: boolean | null
}

export interface WirePluginRequiredPackage {
  name: string
  title: string
  description: string
  version: string
  license: string | null
  native: boolean
  hasScript: boolean
  scriptApi: number | null
  permissions: WirePluginPreviewPermission[]
  events: string[]
  servers: WirePluginPreviewServer[]
  adds: WirePluginPreviewGroup[]
  skippedSkills: WirePluginSkippedSkill[]
  program: WirePluginProgramPreview | null
  hasIgnoredHooks: boolean
  warningsCount: number
}

export interface WirePluginRequiredPreview {
  plugin: string
  state: 'installed' | 'off' | 'missing' | 'unavailable'
  title: string | null
  pluginId: string | null
  plan: WirePluginRequiredPackage | null
}

export interface WirePluginInstallPreview {
  action: 'inspectPlugin'
  installable: boolean
  handle: string | null
  refusalReason: PluginPreviewRefusalReason | null
  blockedReason: string | null
  sourceKind: 'kettu' | 'github' | 'local'
  sourceLabel: string
  fromArchive: boolean
  development: boolean
  listingId: string
  name: string
  title: string
  description: string
  publisher: string
  official: boolean
  version: string
  license: string | null
  replaces: boolean
  replacesPluginId: string | null
  native: boolean
  hasScript: boolean
  scriptApi: number | null
  permissions: WirePluginPreviewPermission[]
  events: string[]
  servers: WirePluginPreviewServer[]
  adds: WirePluginPreviewGroup[]
  skippedSkills: WirePluginSkippedSkill[]
  recall: WirePluginRecallNotice | null
  program: WirePluginProgramPreview | null
  requires: WirePluginRequiredPreview[]
  installCount: number
  hasIgnoredHooks: boolean
  warningsCount: number
}

export interface WirePluginDiscoveryCandidate {
  handle: string | null
  key: string
  name: string
  slug: string | null
  version: string | null
  description: string
  subpath: string
  sourceKind: 'github' | 'local'
  isArchive: boolean
  valid: boolean
  problem: string | null
  hasScript: boolean
  toolsCount: number
  viewsCount: number
  permissionsCount: number
}

export interface WirePluginDiscoveryResult {
  action: 'discoverPlugins'
  sourceKind: 'github' | 'local'
  sourceLabel: string
  candidates: WirePluginDiscoveryCandidate[]
}

interface VerifiedCommunityPluginListing {
  listingId: string
  handle: string
  slug: string
  name: string
  version: string | null
  official: boolean
}

interface StagedPluginPlan {
  handle: string
  hostToken: string
  requiredHostTokens: string[]
  recallId: string | null
  source: PluginSource
  sourceKey: string
  listingId: string | null
  expectedVersion: string | null
  expectedName: string
  fromArchive: boolean
  tempDir: string | null
  createdAt: number
}

interface StagedCandidate {
  handle: string
  source: { kind: 'github'; url: string } | { kind: 'local'; path: string; zipSubpath?: string }
  createdAt: number
}

export interface PluginLifecycleHelpers<TInstalled> {
  sanitizeText(value: unknown, maxLen: number): string
  safeTokenLabel(value: unknown, maxLen?: number): string | null
  projectInstalledPlugin(plugin: InstalledKettuPlugin, locale: string): TInstalled | null
  setKnownPlugins(ids: Iterable<string>): void
}

function hasForbiddenChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function isLoopbackHost(hostname: string): boolean {
  return hostname === 'localhost' || hostname === '[::1]' || /^127(?:\.\d{1,3}){3}$/.test(hostname)
}

function githubShortLabel(url: string): string {
  return url.replace(/^https?:\/\//, '').replace(/\/$/, '')
}

function extractLocalizedTitle(
  value: string | Record<string, string> | undefined,
  locale: string,
): string {
  if (!value) return ''
  if (typeof value === 'string') return value
  const short = locale.split('-')[0] ?? locale
  return value[locale] ?? value[short] ?? value.en ?? Object.values(value)[0] ?? ''
}

function isAlreadyDiscardedError(error: unknown): boolean {
  if (error instanceof PreviewError) return error.code === 'not_found'
  if (error instanceof PortRequestError) return error.code === 'not_found'
  if (typeof error === 'object' && error !== null && 'code' in error) {
    return (error as { code?: unknown }).code === 'not_found'
  }
  return false
}

function planSourceKey(source: PluginSource, displayPath?: string, zipSubpath?: string): string {
  if (source.kind === 'kettu') return `kettu:${source.id}`
  if (source.kind === 'github') return `github:${source.url.toLowerCase()}`
  const base = displayPath ?? source.path
  return zipSubpath ? `local:${base}#${zipSubpath}` : `local:${base}`
}

function comparePermissions(
  a: WirePluginPreviewPermission,
  b: WirePluginPreviewPermission,
): number {
  const procDiff =
    Number(b.permission === RUNS_PROGRAMS_PERMISSION) -
    Number(a.permission === RUNS_PROGRAMS_PERMISSION)
  if (procDiff !== 0) return procDiff
  return RISK_ORDER[a.risk] - RISK_ORDER[b.risk]
}

function programDisplayName(own: PluginProgram): string | null {
  if (isFolderProgram(own)) {
    const normalized = {
      ...own,
      path: own.path.replaceAll('\\', '/'),
      ...(own.run !== null ? { run: own.run.replaceAll('\\', '/') } : {}),
    }
    return programName(normalized) || null
  }
  const parsed = URL.parse(own.url.trim())
  const safeProgram = parsed
    ? { ...own, url: `${parsed.origin}${parsed.pathname}` }
    : own.run !== null
      ? { ...own, run: own.run.replaceAll('\\', '/') }
      : null
  if (!safeProgram) return null
  return programName(safeProgram) || null
}

export function isPlanHandle(value: unknown): value is string {
  return typeof value === 'string' && PLAN_HANDLE_RE.test(value)
}

export function isCandidateHandle(value: unknown): value is string {
  return typeof value === 'string' && CANDIDATE_HANDLE_RE.test(value)
}

export function isSafeOptionalVersion(value: unknown): value is string | null {
  if (value === null) return true
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= MAX_VERSION_CHARS &&
    !hasForbiddenChars(value)
  )
}

export function isSafeRecallId(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= MAX_RECALL_ID_CHARS &&
    !hasForbiddenChars(value) &&
    !/\s/.test(value)
  )
}

/**
 * Normalizes a GitHub repository/subfolder URL or `owner/repo` shorthand into a strict
 * `https://github.com/...` address accepted by `plugins.inspect`, or returns `null`.
 */
export function normalizeGithubPluginUrl(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > MAX_URL_CHARS || hasForbiddenChars(trimmed)) return null
  if (/\s/.test(trimmed)) return null

  let candidate = trimmed
  const shorthand = GITHUB_SHORTHAND_RE.exec(trimmed)
  if (shorthand) {
    const [, owner, rawRepo] = shorthand
    const repo = rawRepo!.replace(/\.git$/, '')
    if (!owner || !repo || repo === '.' || repo === '..') return null
    candidate = `https://github.com/${owner}/${repo}`
  } else if (/^github\.com\//i.test(trimmed)) {
    candidate = `https://${trimmed}`
  }

  if (!/^https:\/\/github\.com\//i.test(candidate)) return null
  const parsed = URL.parse(candidate)
  if (
    !parsed ||
    parsed.protocol !== 'https:' ||
    parsed.hostname.toLowerCase() !== 'github.com' ||
    parsed.username ||
    parsed.password ||
    parsed.search ||
    parsed.hash
  ) {
    return null
  }
  const gh = parseGithubInput(candidate)
  if (!gh) return null
  return candidate
}

/** Validates an absolute local folder or `.zip` plugin path for the current platform. */
export function isSafeLocalPluginPath(
  value: unknown,
  platform: Platform = process.platform as Platform,
): value is string {
  if (typeof value !== 'string') return false
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > MAX_PATH_CHARS || hasForbiddenChars(trimmed)) return false
  return isAbsolutePath(trimmed, platform)
}

export class MarketPluginLifecycle<TInstalled extends { id: string }> {
  private readonly verifiedListings = new Map<string, VerifiedCommunityPluginListing>()
  private readonly stagedPlans = new Map<string, StagedPluginPlan>()
  private readonly stagedCandidates = new Map<string, StagedCandidate>()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly helpers: PluginLifecycleHelpers<TInstalled>,
  ) {}

  /**
   * Records a fetched `agent-plugin` community listing's display metadata (public, private, or
   * unlisted). Listings do not need to be pre-fetched to enter `inspectPlugin`, so installs can
   * start directly from cards, search results, or links as in upstream.
   */
  recordCommunityListing(listing: MarketListing | null, id: string): boolean {
    if (
      !listing ||
      listing.id !== id ||
      !LISTING_ID.test(listing.id) ||
      listing.kind !== 'agent-plugin' ||
      listing.installable === false
    ) {
      this.verifiedListings.delete(id)
      return false
    }
    const version = this.helpers.safeTokenLabel(listing.version, MAX_VERSION_CHARS)
    if (this.verifiedListings.size >= MAX_VERIFIED_LISTINGS && !this.verifiedListings.has(id)) {
      const oldest = this.verifiedListings.keys().next().value
      if (oldest) this.verifiedListings.delete(oldest)
    }
    this.verifiedListings.set(id, {
      listingId: listing.id,
      handle: listing.handle,
      slug: listing.slug,
      name: this.helpers.sanitizeText(listing.name, 160) || listing.slug,
      version,
      official: listing.official === true,
    })
    return true
  }

  clearVerifiedListings(): void {
    this.verifiedListings.clear()
  }

  private reportSafeCleanupError(
    stage: 'discard' | 'refresh_install' | 'refresh_uninstall' | 'refresh_restore' | 'cleanup_zip',
    error: unknown,
  ): void {
    const code = toSafeErrorCode(error, 'request_failed')
    process.stderr.write(`[market-plugins] ${stage} failed: ${code}\n`)
  }

  private async removeTempDir(dir: string | null): Promise<void> {
    if (!dir) return
    try {
      await rm(dir, RM_DIR)
    } catch (error) {
      this.reportSafeCleanupError('cleanup_zip', error)
    }
  }

  private async discardHostToken(hostToken: string): Promise<void> {
    if (!PLUGIN_TOKEN.test(hostToken)) return
    try {
      await this.ctx.port.request('plugins.discard', { token: hostToken })
    } catch (error) {
      // Naturally expired or already-removed staged plans are idempotent; real errors must fail.
      if (isAlreadyDiscardedError(error)) return
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async releaseStagedPlan(staged: StagedPluginPlan): Promise<void> {
    try {
      await this.discardHostToken(staged.hostToken)
    } finally {
      await this.removeTempDir(staged.tempDir)
    }
  }

  async discardHandle(handle?: string): Promise<boolean> {
    if (handle !== undefined) {
      const staged = this.stagedPlans.get(handle)
      if (!staged) return false
      this.stagedPlans.delete(handle)
      await this.releaseStagedPlan(staged)
      return true
    }
    if (this.stagedPlans.size === 0) return false
    const all = [...this.stagedPlans.values()]
    this.stagedPlans.clear()
    const results = await Promise.allSettled(all.map((plan) => this.releaseStagedPlan(plan)))
    const firstFailure = results.find(
      (result): result is PromiseRejectedResult => result.status === 'rejected',
    )
    if (firstFailure) {
      throw firstFailure.reason instanceof PreviewError
        ? firstFailure.reason
        : new PreviewError(toSafeErrorCode(firstFailure.reason, 'request_failed'))
    }
    return true
  }

  private pruneExpiredCandidates(): void {
    const now = Date.now()
    for (const [key, item] of this.stagedCandidates) {
      if (now - item.createdAt >= CANDIDATE_TTL_MS) {
        this.stagedCandidates.delete(key)
      }
    }
  }

  private stageCandidate(source: StagedCandidate['source']): string {
    this.pruneExpiredCandidates()
    while (this.stagedCandidates.size >= MAX_CANDIDATES) {
      const oldest = this.stagedCandidates.keys().next().value
      if (!oldest) break
      this.stagedCandidates.delete(oldest)
    }
    const handle = `cand_${randomBytes(16).toString('hex')}`
    this.stagedCandidates.set(handle, { handle, source, createdAt: Date.now() })
    return handle
  }

  private sanitizeCommandPreview(runs: string): string {
    const scrubbed = redactLogText(runs)
      .replace(INLINE_SECRET_ASSIGN_RE, '$1[redacted]')
      .replace(AUTH_SCHEME_TOKEN_RE, '$1 [redacted]')
    return this.helpers.sanitizeText(scrubbed, MAX_COMMAND_PREVIEW_CHARS)
  }

  private projectPermissionList(
    rawPerms: readonly unknown[],
  ): WirePluginPreviewPermission[] | null {
    const permissions: WirePluginPreviewPermission[] = []
    for (const perm of rawPerms) {
      if (typeof perm !== 'string') return null
      const info = describePermission(perm)
      if (info) {
        permissions.push({
          permission: info.permission,
          risk: info.risk,
          isNetwork: info.params.domain !== undefined,
          domain: info.params.domain ?? null,
          nameKey: info.nameKey,
          descriptionKey: info.descriptionKey,
          unknown: false,
        })
        continue
      }
      // Accept well-formed future host permissions with fail-safe high-risk visibility
      // instead of blocking installation of valid newer-host plugins.
      if (!SAFE_PERMISSION_TOKEN.test(perm) || hasForbiddenChars(perm) || perm.includes('://')) {
        return null
      }
      const isNetwork = perm.startsWith('network:')
      permissions.push({
        permission: perm,
        risk: 'high',
        isNetwork,
        domain: isNetwork ? perm.slice('network:'.length) : null,
        nameKey: null,
        descriptionKey: null,
        unknown: true,
      })
    }
    permissions.sort(comparePermissions)
    return permissions
  }

  private projectServer(server: PluginServer): WirePluginPreviewServer | 'incomplete' | 'invalid' {
    const serverName = this.helpers.safeTokenLabel(server?.name, 80)
    if (!serverName || !server || typeof server.runs !== 'string' || !server.runs.trim()) {
      return 'incomplete'
    }
    if (server.type === 'stdio') {
      const command = this.sanitizeCommandPreview(server.runs.trim())
      if (!command) return 'incomplete'
      return {
        name: serverName,
        serverType: 'stdio',
        host: command,
        command,
        risk: 'high',
      }
    }
    if (server.type !== 'streamable-http' && server.type !== 'sse') {
      return 'invalid'
    }
    const parsed = URL.parse(server.runs.trim())
    if (
      !parsed ||
      !parsed.host ||
      parsed.username ||
      parsed.password ||
      !(
        parsed.protocol === 'https:' ||
        (parsed.protocol === 'http:' && isLoopbackHost(parsed.hostname))
      )
    ) {
      return 'invalid'
    }
    return {
      name: serverName,
      serverType: server.type,
      host: parsed.host,
      command: null,
      risk: 'normal',
    }
  }

  private projectRecall(
    raw: PluginRecallNotice | null | undefined,
    locale: string,
  ): WirePluginRecallNotice | null | 'invalid' {
    if (raw === null || raw === undefined) return null
    if (typeof raw !== 'object' || !isSafeRecallId(raw.id) || !raw.reason) return 'invalid'
    const reason = this.helpers.sanitizeText(recallText(raw.reason, locale), 400)
    if (!reason) return 'invalid'
    const advice = raw.advice
      ? this.helpers.sanitizeText(recallText(raw.advice, locale), 400) || null
      : null
    const recalledAt =
      typeof raw.recalledAt === 'number' &&
      Number.isSafeInteger(raw.recalledAt) &&
      raw.recalledAt >= 0
        ? raw.recalledAt
        : 0
    return { id: raw.id, reason, advice, recalledAt }
  }

  private projectProgram(
    planned: PlannedProgram | null | undefined,
    nativeDecl: PluginNative | undefined,
  ): WirePluginProgramPreview | null {
    if (!planned || !nativeDecl) return null
    const bar = planned.bar === 'system' || planned.bar === 'screen' ? planned.bar : null
    const own = planned.own
    const name = own ? this.helpers.sanitizeText(programDisplayName(own) ?? '', 120) || null : null
    const fromFolder = Boolean(own && isFolderProgram(own))
    const sizeBytes =
      own && !isFolderProgram(own) && Number.isSafeInteger(own.size) && own.size >= 0
        ? own.size
        : null
    const start =
      nativeDecl.start === 'auto' || nativeDecl.start === 'demand' ? nativeDecl.start : null
    const hostedBuild =
      planned.build && typeof planned.build.hosted === 'boolean' ? planned.build.hosted : null
    return {
      bar,
      name,
      sizeBytes,
      fromFolder,
      start,
      headless: nativeDecl.headless === true,
      hostedBuild,
    }
  }

  private projectPackageBody(
    plan: PluginPlan,
    locale: string,
  ):
    | { ok: true; body: WirePluginRequiredPackage; parsedVersion: string | null }
    | {
        ok: false
        reason: PluginPreviewRefusalReason
        partial: Partial<WirePluginInstallPreview>
      } {
    const c = plan.contents
    const name = this.helpers.safeTokenLabel(c.name, 80)
    const parsedVersion =
      c.version === null || c.version === undefined
        ? null
        : this.helpers.safeTokenLabel(c.version, MAX_VERSION_CHARS)
    if (!name || (c.version !== null && c.version !== undefined && parsedVersion === null)) {
      return { ok: false, reason: 'incomplete_plan', partial: {} }
    }
    const version = parsedVersion ?? ''
    const rawTitle = pluginText(c.titles ?? {}, c.title || name, locale)
    const rawDesc = pluginText(c.descriptions ?? {}, c.description || '', locale)
    const title = this.helpers.sanitizeText(rawTitle, 160) || name
    const description = this.helpers.sanitizeText(rawDesc, 400)
    const license = this.helpers.safeTokenLabel(c.license, 48)
    const native = c.native === true || Boolean(c.programs)
    const warningsCount = Array.isArray(c.warnings) ? c.warnings.length : 0
    const hasIgnoredHooks = c.hooks === true
    const skippedSkills: WirePluginSkippedSkill[] = (
      Array.isArray(plan.skipped) ? plan.skipped : []
    )
      .slice(0, MAX_PREVIEW_ITEMS)
      .map((item) => {
        const sName = this.helpers.safeTokenLabel(item.name, 80)
        const sFrom = this.helpers.sanitizeText(item.from, 80)
        return sName ? { name: sName, from: sFrom || 'installed' } : null
      })
      .filter((item): item is WirePluginSkippedSkill => item !== null)

    const adds: WirePluginPreviewGroup[] = []
    const pushItems = (
      label: string,
      items:
        | readonly { name?: string; title?: string | Record<string, string>; id?: string }[]
        | undefined,
    ) => {
      if (!Array.isArray(items) || items.length === 0) return
      const names = items
        .slice(0, MAX_PREVIEW_ITEMS)
        .map((item) => {
          const localized = extractLocalizedTitle(item.title, locale)
          return this.helpers.sanitizeText(localized || item.name || item.id || '', 80)
        })
        .filter((entry) => entry.length > 0)
      if (names.length > 0) adds.push({ label, items: names })
    }
    pushItems('skills', c.skills)
    pushItems('commands', c.commands)
    pushItems('roles', c.roles)
    pushItems('workflows', c.workflows)
    pushItems('themes', c.themes)
    pushItems('templates', c.templates)
    pushItems('tools', c.tools)
    pushItems('views', c.views)
    pushItems('channels', c.channels)
    pushItems('botChannels', c.botChannels)
    pushItems('mentions', c.mentions)
    pushItems('actions', c.actions)
    pushItems('slots', c.slots)
    pushItems('provides', c.provides)
    if (Array.isArray(c.links) && c.links.length > 0) {
      const linkItems = c.links
        .slice(0, MAX_PREVIEW_ITEMS)
        .map((link) => this.helpers.sanitizeText(link.id, 64))
        .filter((entry) => entry.length > 0)
      if (linkItems.length > 0) adds.push({ label: 'links', items: linkItems })
    }
    const allSettings = declaredSettings(c)
    if (allSettings.length > 0) {
      const settingItems = allSettings
        .slice(0, MAX_PREVIEW_ITEMS)
        .map((setting) => this.helpers.sanitizeText(settingTitle(setting, locale), 80))
        .filter((entry) => entry.length > 0)
      if (settingItems.length > 0) adds.push({ label: 'settings', items: settingItems })
    }
    if (c.syncBackend) {
      const sbTitle = this.helpers.sanitizeText(
        extractLocalizedTitle(c.syncBackend.title, locale) || c.syncBackend.id,
        80,
      )
      if (sbTitle) adds.push({ label: 'syncBackend', items: [sbTitle] })
    }
    if (c.memoryBackend) {
      const mbTitle = this.helpers.sanitizeText(
        extractLocalizedTitle(c.memoryBackend.title, locale) || c.memoryBackend.id,
        80,
      )
      if (mbTitle) adds.push({ label: 'memoryBackend', items: [mbTitle] })
    }
    if (c.quotaSource) {
      const qsTitle = this.helpers.sanitizeText(
        extractLocalizedTitle(c.quotaSource.title, locale) || c.quotaSource.id,
        80,
      )
      if (qsTitle) adds.push({ label: 'quotaSource', items: [qsTitle] })
    }

    const basePartial: Partial<WirePluginInstallPreview> = {
      name,
      title,
      description,
      version,
      license,
      native,
      adds,
      skippedSkills,
      hasIgnoredHooks,
      warningsCount,
    }

    const hasScript = c.script !== null && c.script !== undefined
    let scriptApi: number | null = null
    if (hasScript) {
      if (
        !c.script ||
        typeof c.script.entry !== 'string' ||
        !c.script.entry.trim() ||
        typeof c.script.api !== 'number' ||
        !Number.isSafeInteger(c.script.api) ||
        c.script.api <= 0
      ) {
        return {
          ok: false,
          reason: 'unrenderable_executable',
          partial: { ...basePartial, hasScript: true },
        }
      }
      scriptApi = c.script.api
    }

    const rawPerms = Array.isArray(c.permissions) ? c.permissions : []
    const permissions = this.projectPermissionList(rawPerms)
    if (permissions === null) {
      return {
        ok: false,
        reason: 'unrenderable_executable',
        partial: { ...basePartial, hasScript, scriptApi },
      }
    }

    const rawEvents = Array.isArray(c.events) ? c.events : []
    const events: string[] = []
    for (const ev of rawEvents) {
      if (
        typeof ev !== 'string' ||
        (!isPluginHookEvent(ev) && (!SAFE_EVENT_TOKEN.test(ev) || hasForbiddenChars(ev)))
      ) {
        return {
          ok: false,
          reason: 'unrenderable_executable',
          partial: { ...basePartial, hasScript, scriptApi, permissions },
        }
      }
      events.push(ev)
    }

    const rawServers = Array.isArray(c.servers) ? c.servers : []
    const servers: WirePluginPreviewServer[] = []
    for (const server of rawServers) {
      const projected = this.projectServer(server)
      if (projected === 'incomplete' || projected === 'invalid') {
        return {
          ok: false,
          reason: projected === 'incomplete' ? 'incomplete_plan' : 'unrenderable_executable',
          partial: { ...basePartial, hasScript, scriptApi, permissions, events, servers },
        }
      }
      servers.push(projected)
    }

    const program = this.projectProgram(plan.program, c.programs)

    return {
      ok: true,
      parsedVersion,
      body: {
        name,
        title,
        description,
        version,
        license,
        native,
        hasScript,
        scriptApi,
        permissions,
        events,
        servers,
        adds,
        skippedSkills,
        program,
        hasIgnoredHooks,
        warningsCount,
      },
    }
  }

  private async readSafeLocalZip(zipPath: string): Promise<{ path: string; data: Buffer }[]> {
    let info
    try {
      info = await lstat(zipPath)
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code
      if (code === 'ENOENT' || code === 'ENOTDIR') {
        throw new PreviewError('not_found')
      }
      throw new PreviewError('request_failed')
    }
    if (info.isSymbolicLink() || !info.isFile() || info.size > PACKAGE_LIMITS.bytes) {
      throw new PreviewError('invalid_request')
    }

    try {
      const raw = await readFile(zipPath)
      return await readSafeZipFiles(raw, {
        maxBytes: PACKAGE_LIMITS.bytes,
        maxFiles: PACKAGE_LIMITS.files,
      })
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('invalid_request')
    }
  }

  private async discoverNestedZipPlugins(zipPath: string): Promise<WirePluginDiscoveryCandidate[]> {
    const files = await this.readSafeLocalZip(zipPath)
    const dirs = files
      .filter((file) => file.path.endsWith(`/${MANIFEST_FILE}`))
      .map((file) => file.path.slice(0, -(MANIFEST_FILE.length + 1)))
      .filter((dir) => dir.length > 0 && dir.split('/').length <= 4)
      .sort((a, b) => a.localeCompare(b, 'en'))

    // Skip a plugin.json nested inside another plugin directory.
    const roots = dirs.filter(
      (dir) => !dirs.some((outer) => outer !== dir && dir.startsWith(`${outer}/`)),
    )
    const out: WirePluginDiscoveryCandidate[] = []
    for (const dir of roots) {
      if (out.length >= MAX_PREVIEW_ITEMS) break
      const manifestFile = files.find((file) => file.path === `${dir}/${MANIFEST_FILE}`)
      if (!manifestFile) continue
      const fallback = dir.split('/').pop() || 'plugin'
      let name = fallback
      let slug: string | null = this.helpers.safeTokenLabel(fallback, 80)
      let version: string | null = null
      let description = ''
      let hasScript = false
      let toolsCount = 0
      let viewsCount = 0
      let permissionsCount = 0
      let valid = true
      let problem: string | null = null
      try {
        const parsed = JSON.parse(manifestFile.data.toString('utf8')) as Record<string, unknown>
        if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
          throw new Error('Invalid plugin.json')
        }
        const rawName = typeof parsed.name === 'string' ? parsed.name : fallback
        const rawDisplay = typeof parsed.displayName === 'string' ? parsed.displayName : rawName
        name = this.helpers.sanitizeText(rawDisplay, 160) || fallback
        slug = this.helpers.safeTokenLabel(rawName, 80)
        version =
          typeof parsed.version === 'string'
            ? this.helpers.safeTokenLabel(parsed.version, MAX_VERSION_CHARS)
            : null
        description =
          typeof parsed.description === 'string'
            ? this.helpers.sanitizeText(parsed.description, 400)
            : ''
        const exts =
          parsed.extensions && typeof parsed.extensions === 'object'
            ? (parsed.extensions as Record<string, unknown>)
            : null
        const kettuExt =
          exts?.['sh.kettu'] && typeof exts['sh.kettu'] === 'object'
            ? (exts['sh.kettu'] as Record<string, unknown>)
            : null
        if (kettuExt) {
          hasScript = typeof kettuExt.script === 'string' && kettuExt.script.trim().length > 0
          toolsCount = Array.isArray(kettuExt.tools) ? kettuExt.tools.length : 0
          viewsCount = Array.isArray(kettuExt.views) ? kettuExt.views.length : 0
          permissionsCount = Array.isArray(kettuExt.permissions) ? kettuExt.permissions.length : 0
        }
      } catch (error) {
        valid = false
        problem = this.helpers.sanitizeText(
          error instanceof Error ? error.message : 'Invalid plugin.json',
          240,
        )
      }
      const handle = valid
        ? this.stageCandidate({ kind: 'local', path: zipPath, zipSubpath: dir })
        : null
      out.push({
        handle,
        key: `agent-plugin:${dir}`,
        name,
        slug,
        version,
        description,
        subpath: this.helpers.sanitizeText(dir, 200),
        sourceKind: 'local',
        isArchive: true,
        valid: valid && handle !== null,
        problem,
        hasScript,
        toolsCount,
        viewsCount,
        permissionsCount,
      })
    }
    return out
  }

  private async unpackLocalPluginZip(zipPath: string, zipSubpath?: string): Promise<string> {
    const allFiles = await this.readSafeLocalZip(zipPath)
    const files = zipSubpath
      ? allFiles
          .filter((file) => file.path.startsWith(`${zipSubpath}/`))
          .map((file) => ({ path: file.path.slice(zipSubpath.length + 1), data: file.data }))
      : allFiles

    if (!files.some((file) => file.path === MANIFEST_FILE)) {
      throw new PreviewError('invalid_request')
    }

    const stagingDir = await mkdtemp(path.join(tmpdir(), 'kettu-plugin-zip-'))
    const root = path.resolve(stagingDir)
    try {
      for (const file of files) {
        const target = path.resolve(root, ...file.path.split('/'))
        if (!target.startsWith(root + path.sep)) {
          throw new PreviewError('invalid_request')
        }
        await mkdir(path.dirname(target), { recursive: true })
        await writeFile(target, file.data, { mode: modeOf(file.data) })
      }
      return stagingDir
    } catch (error) {
      await this.removeTempDir(stagingDir)
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  private projectDiscoveryItems(
    items: readonly MarketInspectItem[],
    sourceKind: 'github' | 'local',
    fallbackUrl?: string,
    fallbackPath?: string,
  ): WirePluginDiscoveryCandidate[] {
    const out: WirePluginDiscoveryCandidate[] = []
    for (const item of items) {
      if (out.length >= MAX_PREVIEW_ITEMS) break
      if (item.kind !== 'agent-plugin') continue
      const isArchive =
        sourceKind === 'local' &&
        item.isFile === true &&
        (item.localPath ?? fallbackPath ?? '').toLowerCase().endsWith('.zip')

      let handle: string | null = null
      if (item.valid) {
        if (sourceKind === 'github') {
          const url = normalizeGithubPluginUrl(item.githubUrl ?? fallbackUrl)
          if (url) handle = this.stageCandidate({ kind: 'github', url })
        } else {
          const targetPath = item.localPath ?? fallbackPath
          if (isSafeLocalPluginPath(targetPath)) {
            handle = this.stageCandidate({ kind: 'local', path: targetPath.trim() })
          }
        }
      }

      const name = this.helpers.sanitizeText(item.name, 160) || item.slug || 'plugin'
      out.push({
        handle,
        key: this.helpers.sanitizeText(item.key, 160) || name,
        name,
        slug: this.helpers.safeTokenLabel(item.slug, 80),
        version: this.helpers.safeTokenLabel(item.version, MAX_VERSION_CHARS),
        description: this.helpers.sanitizeText(item.description ?? '', 400),
        subpath: this.helpers.sanitizeText(item.subpath ?? '', 200),
        sourceKind,
        isArchive,
        valid: item.valid === true && handle !== null,
        problem: item.valid ? null : this.helpers.sanitizeText(item.problem ?? '', 240) || null,
        hasScript: item.summary?.script === true,
        toolsCount: typeof item.summary?.tools === 'number' ? item.summary.tools : 0,
        viewsCount: typeof item.summary?.views === 'number' ? item.summary.views : 0,
        permissionsCount: Array.isArray(item.summary?.permissions)
          ? item.summary.permissions.length
          : 0,
      })
    }
    return out
  }

  /** Scans a GitHub repository or URL and returns installable `agent-plugin` candidates. */
  async discoverGithubPlugins(url: string): Promise<WirePluginDiscoveryResult> {
    if (typeof url !== 'string') throw new PreviewError('invalid_request')
    const trimmed = url.trim()
    if (!trimmed || trimmed.length > MAX_URL_CHARS || hasForbiddenChars(trimmed)) {
      throw new PreviewError('invalid_request')
    }
    const inspected = await this.ctx.port.request('market.inspectGithub', { url: trimmed })
    const canonical = normalizeGithubPluginUrl(inspected?.canonicalUrl) ?? undefined
    const label = canonical
      ? githubShortLabel(canonical)
      : this.helpers.sanitizeText(`${inspected?.owner ?? ''}/${inspected?.repo ?? ''}`, 160) ||
        'github.com'
    return {
      action: 'discoverPlugins',
      sourceKind: 'github',
      sourceLabel: label,
      candidates: this.projectDiscoveryItems(
        Array.isArray(inspected?.items) ? inspected.items : [],
        'github',
        canonical,
      ),
    }
  }

  /** Scans a local folder or `.zip` archive and returns installable `agent-plugin` candidates. */
  async discoverLocalPlugins(targetPath: string): Promise<WirePluginDiscoveryResult> {
    if (!isSafeLocalPluginPath(targetPath)) {
      throw new PreviewError('invalid_request')
    }
    const trimmed = targetPath.trim()
    const inspected = await this.ctx.port.request('market.inspectLocal', { path: trimmed })
    const label = this.helpers.sanitizeText(path.basename(trimmed) || 'local', 120) || 'local'
    let candidates = this.projectDiscoveryItems(
      Array.isArray(inspected?.items) ? inspected.items : [],
      'local',
      undefined,
      trimmed,
    )
    if (candidates.length === 0 && trimmed.toLowerCase().endsWith('.zip')) {
      candidates = await this.discoverNestedZipPlugins(trimmed)
    }
    return {
      action: 'discoverPlugins',
      sourceKind: 'local',
      sourceLabel: label,
      candidates,
    }
  }

  private async refreshInstalledList(locale: string): Promise<TInstalled[]> {
    let res: { plugins?: InstalledKettuPlugin[] }
    try {
      res = await this.ctx.port.request('plugins.list', undefined)
    } catch (error) {
      // Invalidate cached known IDs so stale installed state is never trusted after a failed read.
      this.helpers.setKnownPlugins([])
      throw error
    }
    const rawList = Array.isArray(res?.plugins) ? res.plugins : []
    const installed: TInstalled[] = []
    const ids: string[] = []
    for (const raw of rawList) {
      const projected = this.helpers.projectInstalledPlugin(raw, locale)
      if (projected) {
        installed.push(projected)
        ids.push(projected.id)
      }
    }
    this.helpers.setKnownPlugins(ids)
    return installed
  }

  private async reconcileInstalledAfterFailure(
    locale: string,
    stage: 'refresh_install' | 'refresh_uninstall' | 'refresh_restore',
  ): Promise<void> {
    try {
      await this.refreshInstalledList(locale)
    } catch (refreshError) {
      this.helpers.setKnownPlugins([])
      const code = toSafeErrorCode(refreshError, 'request_failed')
      this.reportSafeCleanupError(stage, refreshError)
      this.ctx.emit(0, {
        event: 'changed',
        scope: 'plugins',
        stale: true,
        error: code,
      })
    }
  }

  private async evictPlansBeforeInspect(sourceKey: string): Promise<void> {
    const now = Date.now()
    const toRelease: StagedPluginPlan[] = []
    for (const [handle, staged] of this.stagedPlans) {
      if (staged.sourceKey === sourceKey || now - staged.createdAt >= PLAN_TTL_MS) {
        this.stagedPlans.delete(handle)
        toRelease.push(staged)
      }
    }
    while (this.stagedPlans.size >= MAX_STAGED_PLANS) {
      const oldestKey = this.stagedPlans.keys().next().value
      if (!oldestKey) break
      const oldest = this.stagedPlans.get(oldestKey)
      this.stagedPlans.delete(oldestKey)
      if (oldest) toRelease.push(oldest)
    }
    if (toRelease.length === 0) return
    const results = await Promise.allSettled(
      toRelease.map((staged) => this.releaseStagedPlan(staged)),
    )
    const firstFailure = results.find(
      (result): result is PromiseRejectedResult => result.status === 'rejected',
    )
    if (firstFailure) {
      throw firstFailure.reason instanceof PreviewError
        ? firstFailure.reason
        : new PreviewError(toSafeErrorCode(firstFailure.reason, 'request_failed'))
    }
  }

  private resolveInspectTarget(target: string | PluginInspectTarget): {
    source: PluginSource
    listingId: string | null
    displayLabel: string
    isZip: boolean
    rawLocalPath?: string
    zipSubpath?: string
  } {
    if (typeof target === 'string') {
      if (!LISTING_ID.test(target)) throw new PreviewError('invalid_request')
      return {
        source: { kind: 'kettu', id: target },
        listingId: target,
        displayLabel: target,
        isZip: false,
      }
    }
    if (!target || typeof target !== 'object') {
      throw new PreviewError('invalid_request')
    }
    if (target.kind === 'candidate') {
      if (!isCandidateHandle(target.handle)) throw new PreviewError('invalid_request')
      this.pruneExpiredCandidates()
      const candidate = this.stagedCandidates.get(target.handle)
      if (!candidate) throw new PreviewError('not_found')
      if (candidate.source.kind === 'local' && candidate.source.zipSubpath) {
        const base = this.helpers.sanitizeText(path.basename(candidate.source.path), 120) || 'local'
        const sub = this.helpers.sanitizeText(candidate.source.zipSubpath, 120)
        return {
          source: { kind: 'local', path: candidate.source.path },
          listingId: null,
          displayLabel: sub ? `${base} · ${sub}` : base,
          isZip: true,
          rawLocalPath: candidate.source.path,
          zipSubpath: candidate.source.zipSubpath,
        }
      }
      return this.resolveInspectTarget(candidate.source)
    }
    if (target.kind === 'kettu') {
      if (typeof target.id !== 'string' || !LISTING_ID.test(target.id)) {
        throw new PreviewError('invalid_request')
      }
      return {
        source: { kind: 'kettu', id: target.id },
        listingId: target.id,
        displayLabel: target.id,
        isZip: false,
      }
    }
    if (target.kind === 'github') {
      const normalized = normalizeGithubPluginUrl(target.url)
      if (!normalized) throw new PreviewError('invalid_request')
      return {
        source: { kind: 'github', url: normalized },
        listingId: null,
        displayLabel: githubShortLabel(normalized),
        isZip: false,
      }
    }
    if (target.kind === 'local') {
      if (!isSafeLocalPluginPath(target.path)) throw new PreviewError('invalid_request')
      const trimmed = target.path.trim()
      const base = this.helpers.sanitizeText(path.basename(trimmed), 120) || 'local'
      return {
        source: { kind: 'local', path: trimmed },
        listingId: null,
        displayLabel: base,
        isZip: trimmed.toLowerCase().endsWith('.zip'),
        rawLocalPath: trimmed,
      }
    }
    throw new PreviewError('invalid_request')
  }

  async inspectPlugin(
    target: string | PluginInspectTarget,
    options?: InspectPluginOptions,
  ): Promise<WirePluginInstallPreview> {
    const resolved = this.resolveInspectTarget(target)
    if (
      resolved.source.kind === 'kettu' &&
      !(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())
    ) {
      throw new PreviewError('operation_restricted')
    }

    const verified = resolved.listingId ? this.verifiedListings.get(resolved.listingId) : undefined
    const sourceKey = planSourceKey(resolved.source, resolved.rawLocalPath, resolved.zipSubpath)

    // Evict any prior staged plan for the same source or over capacity.
    await this.evictPlansBeforeInspect(sourceKey)

    let hostSource: PluginSource = resolved.source
    let tempDir: string | null = null
    if (resolved.source.kind === 'local' && resolved.isZip) {
      tempDir = await this.unpackLocalPluginZip(resolved.source.path, resolved.zipSubpath)
      hostSource = { kind: 'local', path: tempDir }
    }

    let plan: PluginPlan
    try {
      plan = await this.ctx.port.request('plugins.inspect', { source: hostSource })
    } catch (error) {
      await this.removeTempDir(tempDir)
      throw error
    }

    const locale = this.ctx.locale()
    const meta = options?.meta
    const official = meta?.official ?? verified?.official ?? false
    const publisherFromVerified = verified
      ? verified.official && (verified.handle === 'kettu' || verified.handle === 'kettu-labs')
        ? 'Kettu'
        : `@${verified.handle}`
      : null
    const publisherFromMeta = meta?.publisher
      ? this.helpers.sanitizeText(meta.publisher, 80) || null
      : null
    const defaultPublisher =
      resolved.source.kind === 'kettu'
        ? (publisherFromMeta ?? publisherFromVerified ?? 'Kettu Marketplace')
        : (publisherFromMeta ?? resolved.displayLabel)

    const sourceLabel =
      resolved.source.kind === 'kettu'
        ? verified
          ? `@${verified.handle}/${verified.slug}`
          : resolved.displayLabel
        : resolved.displayLabel
    const fromArchive = resolved.isZip
    const development = resolved.source.kind === 'local' && !fromArchive
    const replacesPluginId =
      typeof plan?.replaces === 'string' && PLUGIN_ID.test(plan.replaces) ? plan.replaces : null

    const refuse = async (
      reason: PluginPreviewRefusalReason,
      partial?: Partial<WirePluginInstallPreview>,
    ): Promise<WirePluginInstallPreview> => {
      try {
        if (typeof plan?.token === 'string') {
          await this.discardHostToken(plan.token)
        }
      } finally {
        await this.removeTempDir(tempDir)
      }
      return {
        action: 'inspectPlugin',
        installable: false,
        handle: null,
        refusalReason: reason,
        blockedReason: partial?.blockedReason ?? null,
        sourceKind: resolved.source.kind,
        sourceLabel,
        fromArchive,
        development,
        listingId: resolved.listingId ?? '',
        name: partial?.name ?? verified?.slug ?? resolved.displayLabel,
        title: partial?.title ?? meta?.title ?? verified?.name ?? resolved.displayLabel,
        description: partial?.description ?? '',
        publisher: partial?.publisher ?? defaultPublisher,
        official,
        version: partial?.version ?? verified?.version ?? '',
        license: partial?.license ?? null,
        replaces: Boolean(plan?.replaces),
        replacesPluginId,
        native: partial?.native ?? false,
        hasScript: partial?.hasScript ?? false,
        scriptApi: partial?.scriptApi ?? null,
        permissions: partial?.permissions ?? [],
        events: partial?.events ?? [],
        servers: partial?.servers ?? [],
        adds: partial?.adds ?? [],
        skippedSkills: partial?.skippedSkills ?? [],
        recall: partial?.recall ?? null,
        program: partial?.program ?? null,
        requires: partial?.requires ?? [],
        installCount: 0,
        hasIgnoredHooks: partial?.hasIgnoredHooks ?? false,
        warningsCount: partial?.warningsCount ?? 0,
      }
    }

    // 1. Validate plan completeness and source match.
    const sourceMatches =
      plan?.source &&
      plan.source.kind === hostSource.kind &&
      (hostSource.kind === 'kettu'
        ? plan.source.kind === 'kettu' && plan.source.id === hostSource.id
        : hostSource.kind === 'github'
          ? plan.source.kind === 'github' && plan.source.url === hostSource.url
          : plan.source.kind === 'local' && plan.source.path === hostSource.path)

    if (
      !plan ||
      typeof plan.token !== 'string' ||
      !PLUGIN_TOKEN.test(plan.token) ||
      !sourceMatches ||
      !plan.contents ||
      typeof plan.contents !== 'object'
    ) {
      return refuse('incomplete_plan')
    }

    const authorLabel = this.helpers.sanitizeText(plan.contents.author ?? '', 80) || null
    const publisher =
      resolved.source.kind === 'local' ? (authorLabel ?? defaultPublisher) : defaultPublisher

    // 2. Project main package body (adds, script, permissions, events, servers, program).
    const mainProjected = this.projectPackageBody(plan, locale)
    if (!mainProjected.ok) {
      return refuse(mainProjected.reason, { ...mainProjected.partial, publisher })
    }
    const { body, parsedVersion } = mainProjected

    // 3. Project optional recall warning (never silently dropped; requires explicit acceptRecall).
    const recall = this.projectRecall(plan.recall, locale)
    if (recall === 'invalid') {
      return refuse('incomplete_plan', { ...body, publisher })
    }

    // 4. Project optional required dependency plans (keeping dependency host tokens inside Node).
    const requires: WirePluginRequiredPreview[] = []
    const requiredHostTokens: string[] = []
    if (Array.isArray(plan.requires)) {
      if (plan.requires.length > MAX_REQUIRED_PLANS) {
        return refuse('incomplete_plan', { ...body, publisher, recall })
      }
      for (const req of plan.requires) {
        const pluginAddress =
          typeof req?.plugin === 'string' ? this.helpers.sanitizeText(req.plugin, 160) : ''
        const state = req?.state
        if (
          !pluginAddress ||
          (state !== 'installed' &&
            state !== 'off' &&
            state !== 'missing' &&
            state !== 'unavailable')
        ) {
          return refuse('incomplete_plan', { ...body, publisher, recall, requires })
        }
        const reqTitle = req.title ? this.helpers.sanitizeText(req.title, 160) || null : null
        const reqPluginId =
          typeof req.pluginId === 'string' && PLUGIN_ID.test(req.pluginId) ? req.pluginId : null
        if (req.plan === null || req.plan === undefined) {
          requires.push({
            plugin: pluginAddress,
            state,
            title: reqTitle,
            pluginId: reqPluginId,
            plan: null,
          })
          continue
        }
        if (
          typeof req.plan.token !== 'string' ||
          !PLUGIN_TOKEN.test(req.plan.token) ||
          !req.plan.contents ||
          typeof req.plan.contents !== 'object'
        ) {
          return refuse('incomplete_plan', { ...body, publisher, recall, requires })
        }
        if (
          (req.plan.blocked !== null && req.plan.blocked !== undefined) ||
          (req.plan.recall !== null && req.plan.recall !== undefined)
        ) {
          return refuse('host_blocked', {
            ...body,
            publisher,
            recall,
            requires,
            blockedReason:
              req.plan.blocked !== null && req.plan.blocked !== undefined
                ? this.helpers.sanitizeText(redactLogText(String(req.plan.blocked)), 300) || null
                : null,
          })
        }
        const reqBody = this.projectPackageBody(req.plan, locale)
        if (!reqBody.ok) {
          return refuse(reqBody.reason, { ...body, publisher, recall, requires })
        }
        requiredHostTokens.push(req.plan.token)
        requires.push({
          plugin: pluginAddress,
          state,
          title: reqTitle ?? reqBody.body.title,
          pluginId: reqPluginId,
          plan: reqBody.body,
        })
      }
    }

    // 5. Respect host-side blocked flag and forward sanitized reason for UI display.
    if (plan.blocked !== null && plan.blocked !== undefined) {
      return refuse('host_blocked', {
        ...body,
        publisher,
        recall,
        requires,
        blockedReason: this.helpers.sanitizeText(redactLogText(String(plan.blocked)), 300) || null,
      })
    }

    // Keep host tokens strictly inside Node and hand the client an opaque one-shot handle.
    const handle = `plan_${randomBytes(16).toString('hex')}`
    this.stagedPlans.set(handle, {
      handle,
      hostToken: plan.token,
      requiredHostTokens,
      recallId: recall?.id ?? null,
      source: hostSource,
      sourceKey,
      listingId: resolved.listingId,
      expectedVersion: parsedVersion,
      expectedName: body.name,
      fromArchive,
      tempDir,
      createdAt: Date.now(),
    })

    return {
      action: 'inspectPlugin',
      installable: true,
      handle,
      refusalReason: null,
      blockedReason: null,
      sourceKind: resolved.source.kind,
      sourceLabel,
      fromArchive,
      development,
      listingId: resolved.listingId ?? '',
      publisher,
      official,
      replaces: Boolean(plan.replaces),
      replacesPluginId,
      recall,
      requires,
      installCount: 1 + requiredHostTokens.length,
      ...body,
    }
  }

  async installPlugin(
    handle: string,
    expectedListingIdOrOptions?: string | InstallPluginOptions,
    expectedVersion?: string | null,
  ): Promise<{ action: 'installPlugin'; plugin: TInstalled; installed: TInstalled[] }> {
    const staged = this.stagedPlans.get(handle)
    if (!staged) {
      throw new PreviewError('not_found')
    }
    // Consume one-shot handle immediately so it cannot be replayed.
    this.stagedPlans.delete(handle)

    if (staged.source.kind === 'kettu' && !(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) {
      try {
        await this.releaseStagedPlan(staged)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      throw new PreviewError('operation_restricted')
    }

    if (Date.now() - staged.createdAt >= PLAN_TTL_MS) {
      try {
        await this.releaseStagedPlan(staged)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      throw new PreviewError('not_found')
    }

    const opts: InstallPluginOptions =
      typeof expectedListingIdOrOptions === 'string'
        ? {
            listingId: expectedListingIdOrOptions,
            ...(expectedVersion !== undefined ? { version: expectedVersion } : {}),
          }
        : (expectedListingIdOrOptions ?? {})

    if (opts.listingId !== undefined && opts.listingId !== null && opts.listingId !== '') {
      if (staged.source.kind !== 'kettu' || staged.listingId !== opts.listingId) {
        try {
          await this.releaseStagedPlan(staged)
        } catch (discardError) {
          this.reportSafeCleanupError('discard', discardError)
        }
        throw new PreviewError('conflict')
      }
    }

    if (opts.version !== undefined) {
      const stagedVer = staged.expectedVersion ?? ''
      const reqVer = opts.version ?? ''
      if (stagedVer !== reqVer) {
        try {
          await this.releaseStagedPlan(staged)
        } catch (discardError) {
          this.reportSafeCleanupError('discard', discardError)
        }
        throw new PreviewError('conflict')
      }
    }

    // Recall consent: if the inspected plan carries a recall notice, the user must explicitly
    // confirm that exact recall id (matching upstream plugin-contract.ts plugins.install).
    if (staged.recallId !== null) {
      if (opts.acceptRecall !== staged.recallId) {
        try {
          await this.releaseStagedPlan(staged)
        } catch (discardError) {
          this.reportSafeCleanupError('discard', discardError)
        }
        throw new PreviewError('conflict')
      }
    } else if (opts.acceptRecall !== undefined && opts.acceptRecall !== null) {
      try {
        await this.releaseStagedPlan(staged)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      throw new PreviewError('invalid_request')
    }

    const required = opts.includeRequired === false ? [] : staged.requiredHostTokens
    const installParams: { token: string; acceptRecall?: string; required?: string[] } = {
      token: staged.hostToken,
      ...(staged.recallId !== null ? { acceptRecall: staged.recallId } : {}),
      ...(required.length > 0 ? { required } : {}),
    }

    const locale = this.ctx.locale()
    let rawInstalled: InstalledKettuPlugin
    try {
      rawInstalled = await this.ctx.port.request('plugins.install', installParams)
    } catch (error) {
      try {
        await this.discardHostToken(staged.hostToken)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      await this.reconcileInstalledAfterFailure(locale, 'refresh_install')
      throw error
    } finally {
      await this.removeTempDir(staged.tempDir)
    }

    const projected = this.helpers.projectInstalledPlugin(rawInstalled, locale)
    const installed = await this.refreshInstalledList(locale)
    const authoritative =
      (projected ? installed.find((item) => item.id === projected.id) : undefined) ?? projected
    if (!authoritative || !installed.some((item) => item.id === authoritative.id)) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'installPlugin',
      plugin: authoritative,
      installed,
    }
  }

  async uninstallPlugin(
    pluginId: string,
    expectedVersionOrOptions?: string | null | UninstallPluginOptions,
  ): Promise<{
    action: 'uninstallPlugin'
    pluginId: string
    undoable: boolean
    installed: TInstalled[]
  }> {
    if (!PLUGIN_ID.test(pluginId)) {
      throw new PreviewError('invalid_request')
    }
    const opts: UninstallPluginOptions =
      expectedVersionOrOptions !== null && typeof expectedVersionOrOptions === 'object'
        ? expectedVersionOrOptions
        : expectedVersionOrOptions !== undefined
          ? { version: expectedVersionOrOptions }
          : {}
    const undoable = opts.undoable === true

    const locale = this.ctx.locale()
    const before = await this.ctx.port.request('plugins.list', undefined)
    const beforeList = Array.isArray(before?.plugins) ? before.plugins : []
    const target = beforeList.find((plugin) => plugin.id === pluginId)
    if (!target) {
      this.helpers.setKnownPlugins(
        beforeList
          .map((p) => (typeof p?.id === 'string' && PLUGIN_ID.test(p.id) ? p.id : null))
          .filter((id): id is string => id !== null),
      )
      throw new PreviewError('not_found')
    }
    if (opts.version !== undefined) {
      const actualVersion = this.helpers.safeTokenLabel(target.contents?.version, MAX_VERSION_CHARS)
      if (actualVersion !== opts.version) {
        throw new PreviewError('conflict')
      }
    }

    try {
      await this.ctx.port.request('plugins.uninstall', {
        pluginId,
        ...(undoable ? { undoable: true } : {}),
      })
    } catch (error) {
      await this.reconcileInstalledAfterFailure(locale, 'refresh_uninstall')
      throw error
    }

    const installed = await this.refreshInstalledList(locale)
    if (installed.some((item) => item.id === pluginId)) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'uninstallPlugin',
      pluginId,
      undoable,
      installed,
    }
  }

  /**
   * Restores a plugin that was uninstalled with `undoable: true` within the host's undo window,
   * bringing back its settings, secrets, and items (aligned with upstream `plugins.restore`).
   */
  async restorePlugin(
    pluginId: string,
  ): Promise<{ action: 'restorePlugin'; plugin: TInstalled; installed: TInstalled[] }> {
    if (!PLUGIN_ID.test(pluginId)) {
      throw new PreviewError('invalid_request')
    }
    const locale = this.ctx.locale()
    let restored: InstalledKettuPlugin
    try {
      restored = await this.ctx.port.request('plugins.restore', { pluginId })
    } catch (error) {
      await this.reconcileInstalledAfterFailure(locale, 'refresh_restore')
      throw error
    }

    const projected = this.helpers.projectInstalledPlugin(restored, locale)
    const installed = await this.refreshInstalledList(locale)
    const authoritative =
      (projected ? installed.find((item) => item.id === projected.id) : undefined) ?? projected
    if (!authoritative || !installed.some((item) => item.id === authoritative.id)) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'restorePlugin',
      plugin: authoritative,
      installed,
    }
  }

  async close(): Promise<void> {
    this.verifiedListings.clear()
    this.stagedCandidates.clear()
    this.helpers.setKnownPlugins([])
    try {
      await this.discardHandle()
    } catch (error) {
      this.reportSafeCleanupError('discard', error)
    }
  }
}
