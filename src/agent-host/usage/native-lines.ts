// Native host-kernel bridge for streaming usage log line assembly, substring filtering,
// UTF-8 decoding, and byte-offset tracking. All host runtimes use the Rust N-API scanner
// directly without a JavaScript fallback.

import { hostKernel } from '../native-kernel'

export const LINE_OFFSET_OVERFLOW_ERROR =
  'Line scanner offset exceeds JavaScript safe integer range'

export interface NativeLineBatch {
  texts: string[]
  ends: number[]
  offset: number
  hasMore: boolean
}

export interface LineScannerHandle {
  readonly offset: number
  readonly bufferedBytes: number
  push(chunk: Uint8Array): NativeLineBatch
  drain(): NativeLineBatch
  reset(): void
}

export interface NativeUsageKernel {
  NativeLineScanner: new (start: number, contains?: string | string[]) => LineScannerHandle
}

function validateStartOffset(start: number): number {
  if (!Number.isSafeInteger(start) || start < 0) {
    throw new RangeError('Invalid line scanner start offset')
  }
  return start === 0 ? 0 : start
}

export function createLineScanner(
  start: number,
  contains?: string | readonly string[],
  kernel?: NativeUsageKernel,
): LineScannerHandle {
  const initialOffset = validateStartOffset(start)
  const resolved = kernel ?? hostKernel()
  if (typeof resolved.NativeLineScanner !== 'function') {
    throw new Error('The native host kernel does not expose usage line scanning')
  }
  if (typeof contains === 'string') {
    return contains.length > 0
      ? new resolved.NativeLineScanner(initialOffset, contains)
      : new resolved.NativeLineScanner(initialOffset)
  }
  if (Array.isArray(contains)) {
    const needles = contains.filter((value) => value.length > 0)
    if (needles.length === 1) return new resolved.NativeLineScanner(initialOffset, needles[0]!)
    if (needles.length > 1) return new resolved.NativeLineScanner(initialOffset, needles)
  }
  return new resolved.NativeLineScanner(initialOffset)
}
