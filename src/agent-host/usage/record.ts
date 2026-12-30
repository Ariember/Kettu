// Kettu's own record: a turn's rows, one per model, from what its agent reported.

import { randomUUID } from 'node:crypto'
import type { AgentId, TokenTotals, TurnUsage } from '@shared/thread'
import type { CollectedTurn, ModelTokens } from '../connection'
import type { UsageRow } from './model'
import {
  buildTurnUsageNative,
  parseTurnEntryIdNative,
  recordRowsNative,
  repriceTurnUsageNative,
} from './native-stats'

export interface RecordedTurn {
  /** Kettu's session id. */
  sessionId: string
  acpSessionId: string
  agentId: AgentId
  project: string | null
  /** The turn's `turn_end` entry, which makes the key unique. */
  turnEntryId: string
  at: number
  tokens: TokenTotals | null
  /** `_meta.quota.model_usage`; preferred, since it counts Claude Code's subagents. */
  models: ModelTokens[]
  /** The session's model at the turn's end, for an agent that names none per turn. */
  model: string | null
}

export function recordRows(turn: RecordedTurn): UsageRow[] {
  return recordRowsNative(turn)
}

/**
 * The rows of a small request Kettu made for itself, such as a title, which is no turn of a
 * session, or made for a plugin, whose `pluginProject` it then counts under.
 */
export function recordHidden(
  agentId: AgentId,
  turn: CollectedTurn,
  sessionId: string,
  at: number,
  project: string | null = null,
): UsageRow[] {
  return recordRows({
    sessionId: 'kettu',
    acpSessionId: sessionId,
    agentId,
    project,
    turnEntryId: `task-${randomUUID()}`,
    at,
    tokens: turn.tokens,
    models: turn.models ?? [],
    model: turn.model,
  }).map((row) => ({ ...row, turn: 0, modelTurn: 0 }))
}

/**
 * Extracts `turnEntryId` from a Kettu usage key (`ob:<sessionId>:<turnEntryId>:<model>`) using
 * the stored model column so colons inside entry IDs (e.g. `e:4`) or model names remain intact.
 */
export function parseTurnEntryId(key: string, sessionId: string, model: string): string | null {
  return parseTurnEntryIdNative(key, sessionId, model)
}

type TurnCostRow = Pick<
  UsageRow,
  'model' | 'input' | 'output' | 'reasoning' | 'cacheRead' | 'cacheWrite' | 'cacheWrite1h' | 'cost'
>

/**
 * Builds a `TurnUsage` summary from per-model usage rows for one turn, grouping duplicate models,
 * computing per-model and total API-priced costs, and returning null when no tokens were used.
 */
export function buildTurnUsage(
  rows: readonly TurnCostRow[],
  options?: { subscription?: boolean },
): TurnUsage | null {
  return buildTurnUsageNative(rows, options)
}

/**
 * Re-estimates any unpriced (`costUsd === null`) model rows in a stored or live `TurnUsage` using
 * the current native price catalog, preserving already-priced model costs and returning the same object
 * reference when nothing changes.
 */
export function repriceTurnUsage(usage: TurnUsage): TurnUsage {
  return repriceTurnUsageNative(usage)
}
