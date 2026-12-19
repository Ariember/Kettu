// Managed skill references are separate from plugin-owned skills. The public
// settings patch and the plugin-only edit API cannot replace either collection.
import { join } from 'node:path'
import { harnessOf } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import { catalogSkillId, githubSkillUpdateUrl, type MarketSkill } from '@shared/marketplace'
import type { SettingsFile } from '@shared/settings'
import { skillFolder } from '../../../src/agent-host/marketplace/skills'
import { githubSource } from '../../../src/agent-host/marketplace/tarball'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { PreviewError } from './protocol'

function validSource(skill: MarketSkill, profile: string) {
  if (skill.agents !== 'all' && skill.agents.some((id) => harnessOf(id) === 'fake-agent'))
    return false
  if (skill.source === 'plugin' || skill.source === 'kettu') return true
  if (skill.source === 'local') {
    return (
      skill.version === null &&
      skill.origin === join(profile, 'marketplace', 'skills', skillFolder(skill.id), skill.name)
    )
  }
  const url = URL.parse(skill.origin)
  if (
    !url ||
    url.search ||
    url.hash ||
    url.username ||
    url.password ||
    redactLogText(skill.origin) !== skill.origin
  )
    return false
  const from = githubSource(githubSkillUpdateUrl(skill))
  if (!from) return false
  const repo = from.owner + '/' + from.repo
  if (skill.source === 'catalog')
    return catalogSkillId(skill.id)?.repository === repo && !from.path && !from.ref
  return (
    skill.source === 'github' && skill.id === 'github:' + repo + (from.path ? '/' + from.path : '')
  )
}

function checked(skills: MarketSkill[], disabledBuiltinSkills: string[], profile: string) {
  const patch = validateSettingsPatch({ marketplace: { skills, disabledBuiltinSkills } })
  if (!patch.marketplace?.skills?.every((item) => validSource(item, profile)))
    throw new PreviewError('invalid_request')
  return patch
}

export function managedSkillsForDisk(file: SettingsFile, profile: string) {
  const { skills, disabledBuiltinSkills = [] } = file.marketplace
  const managed = skills.filter((s) => s.source !== 'plugin')
  if (!managed.length && !disabledBuiltinSkills.length) return undefined
  try {
    checked(skills, disabledBuiltinSkills, profile)
  } catch {
    throw new PreviewError('invalid_request')
  }
  return {
    skills: managed,
    disabledBuiltinSkills,
    ...(managed.length && managed.length !== skills.length
      ? { order: skills.map((s) => s.id) }
      : {}),
  }
}

export function restoreManagedSkills(
  current: SettingsFile,
  value: unknown,
  profile: string,
): SettingsFile {
  try {
    if (
      !value ||
      typeof value !== 'object' ||
      Array.isArray(value) ||
      Object.keys(value).some((k) => !['skills', 'disabledBuiltinSkills', 'order'].includes(k))
    )
      throw new PreviewError('invalid_request')
    const { skills, disabledBuiltinSkills, order } = value as Record<string, unknown>
    if (
      !Array.isArray(skills) ||
      !Array.isArray(disabledBuiltinSkills) ||
      skills.some((item) => item?.source === 'plugin')
    )
      throw new PreviewError('invalid_request')
    const all = [...current.marketplace.skills, ...skills]
    const validated = checked(all, disabledBuiltinSkills, profile)
    const result = mergeSettings(current, validated)
    if (order !== undefined) {
      const items = new Map(result.marketplace.skills.map((s) => [s.id, s]))
      if (
        !Array.isArray(order) ||
        order.length !== items.size ||
        new Set(order).size !== items.size
      )
        throw new PreviewError('invalid_request')
      result.marketplace.skills = order.map((id) => {
        const item = items.get(id)
        if (!item) throw new PreviewError('invalid_request')
        return item
      })
    }
    return result
  } catch {
    throw new PreviewError('host_start_failed')
  }
}
