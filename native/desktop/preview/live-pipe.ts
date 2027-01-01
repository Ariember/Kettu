import type { Writable } from 'node:stream'
import { createRedactor } from '@shared/log/redact'
import { encodeLiveJsonFrame, type LiveResponse } from './live-protocol'

interface LivePipeWriterOptions {
  redact?: (value: string) => string
  maxQueuedJsonBytes?: number
  maxQueuedJsonFrames?: number
  onOverflow(): void
  onError(): void
}

export class LivePipeWriter {
  private readonly queue = new Set<Uint8Array>()
  private readonly redact: (value: string) => string
  private jsonBytes = 0
  private draining = false
  private aborted = false
  private readonly finished = Promise.withResolvers<void>()
  private finishing = false

  constructor(
    private readonly stream: Writable,
    private readonly options: LivePipeWriterOptions,
  ) {
    this.redact = options.redact ?? createRedactor()
  }

  write(frame: LiveResponse): boolean {
    if (this.aborted || this.finishing) return false
    const packet = encodeLiveJsonFrame(frame, this.redact)
    // Bound the backlog to two maximum JSON frames, with a separate cap for small events.
    if (
      this.jsonBytes + packet.byteLength > (this.options.maxQueuedJsonBytes ?? 32 * 1024 * 1024) ||
      this.queue.size >= (this.options.maxQueuedJsonFrames ?? 4096)
    ) {
      this.abort()
      this.options.onOverflow()
      return false
    }
    this.jsonBytes += packet.byteLength
    this.queue.add(packet)
    if (!this.draining) this.flush()
    return !this.aborted
  }

  abort(): void {
    this.aborted = true
    this.stream.off('drain', this.flush)
    this.queue.clear()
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
        this.jsonBytes -= packet.byteLength
        if (!this.stream.write(packet)) {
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
