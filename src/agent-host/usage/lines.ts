// Reading the complete lines a log gained since its cursor, from a plain file or a zstd one.
// A last line without its newline is left for the next scan, since the agent may still be
// writing it.

import { createHash } from 'node:crypto'
import { createReadStream } from 'node:fs'
import { open, stat } from 'node:fs/promises'
import type { FileCursor } from './model'
import { createLineScanner, type NativeUsageKernel } from './native-lines'
import { openNativeZstdStream } from './native-records'

/** The bytes before a cursor's offset that must still match for the file to count as appended. */
export const TAIL_BYTES = 4096
/** How far a zstd log may inflate; a larger one is left unread, as a damaged one is. */
export const MAX_INFLATED = 2 ** 30
/** A compressed log goes on past `limit`; reading it again ends the same way until it changes. */
export class TooLargeError extends Error {
  constructor(limit: number) {
    super(`it inflates to more than ${limit} bytes`)
  }
}

/** The inflated chunk size: the line loop yields to the worker's requests between chunks. */
const ZSTD_CHUNK = 1 << 18
const SCAN_CHUNK = 1 << 20

/** A log's bytes: a plain file read in place, or a compressed one inflated as it is read. */
export interface ByteSource {
  /** The byte count; null for a zstd log until it has been inflated to its end. */
  readonly length: number | null
  /** Whether a zstd log was inflated only up to its limit, with more after it. */
  readonly cut?: boolean
  /** Up to `length` bytes from `position`, fewer past the end. */
  read(position: number, length: number): Promise<Buffer>
  chunks(start: number, signal?: AbortSignal): AsyncIterable<Buffer>
}

export function fileSource(path: string, length: number): ByteSource {
  return {
    length,
    async read(position, size) {
      const handle = await open(path, 'r')
      try {
        const buffer = Buffer.alloc(size)
        const { bytesRead } = await handle.read(buffer, 0, size, position)
        return buffer.subarray(0, bytesRead)
      } finally {
        await handle.close()
      }
    },
    chunks(start, signal) {
      if (start >= length) return emptyChunks()
      // `end` is inclusive; bytes appended after `stat` are left for the next scan.
      return createReadStream(path, { start, end: length - 1, highWaterMark: SCAN_CHUNK, signal })
    },
  }
}

export function bufferSource(buffer: Buffer): ByteSource {
  return {
    length: buffer.length,
    read: (position, size) => Promise.resolve(buffer.subarray(position, position + size)),
    async *chunks(start) {
      for (let at = start; at < buffer.length; at += SCAN_CHUNK) {
        yield buffer.subarray(at, at + SCAN_CHUNK)
      }
    },
  }
}

async function* emptyChunks(): AsyncIterable<Buffer> {}

/**
 * A zstd log, inflated from its start at each pass and never held whole. The last two chunks of
 * the latest pass are kept, so the tail hash and a last line after a read need no other pass.
 */
export function zstdSource(path: string, limit = MAX_INFLATED, cutAtLimit = false): ByteSource {
  let cut = false
  let length: number | null = null
  let kept: { at: number; chunk: Buffer }[] = []

  async function* inflate(signal?: AbortSignal): AsyncGenerator<{ at: number; chunk: Buffer }> {
    signal?.throwIfAborted()
    const stream = await openNativeZstdStream(path, limit + 1)
    const onAbort = (): void => stream.cancel()
    signal?.addEventListener('abort', onAbort, { once: true })
    let at = 0
    kept = []
    try {
      for (;;) {
        signal?.throwIfAborted()
        const whole = await stream.readChunk(Math.min(ZSTD_CHUNK, limit + 1 - at))
        if (whole === null) break
        if (whole.length === 0) continue
        const over = at + whole.length > limit
        if (over && !cutAtLimit) throw new TooLargeError(limit)
        const chunk = over ? whole.subarray(0, limit - at) : whole
        cut = over
        kept = [...kept.slice(-1), { at, chunk }]
        yield { at, chunk }
        at += chunk.length
        if (over) break
      }
      signal?.throwIfAborted()
      length = at
    } catch (error) {
      if (signal?.aborted) signal.throwIfAborted()
      throw error
    } finally {
      signal?.removeEventListener('abort', onAbort)
      await stream.close()
    }
  }

  const fromKept = (position: number, end: number): Buffer | null => {
    const first = kept[0]
    const last = kept.at(-1)
    if (!first || !last) return null
    const keptEnd = last.at + last.chunk.length
    const stop = length === keptEnd ? Math.min(end, keptEnd) : end
    if (position < first.at || stop > keptEnd) return null
    return Buffer.concat(
      kept.map(({ at, chunk }) =>
        chunk.subarray(Math.max(position - at, 0), Math.max(Math.min(stop - at, chunk.length), 0)),
      ),
    )
  }

  return {
    get cut() {
      return cut
    },
    get length() {
      return length
    },
    async read(position, size) {
      const end = position + size
      const ready = fromKept(position, end)
      if (ready) return ready
      const parts: Buffer[] = []
      for await (const { at, chunk } of inflate()) {
        const from = Math.max(position - at, 0)
        const to = Math.min(end - at, chunk.length)
        if (to > from) parts.push(chunk.subarray(from, to))
        if (at + chunk.length >= end) break
      }
      return Buffer.concat(parts)
    },
    async *chunks(start, signal) {
      for await (const { at, chunk } of inflate(signal)) {
        if (at + chunk.length <= start) continue
        yield at >= start ? chunk : chunk.subarray(start - at)
      }
    },
  }
}

export interface OpenedLog {
  source: ByteSource
  size: number
  mtimeNs: bigint
}

export interface OpenLogOptions {
  /** How far a zstd log may inflate. */
  limit?: number
  /** Ends a zstd log at the limit, with `cut` set, instead of failing there. */
  cutAtLimit?: boolean
}

/** Opens a log for reading; a `.zst` file is inflated as it is read, and its size is the compressed one. */
export async function openLog(path: string, options: OpenLogOptions = {}): Promise<OpenedLog> {
  const info = await stat(path, { bigint: true })
  const size = Number(info.size)
  const source = path.endsWith('.zst')
    ? zstdSource(path, options.limit, options.cutAtLimit)
    : fileSource(path, size)
  return { source, size, mtimeNs: info.mtimeNs }
}

/** Whether the file is exactly as its cursor saw it; time alone misses an append in one tick. */
export function unchanged(cursor: FileCursor | null, size: number, mtimeNs: bigint): boolean {
  return cursor !== null && cursor.size === size && cursor.mtimeNs === mtimeNs
}

/** 32 bits of a hash of the `TAIL_BYTES` before `offset`; null at the start of the file. */
export async function tailHash(source: ByteSource, offset: number): Promise<number | null> {
  return (await tailBytes(source, offset))?.hash ?? null
}

async function tailBytes(
  source: ByteSource,
  offset: number,
): Promise<{ hash: number; whole: boolean } | null> {
  if (offset <= 0) return null
  const start = Math.max(0, offset - TAIL_BYTES)
  const bytes = await source.read(start, offset - start)
  const hash = createHash('sha1').update(bytes).digest().readUInt32BE(0)
  return { hash, whole: bytes.length === offset - start }
}

/**
 * Where reading resumes: the cursor's offset while the bytes before it are unchanged, else 0,
 * since a shorter file or a different tail means it was rewritten.
 */
export async function resumeOffset(
  source: ByteSource,
  cursor: Pick<FileCursor, 'offset' | 'tail'> | null,
): Promise<number> {
  if (!cursor || cursor.offset <= 0) return 0
  if (source.length !== null && cursor.offset > source.length) return 0
  const tail = await tailBytes(source, cursor.offset)
  return tail?.whole && tail.hash === cursor.tail ? cursor.offset : 0
}

export interface EachLineOptions {
  /** Only lines holding one of these are decoded and passed on; the rest are skipped unread. */
  contains?: string | readonly string[]
  signal?: AbortSignal
  /** Explicit native usage kernel override for targeted unit tests. */
  kernel?: NativeUsageKernel
}

/**
 * Calls `line` with every complete line from `start`, without its newline, and the offset just
 * past it. Resolves with the offset after the last complete line.
 */
export async function eachLine(
  source: ByteSource,
  start: number,
  line: (text: string, end: number) => void,
  options: EachLineOptions = {},
): Promise<number> {
  const { contains, signal, kernel } = options
  signal?.throwIfAborted()
  const scanner = createLineScanner(start, contains, kernel)
  let offset = start
  try {
    for await (const rawChunk of source.chunks(offset, signal)) {
      signal?.throwIfAborted()
      if (rawChunk.byteLength === 0) continue
      let batch = scanner.push(rawChunk)
      for (;;) {
        offset = batch.offset
        const { texts, ends } = batch
        for (let i = 0; i < texts.length; i++) {
          signal?.throwIfAborted()
          line(texts[i]!, ends[i]!)
        }
        if (!batch.hasMore) break
        signal?.throwIfAborted()
        batch = scanner.drain()
      }
    }
    signal?.throwIfAborted()
    return offset
  } finally {
    scanner.reset()
  }
}
