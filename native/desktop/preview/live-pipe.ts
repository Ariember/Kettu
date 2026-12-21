// Only one Remote Desktop viewer can be active on this host. While the pipe
// drains, retain its latest JPEG after any intervening control messages.
import type { Writable } from 'node:stream'
import { createRedactor } from '@shared/log/redact'
import { encodeLiveBinaryFrame, encodeLiveJsonFrame, type LiveResponse } from './live-protocol'

type Video = { prefix: Uint8Array; payload: Uint8Array }
type Packet = Uint8Array | Video

interface LivePipeWriterOptions {
  redact?: (value: string) => string
  maxQueuedJsonBytes?: number
  maxQueuedJsonFrames?: number
  onOverflow(): void
  onInvalidBinary(): void
  onError(): void
}

export class LivePipeWriter {
  // Set preserves send order and lets a superseded frame release its payload immediately.
  private readonly queue = new Set<Packet>()
  private readonly redact: (value: string) => string
  private video?: Video
  private jsonBytes = 0
  private draining = false
  private aborted = false
  private readonly finished = Promise.withResolvers<void>()
  private finishing = false
  droppedBinaryFrames = 0

  constructor(
    private readonly stream: Writable,
    private readonly options: LivePipeWriterOptions,
  ) {
    this.redact = options.redact ?? createRedactor()
  }

  write(frame: LiveResponse): boolean {
    if (this.aborted || this.finishing) return false
    if (frame.op === 'binary') {
      const video = encodeLiveBinaryFrame(frame, this.redact)
      if (!video) {
        this.options.onInvalidBinary()
        return false
      }
      if (this.video) {
        this.queue.delete(this.video)
        this.droppedBinaryFrames++
      }
      this.video = video
      this.queue.add(video)
    } else {
      const packet = encodeLiveJsonFrame(frame, this.redact)
      // Control messages cannot be discarded. Bound the backlog to two maximum
      // JSON frames, with a separate cap for bursts of small events.
      if (
        this.jsonBytes + packet.byteLength >
          (this.options.maxQueuedJsonBytes ?? 32 * 1024 * 1024) ||
        this.queue.size - Number(!!this.video) >= (this.options.maxQueuedJsonFrames ?? 4096)
      ) {
        this.abort()
        this.options.onOverflow()
        return false
      }
      this.jsonBytes += packet.byteLength
      this.queue.add(packet)
    }
    if (!this.draining) this.flush()
    return !this.aborted
  }

  abort(): void {
    this.aborted = true
    this.stream.off('drain', this.flush)
    this.queue.clear()
    this.video = undefined
    this.finished.resolve()
  }

  finish(): Promise<void> {
    if (!this.finishing && !this.aborted) {
      this.finishing = true
      if (!this.draining) this.flush()
    }
    return this.finished.promise
  }

  private readonly flush = (): void => {
    if (this.aborted) return
    this.draining = false
    try {
      for (const packet of this.queue) {
        this.queue.delete(packet)
        let ready: boolean
        if (packet instanceof Uint8Array) {
          this.jsonBytes -= packet.byteLength
          ready = this.stream.write(packet)
        } else {
          this.video = undefined
          // The header and its payload must always be submitted together.
          this.stream.cork()
          try {
            this.stream.write(packet.prefix)
            ready = this.stream.write(packet.payload)
          } finally {
            this.stream.uncork()
          }
        }
        if (!ready) {
          this.draining = true
          this.stream.once('drain', this.flush)
          return
        }
      }
      if (this.finishing) {
        this.stream.write('', (error) => {
          if (error) this.options.onError()
          this.finished.resolve()
        })
      }
    } catch {
      this.abort()
      this.options.onError()
    }
  }
}
