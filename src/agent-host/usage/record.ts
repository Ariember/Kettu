// Kettu's own record: a turn's rows, one per model, from what its agent reported.

import type { AgentId, TokenTotals, TurnUsage } from '@shared/thread'
import type { ModelTokens } from '../connection'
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
 * the current `PRICES` table, preserving already-priced model costs and returning the same object
 * reference when nothing changes.
 */
export function repriceTurnUsage(usage: TurnUsage): TurnUsage {
  return repriceTurnUsageNative(usage)
}
