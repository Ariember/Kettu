// What the search index keeps of a thread: user messages, agent replies, inline cards (plans,
// questions, elicitations, workflows, GenUI), and in-session tool/thought contents.
// All extraction rules run in the native Rust host kernel.

import { isValidEntryId, type ThreadEntry, type ToolEntry } from '@shared/thread'
import { fromNativeIndexedMessage, resolveNativeSearchKernel } from './native-search'

export interface IndexedMessage {
  pos: number
  entryId: string
  role: 'user' | 'agent'
  text: string
  /** When false, stored for in-session find only and omitted from the global FTS index. */
  global?: boolean
}

/** Maximum indexed character budget for non-global ordinary tool entries. */
export const MAX_ORDINARY_TOOL_CHARS = 4_096

/** Whether a tool entry renders as a dedicated conversational card indexed in global search. */
export function isGlobalToolCard(entry: ToolEntry): boolean {
  return resolveNativeSearchKernel().isSearchGlobalToolCard(JSON.stringify(entry))
}

/**
 * The searchable text of a thread entry: user text parts joined by lines, agent reply Markdown,
 * GenUI card text, plan/question/elicitation/workflow card text, ordinary tool metadata/contents,
 * and thoughts. Empty for entries hidden from the thread or not user-facing text.
 */
export function messageText(entry: ThreadEntry): string {
  return resolveNativeSearchKernel().extractSearchMessageText(JSON.stringify(entry))
}

/**
 * Whether a searchable entry is still actively streaming or running and should wait until it
 * settles before being written into the search index. Global interactive cards (plans, questions,
 * elicitations, workflows) stay immediately searchable while waiting on user action.
 */
export function isDeferredEntry(entry: ThreadEntry): boolean {
  return resolveNativeSearchKernel().isSearchDeferredEntry(JSON.stringify(entry))
}

/**
 * Converts one stored or live entry into its search index row, or null when it holds no
 * searchable text or is still streaming (unless `includeStreaming` is set for DB reads).
 */
export function indexedMessage(
  pos: number,
  entry: ThreadEntry,
  options: { includeStreaming?: boolean } = {},
): IndexedMessage | null {
  if (!isValidEntryId(entry.id)) return null
  const extracted = resolveNativeSearchKernel().extractSearchIndexedMessage(
    pos,
    JSON.stringify(entry),
    options.includeStreaming ?? false,
  )
  return extracted ? fromNativeIndexedMessage(extracted) : null
}

/**
 * What a write of entries changes in the index: the messages to put at their positions, the
 * positions that no longer hold one, and the positions deferred because they are still streaming
 * or running.
 */
export function messageChanges(entries: readonly { pos: number; entry: ThreadEntry }[]): {
  upserts: IndexedMessage[]
  removed: number[]
  deferred: number[]
} {
  if (entries.length === 0) return { upserts: [], removed: [], deferred: [] }
  const raw = resolveNativeSearchKernel().extractSearchMessageChanges(JSON.stringify(entries))
  const upserts: IndexedMessage[] = []
  const removed = [...raw.removed]
  for (const item of raw.upserts) {
    const message = fromNativeIndexedMessage(item)
    if (isValidEntryId(message.entryId)) upserts.push(message)
    else removed.push(message.pos)
  }
  return {
    upserts,
    removed,
    deferred: raw.deferred,
  }
}
