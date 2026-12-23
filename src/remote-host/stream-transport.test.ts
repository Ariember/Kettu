import { Duplex, PassThrough } from 'node:stream'
import { describe, expect, it } from 'vitest'
import { MAX_NOISE_MESSAGE } from '@shared/remote/noise'
import type { Transport } from '@shared/remote/transport'
import { connectTransport, DirectListener } from './direct'
import { HandshakeLimits } from './limits'
import {
  createStreamFramer,
  encodeStreamFrame,
  STREAM_BUFFER_LIMIT_ERROR,
  type NativeStreamKernel,
  type StreamFramerHandle,
} from './native-stream'
import { streamTransport } from './stream-transport'

function duplexPair(highWaterMark?: number): { a: Duplex; b: Duplex } {
  const aToB = new PassThrough(highWaterMark !== undefined ? { highWaterMark } : undefined)
  const bToA = new PassThrough(highWaterMark !== undefined ? { highWaterMark } : undefined)
  return {
    a: Duplex.from({ readable: bToA, writable: aToB }),
    b: Duplex.from({ readable: aToB, writable: bToA }),
  }
}

describe('streamTransport framing and lifecycle', () => {
  it('round-trips boundary sizes and rejects oversized messages without leaking bytes', async () => {
    const { a, b } = duplexPair()
    const sender = streamTransport(a)
    const receiver = streamTransport(b)
    const received: Uint8Array[] = []
    receiver.onMessage((message) => received.push(message))

    const empty = new Uint8Array(0)
    const maxPayload = new Uint8Array(MAX_NOISE_MESSAGE)
    for (let i = 0; i < maxPayload.length; i++) maxPayload[i] = i & 0xff

    // Pass a subarray view with a non-zero byteOffset and mutate it right after send.
    const backing = new Uint8Array([0x99, 0x11, 0x22, 0x33, 0x88])
    const view = backing.subarray(1, 4)

    sender.send(empty)
    sender.send(view)
    backing.fill(0)
    sender.send(maxPayload)

    await expect.poll(() => received.length).toBe(3)
    expect(received[0]).toBeInstanceOf(Uint8Array)
    expect(Buffer.isBuffer(received[0])).toBe(false)
    expect(received[0]).toEqual(empty)
    expect(received[1]).toEqual(new Uint8Array([0x11, 0x22, 0x33]))
    expect(received[2]).toEqual(maxPayload)

    const oversized = new Uint8Array(MAX_NOISE_MESSAGE + 1).fill(0x41)
    expect(() => sender.send(oversized)).toThrow(RangeError)
    try {
      sender.send(oversized)
    } catch (error) {
      expect((error as Error).message).toBe('Noise message is too long')
      expect((error as Error).message).not.toContain('AAAA')
    }

    sender.close()
    receiver.close()
  })

  it('reassembles 1-byte fragments and multi-frame chunks with independent copies', () => {
    const stream = new PassThrough()
    const transport = streamTransport(stream)
    const received: Uint8Array[] = []
    transport.onMessage((message) => received.push(message))

    const wire = Buffer.concat([
      encodeStreamFrame(new Uint8Array(0)),
      encodeStreamFrame(new Uint8Array([1, 2, 3])),
      encodeStreamFrame(new Uint8Array([4, 5])),
    ])

    // Emit byte by byte using non-zero offset slices of a shared backing buffer.
    for (let i = 0; i < wire.length; i++) {
      stream.emit('data', wire.subarray(i, i + 1))
    }

    expect(received).toEqual([new Uint8Array(0), new Uint8Array([1, 2, 3]), new Uint8Array([4, 5])])

    // Multi-frame chunk followed by a trailing partial header and completion chunk.
    const f1 = encodeStreamFrame(new Uint8Array([10, 20]))
    const f2 = encodeStreamFrame(new Uint8Array([30, 40, 50]))
    const multi = Buffer.concat([f1, f2.subarray(0, 1)])
    stream.emit('data', multi)
    expect(received).toHaveLength(4)
    expect(received[3]).toEqual(new Uint8Array([10, 20]))

    // Mutating the delivered frame must not affect subsequent decoding.
    received[3]!.fill(0xff)
    stream.emit('data', f2.subarray(1))
    expect(received[4]).toEqual(new Uint8Array([30, 40, 50]))

    transport.close()
  })

  it('handles pause before onMessage, mid-batch pause, paused buffering, and resume re-entrancy', () => {
    let pauseCalls = 0
    let resumeCalls = 0
    const stream = new PassThrough()
    const origPause = stream.pause.bind(stream)
    const origResume = stream.resume.bind(stream)
    stream.pause = () => {
      pauseCalls++
      return origPause()
    }
    stream.resume = () => {
      resumeCalls++
      return origResume()
    }

    const transport = streamTransport(stream)
    // Ignore the initial resume() triggered internally by attaching the 'data' listener.
    pauseCalls = 0
    resumeCalls = 0
    const events: string[] = []

    // Pause before onMessage holds frames until resume.
    transport.pause()
    stream.emit(
      'data',
      Buffer.concat([
        encodeStreamFrame(new Uint8Array([1])),
        encodeStreamFrame(new Uint8Array([2])),
      ]),
    )

    transport.onMessage((message) => {
      const tag = message[0]!
      events.push(`start:${tag}`)
      if (tag === 1) {
        // Re-entrant pause + resume inside a listener must keep delivery flat and ordered.
        transport.pause()
        transport.resume()
      } else if (tag === 2) {
        // Pausing without resuming stops the rest of the batch.
        transport.pause()
      }
      events.push(`end:${tag}`)
    })

    expect(events).toEqual([])
    expect(pauseCalls).toBe(1)
    expect(resumeCalls).toBe(0)

    // Add frame 3 while paused; resume should deliver 1, 2, then stop before 3.
    stream.emit('data', encodeStreamFrame(new Uint8Array([3])))
    transport.resume()
    expect(events).toEqual(['start:1', 'end:1', 'start:2', 'end:2'])
    expect(resumeCalls).toBe(0)

    // Add frame 4 while still paused; next resume delivers 3 and 4, then resumes the socket once.
    stream.emit('data', encodeStreamFrame(new Uint8Array([4])))
    transport.resume()
    expect(events).toEqual([
      'start:1',
      'end:1',
      'start:2',
      'end:2',
      'start:3',
      'end:3',
      'start:4',
      'end:4',
    ])
    expect(resumeCalls).toBe(1)

    transport.close()
  })

  it('keeps a burst of tiny frames ordered across batches and listener changes', () => {
    const socket = new PassThrough()
    const transport = streamTransport(socket)
    socket.emit('data', Buffer.alloc(4096))
    let count = 0
    transport.onMessage((message) => {
      expect(message.byteLength).toBe(0)
      if (++count === 145) transport.pause()
    })
    expect(count).toBe(145)
    const last: number[] = []
    transport.onMessage((message) => {
      count++
      if (message.length) last.push(message[0]!)
    })
    socket.emit('data', Buffer.from([0, 1, 42]))
    transport.resume()
    expect(count).toBe(2049)
    expect(last).toEqual([42])
    transport.close()
  })

  it('stops delivery on close inside a listener and notifies late onClose subscribers', async () => {
    const stream = new PassThrough()
    const transport = streamTransport(stream)
    const delivered: number[] = []
    let closedCount = 0
    transport.onClose(() => closedCount++)
    transport.onMessage((message) => {
      delivered.push(message[0]!)
      transport.close()
    })

    stream.emit(
      'data',
      Buffer.concat([
        encodeStreamFrame(new Uint8Array([7])),
        encodeStreamFrame(new Uint8Array([8])),
      ]),
    )
    expect(delivered).toEqual([7])

    // Post-close send is ignored (but oversized still throws RangeError).
    transport.send(new Uint8Array([9]))
    expect(() => transport.send(new Uint8Array(MAX_NOISE_MESSAGE + 1))).toThrow(RangeError)

    stream.destroy()
    await expect.poll(() => closedCount).toBe(1)

    let lateClosed = false
    transport.onClose(() => {
      lateClosed = true
    })
    await expect.poll(() => lateClosed).toBe(true)
  })

  it('tracks write backpressure via buffered() and settles drained() on drain or close', async () => {
    let releaseWrite: (() => void) | null = null
    const slow = new Duplex({
      highWaterMark: 4,
      read() {},
      write(_chunk, _encoding, callback) {
        releaseWrite = () => callback()
      },
    })
    const transport = streamTransport(slow)
    transport.send(new Uint8Array([1, 2, 3, 4, 5, 6]))
    expect(transport.buffered()).toBeGreaterThan(0)

    let drained = false
    const waitDrain = transport.drained().then(() => {
      drained = true
    })
    await Promise.resolve()
    expect(drained).toBe(false)

    releaseWrite!()
    await waitDrain
    expect(drained).toBe(true)

    // Drained also resolves when the socket closes before draining.
    transport.send(new Uint8Array([1, 2, 3, 4, 5, 6]))
    const waitCloseDrain = transport.drained()
    slow.destroy()
    await waitCloseDrain
  })

  it('destroys the stream on bounded buffer overflow without leaking payload content', async () => {
    const stream = new PassThrough()
    const errors: Error[] = []
    let closed = false
    const transport = streamTransport(stream, {
      maxBufferedBytes: 16,
      onError: (error) => errors.push(error),
    })
    transport.onClose(() => {
      closed = true
    })
    transport.pause()

    const secret = Buffer.from('SECRET-TOKEN-VALUE')
    stream.emit('data', encodeStreamFrame(secret))

    await expect.poll(() => closed).toBe(true)
    expect(errors).toHaveLength(1)
    expect(errors[0]!.message).toBe('Stream transport buffer limit exceeded')
    expect(errors[0]!.message).not.toContain('SECRET')
  })

  it('routes through NativeStreamKernel with one call per chunk and never silently falls back', () => {
    let encodeCalls = 0
    let pushCalls = 0
    let bufferCalls = 0
    let drainCalls = 0
    let resetCalls = 0

    const kernel: NativeStreamKernel = {
      encodeStreamFrame(payload) {
        encodeCalls++
        return encodeStreamFrame(payload)
      },
      NativeStreamFramer: class implements StreamFramerHandle {
        private readonly inner: StreamFramerHandle
        constructor(maxBufferedBytes?: number) {
          this.inner = createStreamFramer(maxBufferedBytes)
        }
        get bufferedBytes(): number {
          return this.inner.bufferedBytes
        }
        push(chunk: Uint8Array): Uint8Array[] {
          pushCalls++
          return this.inner.push(chunk)
        }
        buffer(chunk: Uint8Array): void {
          bufferCalls++
          this.inner.buffer(chunk)
        }
        drain(): Uint8Array[] {
          drainCalls++
          return this.inner.drain()
        }
        reset(): void {
          resetCalls++
          this.inner.reset()
        }
      },
    }

    const stream = new PassThrough()
    const transport = streamTransport(stream, { kernel })
    const received: Uint8Array[] = []
    transport.onMessage((message) => received.push(message))

    // Three frames in one chunk cross the kernel boundary once, not per frame or per byte.
    const batch = Buffer.concat([
      encodeStreamFrame(new Uint8Array([1, 2])),
      encodeStreamFrame(new Uint8Array([3, 4])),
      encodeStreamFrame(new Uint8Array([5, 6])),
    ])
    stream.emit('data', batch)
    expect(received).toHaveLength(3)
    expect(pushCalls).toBe(1)

    transport.pause()
    stream.emit('data', encodeStreamFrame(new Uint8Array([7, 8])))
    expect(bufferCalls).toBe(1)
    transport.resume()
    expect(drainCalls).toBe(1)
    expect(received).toHaveLength(4)

    transport.send(new Uint8Array([9, 10]))
    expect(encodeCalls).toBe(1)

    transport.close()
    expect(resetCalls).toBeGreaterThanOrEqual(1)

    // Non-overflow native failures must surface loudly, never silently fall back to JS.
    const brokenKernel: NativeStreamKernel = {
      encodeStreamFrame() {
        throw new Error('Native kernel send failure')
      },
      NativeStreamFramer: class implements StreamFramerHandle {
        readonly bufferedBytes = 0
        push(): Uint8Array[] {
          throw new Error('Native kernel push failure')
        }
        buffer(): void {
          throw new Error(STREAM_BUFFER_LIMIT_ERROR)
        }
        drain(): Uint8Array[] {
          return []
        }
        reset(): void {}
      },
    }
    const brokenStream = new PassThrough()
    const brokenTransport = streamTransport(brokenStream, { kernel: brokenKernel })
    brokenTransport.onMessage(() => {
      throw new Error('Invalid input reached a listener')
    })
    expect(() => brokenTransport.send(new Uint8Array([1]))).toThrow('Native kernel send failure')
    expect(() => brokenStream.emit('data', Buffer.from([0x00, 0x01, 0x02]))).toThrow(
      'Native kernel push failure',
    )
    brokenTransport.close()
  })
})

describe('direct.ts streamTransport integration', () => {
  it('delivers fragmented and multi-frame initial direct packets while honoring pause in accept', async () => {
    const accepted: Transport[] = []
    const received: Uint8Array[] = []
    const direct = new DirectListener({
      server: {
        accept: (transport) => {
          accepted.push(transport)
          // Pausing synchronously inside accept must not be clobbered by DirectListener.
          transport.pause()
          transport.onMessage((message) => received.push(message))
        },
        refusedOne: () => {},
        setAddresses: () => {},
      },
      changed: () => {},
      log: () => {},
      host: '127.0.0.1',
      interfaces: () => ({}),
      limits: new HandshakeLimits(),
    })

    await direct.apply({ enabled: true, port: 0, addresses: [], web: false })
    const status = direct.status
    if (status.state !== 'listening') throw new Error(`Expected listening, got ${status.state}`)

    let client: Transport | null = null
    try {
      client = await connectTransport({ host: '127.0.0.1', port: status.port })
      const clientReceived: Uint8Array[] = []
      client.onMessage((message) => clientReceived.push(message))

      client.send(new Uint8Array([0xde, 0xad, 0xbe, 0xef]))
      client.send(new Uint8Array([0x01, 0x02]))

      await expect.poll(() => accepted.length).toBe(1)
      // Held because accept() paused the transport before returning.
      expect(received).toEqual([])

      accepted[0]!.resume()
      await expect.poll(() => received.length).toBe(2)
      expect(received).toEqual([
        new Uint8Array([0xde, 0xad, 0xbe, 0xef]),
        new Uint8Array([0x01, 0x02]),
      ])

      accepted[0]!.send(new Uint8Array([0xca, 0xfe]))
      await expect.poll(() => clientReceived.length).toBe(1)
      expect(clientReceived[0]).toEqual(new Uint8Array([0xca, 0xfe]))
    } finally {
      client?.close()
      for (const transport of accepted) transport.close()
      direct.stop()
    }
  })
})
