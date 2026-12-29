// Shared line diffs, patch rendering, independent reverse checks and protocol adapters.

import type {
  DiffContent,
  DiffHunk,
  DigestedThreadEntry,
  EntryChanges,
  Patch,
  PatchBatch,
  ThreadEntry,
  ToolContent,
  ToolContentDigest,
  ToolEntry,
} from './thread'

/** 有界 Myers 行差分允许的最大中间差异区行数（`midOld.length + midNew.length`）。 */
export const DIFF_MAX_LINES = 20_000

/** 有界 Myers 行差分允许的最大编辑距离 D。 */
export const DIFF_MAX_MYERS_D = 1_500

/** 单行 Myers 差分操作。 */
export interface DiffLineOp {
  type: 'equal' | 'delete' | 'insert'
  line: string
}

/** `diffLinesMyers` 的有界预算配置。 */
export interface MyersDiffOptions {
  /** 允许的最大中间差异区总行数（默认 `DIFF_MAX_LINES`）。 */
  maxLines?: number
  /** 允许的最大编辑距离 D（默认 `DIFF_MAX_MYERS_D`）。 */
  maxD?: number
}

/** `applyReverseHunks` 的反向补丁结果。 */
export type ReverseHunksResult =
  { ok: true; text: string } | { ok: false; reason: 'content_mismatch' | 'ambiguous_match' }

/** `structuredDiffToPatch` 的可选配置。 */
export interface StructuredDiffPatchOptions {
  /** 覆盖写入 patch 头部的文件路径（默认使用 `diff.path`）。 */
  fileName?: string
}

/** 结构化 Diff 的增删行统计。 */
export interface DiffHunkStats {
  additions: number
  deletions: number
}

const NO_NEWLINE_MARKER = '\\ No newline at end of file'

/** Converts CRLF line breaks to LF while preserving bare CR characters inside lines. */
export function crlfToLf(text: string): string {
  return text.includes('\r\n') ? text.replace(/\r\n/g, '\n') : text
}

/**
 * Encodes the pre-change newline map of `raw` before CRLF-to-LF normalization:
 * - `undefined` when `raw` contains no CRLF breaks;
 * - `'crlf'` when every `\n` in `raw` is preceded by `\r`;
 * - run-length encoding (e.g. `'1c1l2c'`) for mixed CRLF (`c`) and LF (`l`) breaks.
 */
export function encodeOldEol(raw: string): string | undefined {
  if (!raw.includes('\r\n')) return undefined
  let hasLfOnly = false
  const runs: string[] = []
  let cur: 'c' | 'l' | null = null
  let count = 0
  for (let i = 0; i < raw.length; i++) {
    if (raw.charCodeAt(i) !== 10) continue
    const kind: 'c' | 'l' = i > 0 && raw.charCodeAt(i - 1) === 13 ? 'c' : 'l'
    if (kind === 'l') hasLfOnly = true
    if (kind === cur) {
      count++
    } else {
      if (cur !== null) runs.push(`${count}${cur}`)
      cur = kind
      count = 1
    }
  }
  if (!hasLfOnly) return 'crlf'
  if (cur !== null) runs.push(`${count}${cur}`)
  return runs.join('')
}

/**
 * Restores stored `oldEol` line endings onto LF-normalized text.
 * Returns `null` when a mixed RLE map does not match the newline count of `lfText`.
 */
export function applyOldEol(lfText: string, oldEol: string | undefined): string | null {
  if (!oldEol) return lfText
  if (oldEol === 'crlf') return lfText.replace(/\n/g, '\r\n')

  const runs: { count: number; kind: 'c' | 'l' }[] = []
  let expectedNewlines = 0
  let num = 0
  for (let i = 0; i < oldEol.length; i++) {
    const ch = oldEol.charCodeAt(i)
    if (ch >= 48 && ch <= 57) {
      num = num * 10 + (ch - 48)
    } else if ((ch === 99 || ch === 108) && num > 0) {
      runs.push({ count: num, kind: ch === 99 ? 'c' : 'l' })
      expectedNewlines += num
      num = 0
    } else {
      return null
    }
  }
  if (num !== 0 || runs.length === 0) return null

  let actualNewlines = 0
  for (let i = 0; i < lfText.length; i++) {
    if (lfText.charCodeAt(i) === 10) actualNewlines++
  }
  if (actualNewlines !== expectedNewlines) return null

  let out = ''
  let last = 0
  let runIdx = 0
  let remaining = runs[0]!.count
  for (let i = 0; i < lfText.length; i++) {
    if (lfText.charCodeAt(i) !== 10) continue
    out += lfText.slice(last, i)
    out += runs[runIdx]!.kind === 'c' ? '\r\n' : '\n'
    last = i + 1
    remaining--
    if (remaining === 0 && runIdx + 1 < runs.length) {
      runIdx++
      remaining = runs[runIdx]!.count
    }
  }
  out += lfText.slice(last)
  return out
}

// 路径含空白、双引号、反斜杠或 ASCII 控制字符时采用标准 Git C-quoting，防止被误判为 rename 或截断路径。
// eslint-disable-next-line no-control-regex
const NEEDS_GIT_QUOTE_RE = /[\s"\\\x00-\x1f\x7f]/

const NAMED_GIT_ESCAPES: Record<number, string> = {
  0x07: '\\a',
  0x08: '\\b',
  0x09: '\\t',
  0x0a: '\\n',
  0x0b: '\\v',
  0x0c: '\\f',
  0x0d: '\\r',
  0x22: '\\"',
  0x5c: '\\\\',
}

// Only an end-anchored hunk can include the final empty line sentinel.
export function hunkTextToLines(text: string, atEnd: boolean): string[] {
  if (atEnd) return text.split('\n')
  if (text === '') return []
  const body = text.endsWith('\n') ? text.slice(0, -1) : text
  return body.split('\n')
}

/**
 * 在有界预算内执行 Myers 最短编辑脚本（SES）行差分；超出预算返回 `null`。
 *
 * 调用方应直接传入 `text.split('\n')`（保留末尾空串哨兵），以 100% 保真文件尾换行（`noEOFCR`）语义。
 * 算法先剥离公共前后缀，再仅对中间差异区执行有界 Myers，大文件局部小改可在亚毫秒内完成。
 */
export function diffLinesMyers(
  oldLines: readonly string[],
  newLines: readonly string[],
  options?: MyersDiffOptions,
): DiffLineOp[] | null {
  const maxLines = options?.maxLines ?? DIFF_MAX_LINES
  const maxDBudget = options?.maxD ?? DIFF_MAX_MYERS_D

  let prefix = 0
  while (
    prefix < oldLines.length &&
    prefix < newLines.length &&
    oldLines[prefix] === newLines[prefix]
  ) {
    prefix++
  }

  let suffix = 0
  while (
    suffix < oldLines.length - prefix &&
    suffix < newLines.length - prefix &&
    oldLines[oldLines.length - 1 - suffix] === newLines[newLines.length - 1 - suffix]
  ) {
    suffix++
  }

  const midOld = oldLines.slice(prefix, oldLines.length - suffix)
  const midNew = newLines.slice(prefix, newLines.length - suffix)

  const n = midOld.length
  const m = midNew.length
  if (n + m > maxLines) return null
  if (n === 0 && m === 0) {
    const out: DiffLineOp[] = []
    for (let i = 0; i < prefix; i++) out.push({ type: 'equal', line: oldLines[i]! })
    return out
  }
  if (n === 0 || m === 0) {
    const out: DiffLineOp[] = []
    for (let i = 0; i < prefix; i++) out.push({ type: 'equal', line: oldLines[i]! })
    for (let i = 0; i < n; i++) out.push({ type: 'delete', line: midOld[i]! })
    for (let i = 0; i < m; i++) out.push({ type: 'insert', line: midNew[i]! })
    for (let i = oldLines.length - suffix; i < oldLines.length; i++) {
      out.push({ type: 'equal', line: oldLines[i]! })
    }
    return out
  }

  const maxD = Math.min(n + m, maxDBudget)
  const offset = maxD
  const v = new Int32Array(2 * maxD + 1)
  // 每层仅保存有效对角线窗口 [offset - d, offset + d]，降低大 D 下的瞬时内存占用。
  const trace: Int32Array[] = []

  let foundD = -1
  for (let d = 0; d <= maxD; d++) {
    trace.push(v.slice(offset - d, offset + d + 1))
    for (let k = -d; k <= d; k += 2) {
      let x: number
      if (d === 0) {
        x = 0
      } else if (k === -d || (k !== d && v[offset + k - 1]! < v[offset + k + 1]!)) {
        x = v[offset + k + 1]!
      } else {
        x = v[offset + k - 1]! + 1
      }
      let y = x - k
      while (x < n && y < m && midOld[x] === midNew[y]) {
        x++
        y++
      }
      v[offset + k] = x
      if (x >= n && y >= m) {
        foundD = d
        break
      }
    }
    if (foundD >= 0) break
  }

  if (foundD < 0) return null

  const midOps: DiffLineOp[] = []
  let x = n
  let y = m
  for (let d = foundD; d > 0; d--) {
    const prev = trace[d]!
    const k = x - y
    let prevK: number
    if (k === -d || (k !== d && prev[k - 1 + d]! < prev[k + 1 + d]!)) {
      prevK = k + 1
    } else {
      prevK = k - 1
    }
    const prevX = prev[prevK + d]!
    const prevY = prevX - prevK
    while (x > prevX && y > prevY) {
      midOps.push({ type: 'equal', line: midOld[x - 1]! })
      x--
      y--
    }
    if (x === prevX) {
      midOps.push({ type: 'insert', line: midNew[y - 1]! })
      y--
    } else {
      midOps.push({ type: 'delete', line: midOld[x - 1]! })
      x--
    }
  }
  while (x > 0 && y > 0) {
    midOps.push({ type: 'equal', line: midOld[x - 1]! })
    x--
    y--
  }
  midOps.reverse()

  const out: DiffLineOp[] = []
  for (let i = 0; i < prefix; i++) out.push({ type: 'equal', line: oldLines[i]! })
  for (let i = 0; i < midOps.length; i++) out.push(midOps[i]!)
  for (let i = oldLines.length - suffix; i < oldLines.length; i++) {
    out.push({ type: 'equal', line: oldLines[i]! })
  }
  return out
}

/** 在 `haystack` 中按严格边界约束查找 `needle` 的匹配起点（最多收集 `maxMatches` 个即早停）。 */
function findLineSequenceMatches(
  haystack: readonly string[],
  needle: readonly string[],
  atStart: boolean,
  atEnd: boolean,
  maxMatches = 2,
): number[] {
  const len = needle.length
  if (len === 0 || len > haystack.length) return []

  const matchesAt = (start: number): boolean => {
    if (haystack[start] !== needle[0] || haystack[start + len - 1] !== needle[len - 1]) {
      return false
    }
    for (let j = 1; j < len - 1; j++) {
      if (haystack[start + j] !== needle[j]) return false
    }
    return true
  }

  if (atStart && atEnd) {
    return len === haystack.length && matchesAt(0) ? [0] : []
  }
  if (atStart) {
    return matchesAt(0) ? [0] : []
  }
  if (atEnd) {
    const start = haystack.length - len
    return matchesAt(start) ? [start] : []
  }

  const hits: number[] = []
  const maxStart = haystack.length - len
  for (let start = 0; start <= maxStart; start++) {
    if (matchesAt(start)) {
      hits.push(start)
      if (hits.length >= maxMatches) break
    }
  }
  return hits
}

/**
 * 将单 Hunk 内联或多 Hunk 数组统一规范为 `DiffHunk[]`；普通未结构化 diff 返回 `null`。
 */
export function hunksOfDiff(diff: DiffContent): DiffHunk[] | null {
  if (diff.hunks !== undefined && diff.hunks.length > 0) {
    return [...diff.hunks]
  }
  if (diff.oldStart !== undefined && diff.newStart !== undefined && diff.oldText !== null) {
    return [
      {
        oldStart: diff.oldStart,
        newStart: diff.newStart,
        oldText: diff.oldText,
        newText: diff.newText,
        ...(diff.atStart ? { atStart: true } : {}),
        ...(diff.atEnd ? { atEnd: true } : {}),
      },
    ]
  }
  return null
}

/**
 * 单趟原子多 Hunk 反向补丁：在 `currentText` 上按 `atStart`/`atEnd` 严格锚定并要求全局唯一匹配，
 * 校验各匹配区间严格单调不重叠后一次性重组输出，避免部分写入或歧义误改。
 */
export function applyReverseHunks(
  currentText: string,
  hunks: readonly DiffHunk[],
): ReverseHunksResult {
  if (hunks.length === 0) return { ok: true, text: currentText }

  const currentLines = currentText.split('\n')
  const matched: { start: number; end: number; oldLines: string[] }[] = []

  for (let i = 0; i < hunks.length; i++) {
    const hunk = hunks[i]!
    const atStart = hunk.atStart === true
    const atEnd = hunk.atEnd === true
    const needle = hunkTextToLines(hunk.newText, atEnd)
    const replacement = hunkTextToLines(hunk.oldText, atEnd)

    if (needle.length === 0) {
      return { ok: false, reason: 'content_mismatch' }
    }

    const hits = findLineSequenceMatches(currentLines, needle, atStart, atEnd, 2)
    if (hits.length === 0) return { ok: false, reason: 'content_mismatch' }
    if (hits.length > 1) return { ok: false, reason: 'ambiguous_match' }

    const start = hits[0]!
    const end = start + needle.length
    const prev = matched[matched.length - 1]
    if (prev && start < prev.end) {
      return { ok: false, reason: 'content_mismatch' }
    }
    matched.push({ start, end, oldLines: replacement })
  }

  const out: string[] = []
  let cursor = 0
  for (let i = 0; i < matched.length; i++) {
    const item = matched[i]!
    for (let j = cursor; j < item.start; j++) out.push(currentLines[j]!)
    for (let j = 0; j < item.oldLines.length; j++) out.push(item.oldLines[j]!)
    cursor = item.end
  }
  for (let j = cursor; j < currentLines.length; j++) out.push(currentLines[j]!)
  return { ok: true, text: out.join('\n') }
}

/**
 * 将 hunk 文本切分为带真实行尾 `\n` 的逻辑行数组（用于生成标准 git unified diff 与精确统计）：
 * - 非末尾 hunk（`!atEnd`）保证每一行均带 `\n`（绝不误报 `\ No newline at end of file`）；
 * - 末尾 hunk（`atEnd`）保留最后一行是否含 `\n` 的真实状态。
 */
function splitHunkLinesWithEol(text: string, atEnd: boolean): string[] {
  if (text === '') return []
  const lines: string[] = []
  let start = 0
  while (start < text.length) {
    const nl = text.indexOf('\n', start)
    if (nl === -1) {
      const tail = text.slice(start)
      lines.push(atEnd ? tail : `${tail}\n`)
      break
    }
    lines.push(text.slice(start, nl + 1))
    start = nl + 1
  }
  return lines
}

/** Formats a file path as a git diff path (with C-quoting when needed) compatible with `@pierre/diffs` `parsePatchFiles`. */
export function formatGitDiffPath(side: 'a' | 'b', rawPath: string): string {
  const safePath = rawPath.length > 0 ? rawPath : 'file'
  const prefixed = `${side}/${safePath}`
  if (!NEEDS_GIT_QUOTE_RE.test(safePath)) {
    return prefixed
  }
  let escaped = ''
  for (let i = 0; i < prefixed.length; i++) {
    const code = prefixed.charCodeAt(i)
    const named = NAMED_GIT_ESCAPES[code]
    if (named !== undefined) {
      escaped += named
    } else if (code < 0x20 || code === 0x7f) {
      escaped += `\\${code.toString(8).padStart(3, '0')}`
    } else {
      escaped += prefixed[i]!
    }
  }
  return `"${escaped}"`
}

/** 输出单行 patch body，并在该行缺少末尾 `\n` 时紧跟 `\ No newline at end of file`。 */
function appendPatchLine(out: string[], prefix: ' ' | '-' | '+', lineWithEol: string): void {
  if (lineWithEol.endsWith('\n')) {
    out.push(`${prefix}${lineWithEol.slice(0, -1)}`)
  } else {
    out.push(`${prefix}${lineWithEol}`)
    out.push(NO_NEWLINE_MARKER)
  }
}

/**
 * 将结构化 Diff 转换为 `@pierre/diffs@1.6.0` `parsePatchFiles` 严格兼容的 git unified patch 字符串；
 * 若传入非结构化普通 diff，返回 `null`。
 */
export function structuredDiffToPatch(
  diff: DiffContent,
  options?: StructuredDiffPatchOptions,
): string | null {
  const hunks = hunksOfDiff(diff)
  if (!hunks || hunks.length === 0) return null

  const rawName = options?.fileName ?? diff.path
  const oldHeaderPath = formatGitDiffPath('a', rawName)
  const newHeaderPath = formatGitDiffPath('b', rawName)

  const out: string[] = [
    `diff --git ${oldHeaderPath} ${newHeaderPath}`,
    `--- ${oldHeaderPath}`,
    `+++ ${newHeaderPath}`,
  ]

  for (let i = 0; i < hunks.length; i++) {
    const hunk = hunks[i]!
    const atEnd = hunk.atEnd === true
    const oldLines = splitHunkLinesWithEol(hunk.oldText, atEnd)
    const newLines = splitHunkLinesWithEol(hunk.newText, atEnd)

    const oldCount = oldLines.length
    const newCount = newLines.length
    const oldHeaderStart = oldCount === 0 ? Math.max(0, hunk.oldStart - 1) : hunk.oldStart
    const newHeaderStart = newCount === 0 ? Math.max(0, hunk.newStart - 1) : hunk.newStart
    out.push(`@@ -${oldHeaderStart},${oldCount} +${newHeaderStart},${newCount} @@`)

    const ops = diffLinesMyers(oldLines, newLines)
    if (!ops) {
      // 超出 Myers 预算时兜底：先输出全部删除行再输出全部新增行，保证行计数 100% 匹配头部。
      for (let j = 0; j < oldLines.length; j++) appendPatchLine(out, '-', oldLines[j]!)
      for (let j = 0; j < newLines.length; j++) appendPatchLine(out, '+', newLines[j]!)
      continue
    }

    // 同一连续变更块内规范地先输出 `-` 再输出 `+`，确保 `\ No newline at end of file` 归属准确。
    const pendingDeletes: string[] = []
    const pendingInserts: string[] = []
    const flushChanges = (): void => {
      for (let j = 0; j < pendingDeletes.length; j++) {
        appendPatchLine(out, '-', pendingDeletes[j]!)
      }
      for (let j = 0; j < pendingInserts.length; j++) {
        appendPatchLine(out, '+', pendingInserts[j]!)
      }
      pendingDeletes.length = 0
      pendingInserts.length = 0
    }

    for (let j = 0; j < ops.length; j++) {
      const op = ops[j]!
      if (op.type === 'equal') {
        flushChanges()
        appendPatchLine(out, ' ', op.line)
      } else if (op.type === 'delete') {
        pendingDeletes.push(op.line)
      } else {
        pendingInserts.push(op.line)
      }
    }
    flushChanges()
  }

  return `${out.join('\n')}\n`
}

/**
 * 按 O(H) 逐块精确汇总结构化 Diff 的增删行数；非结构化普通 diff 返回 `null`。
 * 计数口径与 `structuredDiffToPatch` 及 `@pierre/diffs` `parsePatchFiles` 严格一致。
 */
export function diffHunkStats(diff: DiffContent): DiffHunkStats | null {
  const hunks = hunksOfDiff(diff)
  if (!hunks || hunks.length === 0) return null

  let additions = 0
  let deletions = 0
  for (let i = 0; i < hunks.length; i++) {
    const hunk = hunks[i]!
    const atEnd = hunk.atEnd === true
    const oldLines = splitHunkLinesWithEol(hunk.oldText, atEnd)
    const newLines = splitHunkLinesWithEol(hunk.newText, atEnd)
    const ops = diffLinesMyers(oldLines, newLines)
    if (!ops) {
      deletions += oldLines.length
      additions += newLines.length
      continue
    }
    for (let j = 0; j < ops.length; j++) {
      const op = ops[j]!
      if (op.type === 'insert') additions++
      else if (op.type === 'delete') deletions++
    }
  }
  return { additions, deletions }
}

/** Whether a diff item carries any structured-diff extension fields beyond plain oldText/newText. */
export function hasStructuredDiffFields(diff: DiffContent): boolean {
  return (
    diff.oldStart !== undefined ||
    diff.newStart !== undefined ||
    diff.atStart !== undefined ||
    diff.atEnd !== undefined ||
    diff.hunks !== undefined ||
    diff.oldLineCount !== undefined ||
    diff.newLineCount !== undefined
  )
}

/**
 * 将结构化 Diff 降级展开为旧端原生可读的纯 `{ type: 'diff', path, oldText, newText }` 列表：
 * - 多 Hunk（`diff.hunks?.length`）展开为多个纯 diff 项（剥离全部新扩展字段）；
 * - 单 Hunk 内联剥离扩展字段后保持单项（零展开）；
 * - 无扩展字段的普通 diff 原样透传。
 */
export function expandDiffForLegacy(diff: DiffContent): DiffContent[] {
  if (diff.hunks !== undefined && diff.hunks.length > 0) {
    return diff.hunks.map((hunk) => ({
      type: 'diff',
      path: diff.path,
      oldText: hunk.oldText,
      newText: hunk.newText,
    }))
  }

  if (!hasStructuredDiffFields(diff)) return [diff]

  return [
    {
      type: 'diff',
      path: diff.path,
      oldText: diff.oldText,
      newText: diff.newText,
    },
  ]
}

/**
 * Expands structured diffs in a tool content array into plain `{ type: 'diff', path, oldText,
 * newText }` items for legacy clients, returning the original array reference when unchanged.
 */
export function expandToolContentForLegacy<T extends ToolContent | ToolContentDigest>(
  content: readonly T[],
): T[] {
  let out: T[] | null = null
  for (let i = 0; i < content.length; i++) {
    const item = content[i]!
    if (
      typeof item === 'object' &&
      item !== null &&
      item.type === 'diff' &&
      hasStructuredDiffFields(item)
    ) {
      if (out === null) out = content.slice(0, i)
      out.push(...(expandDiffForLegacy(item) as T[]))
    } else if (out !== null) {
      out.push(item)
    }
  }
  return out ?? (content as T[])
}

/** Downgrades structured diffs on a single thread entry for legacy clients without mutating input. */
export function downgradeEntryDiffs<T extends ThreadEntry | DigestedThreadEntry>(entry: T): T {
  if (entry.kind !== 'tool' || entry.content.length === 0) return entry
  const nextContent = expandToolContentForLegacy(entry.content)
  if (nextContent === entry.content) return entry
  return { ...entry, content: nextContent }
}

/** Downgrades structured diffs across an entry list, returning the original array when unchanged. */
export function downgradeEntriesDiffs<T extends ThreadEntry | DigestedThreadEntry>(
  entries: readonly T[],
): T[] {
  let out: T[] | null = null
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i]!
    const next = downgradeEntryDiffs(entry)
    if (next !== entry) {
      out ??= [...entries]
      out[i] = next
    }
  }
  return out ?? (entries as T[])
}

/** Downgrades structured diffs inside a `session.patches` batch for legacy clients. */
export function downgradePatchBatchDiffs(batch: PatchBatch): PatchBatch {
  let patches: Patch[] | null = null
  for (let i = 0; i < batch.patches.length; i++) {
    const patch = batch.patches[i]!
    let nextPatch: Patch = patch
    if (patch.op === 'entry.add' && patch.entry.kind === 'tool') {
      const nextEntry = downgradeEntryDiffs(patch.entry)
      if (nextEntry !== patch.entry) {
        nextPatch = { op: 'entry.add', entry: nextEntry }
      }
    } else if (patch.op === 'entry.update') {
      const changes = patch.changes as Partial<ToolEntry>
      if (Array.isArray(changes.content) && changes.content.length > 0) {
        const nextContent = expandToolContentForLegacy(changes.content)
        if (nextContent !== changes.content) {
          nextPatch = {
            ...patch,
            changes: { ...patch.changes, content: nextContent } as EntryChanges,
          }
        }
      }
    }
    if (nextPatch !== patch) {
      patches ??= [...batch.patches]
      patches[i] = nextPatch
    }
  }
  return patches === null ? batch : { ...batch, patches }
}
