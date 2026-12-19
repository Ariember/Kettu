// The desktop only gets totals and short display names. Looking at the
// Updates page must not contact a registry or apply an update.
import { redactLogText } from '@shared/log/process-log'
import {
  deriveMarketplaceUpdateSummary,
  type MarketplaceUpdateSummary,
  type MarketplaceUpdateSummaryInput,
} from '@shared/marketplace-updates'
import type { SkillUpdateInfo } from '@shared/marketplace'
import { InstalledItems } from './live-installed-items'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'

function displayNames(summary: MarketplaceUpdateSummary) {
  const unique = new Set<string>()
  for (const name of [...summary.attentionNames, ...summary.updateNames]) {
    if (
      !name ||
      name.length > 120 ||
      /[\p{Cc}\p{Cf}<>]|:\/{2}|(?:token|password|secret|api[_ -]?key)\s*[:=]/iu.test(name) ||
      redactLogText(name) !== name
    )
      continue
    const clean = name.trim()
    if (clean) unique.add(clean)
    if (unique.size > 3) break
  }
  return [...unique].slice(0, 3).join(', ') + (unique.size > 3 ? '…' : '')
}

export class ExtensionUpdates {
  readonly installed: InstalledItems
  private standings: MarketplaceUpdateSummaryInput['standings']
  private checkedSkills = new Map<string, { installed: string; info: SkillUpdateInfo }>()
  private failedCheck = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: LiveSettings,
  ) {
    this.installed = new InstalledItems(ctx, settings)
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

    const [plugins, workflows, themes, checks, connections, changes, terminal, skills] =
      await Promise.all([
        read(() =>
          check
            ? port.request('plugins.checkUpdates', {})
            : port.request('plugins.list', undefined),
        ),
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
    if (!community || !this.ctx.cloud()) {
      this.standings = undefined
    } else if (check) {
      const result = await read(() => port.request('market.communityInstalled', { refresh: true }))
      this.standings = this.ctx.cloud() ? result?.standings : undefined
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
    const input: MarketplaceUpdateSummaryInput = {
      locale: this.ctx.locale(),
      servers,
      keptSkills,
      mcpChecks: checks,
      connections,
      toolChanges: Object.fromEntries((changes ?? []).map((change) => [change.serverId, change])),
      terminal,
      skillUpdates,
      plugins: plugins?.plugins,
      workflows,
      standings: this.standings,
      installedThemes: themes,
      includeLocalThemes: true,
    }
    const summary = deriveMarketplaceUpdateSummary(input)
    return {
      inventory: this.installed.inventory(input),
      available: summary.updateCount,
      review: summary.attentionCount,
      deferred: summary.deferredUpdateCount,
      names: displayNames(summary),
      byKind: summary.byKind,
      failed: failed || this.failedCheck,
    }
  }
}
