import { COMPACT_DIFF_THRESHOLD, compactDiffItem } from '@shared/diff-hunks'
import type { DiffContent, DiffHunk } from '@shared/thread'
import { hostKernel, nativeHost } from '../native-kernel'
import { toLf, type TurnScope } from '../session-updates'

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

function eligible(before: string | null, after: string): before is string {
  return (
    before !== null &&
    after.length > 0 &&
    before.length + after.length > COMPACT_DIFF_THRESHOLD &&
    before !== after
  )
}

function materialize(item: DiffContent, result: string | null): DiffContent {
  if (result == null) {
    // A bounded diff can legitimately keep the whole input. The session
    // writer sees the very same object on the next normalization pass.
    attempted.add(item)
    return item
  }
  const { hunks, oldLineCount, newLineCount } = JSON.parse(result) as Edit
  const fields = hunks.length === 1 ? hunks[0]! : { oldText: '', newText: '', hunks }
  return { type: 'diff', path: item.path, ...fields, oldLineCount, newLineCount }
}

export function compactHostDiff(
  item: DiffContent,
  toolKind?: string,
  scope?: TurnScope,
): DiffContent {
  if (!nativeHost) return compactDiffItem(item, { toolKind })
  const { oldText, newText } = item
  if (
    toolKind === 'delete' ||
    item.oldStart !== undefined ||
    item.hunks !== undefined ||
    attempted.has(item) ||
    !eligible(oldText, newText)
  )
    return item
  const edits = scope && pending.get(scope)
  const index = edits?.findIndex((edit) => edit.before === oldText && edit.after === newText) ?? -1
  if (scope && edits && index >= 0) {
    const [edit] = edits.splice(index, 1)
    if (!edits.length) pending.delete(scope)
    return materialize(item, edit!.result)
  }
  // Native strings are UTF-8. Keep the original JS representation lossless
  // for malformed UTF-16, including isolated halves at a chunk boundary.
  if (!oldText.isWellFormed() || !newText.isWellFormed()) return compactDiffItem(item, { toolKind })
  return materialize(item, hostKernel().compactEditSync(oldText, newText))
}

export async function compactWholeFile(item: DiffContent, toolKind?: string): Promise<DiffContent> {
  if (!nativeHost) return compactDiffItem(item, { toolKind })
  const { oldText, newText } = item
  if (toolKind === 'delete' || !eligible(oldText, newText)) return item
  if (!oldText.isWellFormed() || !newText.isWellFormed()) return compactDiffItem(item, { toolKind })
  return materialize(item, await hostKernel().compactEdit(oldText, newText))
}

export function prepareIncomingEdits(
  raw: unknown,
  scopeFor: (id: string) => TurnScope | undefined,
): Promise<void> | undefined {
  if (!nativeHost || !raw || typeof raw !== 'object') return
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
    if (eligible(before, after) && before.isWellFormed() && after.isWellFormed()) {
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
