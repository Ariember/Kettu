// Kettu's memory: what agents learned about the user, a project, or a Bot, kept by the host in
// local Markdown layers and handed to every agent the same way, whatever its harness.

import type { AgentId } from './agents'

/** Global memory applies everywhere, project memory belongs to a repo, and bot memory belongs to a single Bot (priority: project > bot > global). */
export type MemoryLayer = 'global' | 'project' | 'bot'

/** All supported memory layers in canonical order. */
export const MEMORY_LAYERS = ['global', 'project', 'bot'] as const satisfies readonly MemoryLayer[]

const MEMORY_LAYER_SET: ReadonlySet<string> = new Set(MEMORY_LAYERS)

/** Whether `value` is one of the 3 memory layers (`global`, `project`, `bot`). */
export function isMemoryLayer(value: unknown): value is MemoryLayer {
  return typeof value === 'string' && MEMORY_LAYER_SET.has(value)
}

/** Memory scope: global, per-project path, or per-Bot ID. */
export type MemoryScope =
  { layer: 'global' } | { layer: 'project'; project: string } | { layer: 'bot'; botId: string }

/** Who last wrote an entry: an agent in a session, or the user when both are null. */
export interface MemorySource {
  agentId: AgentId | null
  sessionId: string | null
}

export interface MemoryEntry {
  /** Its file's name without `.md`; unique in its layer. */
  id: string
  title: string
  /** One line, the entry's line in the index every session is handed. */
  description: string
  body: string
  createdAt: number
  updatedAt: number
  source: MemorySource
  /** True when the entry is marked read-only. */
  readOnly?: boolean
  /** Optional `https://` link associated with this entry. */
  externalUrl?: string
}

/** What a write gives: the user's form, or an agent's call. */
export interface MemoryDraft {
  title: string
  description: string
  body: string
}

export const MEMORY_ID = /^[a-z0-9][a-z0-9-]{0,63}$/
export const MEMORY_ENTRY_ID = /^[A-Za-z0-9._:/-]{1,128}$/
export const MEMORY_TITLE_CHARS = 80
export const MEMORY_DESCRIPTION_CHARS = 200
export const MEMORY_BODY_CHARS = 8_000
export const MEMORY_ENTRIES_PER_LAYER = 300
/** Proposed global writes that may wait in one session's thread at once. */
export const MEMORY_PROPOSALS_WAITING = 3

/** What an agent's write did, as its thread shows it. */
export type MemoryAction = 'remember' | 'update' | 'forget'

/**
 * A project write is `written`, then `undone` if the user takes it back. A global write is only
 * proposed: `proposed` while its card waits, then `accepted` or `declined`.
 */
export type MemoryWriteStatus = 'written' | 'undone' | 'proposed' | 'accepted' | 'declined'

/** The user's answer to a proposed global write. */
export type MemoryDecision = 'remember' | 'skip'

/** A project Settings › Memory lists, with how many entries its memory holds. */
export interface MemoryProject {
  path: string
  name: string
  count: number
  /** True when the count is not known (for example, the folder could not be read). */
  countUnknown?: boolean
}

/** Paged memory query result returned by `memory.query`. */
export interface MemoryListResult {
  items: MemoryEntry[]
  hasMore: boolean
  total?: number
  mode?: 'keyword' | 'semantic'
}

/** What Settings › Memory shows first. */
export interface MemoryOverview {
  enabled: boolean
  /** Whether Bot memory (`layer: "bot"`) is enabled independently of global/project memory. */
  botEnabled?: boolean
  global: MemoryEntry[]
  projects: MemoryProject[]
  /** Entries in the agents' own memories, for projects Kettu knows, not imported yet. */
  importable: number
}

/** Whether `value` is a valid memory entry ID (no path traversal segments). */
export function isMemoryEntryId(value: unknown): value is string {
  if (typeof value !== 'string' || !MEMORY_ENTRY_ID.test(value)) return false
  return !/(?:^|\/)\.\.(?:\/|$)/.test(value)
}

/** An entry an agent's own memory holds, as the import dialog lists it. */
export interface MemoryImportEntry {
  /** Names the entry in `memory.import`; opaque to clients. */
  key: string
  title: string
  description: string
  /** The harness filed it as being about the user, a candidate for global memory. */
  aboutUser: boolean
}

/** One agent's own memory of one project. */
export interface MemoryImportSource {
  agentId: AgentId
  agentName: string
  project: string
  projectName: string
  entries: MemoryImportEntry[]
}

export interface MemoryImportScan {
  sources: MemoryImportSource[]
}

export interface MemoryImportResult {
  imported: number
  /** Entries already in Kettu's memory with the same title and body. */
  skipped: number
  /** Of `imported`, those put in global memory. */
  global: number
}

/** Whether `value` is a scope as a client may send it; the host still checks the project. */
export function isMemoryScope(value: unknown): value is MemoryScope {
  if (typeof value !== 'object' || value === null) return false
  const scope = value as Record<string, unknown>
  if (scope.layer === 'global') return Object.keys(scope).length === 1
  if (scope.layer === 'bot') {
    return (
      typeof scope.botId === 'string' &&
      scope.botId.length > 0 &&
      scope.botId.length <= 80 &&
      Object.keys(scope).length === 2
    )
  }
  return (
    scope.layer === 'project' &&
    typeof scope.project === 'string' &&
    scope.project.length > 0 &&
    Object.keys(scope).length === 2
  )
}
