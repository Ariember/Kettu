import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { zstdCompressSync } from 'node:zlib'
import { afterEach, describe, expect, it } from 'vitest'
import { bufferSource, eachLine, openLog, resumeOffset, tailHash, type ByteSource } from './lines'
import {
  createLineScanner,
  LINE_OFFSET_OVERFLOW_ERROR,
  type LineScannerHandle,
  type NativeLineBatch,
  type NativeUsageKernel,
} from './native-lines'

const dirs: string[] = []

function tempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'kettu-usage-lines-'))
  dirs.push(dir)
  return dir
}

function chunkSource(chunks: Buffer[], onFinally?: () => void): ByteSource {
  const total = chunks.reduce((sum, chunk) => sum + chunk.length, 0)
  return {
    length: total,
    read: async (position, size) => Buffer.concat(chunks).subarray(position, position + size),
    async *chunks() {
      try {
        for (const chunk of chunks) yield chunk
      } finally {
        onFinally?.()
      }
    },
  }
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

describe('eachLine (native Rust line scanner)', () => {
  it('handles empty lines, CRLF, split multi-byte UTF-8, invalid UTF-8, and incomplete tails', async () => {
    const source = chunkSource([
      Buffer.from([0x61, 0x0a, 0x0a]), // "a\n\n"
      Buffer.from('cr\r'),
      Buffer.from('\ndouble\r\r\n\r\n'),
      Buffer.from([0x66, 0x6f, 0x78, 0x20, 0xf0, 0x9f]), // "fox " + start of U+1F98A
      Buffer.from([0xa6, 0x8a, 0x20, 0xe4]), // rest of U+1F98A + " " + start of U+4E2D
      Buffer.from([0xb8, 0xad, 0x0a, 0xff, 0x78, 0x0a]), // rest of U+4E2D + "\n" + 0xFF + "x\n"
      Buffer.from('incomplete-tail'),
    ])

    const seen: { text: string; end: number }[] = []
    const offset = await eachLine(source, 100, (text, end) => seen.push({ text, end }))

    expect(seen).toEqual([
      { text: 'a', end: 102 },
      { text: 'cr', end: 107 },
      { text: 'double\r', end: 116 },
      { text: '', end: 118 },
      { text: 'fox 🦊 中', end: 131 },
      { text: '\uFFFDx', end: 134 },
    ])
    expect(offset).toBe(134)
  })

  it('matches split needles with KMP backtracking, UTF-8 needles, and super-long lines', async () => {
    const splitNeedleSource = chunkSource([
      Buffer.from('prefix-ab'),
      Buffer.from('ab'),
      Buffer.from('ab'),
      Buffer.from('c-hit\nskip-me\nab'),
      Buffer.from('abc-second\n'),
    ])
    const matched: { text: string; end: number }[] = []
    const end = await eachLine(
      splitNeedleSource,
      0,
      (text, lineEnd) => matched.push({ text, end: lineEnd }),
      { contains: 'ababc' },
    )
    expect(matched).toEqual([
      { text: 'prefix-abababc-hit', end: 19 },
      { text: 'ababc-second', end: 40 },
    ])
    expect(end).toBe(40)

    // Multi-byte UTF-8 needle split across chunks and empty `contains` acting as unfiltered.
    const utf8Needle = Buffer.from('{"tag":"🦊"}\n', 'utf8')
    const utf8Hits: string[] = []
    await eachLine(
      chunkSource([utf8Needle.subarray(0, 10), utf8Needle.subarray(10)]),
      0,
      (text) => utf8Hits.push(text),
      { contains: '🦊' },
    )
    expect(utf8Hits).toEqual(['{"tag":"🦊"}'])

    const emptyFilter: string[] = []
    await eachLine(bufferSource(Buffer.from('one\ntwo\n')), 0, (text) => emptyFilter.push(text), {
      contains: '',
    })
    expect(emptyFilter).toEqual(['one', 'two'])

    // Super-long matched line assembled across many chunks.
    const longPart = Buffer.alloc(64 * 1024, 0x78)
    const longSeen: number[] = []
    const longEnd = await eachLine(
      chunkSource([longPart, longPart, Buffer.from('"usage"\n')]),
      0,
      (text) => longSeen.push(text.length),
      { contains: '"usage"' },
    )
    expect(longSeen).toEqual([2 * 64 * 1024 + 7])
    expect(longEnd).toBe(2 * 64 * 1024 + 8)

    const multiSeen: string[] = []
    await eachLine(
      chunkSource([
        Buffer.from('skip me\n{"type":"cost-st'),
        Buffer.from('ate","v":1}\n{"us'),
        Buffer.from('age":2}\nignored\n'),
      ]),
      0,
      (text) => multiSeen.push(text),
      { contains: ['"usage"', '{"type":"cost-state"'] },
    )
    expect(multiSeen).toEqual(['{"type":"cost-state","v":1}', '{"usage":2}'])
  })

  it('batches lines across the native boundary and propagates kernel errors loudly', async () => {
    let pushCalls = 0
    let drainCalls = 0
    let resetCalls = 0

    const spyKernel: NativeUsageKernel = {
      NativeLineScanner: class implements LineScannerHandle {
        private readonly inner: LineScannerHandle
        constructor(start: number, contains?: string | string[]) {
          this.inner = createLineScanner(start, contains)
        }
        get offset(): number {
          return this.inner.offset
        }
        get bufferedBytes(): number {
          return this.inner.bufferedBytes
        }
        push(chunk: Uint8Array): NativeLineBatch {
          pushCalls++
          return this.inner.push(chunk)
        }
        drain(): NativeLineBatch {
          drainCalls++
          return this.inner.drain()
        }
        reset(): void {
          resetCalls++
          this.inner.reset()
        }
      },
    }

    const count = 2500
    const lines = Array.from({ length: count }, (_, i) => `line-${i}`)
    const payload = Buffer.from(`${lines.join('\n')}\n`)
    const received: string[] = []

    const finalOffset = await eachLine(bufferSource(payload), 0, (text) => received.push(text), {
      kernel: spyKernel,
    })

    expect(received).toHaveLength(count)
    expect(received[0]).toBe('line-0')
    expect(received[count - 1]).toBe(`line-${count - 1}`)
    expect(finalOffset).toBe(payload.length)
    expect(pushCalls).toBe(1)
    expect(drainCalls).toBe(2)
    expect(resetCalls).toBe(1)

    const brokenKernel: NativeUsageKernel = {
      NativeLineScanner: class implements LineScannerHandle {
        readonly offset = 0
        readonly bufferedBytes = 0
        push(): NativeLineBatch {
          throw new Error('Native line scanner push failure')
        }
        drain(): NativeLineBatch {
          return { texts: [], ends: [], offset: 0, hasMore: false }
        }
        reset(): void {}
      },
    }

    await expect(
      eachLine(bufferSource(Buffer.from('a\n')), 0, () => {}, { kernel: brokenKernel }),
    ).rejects.toThrow('Native line scanner push failure')
  })

  it('validates start offsets and enforces JavaScript safe integer bounds', async () => {
    const invalidOffsets = [
      -1,
      1.5,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      Number.MAX_SAFE_INTEGER + 1,
    ]
    for (const invalid of invalidOffsets) {
      await expect(eachLine(bufferSource(Buffer.from('a\n')), invalid, () => {})).rejects.toThrow(
        RangeError,
      )
    }

    const start = Number.MAX_SAFE_INTEGER - 4
    const received: { text: string; end: number }[] = []
    const okOffset = await eachLine(chunkSource([Buffer.from('abc\ntail')]), start, (text, end) =>
      received.push({ text, end }),
    )
    expect(received).toEqual([{ text: 'abc', end: Number.MAX_SAFE_INTEGER }])
    expect(okOffset).toBe(Number.MAX_SAFE_INTEGER)

    await expect(eachLine(chunkSource([Buffer.from('abc\n\n')]), start, () => {})).rejects.toThrow(
      LINE_OFFSET_OVERFLOW_ERROR,
    )
  })

  it('aborts cleanly, propagates callback errors, and releases iterator and scanner', async () => {
    const preAborted = new AbortController()
    preAborted.abort(new Error('already-aborted'))
    let opened = false
    const untouchedSource: ByteSource = {
      length: 4,
      read: async () => Buffer.alloc(0),
      async *chunks() {
        opened = true
        yield Buffer.from('a\n')
      },
    }
    await expect(
      eachLine(untouchedSource, 0, () => {}, { signal: preAborted.signal }),
    ).rejects.toThrow('already-aborted')
    expect(opened).toBe(false)

    // Abort triggered inside the callback stops delivering remaining lines in the same batch.
    const midAbort = new AbortController()
    let abortIteratorClosed = false
    let abortResetCalls = 0
    const abortKernel: NativeUsageKernel = {
      NativeLineScanner: class implements LineScannerHandle {
        private readonly inner: LineScannerHandle
        constructor(start: number, contains?: string | string[]) {
          this.inner = createLineScanner(start, contains)
        }
        get offset(): number {
          return this.inner.offset
        }
        get bufferedBytes(): number {
          return this.inner.bufferedBytes
        }
        push(chunk: Uint8Array): NativeLineBatch {
          return this.inner.push(chunk)
        }
        drain(): NativeLineBatch {
          return this.inner.drain()
        }
        reset(): void {
          abortResetCalls++
          this.inner.reset()
        }
      },
    }
    const deliveredBeforeAbort: string[] = []
    await expect(
      eachLine(
        chunkSource([Buffer.from('one\ntwo\nthree\n'), Buffer.from('four\n')], () => {
          abortIteratorClosed = true
        }),
        0,
        (text) => {
          deliveredBeforeAbort.push(text)
          if (text === 'one') midAbort.abort(new Error('stop-now'))
        },
        { signal: midAbort.signal, kernel: abortKernel },
      ),
    ).rejects.toThrow('stop-now')
    expect(deliveredBeforeAbort).toEqual(['one'])
    expect(abortIteratorClosed).toBe(true)
    expect(abortResetCalls).toBe(1)

    // Callback error stops further delivery, closes source iterator, and resets scanner.
    let errorIteratorClosed = false
    let errorResetCalls = 0
    const errorKernel: NativeUsageKernel = {
      NativeLineScanner: class implements LineScannerHandle {
        private readonly inner: LineScannerHandle
        constructor(start: number, contains?: string | string[]) {
          this.inner = createLineScanner(start, contains)
        }
        get offset(): number {
          return this.inner.offset
        }
        get bufferedBytes(): number {
          return this.inner.bufferedBytes
        }
        push(chunk: Uint8Array): NativeLineBatch {
          return this.inner.push(chunk)
        }
        drain(): NativeLineBatch {
          return this.inner.drain()
        }
        reset(): void {
          errorResetCalls++
          this.inner.reset()
        }
      },
    }
    const deliveredBeforeError: string[] = []
    const callbackError = new Error('callback-boom')
    await expect(
      eachLine(
        chunkSource([Buffer.from('first\nsecond\nthird\n')], () => {
          errorIteratorClosed = true
        }),
        0,
        (text) => {
          deliveredBeforeError.push(text)
          if (text === 'second') throw callbackError
        },
        { kernel: errorKernel },
      ),
    ).rejects.toBe(callbackError)
    expect(deliveredBeforeError).toEqual(['first', 'second'])
    expect(errorIteratorClosed).toBe(true)
    expect(errorResetCalls).toBe(1)
  })

  it('streams plain and zstd logs through openLog, resumeOffset, and tailHash', async () => {
    const dir = tempDir()
    const completePrefix = '{"skip":true}\n{"usage":1,"emoji":"🦊"}\r\n{"usage":2}\n'
    const payload = `${completePrefix}{"partial":true`

    const plainPath = path.join(dir, 'log.jsonl')
    writeFileSync(plainPath, payload, 'utf8')
    const plain = await openLog(plainPath)
    const plainLines: string[] = []
    const plainOffset = await eachLine(plain.source, 0, (text) => plainLines.push(text), {
      contains: '"usage"',
    })
    expect(plainLines).toEqual(['{"usage":1,"emoji":"🦊"}', '{"usage":2}'])
    expect(plainOffset).toBe(Buffer.byteLength(completePrefix))
    const plainTail = await tailHash(plain.source, plainOffset)
    expect(await resumeOffset(plain.source, { offset: plainOffset, tail: plainTail })).toBe(
      plainOffset,
    )

    const zstPath = path.join(dir, 'log.jsonl.zst')
    writeFileSync(zstPath, zstdCompressSync(Buffer.from(payload, 'utf8')))
    const compressed = await openLog(zstPath)
    const zstLines: string[] = []
    const zstOffset = await eachLine(compressed.source, 0, (text) => zstLines.push(text), {
      contains: '"usage"',
    })
    expect(zstLines).toEqual(plainLines)
    expect(zstOffset).toBe(plainOffset)
    const zstTail = await tailHash(compressed.source, zstOffset)
    expect(zstTail).toBe(plainTail)
    expect(await resumeOffset(compressed.source, { offset: zstOffset, tail: zstTail })).toBe(
      zstOffset,
    )
  })
})
