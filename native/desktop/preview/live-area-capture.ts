// Host-side macOS screen-area capture adapter and shortcut patch validator for the
// GPUI local service, mirroring upstream `src/main/area-capture.ts`.
//
// Strictly macOS-only (`darwin`): non-macOS platforms are no-ops. Uses macOS's
// `/usr/sbin/screencapture -i -t png` into a private `0o700` temp directory,
// reads PNG bytes into memory, and deletes the directory before returning.
import { Buffer } from 'node:buffer'
import { execFile } from 'node:child_process'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { validateGlobalShortcut } from '@shared/shortcuts'
import { PreviewError } from './protocol'

const SCREENCAPTURE = '/usr/sbin/screencapture'
const MAX_QUEUED_RESULTS = 16

export type AreaCaptureResult =
  { kind: 'captured'; png: Uint8Array } | { kind: 'no-permission' } | { kind: 'failed' }

export type WireAreaCaptureResult =
  { kind: 'captured'; pngBase64: string } | { kind: 'no-permission' } | { kind: 'failed' }

export interface AreaCaptureDeps {
  platform: NodeJS.Platform
  /** Parent directory where each capture allocates a private `0o700` folder. */
  tempDir: string
  /** Checks macOS Screen Recording permission without prompting. */
  mayRecordScreen(): boolean | Promise<boolean>
  /** Notifies listeners that a non-cancelled result is ready to be taken. */
  onResult(): void
  /** Runs the interactive picker writing to `file`; returns stderr text. */
  run?(file: string, signal: AbortSignal): Promise<string>
}

function runScreencapture(file: string, signal: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(SCREENCAPTURE, ['-i', '-t', 'png', file], { signal }, (error, _stdout, stderr) => {
      // A cancelled picker may exit with a non-zero code; only a spawn/signal error fails.
      if (error && typeof error.code !== 'number') reject(error)
      else resolve(stderr)
    })
  })
}

export class LiveAreaCapture {
  private running: AbortController | null = null
  private readonly results: AreaCaptureResult[] = []

  constructor(private readonly deps: AreaCaptureDeps) {}

  get supported(): boolean {
    return this.deps.platform === 'darwin'
  }

  get active(): boolean {
    return this.running !== null
  }

  /** Opens the macOS area picker unless unsupported or already open. */
  async start(): Promise<void> {
    if (this.deps.platform !== 'darwin' || this.running) return
    const running = new AbortController()
    this.running = running
    try {
      const permitted = await this.deps.mayRecordScreen()
      if (running.signal.aborted) return
      const result: AreaCaptureResult | null = permitted
        ? await this.capture(running.signal)
        : { kind: 'no-permission' }
      if (!result || running.signal.aborted) return
      if (this.results.length >= MAX_QUEUED_RESULTS) {
        this.results.shift()
      }
      this.results.push(result)
      this.deps.onResult()
    } finally {
      this.running = null
    }
  }

  /** Returns and removes the oldest unconsumed capture result, or null. */
  take(): AreaCaptureResult | null {
    return this.results.shift() ?? null
  }

  /** Aborts any active picker and drops queued results on shutdown. */
  dispose(): void {
    this.running?.abort()
    this.results.length = 0
  }

  private async capture(signal: AbortSignal): Promise<AreaCaptureResult | null> {
    let folder: string | null = null
    try {
      folder = await mkdtemp(join(this.deps.tempDir, 'kettu-capture-'))
      if (signal.aborted) return null
      const file = join(folder, 'area.png')
      const problem = await (this.deps.run ?? runScreencapture)(file, signal)
      if (signal.aborted) return null
      const png = await readFile(file).catch((error: NodeJS.ErrnoException) => {
        if (error.code === 'ENOENT') return null
        throw error
      })
      if (png && png.byteLength > 0) return { kind: 'captured', png: new Uint8Array(png) }
      // Esc leaves no file and empty stderr; capture failure names the reason.
      if (!/could not create image/i.test(problem)) return null
      return { kind: 'failed' }
    } catch {
      if (signal.aborted) return null
      return { kind: 'failed' }
    } finally {
      if (folder) {
        await rm(folder, { recursive: true, force: true }).catch(() => {})
      }
    }
  }
}

/**
 * Validates `shortcuts.captureArea` and `shortcuts.captureAreaGlobal` patches
 * identically to `live-settings.ts` / upstream `settings-schema.ts`.
 */
export function validateCaptureAreaShortcutPatch(
  shortcuts: { captureArea?: unknown; captureAreaGlobal?: unknown } | undefined,
  currentPlatform: NodeJS.Platform = process.platform,
): void {
  if (!shortcuts) return
  if (
    shortcuts.captureAreaGlobal !== undefined &&
    typeof shortcuts.captureAreaGlobal !== 'boolean'
  ) {
    throw new PreviewError('invalid_request')
  }
  if (shortcuts.captureArea === undefined || shortcuts.captureArea === '') return
  if (typeof shortcuts.captureArea !== 'string') {
    throw new PreviewError('invalid_request')
  }
  const checked = validateGlobalShortcut(shortcuts.captureArea, currentPlatform)
  if (!checked.ok) {
    throw new PreviewError('invalid_request')
  }
  if (currentPlatform !== 'darwin' && checked.parsed.ctrl) {
    const physical = checked.normalized.replace(/^Ctrl\+/, 'Mod+')
    if (checked.parsed.mod || !validateGlobalShortcut(physical, currentPlatform).ok) {
      throw new PreviewError('invalid_request')
    }
  }
}

export interface LiveAreaCaptureServiceDeps {
  emit(id: number, data: Record<string, unknown>): void
  platform?: NodeJS.Platform
  tempDir?: string
  mayRecordScreen?: () => boolean | Promise<boolean>
  run?: (file: string, signal: AbortSignal) => Promise<string>
}

function toWireResult(result: AreaCaptureResult | null): WireAreaCaptureResult | null {
  if (!result) return null
  if (result.kind === 'captured') {
    return { kind: 'captured', pngBase64: Buffer.from(result.png).toString('base64') }
  }
  return result
}

/**
 * Scoped RPC handler for local desktop area-capture calls (`start`, `take`, `status`).
 * Never accepts arbitrary paths, commands, or flags from the UI.
 */
export class LiveAreaCaptureService {
  private readonly capture: LiveAreaCapture
  private closed = false

  constructor(deps: LiveAreaCaptureServiceDeps) {
    this.capture = new LiveAreaCapture({
      platform: deps.platform ?? process.platform,
      tempDir: deps.tempDir ?? tmpdir(),
      mayRecordScreen: deps.mayRecordScreen ?? (() => false),
      onResult: () => {
        if (!this.closed) {
          deps.emit(0, { event: 'areaCaptureReady' })
        }
      },
      run: deps.run,
    })
  }

  close(): void {
    this.closed = true
    this.capture.dispose()
  }

  async handle(data: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const action = data.action
    if (action !== 'start' && action !== 'take' && action !== 'status') {
      throw new PreviewError('invalid_request')
    }
    if (Object.keys(data).some((key) => key !== 'action')) {
      throw new PreviewError('unexpected_field')
    }
    if (action === 'status') {
      return { supported: this.capture.supported, active: this.capture.active }
    }
    if (action === 'take') {
      return { result: toWireResult(this.capture.take()) }
    }
    if (!this.capture.supported) {
      return { started: false, supported: false }
    }
    if (this.capture.active) {
      return { started: false, supported: true, active: true }
    }
    void this.capture.start()
    return { started: true, supported: true }
  }
}
