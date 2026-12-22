// A device that draws tool calls folded gets their long outputs and inputs as digests in the pages
// it reads, which are most of their bytes; `sessions.entry` reads an entry whole when it opens one.

import { diffHunkStats, hunksOfDiff } from '@shared/diff-hunks'
import { workflowToolOfCall } from '@shared/mcp-call'
import type {
  DigestedThreadEntry,
  DigestedToolEntry,
  ThreadEntry,
  ToolContent,
  ToolContentDigest,
  ToolEntry,
  ToolInputDigest,
} from '@shared/thread'
import { hostKernel } from '../native-kernel'

// Inline card calls (permissions, plans, questions, elicitations, and Kettu's workflow cards)
// read their own rawInput and content inline instead of unfolding a ToolBody.
function isInlineCardTool(entry: ToolEntry): boolean {
  return (
    entry.permission !== null ||
    entry.planVersion !== undefined ||
    entry.question !== undefined ||
    entry.elicitation !== undefined ||
    workflowToolOfCall(entry.title, entry.rawInput) !== null
  )
}

/** An input this long or shorter, in UTF-8 bytes, stays whole: nearly every command. */
export const DIGEST_INPUT_BYTES = 2 * 1024
/** A text output this long or shorter stays whole. */
export const DIGEST_OUTPUT_BYTES = 1024
/** A diff whose old and new text are together this long or shorter stays whole: most edits. */
export const DIGEST_DIFF_BYTES = 8 * 1024

/** 标记某个快照/分页对象已经在 worker 侧完成工具摘要，宿主线程直接 O(1) 跳过二次遍历。 */
const alreadyDigestedPages = new WeakSet<object>()

export function markPageDigested<T extends object>(page: T): T {
  alreadyDigestedPages.add(page)
  return page
}

export function isPageDigested(page: object): boolean {
  return alreadyDigestedPages.has(page)
}

/** The entries with each long tool output and input as a digest; the same entries otherwise. */
export function digestEntries<T extends { entries: ThreadEntry[] }>(
  page: T,
): Omit<T, 'entries'> & { entries: DigestedThreadEntry[] } {
  if (alreadyDigestedPages.has(page)) {
    return page as unknown as Omit<T, 'entries'> & { entries: DigestedThreadEntry[] }
  }
  return { ...page, entries: page.entries.map(digestEntry) }
}

/** A tool call rendered as an inline card or waiting for an answer stays whole. */
export function digestEntry(entry: ThreadEntry): DigestedThreadEntry {
  if (entry.kind !== 'tool' || isInlineCardTool(entry)) return entry
  let content: (ToolContent | ToolContentDigest)[] | null = null
  entry.content.forEach((item, index) => {
    const digest = digestContent(item)
    if (digest) (content ??= [...entry.content])[index] = digest
  })
  const input = entry.rawInput === undefined ? null : digestInput(entry.rawInput)
  if (!content && !input) return entry
  const digested: DigestedToolEntry = { ...entry, content: content ?? entry.content }
  if (input) {
    delete digested.rawInput
    digested.rawInputDigest = input
  }
  return digested
}

function digestContent(item: ToolContent | ToolContentDigest): ToolContentDigest | null {
  if (item.type === 'digest') return null
  if (item.type === 'markdown') {
    const size = Buffer.byteLength(item.markdown)
    if (size <= DIGEST_OUTPUT_BYTES) return null
    return { type: 'digest', of: 'markdown', size, lines: lineCount(item.markdown) }
  }
  if (item.type === 'diff') {
    const hunks = hunksOfDiff(item)
    if (hunks) {
      let size = 0
      for (const hunk of hunks) {
        size += Buffer.byteLength(hunk.oldText) + Buffer.byteLength(hunk.newText)
      }
      if (size <= DIGEST_DIFF_BYTES) return null
      // 结构化 Diff 按 O(H) 逐块精确汇总增删行，彻底避免大文件整文对比超时返回 null。
      const stats = diffHunkStats(item)
      return {
        type: 'digest',
        of: 'diff',
        path: item.path,
        size,
        added: stats ? stats.additions : null,
        removed: stats ? stats.deletions : null,
      }
    }
    const size = Buffer.byteLength(item.oldText ?? '') + Buffer.byteLength(item.newText)
    if (size <= DIGEST_DIFF_BYTES) return null
    const { added, removed } = diffCounts(item.oldText, item.newText)
    return { type: 'digest', of: 'diff', path: item.path, size, added, removed }
  }
  return null
}

function digestInput(input: string): ToolInputDigest | null {
  const size = Buffer.byteLength(input)
  return size > DIGEST_INPUT_BYTES ? { size, lines: lineCount(input) } : null
}

/** A text's lines, a final line break ending the last rather than starting another. */
function lineCount(text: string): number {
  if (text === '') return 0
  let count = text.endsWith('\n') ? 0 : 1
  for (let at = text.indexOf('\n'); at !== -1; at = text.indexOf('\n', at + 1)) count++
  return count
}

/** The lines a change adds and removes; null for both when comparing them takes too long. */
export function diffCounts(
  oldText: string | null,
  newText: string,
): { added: number | null; removed: number | null } {
  if (!oldText) return { added: lineCount(newText), removed: 0 }
  if (!newText) return { added: 0, removed: lineCount(oldText) }
  if (oldText === newText) return { added: 0, removed: 0 }
  return hostKernel().diffCounts(oldText, newText) ?? { added: null, removed: null }
}
