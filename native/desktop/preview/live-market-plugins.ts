// Controlled plugin inspect/preview/install/discard/uninstall lifecycle for MarketService.
// Host plan tokens never leave Node: clients receive opaque one-shot random handles.
// Only verified public `agent-plugin` listings fetched through community detail may be inspected.
import { randomBytes } from 'node:crypto'
import process from 'node:process'
import type { MarketListing } from '@shared/market-publish'
import { LISTING_ID } from '@shared/market-publish'
import {
  describePermission,
  isPluginHookEvent,
  PLUGIN_API_VERSIONS,
  PLUGIN_ID,
  PLUGIN_TOKEN,
  pluginText,
  settingTitle,
  type InstalledKettuPlugin,
} from '@shared/plugins'
import { PortRequestError } from '@shared/port-rpc'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const PLAN_HANDLE_RE = /^plan_[0-9a-f]{32}$/
const PLAN_TTL_MS = 10 * 60_000
const MAX_VERIFIED_LISTINGS = 200
const MAX_PREVIEW_ITEMS = 40
const MAX_VERSION_CHARS = 48

export type PluginPreviewRefusalReason =
  | 'native_unsupported'
  | 'stdio_server_unsupported'
  | 'unrenderable_executable'
  | 'incomplete_plan'
  | 'version_mismatch'
  | 'host_blocked'

export interface WirePluginPreviewPermission {
  permission: string
  risk: 'normal' | 'caution' | 'high'
  isNetwork: boolean
}

export interface WirePluginPreviewServer {
  name: string
  serverType: 'streamable-http' | 'sse'
  host: string
}

export interface WirePluginPreviewGroup {
  label: string
  items: string[]
}

export interface WirePluginSkippedSkill {
  name: string
  from: string
}

export interface WirePluginInstallPreview {
  action: 'inspectPlugin'
  installable: boolean
  handle: string | null
  refusalReason: PluginPreviewRefusalReason | null
  listingId: string
  name: string
  title: string
  description: string
  publisher: string
  official: boolean
  version: string
  license: string | null
  replaces: boolean
  hasScript: boolean
  scriptApi: number | null
  permissions: WirePluginPreviewPermission[]
  events: string[]
  servers: WirePluginPreviewServer[]
  adds: WirePluginPreviewGroup[]
  skippedSkills: WirePluginSkippedSkill[]
  hasIgnoredHooks: boolean
  warningsCount: number
}

interface VerifiedCommunityPluginListing {
  listingId: string
  handle: string
  slug: string
  name: string
  version: string
  official: boolean
}

interface StagedPluginPlan {
  handle: string
  hostToken: string
  listingId: string
  expectedVersion: string
  expectedName: string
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

export function isPlanHandle(value: unknown): value is string {
  return typeof value === 'string' && PLAN_HANDLE_RE.test(value)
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

export class MarketPluginLifecycle<TInstalled extends { id: string }> {
  private readonly verifiedListings = new Map<string, VerifiedCommunityPluginListing>()
  private readonly stagedPlans = new Map<string, StagedPluginPlan>()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly helpers: PluginLifecycleHelpers<TInstalled>,
  ) {}

  /**
   * Records a successfully fetched public `agent-plugin` community listing so only
   * explicitly viewed public plugins can enter `inspectPlugin`.
   */
  recordCommunityListing(listing: MarketListing | null, id: string): boolean {
    if (
      !listing ||
      listing.id !== id ||
      !LISTING_ID.test(listing.id) ||
      listing.kind !== 'agent-plugin' ||
      listing.visibility !== 'public' ||
      listing.installable === false
    ) {
      this.verifiedListings.delete(id)
      return false
    }
    const version = this.helpers.safeTokenLabel(listing.version, MAX_VERSION_CHARS)
    if (!version) {
      this.verifiedListings.delete(id)
      return false
    }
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
    stage: 'discard' | 'refresh_install' | 'refresh_uninstall',
    error: unknown,
  ): void {
    const code = toSafeErrorCode(error, 'request_failed')
    process.stderr.write(`[market-plugins] ${stage} failed: ${code}\n`)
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

  async discardHandle(handle?: string): Promise<boolean> {
    if (handle !== undefined) {
      const staged = this.stagedPlans.get(handle)
      if (!staged) return false
      this.stagedPlans.delete(handle)
      await this.discardHostToken(staged.hostToken)
      return true
    }
    if (this.stagedPlans.size === 0) return false
    const all = [...this.stagedPlans.values()]
    this.stagedPlans.clear()
    const results = await Promise.allSettled(
      all.map((plan) => this.discardHostToken(plan.hostToken)),
    )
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
    stage: 'refresh_install' | 'refresh_uninstall',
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

  async inspectPlugin(listingId: string): Promise<WirePluginInstallPreview> {
    if (!this.ctx.cloud()) {
      throw new PreviewError('operation_restricted')
    }
    const verified = this.verifiedListings.get(listingId)
    if (!verified) {
      throw new PreviewError('operation_restricted')
    }

    // Discard any previously staged plan before inspecting a new one.
    await this.discardHandle()

    const plan = await this.ctx.port.request('plugins.inspect', {
      source: { kind: 'kettu', id: listingId },
    })

    const locale = this.ctx.locale()
    const publisher =
      verified.official && (verified.handle === 'kettu' || verified.handle === 'kettu-labs')
        ? 'Kettu'
        : `@${verified.handle}`

    const refuse = async (
      reason: PluginPreviewRefusalReason,
      partial?: Partial<WirePluginInstallPreview>,
    ): Promise<WirePluginInstallPreview> => {
      if (typeof plan?.token === 'string') {
        await this.discardHostToken(plan.token)
      }
      return {
        action: 'inspectPlugin',
        installable: false,
        handle: null,
        refusalReason: reason,
        listingId,
        name: partial?.name ?? verified.slug,
        title: partial?.title ?? verified.name,
        description: partial?.description ?? '',
        publisher,
        official: verified.official,
        version: partial?.version ?? verified.version,
        license: partial?.license ?? null,
        replaces: Boolean(plan?.replaces),
        hasScript: partial?.hasScript ?? false,
        scriptApi: partial?.scriptApi ?? null,
        permissions: partial?.permissions ?? [],
        events: partial?.events ?? [],
        servers: partial?.servers ?? [],
        adds: partial?.adds ?? [],
        skippedSkills: partial?.skippedSkills ?? [],
        hasIgnoredHooks: partial?.hasIgnoredHooks ?? false,
        warningsCount: partial?.warningsCount ?? 0,
      }
    }

    // 1. Validate plan completeness and source match.
    if (
      !plan ||
      typeof plan.token !== 'string' ||
      !PLUGIN_TOKEN.test(plan.token) ||
      !plan.source ||
      plan.source.kind !== 'kettu' ||
      plan.source.id !== listingId ||
      !plan.contents ||
      typeof plan.contents !== 'object'
    ) {
      return refuse('incomplete_plan')
    }

    const c = plan.contents
    const name = this.helpers.safeTokenLabel(c.name, 80)
    const version = this.helpers.safeTokenLabel(c.version, MAX_VERSION_CHARS)
    if (!name || !version) {
      return refuse('incomplete_plan')
    }

    const rawTitle = pluginText(c.titles ?? {}, c.title || name, locale)
    const rawDesc = pluginText(c.descriptions ?? {}, c.description || '', locale)
    const title = this.helpers.sanitizeText(rawTitle, 160) || name
    const description = this.helpers.sanitizeText(rawDesc, 400)
    const license = this.helpers.safeTokenLabel(c.license, 48)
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

    // 2. Build transparent adds summary of every declared component.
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
    if (Array.isArray(c.links) && c.links.length > 0) {
      adds.push({
        label: 'links',
        items: c.links
          .slice(0, MAX_PREVIEW_ITEMS)
          .map((link) => this.helpers.sanitizeText(link.id, 64))
          .filter((entry) => entry.length > 0),
      })
    }
    if (Array.isArray(c.settings) && c.settings.length > 0) {
      adds.push({
        label: 'settings',
        items: c.settings
          .slice(0, MAX_PREVIEW_ITEMS)
          .map((setting) => this.helpers.sanitizeText(settingTitle(setting, locale), 80))
          .filter((entry) => entry.length > 0),
      })
    }
    if (c.syncBackend) {
      const sbTitle = this.helpers.sanitizeText(
        extractLocalizedTitle(c.syncBackend.title, locale) || c.syncBackend.id,
        80,
      )
      if (!sbTitle) return refuse('incomplete_plan', { name, title, description, version, license })
      adds.push({ label: 'syncBackend', items: [sbTitle] })
    }
    if (c.memoryBackend) {
      const mbTitle = this.helpers.sanitizeText(
        extractLocalizedTitle(c.memoryBackend.title, locale) || c.memoryBackend.id,
        80,
      )
      if (!mbTitle) return refuse('incomplete_plan', { name, title, description, version, license })
      adds.push({ label: 'memoryBackend', items: [mbTitle] })
    }

    // 3. Re-verify inspected version matches the fetched public community listing.
    if (version !== verified.version) {
      return refuse('version_mismatch', {
        name,
        title,
        description,
        version,
        license,
        adds,
        skippedSkills,
        hasIgnoredHooks,
        warningsCount,
      })
    }

    // 4. Refuse high-risk native extensions by default.
    if (c.native === true) {
      return refuse('native_unsupported', {
        name,
        title,
        description,
        version,
        license,
        adds,
        skippedSkills,
        hasIgnoredHooks,
        warningsCount,
      })
    }

    // 5. Validate script, permissions, and hook events; refuse unrecognized/unrenderable entries.
    const hasScript = c.script !== null && c.script !== undefined
    let scriptApi: number | null = null
    if (hasScript) {
      if (
        !c.script ||
        typeof c.script.entry !== 'string' ||
        !c.script.entry.trim() ||
        !PLUGIN_API_VERSIONS.includes(c.script.api)
      ) {
        return refuse('unrenderable_executable', {
          name,
          title,
          description,
          version,
          license,
          hasScript: true,
          adds,
          skippedSkills,
          hasIgnoredHooks,
          warningsCount,
        })
      }
      scriptApi = c.script.api
    }

    const rawPerms = Array.isArray(c.permissions) ? c.permissions : []
    const permissions: WirePluginPreviewPermission[] = []
    for (const perm of rawPerms) {
      const info = typeof perm === 'string' ? describePermission(perm) : null
      if (!info) {
        return refuse('unrenderable_executable', {
          name,
          title,
          description,
          version,
          license,
          hasScript,
          scriptApi,
          permissions,
          adds,
          skippedSkills,
          hasIgnoredHooks,
          warningsCount,
        })
      }
      permissions.push({
        permission: info.permission,
        risk: info.risk,
        isNetwork: info.permission.startsWith('network:'),
      })
    }

    const rawEvents = Array.isArray(c.events) ? c.events : []
    const events: string[] = []
    for (const ev of rawEvents) {
      if (typeof ev !== 'string' || !isPluginHookEvent(ev)) {
        return refuse('unrenderable_executable', {
          name,
          title,
          description,
          version,
          license,
          hasScript,
          scriptApi,
          permissions,
          adds,
          skippedSkills,
          hasIgnoredHooks,
          warningsCount,
        })
      }
      events.push(ev)
    }

    // 6. Validate MCP servers declared in package: refuse local stdio commands and non-HTTPS URLs.
    const rawServers = Array.isArray(c.servers) ? c.servers : []
    const servers: WirePluginPreviewServer[] = []
    for (const server of rawServers) {
      const serverName = this.helpers.safeTokenLabel(server?.name, 80)
      if (!serverName || !server || typeof server.runs !== 'string' || !server.runs.trim()) {
        return refuse('incomplete_plan', {
          name,
          title,
          description,
          version,
          license,
          hasScript,
          scriptApi,
          permissions,
          events,
          adds,
          skippedSkills,
          hasIgnoredHooks,
          warningsCount,
        })
      }
      if (server.type === 'stdio') {
        return refuse('stdio_server_unsupported', {
          name,
          title,
          description,
          version,
          license,
          hasScript,
          scriptApi,
          permissions,
          events,
          servers,
          adds,
          skippedSkills,
          hasIgnoredHooks,
          warningsCount,
        })
      }
      if (server.type !== 'streamable-http' && server.type !== 'sse') {
        return refuse('unrenderable_executable', {
          name,
          title,
          description,
          version,
          license,
          hasScript,
          scriptApi,
          permissions,
          events,
          servers,
          adds,
          skippedSkills,
          hasIgnoredHooks,
          warningsCount,
        })
      }
      const parsed = URL.parse(server.runs.trim())
      if (
        !parsed ||
        parsed.protocol !== 'https:' ||
        !parsed.host ||
        parsed.username ||
        parsed.password
      ) {
        return refuse('unrenderable_executable', {
          name,
          title,
          description,
          version,
          license,
          hasScript,
          scriptApi,
          permissions,
          events,
          servers,
          adds,
          skippedSkills,
          hasIgnoredHooks,
          warningsCount,
        })
      }
      servers.push({ name: serverName, serverType: server.type, host: parsed.host })
    }

    // 7. Respect host-side blocked flag.
    if (plan.blocked !== null && plan.blocked !== undefined) {
      return refuse('host_blocked', {
        name,
        title,
        description,
        version,
        license,
        hasScript,
        scriptApi,
        permissions,
        events,
        servers,
        adds,
        skippedSkills,
        hasIgnoredHooks,
        warningsCount,
      })
    }

    // Keep host token strictly inside Node and hand the client an opaque one-shot handle.
    const handle = `plan_${randomBytes(16).toString('hex')}`
    this.stagedPlans.set(handle, {
      handle,
      hostToken: plan.token,
      listingId,
      expectedVersion: version,
      expectedName: name,
      createdAt: Date.now(),
    })

    return {
      action: 'inspectPlugin',
      installable: true,
      handle,
      refusalReason: null,
      listingId,
      name,
      title,
      description,
      publisher,
      official: verified.official,
      version,
      license,
      replaces: Boolean(plan.replaces),
      hasScript,
      scriptApi,
      permissions,
      events,
      servers,
      adds,
      skippedSkills,
      hasIgnoredHooks,
      warningsCount,
    }
  }

  async installPlugin(
    handle: string,
    listingId: string,
    version: string,
  ): Promise<{ action: 'installPlugin'; plugin: TInstalled; installed: TInstalled[] }> {
    if (!this.ctx.cloud()) {
      try {
        await this.discardHandle(handle)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      throw new PreviewError('operation_restricted')
    }
    const staged = this.stagedPlans.get(handle)
    if (!staged) {
      throw new PreviewError('not_found')
    }
    // Consume one-shot handle immediately so it cannot be replayed.
    this.stagedPlans.delete(handle)

    if (Date.now() - staged.createdAt >= PLAN_TTL_MS) {
      try {
        await this.discardHostToken(staged.hostToken)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      throw new PreviewError('not_found')
    }

    const verified = this.verifiedListings.get(listingId)
    if (
      !verified ||
      staged.listingId !== listingId ||
      staged.expectedVersion !== version ||
      verified.version !== version
    ) {
      try {
        await this.discardHostToken(staged.hostToken)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      throw new PreviewError('conflict')
    }

    const locale = this.ctx.locale()
    let rawInstalled: InstalledKettuPlugin
    try {
      rawInstalled = await this.ctx.port.request('plugins.install', { token: staged.hostToken })
    } catch (error) {
      try {
        await this.discardHostToken(staged.hostToken)
      } catch (discardError) {
        this.reportSafeCleanupError('discard', discardError)
      }
      await this.reconcileInstalledAfterFailure(locale, 'refresh_install')
      throw error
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
    expectedVersion: string | null,
  ): Promise<{ action: 'uninstallPlugin'; pluginId: string; installed: TInstalled[] }> {
    if (!PLUGIN_ID.test(pluginId)) {
      throw new PreviewError('invalid_request')
    }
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
    const actualVersion = this.helpers.safeTokenLabel(target.contents?.version, MAX_VERSION_CHARS)
    if (actualVersion !== expectedVersion) {
      throw new PreviewError('conflict')
    }

    try {
      await this.ctx.port.request('plugins.uninstall', { pluginId })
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
      installed,
    }
  }

  async close(): Promise<void> {
    this.verifiedListings.clear()
    this.helpers.setKnownPlugins([])
    try {
      await this.discardHandle()
    } catch (error) {
      this.reportSafeCleanupError('discard', error)
    }
  }
}
