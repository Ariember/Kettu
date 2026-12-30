// Offscreen decision-card PNG preview coordinator for `host:decision-render`.
// Mirrors upstream `src/main/genui/render-png.ts` and `src/main/artifacts/thumbnails.ts#framePng`:
// - Accepts `{ kind: 'html' }` and `{ kind: 'artifact' }` targets from `AgentHost`.
// - Wraps HTML targets with strict `GENUI_SANDBOX_CSP` + clean reset styles via `injectSandboxedHtmlHead`.
// - Resolves artifact canvas frames via `artifacts.read` + `artifacts.file` + `readCanvasOverview`
//   and builds a chrome-free offline capture HTML document via `buildArtifactCaptureDocument`.
// - Serializes concurrent renders in a FIFO queue, enforces timeout and PNG magic/IHDR validation,
//   and fails closed to `null` on unsupported platforms, errors, or disconnect without ever blocking
//   or fabricating previews.
import { Buffer } from 'node:buffer'
import { ARTIFACT_ENTRY, artifactFileType, artifactPathProblem } from '@shared/artifact-files'
import { ARTIFACT_ID, type ArtifactContent, type ArtifactFileInfo } from '@shared/artifacts'
import { GENUI_LIMITS, GENUI_SANDBOX_CSP } from '@shared/genui'
import { injectSandboxedHtmlHead } from '@shared/sandbox-html-inject'
import { readCanvasOverview } from './live-artifact-canvas'
import {
  ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES,
  buildArtifactCaptureDocument,
  encodeFileDataUrl,
} from './live-artifact-frame'
import type { HostRequester } from './replica'

export type DecisionRenderTarget =
  | { kind: 'html'; html: string; width: number; height: number }
  | { kind: 'artifact'; artifactId: string; version: number; frame: string }

export interface DecisionRenderDocumentRequest {
  callId: number
  /** Untrusted capture content. The WebView must load it without injecting the host bridge. */
  document: string
  width: number
  height: number
}

export interface DecisionRenderPngAnswer {
  pngBase64: string
  width: number
  height: number
}

export interface LiveDecisionRenderBridgeOptions {
  /** Optional host RPC requester used to resolve `{ kind: 'artifact' }` canvas frame targets. */
  port?: HostRequester
  /**
   * Direct document renderer (e.g., WebView capture or a test mock).
   * When omitted, `emitRequest` + `answerRender` coordinates asynchronously with GPUI Rust.
   */
  renderDocument?: (req: DecisionRenderDocumentRequest) => Promise<DecisionRenderPngAnswer | null>
  /** Push callback emitting a render request to GPUI Rust (`review_live::html::handle_live_decision_render_request`). */
  emitRequest?: (req: DecisionRenderDocumentRequest) => void
  /** Per-render timeout in milliseconds (defaults to 12_000 ms). */
  timeoutMs?: number
}

export const DECISION_RENDER_MIN_DIM = 120
export const DECISION_RENDER_MAX_HTML_DIM = 1_600
export const DECISION_RENDER_MAX_ARTIFACT_HEIGHT = 2_400
export const DECISION_RENDER_FRAME_ASPECT = 2.5
export const DECISION_RENDER_MAX_PNG_BYTES = 6 * 1024 * 1024
export const DECISION_RENDER_DEFAULT_TIMEOUT_MS = 12_000

const MAX_STRUCTURED_BYTES = 512 * 1024
const PNG_SIGNATURE = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
const BASE64_RE = /^[A-Za-z0-9+/]+={0,2}$/

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function toUint8Array(value: unknown): Uint8Array | null {
  if (value instanceof ArrayBuffer) return new Uint8Array(value)
  if (ArrayBuffer.isView(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
  }
  return null
}

export function clampDecisionDimension(
  value: number,
  fallback: number,
  maxDim = DECISION_RENDER_MAX_HTML_DIM,
): number {
  if (!Number.isFinite(value)) return fallback
  return Math.max(DECISION_RENDER_MIN_DIM, Math.min(maxDim, Math.round(value)))
}

export function wrapDecisionHtmlForCapture(html: string): string {
  const headInject =
    `<meta http-equiv="Content-Security-Policy" content="${GENUI_SANDBOX_CSP}">` +
    '<meta http-equiv="x-dns-prefetch-control" content="off">' +
    '<style>html,body{margin:0;padding:0;background:#ffffff;color:#1f1f1f;font-family:-apple-system,BlinkMacSystemFont,"Inter","PingFang SC","Segoe UI","Microsoft YaHei UI",sans-serif}*,*::before,*::after{box-sizing:border-box;scrollbar-width:none !important}::-webkit-scrollbar{display:none!important}</style>'
  return injectSandboxedHtmlHead(html, headInject, {
    fragmentHeadPrefix: '<meta charset="utf-8">',
  })
}

/** Parses width and height from a PNG IHDR chunk, returning null if invalid or truncated. */
export function parsePngDimensions(bytes: Uint8Array): { width: number; height: number } | null {
  if (bytes.byteLength < 24) return null
  for (let i = 0; i < PNG_SIGNATURE.length; i += 1) {
    if (bytes[i] !== PNG_SIGNATURE[i]) return null
  }
  // IHDR chunk length (13) at bytes 8..12, chunk type "IHDR" at bytes 12..16.
  const ihdrLen = ((bytes[8]! << 24) | (bytes[9]! << 16) | (bytes[10]! << 8) | bytes[11]!) >>> 0
  if (
    ihdrLen !== 13 ||
    bytes[12] !== 0x49 ||
    bytes[13] !== 0x48 ||
    bytes[14] !== 0x44 ||
    bytes[15] !== 0x52
  ) {
    return null
  }
  const width = ((bytes[16]! << 24) | (bytes[17]! << 16) | (bytes[18]! << 8) | bytes[19]!) >>> 0
  const height = ((bytes[20]! << 24) | (bytes[21]! << 16) | (bytes[22]! << 8) | bytes[23]!) >>> 0
  if (width < 1 || height < 1 || width > 8_192 || height > 8_192) return null
  return { width, height }
}

/**
 * Validates a base64 PNG answer returned by the native renderer, checking base64 framing,
 * 6 MiB cap, PNG signature, and IHDR dimensions.
 */
export function validateRenderedPng(raw: unknown): DecisionRenderPngAnswer | null {
  if (!isRecord(raw) || typeof raw.pngBase64 !== 'string') return null
  const trimmed = raw.pngBase64.trim()
  if (!trimmed || trimmed.length % 4 !== 0 || !BASE64_RE.test(trimmed)) return null
  const maxEncoded = Math.ceil(DECISION_RENDER_MAX_PNG_BYTES / 3) * 4 + 4
  if (trimmed.length > maxEncoded) return null
  const bytes = Buffer.from(trimmed, 'base64')
  if (bytes.byteLength === 0 || bytes.byteLength > DECISION_RENDER_MAX_PNG_BYTES) return null
  const dims = parsePngDimensions(bytes)
  if (!dims) return null
  return {
    pngBase64: trimmed,
    width: dims.width,
    height: dims.height,
  }
}

export async function prepareDecisionRenderTarget(
  target: DecisionRenderTarget,
  port?: HostRequester,
): Promise<{ document: string; width: number; height: number } | null> {
  if (!isRecord(target) || typeof target.kind !== 'string') return null

  if (target.kind === 'html') {
    if (typeof target.html !== 'string' || !target.html.trim()) return null
    if (Buffer.byteLength(target.html, 'utf8') > GENUI_LIMITS.maxHtmlBytes) return null
    const width = clampDecisionDimension(target.width, 720, DECISION_RENDER_MAX_HTML_DIM)
    const height = clampDecisionDimension(target.height, 480, DECISION_RENDER_MAX_HTML_DIM)
    const document = wrapDecisionHtmlForCapture(target.html)
    return { document, width, height }
  }

  if (target.kind === 'artifact') {
    if (
      !port ||
      typeof target.artifactId !== 'string' ||
      !ARTIFACT_ID.test(target.artifactId) ||
      typeof target.version !== 'number' ||
      !Number.isSafeInteger(target.version) ||
      target.version < 1 ||
      typeof target.frame !== 'string' ||
      !target.frame.trim()
    ) {
      return null
    }
    let rawContent: unknown
    try {
      rawContent = await port.request('artifacts.read', {
        id: target.artifactId,
        version: target.version,
      })
    } catch {
      return null
    }
    if (!isRecord(rawContent)) return null
    const content = rawContent as unknown as ArtifactContent
    const rawFiles = Array.isArray(content.files) ? content.files : []
    const fileMap = new Map<string, ArtifactFileInfo>()
    for (const f of rawFiles) {
      if (isRecord(f) && typeof f.path === 'string' && artifactPathProblem(f.path) === null) {
        fileMap.set(f.path, f as unknown as ArtifactFileInfo)
      }
    }
    const files = new Set(fileMap.keys())
    const overview = await readCanvasOverview(
      port,
      target.artifactId,
      content,
      false,
      MAX_STRUCTURED_BYTES,
    ).catch(() => null)
    if (!overview || overview.kind !== 'canvas') return null
    const page = overview.pages.find(
      (p) => p.id === target.frame || p.file === target.frame || p.name === target.frame,
    )
    if (!page || !page.file || !files.has(page.file)) return null

    const byteCache = new Map<string, { type: string; bytes: Uint8Array } | null>()
    const fetchFile = async (
      filePath: string,
    ): Promise<{ type: string; bytes: Uint8Array } | null> => {
      if (byteCache.has(filePath)) return byteCache.get(filePath) ?? null
      if (!files.has(filePath)) return null
      try {
        const res = await port.request('artifacts.file', {
          id: target.artifactId,
          version: target.version,
          path: filePath,
        })
        const bytes = isRecord(res) ? toUint8Array(res.bytes) : null
        if (!bytes) {
          byteCache.set(filePath, null)
          return null
        }
        const type =
          isRecord(res) && typeof res.type === 'string' ? res.type : artifactFileType(filePath)
        const entry = { type, bytes }
        byteCache.set(filePath, entry)
        return entry
      } catch {
        byteCache.set(filePath, null)
        return null
      }
    }
    const readText = async (filePath: string): Promise<string | null> => {
      if (filePath === ARTIFACT_ENTRY && typeof content.html === 'string' && content.html !== '') {
        return content.html
      }
      const found = await fetchFile(filePath)
      return found
        ? new TextDecoder('utf-8', { fatal: false, ignoreBOM: true }).decode(found.bytes)
        : null
    }
    const readDataUrl = async (filePath: string): Promise<string | null> => {
      const info = fileMap.get(filePath)
      if (!info || info.size > ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES) return null
      const found = await fetchFile(filePath)
      return found ? encodeFileDataUrl(found.bytes, found.type) : null
    }

    const sourceText = await readText(page.file)
    if (sourceText === null) return null

    const width = clampDecisionDimension(page.width, 800, DECISION_RENDER_MAX_HTML_DIM)
    const maxAspectHeight = Math.min(
      Math.round(width * DECISION_RENDER_FRAME_ASPECT),
      DECISION_RENDER_MAX_ARTIFACT_HEIGHT,
    )
    const height = clampDecisionDimension(page.height, 600, maxAspectHeight)
    const document = await buildArtifactCaptureDocument({
      title: typeof content.title === 'string' ? content.title : 'Artifact',
      kind: 'canvas',
      path: page.file,
      sourceText,
      files,
      readText,
      readDataUrl,
      theme: 'light',
      locale: 'en',
    })
    return { document, width, height }
  }

  return null
}

/**
 * Serialized offscreen PNG render coordinator for `host:decision-render`.
 * Wire `renderTarget(callId, target)` into `live-desktop-calls.ts` (`case 'host:decision-render'`)
 * and forward GPUI `decisionRenderAnswer` replies into `answerRender(callId, payload)`.
 */
export class LiveDecisionRenderBridge {
  private readonly port?: HostRequester
  private readonly renderDocument?: LiveDecisionRenderBridgeOptions['renderDocument']
  private emitRequest?: LiveDecisionRenderBridgeOptions['emitRequest']
  private readonly timeoutMs: number
  private readonly pending = new Map<
    number,
    {
      resolve: (answer: DecisionRenderPngAnswer | null) => void
      timer: ReturnType<typeof setTimeout>
      cleanup?: () => void
    }
  >()
  private readonly activeControllers = new Set<AbortController>()
  private queue: Promise<unknown> = Promise.resolve()
  private closed = false

  constructor(options: LiveDecisionRenderBridgeOptions = {}) {
    this.port = options.port
    this.renderDocument = options.renderDocument
    this.emitRequest = options.emitRequest
    this.timeoutMs = Math.max(
      250,
      Math.min(60_000, Math.round(options.timeoutMs ?? DECISION_RENDER_DEFAULT_TIMEOUT_MS)),
    )
  }

  /** Binds the GPUI push emitter (`emit('review', 0, { event: 'decisionRenderRequest', ...req })`). */
  bindEmitter(emitRequest: (req: DecisionRenderDocumentRequest) => void): void {
    if (this.closed) return
    this.emitRequest = emitRequest
  }

  /** Detaches the GPUI push emitter and settles any in-flight renders cleanly to `null`. */
  unbindEmitter(): void {
    this.emitRequest = undefined
    if (!this.renderDocument) {
      for (const controller of [...this.activeControllers]) {
        controller.abort()
      }
    }
    for (const [callId, slot] of [...this.pending]) {
      this.pending.delete(callId)
      clearTimeout(slot.timer)
      slot.cleanup?.()
      slot.resolve(null)
    }
  }

  renderTarget(
    callId: number,
    target: DecisionRenderTarget,
  ): Promise<DecisionRenderPngAnswer | null> {
    if (this.closed || !Number.isSafeInteger(callId)) {
      return Promise.resolve(null)
    }
    const run = this.queue.then(() => this.runOne(callId, target))
    this.queue = run.catch(() => {})
    return run
  }

  answerRender(callId: number, raw: unknown): boolean {
    const slot = this.pending.get(callId)
    if (!slot) return false
    this.pending.delete(callId)
    clearTimeout(slot.timer)
    slot.cleanup?.()
    slot.resolve(validateRenderedPng(raw))
    return true
  }

  /** Convenience helper for wiring GPUI `{ action: 'decisionRenderAnswer', callId, ... }` into `live-services.ts`. */
  handleDecisionRenderAnswer(data: unknown): { ok: true; matched: boolean } {
    if (
      !isRecord(data) ||
      data.action !== 'decisionRenderAnswer' ||
      typeof data.callId !== 'number' ||
      !Number.isSafeInteger(data.callId)
    ) {
      return { ok: true, matched: false }
    }
    const matched = this.answerRender(data.callId, data)
    return { ok: true, matched }
  }

  close(): void {
    this.closed = true
    this.emitRequest = undefined
    for (const controller of [...this.activeControllers]) {
      controller.abort()
    }
    this.activeControllers.clear()
    for (const [callId, slot] of [...this.pending]) {
      this.pending.delete(callId)
      clearTimeout(slot.timer)
      slot.cleanup?.()
      slot.resolve(null)
    }
  }

  private async runOne(
    callId: number,
    target: DecisionRenderTarget,
  ): Promise<DecisionRenderPngAnswer | null> {
    if (this.closed) return null
    if (!this.renderDocument && !this.emitRequest) return null

    const controller = new AbortController()
    this.activeControllers.add(controller)
    const startedAt = Date.now()
    try {
      const prepared = await new Promise<{
        document: string
        width: number
        height: number
      } | null>((resolve) => {
        let done = false
        const finish = (
          value: { document: string; width: number; height: number } | null,
        ): void => {
          if (done) return
          done = true
          clearTimeout(prepTimer)
          controller.signal.removeEventListener('abort', onAbort)
          resolve(value)
        }
        const onAbort = (): void => finish(null)
        const prepTimer = setTimeout(() => finish(null), this.timeoutMs)
        controller.signal.addEventListener('abort', onAbort, { once: true })
        Promise.resolve()
          .then(() => prepareDecisionRenderTarget(target, this.port))
          .then(
            (value) => finish(value),
            () => finish(null),
          )
      })
      if (!prepared || this.closed || controller.signal.aborted) return null

      const remainingMs = Math.max(50, this.timeoutMs - (Date.now() - startedAt))
      const req: DecisionRenderDocumentRequest = {
        callId,
        document: prepared.document,
        width: prepared.width,
        height: prepared.height,
      }

      if (this.renderDocument) {
        const directRender = this.renderDocument
        return await new Promise<DecisionRenderPngAnswer | null>((resolve) => {
          let done = false
          const finish = (answer: DecisionRenderPngAnswer | null): void => {
            if (done) return
            done = true
            clearTimeout(timer)
            controller.signal.removeEventListener('abort', onAbort)
            resolve(answer)
          }
          const onAbort = (): void => finish(null)
          const timer = setTimeout(() => finish(null), remainingMs)
          controller.signal.addEventListener('abort', onAbort, { once: true })
          Promise.resolve()
            .then(() => directRender(req))
            .then(
              (raw) =>
                finish(this.closed || controller.signal.aborted ? null : validateRenderedPng(raw)),
              () => finish(null),
            )
        })
      }

      const emit = this.emitRequest
      if (!emit) return null

      return await new Promise<DecisionRenderPngAnswer | null>((resolve) => {
        const onAbort = (): void => {
          const slot = this.pending.get(callId)
          if (!slot) return
          this.pending.delete(callId)
          clearTimeout(slot.timer)
          slot.cleanup?.()
          slot.resolve(null)
        }
        const timer = setTimeout(() => {
          const slot = this.pending.get(callId)
          if (!slot) return
          this.pending.delete(callId)
          slot.cleanup?.()
          slot.resolve(null)
        }, remainingMs)
        controller.signal.addEventListener('abort', onAbort, { once: true })
        const cleanup = () => controller.signal.removeEventListener('abort', onAbort)
        this.pending.set(callId, { resolve, timer, cleanup })
        try {
          emit(req)
        } catch {
          const slot = this.pending.get(callId)
          if (slot) {
            this.pending.delete(callId)
            clearTimeout(slot.timer)
            slot.cleanup?.()
            slot.resolve(null)
          }
        }
      })
    } finally {
      this.activeControllers.delete(controller)
    }
  }
}
