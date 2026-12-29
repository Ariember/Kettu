import type { MyersDiffOptions } from '@shared/diff-hunks'
import type { DiffContent, DiffHunk } from '@shared/thread'
import { hostKernel } from '../native-kernel'
import { toLf, type TurnScope } from '../session-updates'

// Keep small edits out of N-API and out of the legacy database scan.
export const COMPACT_DIFF_THRESHOLD = 16 * 1024

export interface CompactDiffOptions extends MyersDiffOptions {
  threshold?: number
  maxRatio?: number
  contextLines?: number
}

interface Edit {
  hunks: DiffHunk[]
  oldLineCount: number
  newLineCount: number
}

interface Prepared {
  before: string
  after: string
  result: string | null
}

// The SDK validates and reconstructs the incoming message. Match both texts
// after validation, never an agent-controlled id or a supplied hunk list.
const pending = new WeakMap<TurnScope, Prepared[]>()
const attempted = new WeakSet<DiffContent>()

function eligible(
  before: string | null,
  after: string,
  threshold = COMPACT_DIFF_THRESHOLD,
): before is string {
  return (
    before !== null &&
    after.length > 0 &&
    before.length + after.length > threshold &&
    before !== after &&
    // Rust strings are UTF-8. Preserve a partial UTF-16 sequence verbatim.
    before.isWellFormed() &&
    after.isWellFormed()
  )
}

function materialize(
  item: DiffContent,
  result: string | null,
  options?: CompactDiffOptions,
): DiffContent {
  if (result == null) {
    // A bounded diff can legitimately keep the whole input. The session
    // writer sees the very same object on the next normalization pass.
    if (!options) attempted.add(item)
    return item
  }
  const { hunks, oldLineCount, newLineCount } = JSON.parse(result) as Edit
  const fields = hunks.length === 1 ? hunks[0]! : { oldText: '', newText: '', hunks }
  return {
    type: 'diff',
    path: item.path,
    ...(item.oldEol ? { oldEol: item.oldEol } : {}),
    ...fields,
    oldLineCount,
    newLineCount,
  }
}

export function compactHostDiff(
  item: DiffContent,
  {
    toolKind,
    scope,
    options,
  }: { toolKind?: string; scope?: TurnScope; options?: CompactDiffOptions } = {},
): DiffContent {
  const { oldText, newText } = item
  if (
    toolKind === 'delete' ||
    item.oldStart !== undefined ||
    item.hunks !== undefined ||
    (!options && attempted.has(item)) ||
    !eligible(oldText, newText, options?.threshold)
  )
    return item
  const edits = !options && scope ? pending.get(scope) : undefined
  const index = edits?.findIndex((edit) => edit.before === oldText && edit.after === newText) ?? -1
  if (scope && edits && index >= 0) {
    const [edit] = edits.splice(index, 1)
    if (!edits.length) pending.delete(scope)
    return materialize(item, edit!.result)
  }
  return materialize(item, hostKernel().compactEditSync(oldText, newText, options), options)
}

export async function compactWholeFile(item: DiffContent, toolKind?: string): Promise<DiffContent> {
  const { oldText, newText } = item
  if (toolKind === 'delete' || !eligible(oldText, newText)) return item
  return materialize(item, await hostKernel().compactEdit(oldText, newText))
}

export function prepareIncomingEdits(
  raw: unknown,
  scopeFor: (id: string) => TurnScope | undefined,
): Promise<void> | undefined {
  if (!raw || typeof raw !== 'object') return
  const { sessionId, update, toolCall } = raw as Record<string, unknown>
  const call = (update ?? toolCall) as Record<string, unknown> | null
  if (typeof sessionId !== 'string' || !Array.isArray(call?.content) || call.kind === 'delete')
    return
  if (update && call.sessionUpdate !== 'tool_call' && call.sessionUpdate !== 'tool_call_update')
    return
  const edits: Prepared[] = []
  for (const item of call.content) {
    if (
      item?.type !== 'diff' ||
      typeof item.oldText !== 'string' ||
      typeof item.newText !== 'string' ||
      !eligible(item.oldText, item.newText)
    )
      continue
    const before = toLf(item.oldText)
    const after = toLf(item.newText)
    if (eligible(before, after)) {
      edits.push({ before, after, result: null })
    }
  }
  if (!edits.length) return
  const scope = scopeFor(sessionId)
  if (!scope) return
  // TransformStream waits for this promise before reading the next message.
  // Preserve notification/permission/turn-end order without blocking other sessions.
  return (async () => {
    for (const edit of edits) edit.result = await hostKernel().compactEdit(edit.before, edit.after)
    pending.set(scope, edits)
  })()
}
