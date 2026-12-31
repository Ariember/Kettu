// Checks the parameters of the memory calls.

import { longer } from '@shared/artifacts'
import {
  isMemoryEntryId,
  isMemoryScope,
  MEMORY_BODY_CHARS,
  MEMORY_DESCRIPTION_CHARS,
  MEMORY_TITLE_CHARS,
  type MemoryDraft,
  type MemoryScope,
} from '@shared/memory'
import type { Platform } from '@shared/platform'
import { invalidParams } from '../errors'
import { type Fields, absolutePath, fields } from './fields'

const MEMORY_QUERY_CHARS = 200
const MEMORY_LIST_LIMIT = 100

export function memoryDecision(o: Fields): 'remember' | 'skip' {
  if (o.decision !== 'remember' && o.decision !== 'skip') {
    throw invalidParams('decision must be remember or skip')
  }
  return o.decision
}

export function memoryScope(value: unknown, platform: Platform): MemoryScope {
  if (!isMemoryScope(value)) {
    throw invalidParams(
      'scope must be { layer: global }, { layer: project, project }, or { layer: bot, botId }',
    )
  }
  if (value.layer === 'global') return { layer: 'global' }
  if (value.layer === 'bot') return { layer: 'bot', botId: value.botId }
  return { layer: 'project', project: absolutePath(value, 'project', platform) }
}

export function memoryId(o: Fields, key = 'id'): string {
  const value = o[key]
  if (!isMemoryEntryId(value)) {
    throw invalidParams(`${key} is not a memory id`)
  }
  return value
}

export function memoryListParams(
  params: unknown,
  platform: Platform,
): { scope: MemoryScope; query?: string; offset?: number; limit?: number } {
  const o = fields(params)
  const out: { scope: MemoryScope; query?: string; offset?: number; limit?: number } = {
    scope: memoryScope(o.scope, platform),
  }
  if (o.query !== undefined) {
    if (typeof o.query !== 'string' || longer(o.query, MEMORY_QUERY_CHARS)) {
      throw invalidParams(`query must be at most ${MEMORY_QUERY_CHARS} characters`)
    }
    out.query = o.query
  }
  if (o.offset !== undefined) {
    if (typeof o.offset !== 'number' || !Number.isSafeInteger(o.offset) || o.offset < 0) {
      throw invalidParams('offset must be a non-negative integer')
    }
    out.offset = o.offset
  }
  if (o.limit !== undefined) {
    if (
      typeof o.limit !== 'number' ||
      !Number.isSafeInteger(o.limit) ||
      o.limit < 1 ||
      o.limit > MEMORY_LIST_LIMIT
    ) {
      throw invalidParams(`limit must be an integer between 1 and ${MEMORY_LIST_LIMIT}`)
    }
    out.limit = o.limit
  }
  return out
}

function memoryText(o: Fields, key: string, max: number, blank: boolean): string {
  const value = o[key]
  if (typeof value !== 'string' || longer(value, max) || (!blank && value.trim() === '')) {
    throw invalidParams(`${key} must be ${blank ? 0 : 1} to ${max} characters`)
  }
  return value
}

export function memoryDraft(value: unknown): MemoryDraft {
  const o = fields(value)
  return {
    title: memoryText(o, 'title', MEMORY_TITLE_CHARS, false),
    description: memoryText(o, 'description', MEMORY_DESCRIPTION_CHARS, true),
    body: memoryText(o, 'body', MEMORY_BODY_CHARS, true),
  }
}
