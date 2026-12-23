// The desktop only gets totals, short display names, and sanitized update items.
// Looking at the Updates page must not contact a registry or apply an update;
// explicit check (`summary(true)`) refreshes all 6 extension kinds, and `updateAll()`
// executes only routine, review-free updates sequentially via `executeBatchUpdates`.
import { redactLogText } from '@shared/log/process-log'
import { listingIdOf } from '@shared/market-community'
import {
  catalogSkillId,
  githubSkillUpdateUrl,
  skillTitle,
  specInputs,
  type MarketServer,
  type MarketSkill,
  type SkillSource,
  type SkillUpdateInfo,
} from '@shared/marketplace'
import {
  communityUpdateVersion,
  deriveMarketplaceUpdateSummary,
  executeBatchUpdates,
  mapThemeMarketplaceUpdateOutcome,
  settledVersion,
  type BatchUpdateCounts,
  type BatchUpdateOutcome,
  type BatchUpdateSummaryToast,
  type BatchUpdateTask,
  type MarketplaceUpdateSummary,
  type MarketplaceUpdateSummaryInput,
} from '@shared/marketplace-updates'
import {
  nativePluginLocaleText,
  type NativePluginId,
  type NativePluginRecord,
} from '@shared/native-plugins'
import { pluginText, type InstalledKettuPlugin } from '@shared/plugins'
import { marketplaceCatalogEnabled, type SettingsFile } from '@shared/settings'
import { workflowText } from '@shared/workflow'
import { pluginUpdateReview } from '../../../src/agent-host/plugins/update-review'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { InstalledItems } from './live-installed-items'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

const MAX_UPDATE_ITEMS = 200
const MAX_DISPLAY_NAME_CHARS = 120
const SAFE_VERSION_RE = /^[a-z0-9][a-z0-9_.+-]*$/i
const HEX_REVISION_RE = /^[a-f0-9]{40,64}$/i

export type WireExtensionUpdateKind = 'plugin' | 'native' | 'skill' | 'mcp' | 'workflow' | 'theme'

export interface WireExtensionUpdateItem {
  key: string
  kind: WireExtensionUpdateKind
  id: string
  title: string
  currentVersion: string | null
  nextVersion: string | null
  needsReview: boolean
  deferred: boolean
  batchEligible: boolean
}

export interface WireExtensionUpdatesBatchResult {
  action: 'updateAllExtensions'
  counts: BatchUpdateCounts
  toast: BatchUpdateSummaryToast
  failedNames: string[]
  summary: Awaited<ReturnType<ExtensionUpdates['summary']>>
}

export interface NativeUpdatesProvider {
  listNativePlugins(): Promise<NativePluginRecord[]>
  checkNativePluginUpdates(): Promise<NativePluginRecord[]>
  updateNativePlugin(id: NativePluginId): Promise<NativePluginRecord>
  deferNativePluginUpdate(id: NativePluginId, defer: boolean): Promise<NativePluginRecord>
}

function sanitizeLabel(name: string | null | undefined, fallback: string): string {
  if (!name) return fallback
  const clean = name.replace(/[\p{Cc}\p{Cf}]/gu, ' ').trim()
  if (
    !clean ||
    clean.length > MAX_DISPLAY_NAME_CHARS ||
    /[<>]|:\/{2}|(?:token|password|secret|api[_ -]?key)\s*[:=]/iu.test(clean) ||
    redactLogText(clean) !== clean
  ) {
    return fallback
  }
  return clean
}

function safeVersion(value: string | null | undefined): string | null {
  if (
    !value ||
    value.length > 120 ||
    !SAFE_VERSION_RE.test(value) ||
    redactLogText(value) !== value
  ) {
    return null
  }
  return HEX_REVISION_RE.test(value) ? value.slice(0, 8) : value
}

function displayNames(summary: MarketplaceUpdateSummary) {
  const unique = new Set<string>()
  for (const name of [...summary.attentionNames, ...summary.updateNames]) {
    const clean = sanitizeLabel(name, '')
    if (!clean) continue
    unique.add(clean)
    if (unique.size > 3) break
  }
  return [...unique].slice(0, 3).join(', ') + (unique.size > 3 ? '…' : '')
}

function skillUpdateSource(skill: MarketSkill): SkillSource | undefined {
  switch (skill.source) {
    case 'catalog':
      return { kind: 'catalog', id: skill.id }
    case 'github':
      return { kind: 'github', url: githubSkillUpdateUrl(skill) }
    case 'kettu': {
      const id = listingIdOf(skill.id)
      return id ? { kind: 'kettu', id } : undefined
    }
    default:
      return undefined
  }
}

function skillPatch(current: SettingsFile, item: MarketSkill) {
  return mergeSettings(
    current,
    validateSettingsPatch({ marketplace: { skillsEdit: { put: [item] } } }),
  )
}

function sameSkill(current: SettingsFile, original: MarketSkill): MarketSkill | null {
  const found = current.marketplace.skills.find((s) => s.id === original.id)
  if (
    !found ||
    found.name !== original.name ||
    found.origin !== original.origin ||
    found.source !== original.source ||
    found.version !== original.version ||
    found.on !== original.on
  ) {
    return null
  }
  return found
}

function serverPatch(current: SettingsFile, item: MarketServer) {
  return mergeSettings(
    current,
    validateSettingsPatch({ marketplace: { mcpEdit: { put: [item] } } }),
  )
}

function isRoutinePluginUpdatable(plugin: InstalledKettuPlugin): boolean {
  return (
    plugin.held === null &&
    Boolean(plugin.availableUpdate) &&
    !plugin.development &&
    !plugin.contents.native &&
    (plugin.source.kind === 'kettu' || plugin.source.kind === 'github')
  )
}

interface BatchSnapshot {
  plugins: InstalledKettuPlugin[]
  nativePlugins: NativePluginRecord[]
  skills: { item: MarketSkill; next: string; title: string }[]
  servers: { item: MarketServer; listingId: string; next: string; title: string }[]
  themes: { listingId: string; current: string; next: string; title: string }[]
}

export class ExtensionUpdates {
  readonly installed: InstalledItems
  private standings: MarketplaceUpdateSummaryInput['standings']
  private checkedSkills = new Map<string, { installed: string; info: SkillUpdateInfo }>()
  private failedCheck = false
  private lastBatch: BatchSnapshot | null = null
  private updatingAll = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: LiveSettings,
    private readonly native?: NativeUpdatesProvider,
  ) {
    this.installed = new InstalledItems(ctx, settings)
  }

  private collectUpdates(
    input: MarketplaceUpdateSummaryInput,
    locale: string,
  ): { items: WireExtensionUpdateItem[]; batch: BatchSnapshot } {
    const items: WireExtensionUpdateItem[] = []
    const seen = new Set<string>()
    const standings = input.standings ?? undefined
    const batch: BatchSnapshot = {
      plugins: [],
      nativePlugins: [],
      skills: [],
      servers: [],
      themes: [],
    }

    const push = (item: WireExtensionUpdateItem) => {
      if (items.length >= MAX_UPDATE_ITEMS || seen.has(item.key)) return
      seen.add(item.key)
      items.push(item)
    }

    // 1. Tier 3 native desktop plugins (local computer only)
    for (const native of input.includeLocalNative ? (input.nativePlugins ?? []) : []) {
      if (native.installState !== 'installed' || !native.updateAvailable) continue
      const texts = nativePluginLocaleText(native.manifest, locale)
      const deferred = Boolean(native.updateDeferred)
      const title = sanitizeLabel(texts.title, native.id)
      push({
        key: `native:${native.id}`,
        kind: 'native',
        id: native.id,
        title,
        currentVersion: safeVersion(native.installedVersion ?? native.manifest.version),
        nextVersion: safeVersion(native.latestVersion),
        needsReview: false,
        deferred,
        batchEligible: !deferred,
      })
      if (!deferred) {
        batch.nativePlugins.push(native)
      }
    }

    // 2. Tier 2 Kettu plugins
    for (const plugin of input.plugins ?? []) {
      if (plugin.held === null && !plugin.availableUpdate) continue
      const title = sanitizeLabel(
        pluginText(plugin.contents.titles, plugin.contents.title, locale),
        plugin.id,
      )
      const held = plugin.held !== null
      const nextTarget = plugin.held ?? plugin.availableUpdate
      const routine = isRoutinePluginUpdatable(plugin)
      push({
        key: `plugin:${plugin.id}`,
        kind: 'plugin',
        id: plugin.id,
        title,
        currentVersion: safeVersion(plugin.contents.version ?? plugin.revision),
        nextVersion: safeVersion(nextTarget?.version ?? nextTarget?.revision),
        needsReview: held || !routine,
        deferred: false,
        batchEligible: routine,
      })
      if (routine) {
        batch.plugins.push(plugin)
      }
    }

    // 3. Skills (catalog, GitHub, and Kettu Marketplace)
    for (const skill of input.keptSkills ?? []) {
      const listingId = skill.source === 'kettu' ? listingIdOf(skill.id) : null
      const hint = input.skillUpdates?.[skill.id]
      const nextRaw =
        (listingId ? communityUpdateVersion(standings?.[listingId], skill.version) : null) ??
        (hint?.hasUpdate && !hint.error ? hint.latest : null)
      const next = safeVersion(nextRaw)
      if (!next || nextRaw === skill.version) continue
      const title = sanitizeLabel(skillTitle(skill), 'Skill')
      const eligible = Boolean(skillUpdateSource(skill))
      push({
        key: `skill:${skill.id}`,
        kind: 'skill',
        id: skill.id,
        title,
        currentVersion: safeVersion(skill.version),
        nextVersion: next,
        needsReview: !eligible,
        deferred: false,
        batchEligible: eligible,
      })
      if (eligible && nextRaw) {
        batch.skills.push({ item: skill, next: nextRaw, title })
      }
    }

    // 4. Community MCP servers
    for (const server of input.servers ?? []) {
      if (server.source !== 'kettu') continue
      const listingId = listingIdOf(server.id)
      if (!listingId) continue
      const nextRaw = communityUpdateVersion(standings?.[listingId], server.version)
      const next = safeVersion(nextRaw)
      if (!next || !nextRaw) continue
      const title = sanitizeLabel(server.title, 'MCP server')
      push({
        key: `mcp:${server.id}`,
        kind: 'mcp',
        id: server.id,
        title,
        currentVersion: safeVersion(server.version),
        nextVersion: next,
        needsReview: false,
        deferred: false,
        batchEligible: true,
      })
      batch.servers.push({ item: server, listingId, next: nextRaw, title })
    }

    // 5. Community workflows (always require explicit review/approval before running)
    for (const wf of input.workflows ?? []) {
      if (wf.origin?.kind !== 'community') continue
      const current = settledVersion(wf)
      const nextRaw = communityUpdateVersion(standings?.[wf.origin.listingId], current)
      const next = safeVersion(nextRaw)
      if (!next) continue
      const title = sanitizeLabel(
        wf.workflow ? workflowText(wf.workflow, locale).name : wf.name,
        wf.id,
      )
      push({
        key: `workflow:${wf.id}`,
        kind: 'workflow',
        id: wf.id,
        title,
        currentVersion: safeVersion(current),
        nextVersion: next,
        needsReview: true,
        deferred: false,
        batchEligible: false,
      })
    }

    // 6. Marketplace themes (local computer only)
    for (const theme of input.includeLocalThemes ? (input.installedThemes ?? []) : []) {
      const from = theme.marketplace
      if (!from) continue
      const nextRaw = communityUpdateVersion(standings?.[from.listingId], from.version)
      const next = safeVersion(nextRaw)
      if (!next || !nextRaw) continue
      const title = sanitizeLabel(theme.name, 'Theme')
      push({
        key: `theme:${from.listingId}`,
        kind: 'theme',
        id: from.listingId,
        title,
        currentVersion: safeVersion(from.version),
        nextVersion: next,
        needsReview: false,
        deferred: false,
        batchEligible: true,
      })
      batch.themes.push({
        listingId: from.listingId,
        current: from.version,
        next: nextRaw,
        title,
      })
    }

    return { items, batch }
  }

  async summary(check: boolean) {
    const { port } = this.ctx
    const { marketplace } = await this.settings.readTrustedSnapshot()
    const { mcp: servers, skills: keptSkills } = marketplace
    let failed = false
    const read = async <T>(work: () => Promise<T>) => {
      try {
        return await work()
      } catch {
        // Preserve other sections while reporting an incomplete check. A
        // failed source must never turn into an "all up to date" indicator.
        failed = true
        return undefined
      }
    }

    const [
      plugins,
      nativePlugins,
      workflows,
      themes,
      checks,
      connections,
      changes,
      terminal,
      skills,
    ] = await Promise.all([
      read(() =>
        check ? port.request('plugins.checkUpdates', {}) : port.request('plugins.list', undefined),
      ),
      this.native
        ? read(() =>
            check ? this.native!.checkNativePluginUpdates() : this.native!.listNativePlugins(),
          )
        : Promise.resolve<NativePluginRecord[] | undefined>(undefined),
      read(() => port.request('workflows.list', undefined)),
      read(() => this.settings.themes.summaryForUpdates()),
      servers.length ? read(() => port.request('market.mcpChecks', undefined)) : undefined,
      servers.length ? read(() => port.request('market.connections', undefined)) : undefined,
      servers.length ? read(() => port.request('market.mcpToolChanges', undefined)) : undefined,
      servers.length ? read(() => port.request('market.mcpTerminal', undefined)) : undefined,
      check && keptSkills.length
        ? read(() => port.request('market.checkSkillUpdates', {}))
        : undefined,
    ])
    const community =
      servers.some((s) => s.source === 'kettu') ||
      keptSkills.some((s) => s.source === 'kettu') ||
      workflows?.some((w) => w.origin?.kind === 'community') ||
      themes?.some((t) => t.marketplace)
    if (!community || !(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) {
      this.standings = undefined
    } else if (check) {
      const result = await read(() => port.request('market.communityInstalled', { refresh: true }))
      this.standings =
        (this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()) ? result?.standings : undefined
      if (Object.values(this.standings ?? {}).some((s) => s.state === 'unknown')) failed = true
    }
    const skillUpdates: Record<string, SkillUpdateInfo> = Object.create(null)
    const prior = this.checkedSkills
    this.checkedSkills = new Map()
    for (const skill of keptSkills) {
      const installed = JSON.stringify([skill.source, skill.version, skill.name])
      const previous = prior.get(skill.id)
      const info = check
        ? skills?.updates[skill.id]
        : previous?.installed === installed
          ? previous.info
          : undefined
      if (!info) continue
      if (info.error) failed = true
      // Cache only what is needed to project a previously checked update,
      // scoped to the installed version. No diagnostic text leaves this host.
      const hint = {
        id: skill.id,
        current: null,
        latest: info.error ? null : info.latest,
        hasUpdate: info.hasUpdate,
      }
      this.checkedSkills.set(skill.id, { installed, info: hint })
      skillUpdates[skill.id] = hint
    }
    if (check) this.failedCheck = failed
    if (plugins?.plugins.some((plugin) => plugin.updateError)) failed = true
    if (nativePlugins?.some((plugin) => Boolean(plugin.updateError))) failed = true

    const locale = this.ctx.locale()
    const input: MarketplaceUpdateSummaryInput = {
      locale,
      servers,
      keptSkills,
      mcpChecks: checks,
      connections,
      toolChanges: Object.fromEntries((changes ?? []).map((change) => [change.serverId, change])),
      terminal,
      skillUpdates,
      plugins: plugins?.plugins,
      nativePlugins,
      includeLocalNative: Boolean(this.native),
      workflows,
      standings: this.standings,
      installedThemes: themes,
      includeLocalThemes: true,
    }
    const summary = deriveMarketplaceUpdateSummary(input)
    const { items: updates, batch } = this.collectUpdates(input, locale)
    this.lastBatch = batch
    return {
      inventory: this.installed.inventory(input),
      available: summary.updateCount,
      review: summary.attentionCount,
      deferred: summary.deferredUpdateCount,
      names: displayNames(summary),
      byKind: summary.byKind,
      failed: failed || this.failedCheck,
      updates,
    }
  }

  async updateAll(): Promise<WireExtensionUpdatesBatchResult> {
    if (this.updatingAll) throw new PreviewError('session_busy')
    this.updatingAll = true
    try {
      if (!this.lastBatch) {
        await this.summary(false)
      }
      const batch = this.lastBatch
      const tasks: BatchUpdateTask[] = []
      const locale = this.ctx.locale()

      if (batch) {
        // 1. Tier 3 native plugins: defer if an active session is running, otherwise update in place.
        for (const native of batch.nativePlugins) {
          if (!this.native) continue
          const title = sanitizeLabel(
            nativePluginLocaleText(native.manifest, locale).title,
            native.id,
          )
          tasks.push({
            name: title,
            run: async (): Promise<BatchUpdateOutcome> => {
              if ((native.activeSessionCount ?? 0) > 0) {
                await this.native!.deferNativePluginUpdate(native.id, true)
                return 'deferred'
              }
              await this.native!.updateNativePlugin(native.id)
              return 'updated'
            },
          })
        }

        // 2. Tier 2 Kettu plugins (routine updates only; held or permission-expanding updates need review).
        for (const plugin of batch.plugins) {
          const title = sanitizeLabel(
            pluginText(plugin.contents.titles, plugin.contents.title, locale),
            plugin.id,
          )
          tasks.push({
            name: title,
            run: async (): Promise<BatchUpdateOutcome> => {
              const { plugins } = await this.ctx.port.request('plugins.list', undefined)
              const current = plugins.find((p) => p.id === plugin.id)
              if (!current) return 'skipped'
              if (current.held !== null) return 'needs-review'
              if (!isRoutinePluginUpdatable(current)) return 'skipped'
              if (
                current.source.kind === 'kettu' &&
                !(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())
              )
                return 'skipped'
              try {
                await this.ctx.port.request('plugins.applyUpdate', {
                  pluginId: current.id,
                  expectedUpdate: pluginUpdateReview(current),
                })
                return 'updated'
              } catch (error) {
                if (
                  error &&
                  typeof error === 'object' &&
                  'code' in error &&
                  (error as { code?: unknown }).code === 'conflict'
                ) {
                  return 'needs-review'
                }
                throw error
              }
            },
          })
        }

        // 3. Skills (catalog, GitHub, Kettu Marketplace).
        for (const entry of batch.skills) {
          const source = skillUpdateSource(entry.item)
          if (!source) continue
          tasks.push({
            name: entry.title,
            run: async (): Promise<BatchUpdateOutcome> => {
              let skipped = false
              await this.settings.changeInstalledSkill(async (current) => {
                const prior = sameSkill(current, entry.item)
                if (!prior) {
                  skipped = true
                  return current
                }
                if (source.kind === 'kettu' && !marketplaceCatalogEnabled(current.cloud)) {
                  skipped = true
                  return current
                }
                if (source.kind === 'catalog') {
                  const repo = catalogSkillId(source.id)
                  if (!repo) {
                    skipped = true
                    return current
                  }
                  await this.ctx.port.request('market.skillRepository', {
                    id: repo.repository,
                    refresh: true,
                  })
                }
                const updated = await this.ctx.port.request('market.addSkill', {
                  source,
                  reviewed: { id: prior.id, current: prior.version, next: entry.next },
                })
                if (
                  updated.id !== prior.id ||
                  updated.version !== entry.next ||
                  updated.source !== prior.source
                ) {
                  throw new PreviewError('conflict')
                }
                return skillPatch(current, { ...updated, on: prior.on, agents: prior.agents })
              })
              return skipped ? 'skipped' : 'updated'
            },
          })
        }

        // 4. Community MCP servers (only when no new interactive inputs or transport escalation).
        for (const entry of batch.servers) {
          tasks.push({
            name: entry.title,
            run: async (): Promise<BatchUpdateOutcome> => {
              if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) return 'skipped'
              const page = await this.ctx.port.request('market.communityListing', {
                id: entry.listingId,
              })
              if (page.state !== 'listed' || !page.server) return 'needs-review'
              if (specInputs(page.server.spec).length > 0) return 'needs-review'
              if (page.server.spec.type !== entry.item.spec.type) return 'needs-review'
              let applied = false
              await this.settings.mutate((current) => {
                const existing = current.marketplace.mcp.find((s) => s.id === entry.item.id)
                if (!existing || existing.version !== entry.item.version) return current
                applied = true
                return serverPatch(current, {
                  ...existing,
                  title: page.server!.title,
                  version: page.server!.version,
                  spec: page.server!.spec,
                })
              })
              if (!applied) return 'skipped'
              void this.ctx.port
                .request('market.checkMcp', { serverId: entry.item.id })
                .catch(() => {})
              return 'updated'
            },
          })
        }

        // 5. Community themes (local ThemeStore via serialized LiveThemes.handle).
        for (const entry of batch.themes) {
          tasks.push({
            name: entry.title,
            run: async (): Promise<BatchUpdateOutcome> => {
              if (!(this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) return 'skipped'
              const state = (await this.settings.themes.handle({
                action: 'themeState',
              })) as { generation?: unknown }
              if (typeof state?.generation !== 'number') return 'failed'
              const res = (await this.settings.themes.handle({
                action: 'themeInstall',
                generation: state.generation,
                listingId: entry.listingId,
                confirmed: true,
                update: true,
                use: false,
                reviewed: { installed: entry.current, offered: entry.next },
              })) as { status?: unknown; issue?: unknown; conflict?: unknown }
              if (res && typeof res === 'object') {
                if (res.conflict) return mapThemeMarketplaceUpdateOutcome('conflict')
                if (res.issue) return mapThemeMarketplaceUpdateOutcome('failed')
                if (
                  res.status === 'installed' ||
                  res.status === 'conflict' ||
                  res.status === 'failed'
                ) {
                  return mapThemeMarketplaceUpdateOutcome(res.status)
                }
                return 'updated'
              }
              return 'failed'
            },
          })
        }
      }

      const failedNames: string[] = []
      const { counts, toast } = await executeBatchUpdates(tasks, (task) => {
        if (failedNames.length < 8) {
          failedNames.push(sanitizeLabel(task.name, 'Extension'))
        }
      })

      // Refresh community standings if any community item succeeded, then return fresh summary.
      if (counts.updated > 0 && (this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())) {
        try {
          const result = await this.ctx.port.request('market.communityInstalled', { refresh: true })
          this.standings = result?.standings
        } catch {
          // Non-fatal: summary(false) still reflects local installed versions.
        }
      }
      const summary = await this.summary(false)
      return {
        action: 'updateAllExtensions',
        counts,
        toast,
        failedNames,
        summary,
      }
    } finally {
      this.updatingAll = false
    }
  }
}
