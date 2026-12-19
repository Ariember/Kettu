// Only local user gestures reach this bridge. Each skill operation references
// one server-side row; a client cannot supply a repository, path or command.
import { randomBytes } from 'node:crypto'
import {
  applyBuiltinPreset,
  isKettuBuiltinGroup,
  toggleBuiltinGroup,
  toggleBuiltinTool,
  type KettuBuiltinGroup,
} from '@shared/kettu-builtin'
import { redactLogText } from '@shared/log/process-log'
import { listingIdOf } from '@shared/market-community'
import {
  catalogSkillId,
  displayTitle,
  githubSkillUpdateUrl,
  SKILL_NAME,
  type MarketSkill,
  type SkillSource,
} from '@shared/marketplace'
import {
  communityUpdateVersion,
  type MarketplaceUpdateSummaryInput,
} from '@shared/marketplace-updates'
import { pluginItem } from '@shared/plugins'
import type { SettingsFile } from '@shared/settings'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { InstalledWorkflows } from './live-installed-workflows'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

function version(value: string | null | undefined) {
  if (
    !value ||
    value.length > 120 ||
    !/^[a-z0-9][a-z0-9_.+-]*$/i.test(value) ||
    redactLogText(value) !== value
  )
    return null
  return /^[a-f0-9]{40,64}$/i.test(value) ? value.slice(0, 8) : value
}

function skillSource(skill: MarketSkill): SkillSource | undefined {
  switch (skill.source) {
    case 'catalog':
      return { kind: 'catalog', id: skill.id }
    case 'github':
      return { kind: 'github', url: githubSkillUpdateUrl(skill) }
    case 'kettu': {
      const id = listingIdOf(skill.id)
      return id ? { kind: 'kettu', id } : undefined
    }
  }
}

function skillPatch(current: SettingsFile, item: MarketSkill) {
  return mergeSettings(
    current,
    validateSettingsPatch({ marketplace: { skillsEdit: { put: [item] } } }),
  )
}

function sameSkill(current: SettingsFile, original: MarketSkill) {
  const found = current.marketplace.skills.find((s) => s.id === original.id)
  if (
    !found ||
    found.name !== original.name ||
    found.origin !== original.origin ||
    found.source !== original.source ||
    found.version !== original.version ||
    found.on !== original.on
  )
    throw new PreviewError('conflict')
  return found
}

interface Target {
  item: MarketSkill
  next?: string
  expires: number
}
export class InstalledItems {
  private rows = new Map<string, Target>()
  private readonly workflows: InstalledWorkflows
  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: LiveSettings,
  ) {
    this.workflows = new InstalledWorkflows(ctx)
  }

  close() {
    this.workflows.close()
    this.rows.clear()
  }

  inventory(input: MarketplaceUpdateSummaryInput) {
    const targets = new Map<string, Target>()
    const standings = input.standings
    const skills = (input.keptSkills ?? []).map((item) => {
      const listing = item.source === 'kettu' ? listingIdOf(item.id) : null
      const hint = input.skillUpdates?.[item.id]
      const next =
        (listing ? communityUpdateVersion(standings?.[listing], item.version) : null) ??
        (hint?.hasUpdate && !hint.error ? hint.latest : null)
      const key = 'skill_' + randomBytes(16).toString('hex')
      const offered =
        next && version(next) && next !== item.version && skillSource(item) ? next : undefined
      targets.set(key, { item, next: offered, expires: performance.now() + 5 * 60_000 })
      return {
        key,
        title: displayTitle(item.name),
        source: item.source,
        on: item.on,
        version: version(item.version),
        update: version(offered),
        plugin: pluginItem(item.id)?.pluginId ?? null,
      }
    })
    this.rows = targets
    const workflows = this.workflows.inventory(input)
    const themes = (input.installedThemes ?? []).flatMap((item) => {
      const from = item.marketplace
      if (!from) return []
      const next = version(communityUpdateVersion(standings?.[from.listingId], from.version))
      return next ? [{ id: from.listingId, current: from.version, next }] : []
    })
    return { skills, workflows, themes }
  }

  async handle(data: Record<string, unknown>) {
    const { operation, enabled, name } = data
    const exact = (...keys: string[]) => {
      if (Object.keys(data).some((k) => !['action', 'operation', ...keys].includes(k)))
        throw new PreviewError('unexpected_field')
    }
    if (operation === 'workflowEnable' || operation === 'workflowUpdate') {
      exact('key', operation === 'workflowUpdate' ? 'confirmed' : 'enabled')
      return this.workflows.handle(data)
    }
    if (operation === 'enable' || operation === 'update') {
      exact('key', operation === 'update' ? 'confirmed' : 'enabled')
      if (typeof data.key !== 'string') throw new PreviewError('invalid_request')
      const row = this.rows.get(data.key)
      if (!row) throw new PreviewError('conflict')
      const { item, next } = row
      if (operation === 'enable') {
        if (typeof enabled !== 'boolean') throw new PreviewError('invalid_request')
        await this.settings.mutate((current) =>
          skillPatch(current, { ...sameSkill(current, item), on: enabled }),
        )
      } else {
        const source = skillSource(item)
        if (!source || !next || data.confirmed !== true || row.expires <= performance.now())
          throw new PreviewError('operation_restricted')
        this.rows.delete(data.key)
        await this.settings.changeInstalledSkill(async (current) => {
          const prior = sameSkill(current, item)
          if (source.kind === 'kettu' && !current.cloud.enabled)
            throw new PreviewError('operation_restricted')
          if (source.kind === 'catalog') {
            const repo = catalogSkillId(source.id)
            if (!repo) throw new PreviewError('operation_restricted')
            await this.ctx.port.request('market.skillRepository', {
              id: repo.repository,
              refresh: true,
            })
          }
          if (row.expires <= performance.now()) throw new PreviewError('conflict')
          const updated = await this.ctx.port.request('market.addSkill', {
            source,
            reviewed: { id: item.id, current: item.version, next },
          })
          if (updated.id !== item.id || updated.version !== next || updated.source !== item.source)
            throw new PreviewError('conflict')
          return skillPatch(current, { ...updated, on: prior.on, agents: prior.agents })
        })
      }
      this.rows.delete(data.key)
      return { changed: true }
    }
    const reviewed = await this.settings.readTrustedSnapshot()
    if (operation === 'builtin') {
      exact('name', 'enabled')
      if (typeof name !== 'string' || !SKILL_NAME.test(name) || typeof enabled !== 'boolean')
        throw new PreviewError('invalid_request')
      const { skills } = await this.ctx.port.request('market.builtinSkills', undefined)
      const skill = skills.find((s) => s.name === name)
      if (!skill || skill.disabledByGroup) throw new PreviewError('operation_restricted')
      await this.settings.mutate((current) => {
        if (current.marketplace !== reviewed.marketplace || current.mcp !== reviewed.mcp)
          throw new PreviewError('conflict')
        if (skill.group && current.mcp.kettu.disabledGroups?.includes(skill.group))
          throw new PreviewError('operation_restricted')
        const off = new Set(current.marketplace.disabledBuiltinSkills ?? [])
        if (enabled) off.delete(name)
        else off.add(name)
        return mergeSettings(
          current,
          validateSettingsPatch({ marketplace: { disabledBuiltinSkills: [...off] } }),
        )
      })
      return { changed: true }
    }
    if (operation !== 'tool' && operation !== 'group' && operation !== 'preset')
      throw new PreviewError('invalid_request')
    exact(
      ...(operation === 'tool'
        ? ['group', 'name', 'enabled']
        : operation === 'group'
          ? ['group', 'enabled']
          : ['preset', 'confirmed']),
    )
    const { servers } = await this.ctx.port.request('mcp.status', undefined)
    const server = servers.find((s) => s.builtIn && s.name === 'kettu')
    if (!server) throw new PreviewError('operation_restricted')
    const groups = new Map<KettuBuiltinGroup, string[]>()
    for (const tool of server.tools) {
      if (tool.locked || !isKettuBuiltinGroup(tool.group)) continue
      const group = groups.get(tool.group) ?? []
      group.push(tool.name)
      groups.set(tool.group, group)
    }
    const { group, preset } = data
    await this.settings.mutate((current) => {
      if (current.mcp !== reviewed.mcp || !groups.size) throw new PreviewError('conflict')
      const filter = current.mcp.kettu
      let patch
      if (operation === 'preset') {
        if (
          data.confirmed !== true ||
          (preset !== 'full' && preset !== 'coding' && preset !== 'minimal')
        )
          throw new PreviewError('operation_restricted')
        patch = applyBuiltinPreset(preset, new Set(groups.keys()))
        // Hosts may have a different set of capabilities. A local preset
        // cannot change any unavailable or protected entries.
        const names = new Set([...groups.values()].flat())
        patch.disabledGroups.push(...(filter.disabledGroups ?? []).filter((g) => !groups.has(g)))
        patch.disabledTools.push(...(filter.disabledTools ?? []).filter((n) => !names.has(n)))
      } else {
        if (!isKettuBuiltinGroup(group) || typeof enabled !== 'boolean')
          throw new PreviewError('invalid_request')
        const names = groups.get(group)
        if (!names) throw new PreviewError('operation_restricted')
        if (operation === 'tool') {
          if (typeof name !== 'string' || !names.includes(name))
            throw new PreviewError('operation_restricted')
          patch = toggleBuiltinTool(filter, group, names, name, enabled)
        } else patch = toggleBuiltinGroup(filter, group, names, enabled)
      }
      return mergeSettings(current, validateSettingsPatch({ mcp: { kettu: patch } }))
    })
    return { changed: true }
  }
}
