import { StringDecoder } from 'node:string_decoder'
import { TERMINAL_FLOW } from '@shared/terminal-host'
import { hostKernel, type ScreenHandle } from '../../../src/agent-host/native-kernel'
import type { PtySpawn } from '../../../src/terminal-host/terminals'
import type { Run } from './live-terminal-screen'

// The manager attaches both listeners in the same microtask, before the first
// native callback. Decode a split UTF-8 scalar only after its last byte arrives.
export const spawnNativePty: PtySpawn = async (file, args, { cwd, env, cols, rows }) => {
  const handle = await hostKernel().spawnPty(file, args, cwd, env, cols, rows)
  const decoder = new StringDecoder('utf8')
  const output = new Set<(data: string) => void>()
  const exits = new Set<(event: { exitCode: number }) => void>()
  handle.listen((event) => {
    const data = typeof event === 'number' ? decoder.end() : decoder.write(event)
    if (data) for (const listener of output) listener(data)
    if (typeof event === 'number') {
      for (const listener of exits) listener({ exitCode: event })
      exits.clear()
      output.clear()
    }
  })
  return {
    pid: handle.pid,
    ptsName: handle.ptsName ?? undefined,
    get process() {
      return handle.process ?? file
    },
    onData(listener) {
      output.add(listener)
      return { dispose: () => output.delete(listener) }
    },
    onExit(listener) {
      exits.add(listener)
      return { dispose: () => exits.delete(listener) }
    },
    write: (text) => handle.write(text),
    resize: (width, height) => handle.resize(width, height),
    pause: () => handle.pause(),
    resume: () => handle.resume(),
    kill: () => handle.kill(),
  }
}

interface Page {
  lines: [text: string, continued: boolean][]
  runs: Run[]
  cursorX: number
  cursorY: number
  applicationCursor: boolean
  bracketedPaste: boolean
}

export class RustTerminal {
  private handle: ScreenHandle
  private viewport: number | null = null
  private reply?: (response: string) => void
  private disposed = false

  constructor(
    public cols: number,
    public rows: number,
  ) {
    this.handle = this.create()
  }

  private create(): ScreenHandle {
    const { NativeScreen } = hostKernel()
    return new NativeScreen(this.cols, this.rows, TERMINAL_FLOW.scrollback)
  }

  get buffer() {
    const baseY = this.handle.base
    const viewportY = Math.min(this.viewport ?? baseY, baseY)
    return { active: { baseY, viewportY, length: baseY + this.rows } }
  }

  page(start: number, count: number, styled: boolean): Page {
    return JSON.parse(this.handle.page(start, count, styled)) as Page
  }

  onData(reply: (response: string) => void): void {
    this.reply = reply
  }

  write(data: string, done: () => void): void {
    if (this.disposed) return
    const handle = this.handle
    const replies = handle.write(data)
    // TerminalManager accounts sent bytes after calling its sink.
    queueMicrotask(() => {
      if (this.disposed) return
      if (this.handle === handle) for (const reply of replies) this.reply?.(reply)
      done()
    })
  }

  resize(cols: number, rows: number): void {
    this.handle.resize(cols, rows)
    this.cols = cols
    this.rows = rows
    if (this.viewport !== null) this.scrollToLine(this.viewport)
  }

  scrollToLine(line: number): void {
    this.viewport = line >= this.handle.base ? null : Math.max(0, line)
  }

  scrollToBottom(): void {
    this.viewport = null
  }

  scrollLines(lines: number): void {
    this.scrollToLine(this.buffer.active.viewportY + lines)
  }

  reset(): void {
    this.handle = this.create()
    this.viewport = null
  }

  dispose(): void {
    this.disposed = true
    this.reply = undefined
  }
}
