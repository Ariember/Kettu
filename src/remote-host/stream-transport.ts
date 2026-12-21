// A transport over a stream socket, as the local socket a host run under Node.js listens on, or
// another byte stream, as ssh's standard input and output: each Noise message is a 2-byte
// big-endian length and the message, as Noise frames it over TCP.

import { createServer, type Server } from 'node:net'
import type { Duplex } from 'node:stream'
import { MAX_NOISE_MESSAGE } from '@shared/remote/noise'
import type { Transport } from '@shared/remote/transport'
import {
  createStreamFramer,
  DEFAULT_MAX_BUFFERED_BYTES,
  encodeStreamFrame,
  HEADER_BYTES,
  isStreamBufferLimitError,
  type NativeStreamKernel,
} from './native-stream'

export interface StreamTransportOptions {
  /** Bytes already read from the stream (such as direct protocol sniffing) to decode first. */
  initialChunk?: Uint8Array
  /** Upper bound for buffered undecoded or undelivered bytes before closing the stream. */
  maxBufferedBytes?: number
  /** Optional observer notified before the socket is destroyed on a buffer-limit violation. */
  onError?: (error: Error) => void
  /** Explicit native stream kernel override for targeted unit tests. */
  kernel?: NativeStreamKernel
}

/** The transport on one end of a connected socket or stream. */
export function streamTransport(socket: Duplex, options?: StreamTransportOptions): Transport {
  const maxBufferedBytes = options?.maxBufferedBytes ?? DEFAULT_MAX_BUFFERED_BYTES
  const framer = createStreamFramer(maxBufferedBytes, options?.kernel)
  let open = !socket.destroyed && !socket.closed
  let closed = socket.destroyed || socket.closed
  let paused = false
  let socketPaused = false
  let delivering = false
  let listener: ((message: Uint8Array) => void) | null = null
  let batch: Uint8Array[] = []
  let offset = 0
  const closeListeners: (() => void)[] = []

  const clearQueued = (): void => {
    batch = []
    offset = 0
    framer.reset()
  }

  const failOverflow = (): void => {
    if (!open) return
    open = false
    clearQueued()
    const error = new Error('Stream transport buffer limit exceeded')
    socket.destroy(error)
    options?.onError?.(error)
  }

  // Only one decoded batch can be in JS. Leave any further frames in the
  // bounded byte buffer, including data received during a listener callback.
  const deliver = (): void => {
    if (delivering) return
    delivering = true
    try {
      while (open && !paused && listener) {
        if (offset === batch.length) {
          batch = []
          offset = 0
          if (framer.bufferedBytes < HEADER_BYTES) break
          batch = framer.drain()
          if (!batch.length) break
        }
        listener(batch[offset++]!)
      }
      if (open && (paused || offset < batch.length)) {
        let pending = framer.bufferedBytes
        for (let i = offset; i < batch.length; i++) pending += HEADER_BYTES + batch[i]!.byteLength
        if (pending > maxBufferedBytes) failOverflow()
      }
    } finally {
      delivering = false
    }
    if (open && !paused && socketPaused) {
      socketPaused = false
      socket.resume()
    }
  }

  const onData = (chunk: Uint8Array): void => {
    if (!open || !chunk.byteLength) return
    try {
      if (paused || !listener || delivering) {
        framer.buffer(chunk)
      } else {
        batch = framer.push(chunk)
        offset = 0
      }
    } catch (error) {
      if (!isStreamBufferLimitError(error)) throw error
      failOverflow()
      return
    }
    deliver()
  }

  // A reset or a broken pipe; 'close' follows it.
  socket.on('error', () => {})
  socket.on('close', () => {
    open = false
    closed = true
    clearQueued()
    for (const notify of closeListeners.splice(0)) notify()
  })

  if (options?.initialChunk && options.initialChunk.byteLength > 0) {
    onData(options.initialChunk)
  }
  if (open) {
    socket.on('data', onData)
  }

  return {
    send: (message) => {
      if (message.byteLength > MAX_NOISE_MESSAGE) throw new RangeError('Noise message is too long')
      if (!open || !socket.writable) return
      socket.write(encodeStreamFrame(message, options?.kernel))
    },
    onMessage: (next) => {
      listener = next
      deliver()
    },
    onClose: (next) => {
      if (closed) queueMicrotask(next)
      else closeListeners.push(next)
    },
    close: () => {
      if (!open) return
      open = false
      clearQueued()
      socket.end()
    },
    pause: () => {
      paused = true
      if (!socketPaused) {
        socketPaused = true
        socket.pause()
      }
    },
    resume: () => {
      if (!paused) return
      paused = false
      deliver()
    },
    buffered: () => socket.writableLength,
    drained: () =>
      new Promise((resolve) => {
        // Only a write the socket had no room for brings a drain.
        if (closed || socket.destroyed || !socket.writableNeedDrain) return resolve()
        const done = (): void => {
          socket.off('drain', done)
          socket.off('close', done)
          resolve()
        }
        socket.on('drain', done)
        socket.on('close', done)
      }),
  }
}

/** Listens on `socketPath` and hands over each connection as a transport. */
export function listenTransports(
  socketPath: string,
  onTransport: (transport: Transport) => void,
): Promise<Server> {
  const server = createServer((socket) => onTransport(streamTransport(socket)))
  return new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(socketPath, () => {
      server.off('error', reject)
      resolve(server)
    })
  })
}
