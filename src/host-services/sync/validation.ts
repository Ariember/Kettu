// Validate configuration sync requests at the service boundary.

import { isHarnessId } from '@shared/agents'
import {
  BOT_DESCRIPTION_CHARS,
  BOT_NAME_CHARS,
  BOT_ROLE_CHARS,
  normalizeBotAvatar,
  normalizeBotLimits,
} from '@shared/bots'
import type {
  ConfigSyncBotTakeoverFallback,
  ConfigSyncConflictStrategy,
  ConfigSyncResolveConflictInput,
  ConfigSyncResolveGateInput,
} from '@shared/config-sync'

const CONFLICT_STRATEGIES: ReadonlySet<string> = new Set<ConfigSyncConflictStrategy>([
  'local',
  'remote',
  'both',
])

export function nonEmptyStringArg(value: unknown, name: string, maxLen = 256): string {
  if (typeof value !== 'string') throw new Error(`${name} must be a string`)
  const trimmed = value.trim()
  if (trimmed.length === 0 || trimmed.length > maxLen || trimmed.includes('\0')) {
    throw new Error(`${name} is invalid`)
  }
  return trimmed
}

export function booleanArg(value: unknown, name: string): boolean {
  if (typeof value !== 'boolean') throw new Error(`${name} must be a boolean`)
  return value
}

export function optionalHostIdArg(value: unknown): string | undefined {
  if (value === null || value === undefined || value === '') return undefined
  return nonEmptyStringArg(value, 'targetHostId', 128)
}

function stringArrayArg(value: unknown, name: string): string[] {
  if (!Array.isArray(value) || value.length > 500) {
    throw new Error(`${name} must be an array of IDs`)
  }
  return value.map((item) => nonEmptyStringArg(item, name, 256))
}

export function resolveGateInputArg(value: unknown): ConfigSyncResolveGateInput {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('resolveGateItems input must be an object')
  }
  const rec = value as Record<string, unknown>
  return {
    approveIds: rec.approveIds === undefined ? [] : stringArrayArg(rec.approveIds, 'approveIds'),
    rejectIds: rec.rejectIds === undefined ? [] : stringArrayArg(rec.rejectIds, 'rejectIds'),
  }
}

export function resolveConflictInputArg(value: unknown): ConfigSyncResolveConflictInput {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('resolveConflict input must be an object')
  }
  const rec = value as Record<string, unknown>
  const id = nonEmptyStringArg(rec.id, 'conflictId', 256)
  if (typeof rec.strategy !== 'string' || !CONFLICT_STRATEGIES.has(rec.strategy)) {
    throw new Error(`Invalid conflict resolution strategy "${String(rec.strategy)}"`)
  }
  return { id, strategy: rec.strategy as ConfigSyncConflictStrategy }
}

const BOT_ID_RE = /^bot-[a-z0-9]{6,24}$/

/** Validates a Bot ID from a sync client for explicit local takeover. */
export function parseTakeoverBotId(value: unknown): string {
  const id = nonEmptyStringArg(value, 'botId', 64)
  if (!BOT_ID_RE.test(id)) throw new Error('botId is invalid')
  return id
}

/** Validates an optional offline fallback persona snapshot passed during explicit Bot takeover. */
export function parseBotTakeoverFallback(
  value: unknown,
): ConfigSyncBotTakeoverFallback | undefined {
  if (value === null || value === undefined) return undefined
  if (typeof value !== 'object' || Array.isArray(value)) {
    throw new Error('fallback must be an object')
  }
  const rec = value as Record<string, unknown>
  const name = nonEmptyStringArg(rec.name, 'fallback.name', BOT_NAME_CHARS)
  const handle = nonEmptyStringArg(rec.handle, 'fallback.handle', 64)
  if (typeof rec.agentId !== 'string' || !isHarnessId(rec.agentId)) {
    throw new Error('fallback.agentId is invalid')
  }
  const avatar = normalizeBotAvatar(rec.avatar)
  const safeAvatar =
    avatar && avatar.kind !== 'image'
      ? avatar
      : ({ kind: 'preset', preset: 'fox', palette: 'fox' } as const)
  const description =
    typeof rec.description === 'string' ? rec.description.slice(0, BOT_DESCRIPTION_CHARS) : ''
  const roleMarkdown =
    typeof rec.roleMarkdown === 'string' ? rec.roleMarkdown.slice(0, BOT_ROLE_CHARS) : ''
  const model =
    rec.model === null || rec.model === undefined
      ? null
      : typeof rec.model === 'string'
        ? rec.model.slice(0, 200)
        : null
  const effort =
    rec.effort === null || rec.effort === undefined
      ? null
      : typeof rec.effort === 'string'
        ? rec.effort.slice(0, 200)
        : null
  const limits =
    rec.limits && typeof rec.limits === 'object' && !Array.isArray(rec.limits)
      ? normalizeBotLimits(rec.limits as Partial<ConfigSyncBotTakeoverFallback['limits']>)
      : undefined
  return {
    name,
    handle,
    description,
    avatar: safeAvatar,
    agentId: rec.agentId,
    model,
    effort,
    roleMarkdown,
    ...(limits ? { limits } : {}),
  }
}
