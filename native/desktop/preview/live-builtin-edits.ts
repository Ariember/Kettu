// Shared built-in MCP filter and built-in skill edit logic for local LiveSettings
// and paired remote hosts (RemoteMarketAdmin). Preserves upstream host permission
// boundaries by merging only the edited fields and applying presets directly without
// extra confirmation prompts.
import { isAgentId, type AgentId } from '@shared/agents'
import {
  applyBuiltinPreset,
  isKettuBuiltinGroup,
  toggleBuiltinGroup,
  toggleBuiltinTool,
  type BuiltinMcpPresetId,
  type KettuBuiltinGroup,
} from '@shared/kettu-builtin'
import { SKILL_NAME } from '@shared/marketplace'
import type { HostSettingsPart } from '@shared/remote/host-admin'
import type { SettingsFile, SettingsPatch } from '@shared/settings'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

export interface BuiltinEditLocalSettings {
  readTrustedSnapshot(): Promise<SettingsFile>
  mutate(transform: (current: SettingsFile) => SettingsFile): Promise<void>
}

export interface BuiltinEditRemoteAdmin {
  getSettings(): Promise<Partial<Pick<HostSettingsPart, 'mcp' | 'marketplace'>>>
  updateSettings(patch: SettingsPatch): Promise<unknown>
}

export type BuiltinEditStore =
  | { kind: 'local'; settings: BuiltinEditLocalSettings }
  | { kind: 'remote'; remoteAdmin: BuiltinEditRemoteAdmin }

function isBuiltinPresetId(value: unknown): value is BuiltinMcpPresetId {
  return value === 'full' || value === 'coding' || value === 'minimal'
}

function exactKeys(data: Record<string, unknown>, keys: readonly string[]): void {
  if (Object.keys(data).some((k) => !['action', 'operation', ...keys].includes(k))) {
    throw new PreviewError('unexpected_field')
  }
}

function uniqueStrings<T extends string>(items: readonly T[]): T[] {
  return [...new Set(items)]
}

/**
 * Applies a built-in skill (`builtin`) or Kettu built-in MCP (`tool`, `group`, `preset`)
 * edit against either local `LiveSettings` or a paired remote host's `RemoteMarketAdmin`.
 * Only the targeted setting slice (`marketplace.disabledBuiltinSkills` or
 * `mcp.kettu.{disabledGroups,disabledTools}`) is merged.
 */
export async function applyBuiltinEdit(
  port: ServiceContext['port'],
  store: BuiltinEditStore,
  data: Record<string, unknown>,
): Promise<{ changed: boolean }> {
  const { operation, enabled, name, group, preset, agentId } = data

  if (operation === 'agent') {
    exactKeys(data, ['agentId', 'enabled'])
    if (typeof agentId !== 'string' || !isAgentId(agentId) || typeof enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const target: AgentId = agentId
    if (store.kind === 'local') {
      const reviewed = await store.settings.readTrustedSnapshot()
      await store.settings.mutate((current) => {
        if (current.mcp !== reviewed.mcp) throw new PreviewError('conflict')
        const prev = current.mcp.kettu.off ?? []
        const next = enabled ? prev.filter((id) => id !== target) : uniqueStrings([...prev, target])
        return mergeSettings(current, validateSettingsPatch({ mcp: { kettu: { off: next } } }))
      })
      return { changed: true }
    }
    const remoteCurrent = await store.remoteAdmin.getSettings()
    const prev = remoteCurrent?.mcp?.kettu?.off ?? []
    const next = enabled ? prev.filter((id) => id !== target) : uniqueStrings([...prev, target])
    await store.remoteAdmin.updateSettings(validateSettingsPatch({ mcp: { kettu: { off: next } } }))
    return { changed: true }
  }

  if (operation === 'builtin') {
    exactKeys(data, ['name', 'enabled'])
    if (typeof name !== 'string' || !SKILL_NAME.test(name) || typeof enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    if (store.kind === 'local') {
      const reviewed = await store.settings.readTrustedSnapshot()
      const { skills } = await port.request('market.builtinSkills', undefined)
      const skill = skills.find((s) => s.name === name)
      if (!skill || skill.disabledByGroup) throw new PreviewError('operation_restricted')
      await store.settings.mutate((current) => {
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
      return { changed: true }
    }

    const remoteCurrent = await store.remoteAdmin.getSettings()
    const { skills } = await port.request('market.builtinSkills', undefined)
    const skill = skills.find((s) => s.name === name)
    if (!skill || skill.disabledByGroup) throw new PreviewError('operation_restricted')
    if (skill.group && remoteCurrent?.mcp?.kettu?.disabledGroups?.includes(skill.group)) {
      throw new PreviewError('operation_restricted')
    }
    const off = new Set(remoteCurrent?.marketplace?.disabledBuiltinSkills ?? [])
    if (enabled) off.delete(name)
    else off.add(name)
    const patch = validateSettingsPatch({ marketplace: { disabledBuiltinSkills: [...off] } })
    await store.remoteAdmin.updateSettings(patch)
    return { changed: true }
  }

  if (operation !== 'tool' && operation !== 'group' && operation !== 'preset') {
    throw new PreviewError('invalid_request')
  }

  if (operation === 'tool') {
    exactKeys(data, ['group', 'name', 'enabled'])
    if (!isKettuBuiltinGroup(group) || typeof name !== 'string' || typeof enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
  } else if (operation === 'group') {
    exactKeys(data, ['group', 'enabled'])
    if (!isKettuBuiltinGroup(group) || typeof enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
  } else {
    exactKeys(data, ['preset'])
    if (!isBuiltinPresetId(preset)) {
      throw new PreviewError('invalid_request')
    }
  }

  const reviewedLocal =
    store.kind === 'local' ? await store.settings.readTrustedSnapshot() : undefined
  const reviewedRemote = store.kind === 'remote' ? await store.remoteAdmin.getSettings() : undefined

  const { servers } = await port.request('mcp.status', undefined)
  const server = servers.find((s) => s.builtIn && s.name === 'kettu')
  if (!server) throw new PreviewError('operation_restricted')

  const groups = new Map<KettuBuiltinGroup, string[]>()
  for (const tool of server.tools) {
    if (tool.locked || !isKettuBuiltinGroup(tool.group)) continue
    const list = groups.get(tool.group) ?? []
    list.push(tool.name)
    groups.set(tool.group, list)
  }

  const computePatch = (filter: SettingsFile['mcp']['kettu'] | undefined): SettingsPatch => {
    if (!groups.size) throw new PreviewError('conflict')
    let next
    if (operation === 'preset') {
      next = applyBuiltinPreset(preset as BuiltinMcpPresetId, new Set(groups.keys()))
      // Hosts may have a different set of capabilities. A preset cannot
      // change any unavailable or protected entries.
      const names = new Set([...groups.values()].flat())
      next.disabledGroups = uniqueStrings([
        ...next.disabledGroups,
        ...(filter?.disabledGroups ?? []).filter((g) => !groups.has(g)),
      ])
      next.disabledTools = uniqueStrings([
        ...next.disabledTools,
        ...(filter?.disabledTools ?? []).filter((n) => !names.has(n)),
      ])
    } else {
      const targetGroup = group as KettuBuiltinGroup
      const names = groups.get(targetGroup)
      if (!names) throw new PreviewError('operation_restricted')
      if (operation === 'tool') {
        if (!names.includes(name as string)) throw new PreviewError('operation_restricted')
        next = toggleBuiltinTool(filter, targetGroup, names, name as string, enabled as boolean)
      } else {
        next = toggleBuiltinGroup(filter, targetGroup, names, enabled as boolean)
      }
    }
    return validateSettingsPatch({
      mcp: {
        kettu: {
          disabledGroups: next.disabledGroups,
          disabledTools: next.disabledTools,
        },
      },
    })
  }

  if (store.kind === 'local') {
    await store.settings.mutate((current) => {
      if (current.mcp !== reviewedLocal!.mcp) throw new PreviewError('conflict')
      return mergeSettings(current, computePatch(current.mcp.kettu))
    })
    return { changed: true }
  }

  const patch = computePatch(reviewedRemote?.mcp?.kettu)
  await store.remoteAdmin.updateSettings(patch)
  return { changed: true }
}
