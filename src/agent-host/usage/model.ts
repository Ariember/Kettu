// What the usage database stores and what the log readers hand it: one row per request (a log
// message) or per turn and model (Kettu's record), and a cursor per log file read.

import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import type { UsageSource } from '@shared/usage'
import {
  canonicalModelNative,
  estimateRowCostNative,
  normalizeModelNative,
  priceForNative,
} from './native-stats'
import prices from './prices.json'

export type { UsageSource }

/** Every time zone's offset is a multiple of 15 minutes, so a local day is a range of these. */
export const QUARTER_MS = 900_000

export interface UsageRow {
  /** Unique across sources; importing the same request again changes nothing. */
  key: string
  source: UsageSource
  agentId: AgentId
  /** The agent's own session id. */
  sessionId: string | null
  /** The working folder, when known. */
  project: string | null
  /** Normalized with `normalizeModel`; '' when unknown. */
  model: string
  /** ms since the epoch: the request's time, or the turn's end. */
  at: number
  /** Input tokens without the cached part. */
  input: number
  output: number
  /** Only where the agent reports it apart from output. */
  reasoning: number | null
  cacheRead: number
  /** All cache writes; the hour's part is also counted in `cacheWrite1h`. */
  cacheWrite: number
  cacheWrite1h: number
  /** 1 on one row of each of Kettu's turns, else 0. */
  turn: number
  /** 1 on one row of each model of each of Kettu's turns, else 0; as `turn` when left out. */
  modelTurn?: number
  /** Confirmed USD cost reported by the agent's own log; null or omitted to estimate from PRICES. */
  cost?: number | null
  /** True when the reported token counts are unknown or gateway-estimated and excluded from totals. */
  usageUnknown?: boolean
  /** Read from a line a fork copied; the session it was copied from keeps the row. Not stored. */
  copied?: boolean
}

/** One model's part of a running total. */
export type ModelTotal = Pick<
  UsageRow,
  'model' | 'input' | 'output' | 'cacheRead' | 'cacheWrite' | 'cacheWrite1h'
>

/**
 * What a session's log says all its requests have used so far, as Claude Code writes it when a
 * process ends. It counts the requests no message is written for, such as the permission checks of
 * auto mode, so the messages before it leave a part unaccounted for.
 */
export interface RunningTotal {
  /** Orders the totals of one session: the offset of its line. */
  seq: number
  /** The last message before it. */
  at: number
  /** The first message after it, once there is one: whatever came before is in this total. */
  until: number | null
  /** When the counting began, as the log says; null when it does not. */
  start: number | null
  /**
   * May hold what another session used, as after a fork or a session continued in the same
   * process, so it is only where the next one starts from.
   */
  base: boolean
  models: ModelTotal[]
}

/** The running totals one read of a session's log found. */
export interface SessionTotals {
  sessionId: string
  agentId: AgentId
  project: string | null
  /** The log was read from its start, so these replace the ones stored before. */
  whole: boolean
  /** The first message of this read, which closes a total an earlier read left open. */
  next: number | null
  totals: RunningTotal[]
}

/** How far a log file, or a reader's database, has been read. */
export interface FileCursor {
  /** The file's path, or a name that survives the file moving (Codex rollouts). */
  id: string
  agentId: AgentId
  size: number
  mtimeNs: bigint
  /** Bytes of complete lines read. */
  offset: number
  /** 32 bits of a hash of the 4 KB before `offset`; null at offset 0. */
  tail: number | null
  /** A reader's own state, such as Codex's running totals. */
  state: string | null
}

/** What a reader is given for one scan. Everything it writes goes through `commit`. */
export interface ScanContext {
  /** The environment the agents run with, so CLAUDE_CONFIG_DIR and the like are honored. */
  readonly env: Readonly<Record<string, string | undefined>>
  readonly home: string
  readonly platform: Platform
  readonly signal: AbortSignal
  /** Optional user-configured custom log directories or files to scan alongside default paths. */
  readonly extraPaths?: readonly string[]
  /** Canonical or raw paths owned by sibling instances of the same harness, skipped by auto-discovery. */
  readonly excludePaths?: readonly string[]
  /** Log folders of the harness that shares this one's format, whose files are split by owner. */
  readonly peerPaths?: readonly string[]
  cursor(id: string): FileCursor | null
  /** Stores a file's new rows, its running totals and its cursor in one transaction. */
  commit(rows: UsageRow[], cursor: FileCursor, totals?: SessionTotals): void
  /** Announces how much this scan will read, once the files are listed. */
  plan(files: number, bytes: number): void
  /** Reports a file done, with the bytes it accounted for in `plan`. */
  done(bytes: number): void
  log(level: 'info' | 'warn' | 'error', message: string): void
}

export interface LogReader {
  readonly agentId: AgentId
  /** The folders or files it reads, for Settings. */
  locations(
    env: ScanContext['env'],
    home: string,
    platform?: Platform,
    extraPaths?: readonly string[],
    excludePaths?: readonly string[],
  ): string[]
  /** Reads what changed since the cursors; resolves false when the agent's logs were not found. */
  scan(context: ScanContext): Promise<boolean>
  /** Creates an independent reader bound to an added instance of this harness. */
  forAgent?(agentId: AgentId): LogReader
  /** The keys of the rows it stores from a file, for a harness whose files can change owner. */
  rowKeys?(file: string, signal: AbortSignal): Promise<string[]>
}

/** A row's total, counting reasoning only where it is reported apart from output. */
export function rowTotal(
  row: Pick<UsageRow, 'input' | 'output' | 'reasoning' | 'cacheRead' | 'cacheWrite'>,
): number {
  return row.input + row.output + (row.reasoning ?? 0) + row.cacheRead + row.cacheWrite
}

/** The one name a stored model counts under, for rows written before its aliases were merged. */
export function canonicalModel(model: string): string {
  return canonicalModelNative(model)
}

/**
 * One name per model across agents: lower-cased, without a provider prefix (`openai/`), a
 * reasoning effort (`/high`, `(persistent)`), a context tag (`[1m]`) or a date suffix
 * (`-20250929`, `-2026-03-05`), and with aliases merged.
 */
export function normalizeModel(name: string | null | undefined): string {
  return normalizeModelNative(name)
}

/** One model's prices, in dollars per token. */
export interface ModelPrice {
  input: number
  output: number
  cacheRead: number
  cacheWrite: number
  /** The hour's cache writes, where LiteLLM prices them apart. */
  cacheWrite1h?: number
}

/** LiteLLM's chat models, cut by `tools/usage/update-prices.mjs` and keyed by `normalizeModel`. */
export interface PriceList {
  /** The date the snapshot was taken. */
  asOf: string
  models: Record<string, ModelPrice>
}

export const PRICES: PriceList = prices

/**
 * Finds the public API pricing for a model name via the native host kernel.
 * Returns null for any model not listed in `PRICES`.
 */
export function priceFor(model: string): ModelPrice | null {
  return priceForNative(model)
}

/**
 * Estimates a single usage row's USD cost using reported log cost when present, otherwise API list
 * prices from `PRICES`. Returns null when the model is unpriced (never fabricates $0.00).
 */
export function estimateRowCost(
  row: Pick<
    UsageRow,
    | 'model'
    | 'input'
    | 'output'
    | 'reasoning'
    | 'cacheRead'
    | 'cacheWrite'
    | 'cacheWrite1h'
    | 'cost'
  >,
): { costUsd: number | null; fromPriceList: boolean } {
  return estimateRowCostNative(row)
}
