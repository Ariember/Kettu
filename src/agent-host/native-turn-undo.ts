// Native host-kernel bridge for turn undo snapshots, planning, fingerprinting,
// atomic/in-place filesystem application, and conditional reverse rollback.

import { FILE_READ_LIMIT } from '@shared/files'
import type { Platform } from '@shared/platform'
import type { DiffHunk, ToolEntry } from '@shared/thread'
import type {
  TurnUndoFileDigest,
  TurnUndoPreview,
  TurnUndoReason,
  TurnUndoResult,
} from '@shared/turn-undo'
import { hostKernel } from './native-kernel'

export type TurnUndoFileOp =
  | { kind: 'create'; newText: string }
  | { kind: 'delete'; oldText: string | null }
  | { kind: 'edit'; oldText: string; newText: string; hunks?: readonly DiffHunk[] }
  | { kind: 'unsupported'; reason: TurnUndoReason }

export interface TurnUndoLogicalRoot {
  logical: string
  resolved: string
  key: string
  name: string
  /** Disambiguated prefix used when formatting paths outside the primary root. */
  label: string
  isPrimary: boolean
}

export interface TurnUndoCollectedFile {
  /** Canonical key for merging multiple ops on the same file within one turn. */
  key: string
  /** Display/digest path ('/'-separated) when valid, else the raw recorded path. */
  path: string
  /** First path string recorded in the turn's tool entries. */
  displayPath: string
  /** Matched workspace root when valid; null when outside all authorized roots. */
  root: TurnUndoLogicalRoot | null
  /** Path relative to `root` using '/' separators when valid. */
  rootRelativePath: string
  /** Whether the logical path stays within an authorized root and outside `.git`. */
  pathValid: boolean
  /** Reason if `pathValid` is false. */
  pathReason?: TurnUndoReason
  ops: TurnUndoFileOp[]
}

export interface NativeTurnUndoDiffInput {
  path: string
  oldText: string | null
  newText: string
  oldStart?: number
  newStart?: number
  atStart?: boolean
  atEnd?: boolean
  hunks?: readonly DiffHunk[]
}

export interface NativeTurnUndoEntryInput {
  toolKind: string
  rawInput?: string
  diffs: NativeTurnUndoDiffInput[]
  locationPaths: string[]
}

export interface NativeTurnUndoApplyStep {
  index: number
  relative: string
}

export interface NativeTurnUndoSessionHandle {
  immediateResult(): string | null
  steps(): string
  applyStep(index: number): Promise<string | null>
  rollback(): Promise<void>
  finish(): Promise<string>
}

export interface NativeTurnUndoKernel {
  turnUndoCollectOps(inputJson: string): string
  turnUndoDiffDigests(expectedJson: string, actualJson: string): string[]
  turnUndoPreview(inputJson: string): Promise<string>
  turnUndoApply(inputJson: string): Promise<string>
  turnUndoOpenApply(inputJson: string): Promise<NativeTurnUndoSessionHandle>
}

/** Projects completed tool entries into the compact wire payload consumed by Rust. */
export function projectTurnUndoEntries(entries: readonly ToolEntry[]): NativeTurnUndoEntryInput[] {
  const out: NativeTurnUndoEntryInput[] = []
  for (const entry of entries) {
    if (entry.kind !== 'tool' || entry.status !== 'completed') continue
    const diffs: NativeTurnUndoDiffInput[] = []
    for (const item of entry.content) {
      if (item.type !== 'diff') continue
      diffs.push({
        path: item.path,
        oldText: item.oldText,
        newText: item.newText,
        ...(item.oldStart !== undefined ? { oldStart: item.oldStart } : {}),
        ...(item.newStart !== undefined ? { newStart: item.newStart } : {}),
        ...(item.atStart !== undefined ? { atStart: item.atStart } : {}),
        ...(item.atEnd !== undefined ? { atEnd: item.atEnd } : {}),
        ...(item.hunks !== undefined ? { hunks: item.hunks } : {}),
      })
    }
    if (diffs.length > 0) {
      out.push({
        toolKind: entry.toolKind,
        ...(entry.rawInput !== undefined ? { rawInput: entry.rawInput } : {}),
        diffs,
        locationPaths: [],
      })
      continue
    }
    if (
      (entry.toolKind === 'delete' || entry.toolKind === 'edit' || entry.toolKind === 'move') &&
      entry.locations.length > 0
    ) {
      out.push({
        toolKind: entry.toolKind,
        diffs: [],
        locationPaths: entry.locations.map((loc) => loc.path),
      })
    }
  }
  return out
}

export function collectTurnFileOpsNative(
  entries: readonly ToolEntry[],
  workRoot: string,
  platform: Platform,
  additionalRoots?: readonly string[],
): TurnUndoCollectedFile[] {
  const payload = JSON.stringify({
    workRoot,
    additionalRoots: additionalRoots ? [...additionalRoots] : [],
    entries: projectTurnUndoEntries(entries),
    platform,
  })
  return JSON.parse(hostKernel().turnUndoCollectOps(payload)) as TurnUndoCollectedFile[]
}

export function diffFileDigestsNative(
  expected: readonly TurnUndoFileDigest[],
  actual: readonly TurnUndoFileDigest[],
): string[] {
  return hostKernel().turnUndoDiffDigests(JSON.stringify(expected), JSON.stringify(actual))
}

export async function previewTurnUndoNative(options: {
  workRoot: string
  additionalRoots?: readonly string[]
  entries: readonly ToolEntry[]
  platform: Platform
  alreadyUndone?: boolean
  maxBytes?: number
}): Promise<TurnUndoPreview> {
  const payload = JSON.stringify({
    workRoot: options.workRoot,
    additionalRoots: options.additionalRoots ? [...options.additionalRoots] : [],
    entries: projectTurnUndoEntries(options.entries),
    platform: options.platform,
    alreadyUndone: options.alreadyUndone ?? false,
    maxBytes: options.maxBytes ?? FILE_READ_LIMIT,
  })
  return JSON.parse(await hostKernel().turnUndoPreview(payload)) as TurnUndoPreview
}

export async function applyTurnUndoNative(options: {
  workRoot: string
  additionalRoots?: readonly string[]
  entries: readonly ToolEntry[]
  expectedDigests: readonly TurnUndoFileDigest[]
  platform: Platform
  alreadyUndone?: boolean
  maxBytes?: number
  beforeWrite?: (relative: string, index: number) => void | Promise<void>
}): Promise<TurnUndoResult> {
  const payload = JSON.stringify({
    workRoot: options.workRoot,
    additionalRoots: options.additionalRoots ? [...options.additionalRoots] : [],
    entries: projectTurnUndoEntries(options.entries),
    expectedDigests: options.expectedDigests,
    platform: options.platform,
    alreadyUndone: options.alreadyUndone ?? false,
    maxBytes: options.maxBytes ?? FILE_READ_LIMIT,
  })

  if (!options.beforeWrite) {
    return JSON.parse(await hostKernel().turnUndoApply(payload)) as TurnUndoResult
  }

  const session = await hostKernel().turnUndoOpenApply(payload)
  const immediate = session.immediateResult()
  if (immediate !== null) {
    return JSON.parse(immediate) as TurnUndoResult
  }

  const steps = JSON.parse(session.steps()) as NativeTurnUndoApplyStep[]
  for (const step of steps) {
    try {
      await options.beforeWrite(step.relative, step.index)
    } catch (error) {
      try {
        await session.rollback()
      } catch (rollbackError) {
        throw new AggregateError(
          [error, rollbackError],
          'Turn undo failed and rollback was incomplete',
          { cause: rollbackError },
        )
      }
      throw error
    }
    const staleJson = await session.applyStep(step.index)
    if (staleJson !== null) {
      return JSON.parse(staleJson) as TurnUndoResult
    }
  }
  return JSON.parse(await session.finish()) as TurnUndoResult
}
