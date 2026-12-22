// Native host-kernel bridge for synchronous search-index diff extraction.
// Runs directly inside the thread database worker without JSON-encoding large diff bodies.

import { hostKernel } from '../native-kernel'

export interface NativeMessageDiffHunk {
  oldText: string
  newText: string
}

export interface NativeMessageDiffKernel {
  extractMessageDiffLines(
    oldText: string,
    newText: string,
    budget?: number | null,
    seen?: string[] | null,
  ): string[]
  extractStructuredMessageDiffLines(
    hunks: readonly NativeMessageDiffHunk[],
    budget?: number | null,
    seen?: string[] | null,
  ): string[]
}

const MAX_U32 = 0xffff_ffff

function normalizeBudget(budget: number | null | undefined): number | null {
  if (budget === null || budget === undefined) return null
  if (!Number.isFinite(budget) || budget <= 0) return 0
  if (budget >= MAX_U32) return MAX_U32
  return Math.trunc(budget)
}

function normalizeSeen(seen?: ReadonlySet<string> | null): string[] | undefined {
  return seen && seen.size > 0 ? [...seen] : undefined
}

export function resolveNativeMessageDiffKernel(
  override?: NativeMessageDiffKernel,
): NativeMessageDiffKernel {
  const kernel: NativeMessageDiffKernel = override ?? hostKernel()
  if (
    typeof kernel.extractMessageDiffLines !== 'function' ||
    typeof kernel.extractStructuredMessageDiffLines !== 'function'
  ) {
    throw new Error('The native host kernel does not expose message diff extraction')
  }
  return kernel
}

export function extractMessageDiffLines(
  oldText: string,
  newText: string,
  budget: number | null = null,
  seen?: ReadonlySet<string> | null,
  kernel?: NativeMessageDiffKernel,
): string[] {
  const limit = normalizeBudget(budget)
  if (limit === 0 || oldText === newText) return []
  return resolveNativeMessageDiffKernel(kernel).extractMessageDiffLines(
    oldText,
    newText,
    limit,
    normalizeSeen(seen),
  )
}

export function extractStructuredMessageDiffLines(
  hunks: readonly NativeMessageDiffHunk[],
  budget: number | null = null,
  seen?: ReadonlySet<string> | null,
  kernel?: NativeMessageDiffKernel,
): string[] {
  const limit = normalizeBudget(budget)
  if (limit === 0 || hunks.length === 0) return []
  return resolveNativeMessageDiffKernel(kernel).extractStructuredMessageDiffLines(
    hunks,
    limit,
    normalizeSeen(seen),
  )
}
