// Rust-backed NDJSON stdio transport for ACP process connections.

import {
  DEFAULT_MAX_MESSAGE_BYTES,
  MessageTooLargeError,
  RequestError,
  type AnyMessage,
  type NdJsonStreamOptions,
  type Stream,
} from '@agentclientprotocol/sdk/unstable'
import { hostKernel, type AgentDecoder } from '../native-kernel'

const MAX_U32 = 0xffff_ffff

interface NodeStreamState {
  readonly destroyed?: boolean
  readonly errored?: Error | null
  readonly readableEnded?: boolean
  readonly readableLength?: number
  readonly writable?: boolean
  readonly writableEnded?: boolean
  readonly writableFinished?: boolean
}

function resolveMaxBytes(value: number | undefined): number {
  const limit = value ?? DEFAULT_MAX_MESSAGE_BYTES
  if (!Number.isSafeInteger(limit) || limit <= 0) {
    throw new RangeError('maxMessageBytes must be a positive safe integer')
  }
  return limit
}

function toBytes(chunk: unknown): Uint8Array {
  if (chunk instanceof Uint8Array) return chunk
  if (typeof chunk === 'string') return Buffer.from(chunk, 'utf8')
  if (ArrayBuffer.isView(chunk)) {
    return new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength)
  }
  throw new TypeError('Expected binary or string chunk from ACP stdout')
}

function parseLine(trimmed: string): AnyMessage | RequestError {
  try {
    const parsed: unknown = JSON.parse(trimmed)
    if (Array.isArray(parsed)) {
      return RequestError.invalidRequest(undefined, 'JSON-RPC batches are not supported')
    }
    return typeof parsed === 'object' && parsed !== null
      ? (parsed as AnyMessage)
      : RequestError.invalidRequest(parsed)
  } catch {
    return RequestError.parseError()
  }
}

function writeChunk(
  stdin: NodeJS.WritableStream,
  bytes: Buffer,
  out: { error: { value: unknown } | null; closed: boolean },
): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const raw = stdin as NodeJS.WritableStream & NodeStreamState
    if (out.error) return reject(out.error.value)
    if (raw.errored) return reject(raw.errored)
    if (
      out.closed ||
      raw.destroyed ||
      raw.writableEnded ||
      raw.writableFinished ||
      raw.writable === false
    ) {
      return reject(new Error('ACP stdin stream is closed'))
    }
    let done = false
    let wrote = false
    let drained = false
    const finish = (ok: boolean, error?: unknown) => {
      if (done) return
      done = true
      stdin
        .removeListener('drain', onDrain)
        .removeListener('finish', onDrain)
        .removeListener('error', onErr)
        .removeListener('close', onClose)
      if (ok) resolve()
      else reject(error)
    }
    const onDrain = () => {
      drained = true
      if (wrote) finish(true)
    }
    const onErr = (error: unknown) => finish(false, error)
    const onClose = () => finish(false, out.error?.value ?? new Error('ACP stdin stream closed'))
    stdin.on('drain', onDrain).on('finish', onDrain).on('error', onErr).on('close', onClose)
    try {
      const ready = stdin.write(bytes, (err) => {
        if (err) return finish(false, err)
        wrote = true
        if (drained) finish(true)
      })
      if (ready) onDrain()
    } catch (error) {
      finish(false, error)
    }
  })
}

/** Creates an ACP message Stream over a process's Node stdio handles. */
export function acpStdioStream(
  stdin: NodeJS.WritableStream,
  stdout: NodeJS.ReadableStream,
  options: NdJsonStreamOptions = {},
): Stream {
  const maxBytes = resolveMaxBytes(options.maxMessageBytes)
  let decoder: AgentDecoder | null = new (hostKernel().NativeAgentDecoder)(
    'acp',
    Math.min(maxBytes, MAX_U32),
  )

  const out = { error: null as { value: unknown } | null, closed: false }
  let writableCtrl: WritableStreamDefaultController | null = null
  let writeChain: Promise<void> = Promise.resolve()
  const detachStdin = () => {
    stdin.removeListener('error', onStdinError).removeListener('close', onStdinClose)
  }
  const onStdinError = (value: unknown) => {
    out.error ??= { value }
    detachStdin()
    writableCtrl?.error(value)
  }
  const onStdinClose = () => {
    out.closed = true
    detachStdin()
  }
  const writeJson = (message: AnyMessage): Promise<void> => {
    const next = writeChain.then(() => {
      const serialized = JSON.stringify(message)
      if (serialized === undefined) throw new TypeError('Cannot serialize ACP message')
      return writeChunk(stdin, Buffer.from(`${serialized}\n`, 'utf8'), out)
    })
    writeChain = next.catch(() => {})
    return next
  }

  let lines: (string | null | undefined)[] = []
  let cursor = 0
  let ended = false
  let pendingError: { value: unknown } | null = null
  let stopped = false
  let pumping = false
  let pumpQueued = false
  let readableCtrl: ReadableStreamDefaultController<AnyMessage> | null = null

  const detachStdout = () => {
    stdout
      .removeListener('data', onData)
      .removeListener('end', onEndOrClose)
      .removeListener('error', failLater)
      .removeListener('close', onEndOrClose)
  }
  const finishReader = (mode: 'cancel' | 'close' | 'error', error?: unknown) => {
    stopped = true
    lines = []
    cursor = 0
    decoder = null
    detachStdout()
    stdout.pause()
    if (mode === 'error') readableCtrl?.error(error)
    else if (mode === 'close') readableCtrl?.close()
  }
  const failLater = (value: unknown) => {
    if (pendingError || stopped) return
    pendingError = { value }
    detachStdout()
    stdout.pause()
    void pump()
  }
  const enqueueLines = (batch: readonly (string | null | undefined)[]) => {
    if (batch.length === 0) return
    if (cursor >= lines.length) {
      lines = Array.from(batch)
      cursor = 0
    } else {
      for (const line of batch) lines.push(line)
    }
  }

  const pump = async (): Promise<void> => {
    if (pumping) {
      pumpQueued = true
      return
    }
    pumping = true
    try {
      do {
        pumpQueued = false
        while (!stopped && readableCtrl) {
          if ((readableCtrl.desiredSize ?? 0) <= 0) {
            stdout.pause()
            break
          }
          if (cursor < lines.length) {
            const line = lines[cursor++]
            if (cursor === lines.length) {
              lines = []
              cursor = 0
            }
            // Oversize sentinel: desiredSize > 0 guarantees prior messages were consumed.
            if (line == null) {
              finishReader('error', new MessageTooLargeError(maxBytes))
              break
            }
            const trimmed = line.trim()
            if (!trimmed) continue
            const result = parseLine(trimmed)
            if (result instanceof RequestError) {
              try {
                await writeJson({ jsonrpc: '2.0', id: null, error: result.toErrorResponse() })
              } catch (err) {
                if (!stopped) {
                  lines = []
                  cursor = 0
                  failLater(err)
                }
              }
            } else {
              readableCtrl.enqueue(result)
            }
            continue
          }
          if (pendingError) {
            finishReader('error', pendingError.value)
            break
          }
          if (ended) {
            if (decoder) {
              const active = decoder
              decoder = null
              try {
                const tail = active.finish()
                if (tail.length > 0) {
                  enqueueLines(tail)
                  continue
                }
              } catch (error) {
                failLater(error)
                continue
              }
            }
            finishReader('close')
            break
          }
          stdout.resume()
          break
        }
      } while (pumpQueued && !stopped)
    } finally {
      pumping = false
    }
  }

  const onData = (chunk: unknown) => {
    if (stopped || pendingError || !decoder) return
    try {
      const bytes = toBytes(chunk)
      if (bytes.byteLength === 0) return
      const batch = decoder.push(bytes)
      if (batch.length === 0) return
      enqueueLines(batch)
      stdout.pause()
      void pump()
    } catch (error) {
      failLater(error)
    }
  }
  const onEndOrClose = () => {
    if (ended || pendingError || stopped) return
    ended = true
    detachStdout()
    void pump()
  }

  const readable = new ReadableStream<AnyMessage>({
    start(ctrl) {
      readableCtrl = ctrl
      const raw = stdout as NodeJS.ReadableStream & NodeStreamState
      if (raw.errored) return failLater(raw.errored)
      if (raw.readableEnded || (raw.destroyed && (raw.readableLength ?? 0) === 0)) {
        ended = true
        void pump()
        return
      }
      stdout
        .on('data', onData)
        .on('end', onEndOrClose)
        .on('error', failLater)
        .on('close', onEndOrClose)
    },
    pull: () => void pump(),
    cancel: () => finishReader('cancel'),
  })

  const writable = new WritableStream<AnyMessage>({
    start(ctrl) {
      writableCtrl = ctrl
      const raw = stdin as NodeJS.WritableStream & NodeStreamState
      if (raw.errored) {
        out.error = { value: raw.errored }
        ctrl.error(raw.errored)
        return
      }
      stdin.on('error', onStdinError).on('close', onStdinClose)
    },
    write: (message) => writeJson(message),
    close: async () => {
      await writeChain
      detachStdin()
    },
    abort: () => detachStdin(),
  })

  return { readable, writable }
}
