// Safe preview and all-or-nothing reversal of a single turn's file changes.

import type { Platform } from '@shared/platform'
import type { ToolEntry } from '@shared/thread'
import type {
  TurnUndoAction,
  TurnUndoFileDigest,
  TurnUndoFileStatus,
  TurnUndoPreview,
  TurnUndoReason,
  TurnUndoResult,
} from '@shared/turn-undo'
import { hostKernel, nativeTask } from './native-kernel'
import {
  applyTurnUndoNative,
  collectTurnFileOpsNative,
  diffFileDigestsNative,
  previewTurnUndoNative,
  type TurnUndoCollectedFile,
  type TurnUndoFileOp,
} from './native-turn-undo'

export type ReverseFileResult =
  | {
      ok: true
      action: TurnUndoAction
      afterExists: boolean
      afterText: string | null
    }
  | {
      ok: false
      action: TurnUndoAction
      status: Exclude<TurnUndoFileStatus, 'ready'>
      reason: TurnUndoReason
    }

function hasLoneSurrogateInUndoInput(
  disk: { exists: boolean; text: string | null },
  ops: readonly TurnUndoFileOp[],
): boolean {
  if (disk.text !== null && !disk.text.isWellFormed()) return true
  for (const op of ops) {
    switch (op.kind) {
      case 'create':
        if (!op.newText.isWellFormed()) return true
        break
      case 'delete':
        if (op.oldText !== null && !op.oldText.isWellFormed()) return true
        break
      case 'edit':
        if (!op.oldText.isWellFormed() || !op.newText.isWellFormed()) return true
        if (op.hunks) {
          for (const hunk of op.hunks) {
            if (!hunk.oldText.isWellFormed() || !hunk.newText.isWellFormed()) return true
          }
        }
        break
      case 'unsupported':
        break
    }
  }
  return false
}

/** Collects per-file operations in chronological order from one turn's completed tool entries. */
export function collectTurnFileOps(
  entries: readonly ToolEntry[],
  workRoot: string,
  platform: Platform,
  additionalRoots?: readonly string[],
): TurnUndoCollectedFile[] {
  return collectTurnFileOpsNative(entries, workRoot, platform, additionalRoots)
}

/** The kernel never receives paths, only normalized contents and reversible edits. */
export async function reverseFileOps(
  disk: { exists: boolean; text: string | null },
  ops: readonly TurnUndoFileOp[],
): Promise<ReverseFileResult> {
  if (!hasLoneSurrogateInUndoInput(disk, ops)) {
    return nativeTask<ReverseFileResult>('undo.reverseFile', { disk, ops })
  }

  // JSON in Rust requires Unicode scalars. For malformed edits, map every
  // surrogate unit (even paired ones) to its own scalar so literal astral
  // characters cannot collide with an escaped unit during matching.
  const input = JSON.stringify({ disk, ops }, (_key, value: unknown) =>
    typeof value === 'string'
      ? value.replace(/[\ud800-\udfff]/g, (unit) =>
          String.fromCodePoint(0x10000 + unit.charCodeAt(0) - 0xd800),
        )
      : value,
  )
  const output = await hostKernel().runTask('undo.reverseFile', input)
  const result = JSON.parse(output) as ReverseFileResult
  if (result.ok && result.afterText) {
    result.afterText = result.afterText.replace(/[\u{10000}-\u{107ff}]/gu, (unit) =>
      String.fromCharCode(0xd800 + unit.codePointAt(0)! - 0x10000),
    )
  }
  return result
}

/** Computes a read-only preview and current disk fingerprints for undoing one turn. */
export async function previewTurnUndo(options: {
  workRoot: string
  additionalRoots?: readonly string[]
  entries: readonly ToolEntry[]
  platform: Platform
  alreadyUndone?: boolean
  maxBytes?: number
}): Promise<TurnUndoPreview> {
  return previewTurnUndoNative(options)
}

/** Returns every path whose current digest differs from the preview's `expectedDigests`. */
export function diffFileDigests(
  expected: readonly TurnUndoFileDigest[],
  actual: readonly TurnUndoFileDigest[],
): string[] {
  return diffFileDigestsNative(expected, actual)
}

/**
 * Re-verifies every affected file against `expectedDigests` and conflict rules before writing a
 * single byte. Writes all changes cleanly (with rollback on unexpected mid-write I/O errors), or
 * returns `stale` / `conflict` with zero bytes written.
 */
export async function applyTurnUndo(options: {
  workRoot: string
  additionalRoots?: readonly string[]
  entries: readonly ToolEntry[]
  expectedDigests: readonly TurnUndoFileDigest[]
  platform: Platform
  alreadyUndone?: boolean
  maxBytes?: number
  /** Optional hook for testing mid-write rollback on unexpected I/O errors or TOCTOU races. */
  beforeWrite?: (relative: string, index: number) => void | Promise<void>
}): Promise<TurnUndoResult> {
  return applyTurnUndoNative(options)
}
