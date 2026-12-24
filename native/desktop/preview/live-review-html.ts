// Isolated local desktop Tier-2 GenUI HTML window lifecycle and validation for ReviewService.
// Issues one-time random handles bound to (rowId, sessionId, anchor, entryId, digest) with strict
// TTL and capacity limits, emits the sandboxed parent-shell document only once on explicit local
// open, and strictly validates every returned window result before host RPC dispatch.
import { Buffer } from 'node:buffer'
import { randomBytes } from 'node:crypto'
import { platform } from 'node:process'
import {
  GENUI_KEY_PATTERN,
  GENUI_LIMITS,
  validateGenUiHtml,
  validateGenUiState,
  type GenUiState,
} from '@shared/genui'
import type { ThreadEntry } from '@shared/thread'
import { PreviewError } from './protocol'
import type { WireReview } from './review-entries'
import {
  buildGenUiWindow,
  parseGenUiWindowResult,
  type GenUiWindowResult,
} from './review-genui-window'

export type HtmlWindowTheme = 'dark' | 'light'
export type HtmlWindowLocale = 'zh' | 'en'
export type HtmlWindowDecision = 'save' | 'submit' | 'dismiss'

export interface GenUiHtmlWindowCodec {
  buildGenUiWindow: typeof buildGenUiWindow
  parseGenUiWindowResult: typeof parseGenUiWindowResult
}

export interface LiveReviewHtmlOptions {
  allowLocalHtmlWindow?: boolean
  ttlMs?: number
  maxHandles?: number
  now?: () => number
  codec?: GenUiHtmlWindowCodec
}

export interface ParsedOpenHtmlRequest {
  action: 'openHtml'
  anchor: string
  digest: string
  theme: HtmlWindowTheme
  locale: HtmlWindowLocale
}

export interface ParsedAnswerHtmlRequest {
  action: 'answerHtml'
  anchor: string
  digest: string
  handle: string
  result: Record<string, unknown>
}

export interface ParsedCancelHtmlRequest {
  action: 'cancelHtml'
  anchor: string
  digest: string
  handle: string
}

export type ParsedHtmlReviewRequest =
  ParsedOpenHtmlRequest | ParsedAnswerHtmlRequest | ParsedCancelHtmlRequest

export interface WireGenUiHtmlOpenResult {
  ok: true
  window: true
  anchor: string
  digest: string
  handle: string
  document: string
  bridgeToken: string
  readOnly?: true
}

export interface WireGenUiHtmlAnswerResult {
  ok: true
  anchor: string
  digest: string
  decision: HtmlWindowDecision
}

export interface WireGenUiHtmlCancelResult {
  ok: true
  cancelled: true
  anchor: string
  digest: string
}

export type ValidatedHtmlAnswer =
  | { kind: 'dismiss' }
  | { kind: 'save'; state: GenUiState }
  | {
      kind: 'submit'
      action: string
      label?: string
      summary?: string
      state: GenUiState
      payload?: GenUiState
    }

interface HtmlWindowHandle {
  handle: string
  rowId: number
  sessionId: string
  anchor: string
  entryId: string
  digest: string
  readOnly: boolean
  expiresAt: number
}

const OPEN_HTML_KEYS = new Set(['action', 'anchor', 'digest', 'theme', 'locale'])
const ANSWER_HTML_KEYS = new Set(['action', 'anchor', 'digest', 'handle', 'result'])
const CANCEL_HTML_KEYS = new Set(['action', 'anchor', 'digest', 'handle'])
const HEX_64_RE = /^[a-f0-9]{64}$/
const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype'])

export const DEFAULT_HTML_HANDLE_TTL_MS = 10 * 60 * 1000
export const DEFAULT_MAX_HTML_HANDLES = 8
export const MAX_WINDOW_DOCUMENT_BYTES = 1024 * 1024

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function parseHex64(value: unknown): string {
  if (typeof value !== 'string' || !HEX_64_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function assertAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

export function parseHtmlReviewRequest(
  data: Record<string, unknown>,
): ParsedHtmlReviewRequest | undefined {
  if (data.action === 'openHtml') {
    assertAllowedKeys(data, OPEN_HTML_KEYS)
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    if (data.theme !== 'dark' && data.theme !== 'light') {
      throw new PreviewError('invalid_request')
    }
    if (data.locale !== 'zh' && data.locale !== 'en') {
      throw new PreviewError('invalid_request')
    }
    return {
      action: 'openHtml',
      anchor,
      digest,
      theme: data.theme,
      locale: data.locale,
    }
  }

  if (data.action === 'answerHtml') {
    assertAllowedKeys(data, ANSWER_HTML_KEYS)
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    const handle = parseHex64(data.handle)
    if (!isRecord(data.result)) {
      throw new PreviewError('invalid_request')
    }
    return {
      action: 'answerHtml',
      anchor,
      digest,
      handle,
      result: data.result,
    }
  }

  if (data.action === 'cancelHtml') {
    assertAllowedKeys(data, CANCEL_HTML_KEYS)
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    const handle = parseHex64(data.handle)
    return {
      action: 'cancelHtml',
      anchor,
      digest,
      handle,
    }
  }

  return undefined
}

function verifyParsedWindowResult(parsed: GenUiWindowResult | null): ValidatedHtmlAnswer {
  if (!parsed || parsed.kind === 'cancel') {
    throw new PreviewError('invalid_request')
  }

  if (parsed.kind === 'dismiss') {
    return { kind: 'dismiss' }
  }

  if (parsed.kind === 'save') {
    const stateCheck = validateGenUiState(parsed.state)
    if (!stateCheck.ok) throw new PreviewError('invalid_request')
    return { kind: 'save', state: stateCheck.value }
  }

  if (parsed.kind === 'submit') {
    if (
      typeof parsed.action !== 'string' ||
      parsed.action.length === 0 ||
      parsed.action.length > 64 ||
      !GENUI_KEY_PATTERN.test(parsed.action) ||
      FORBIDDEN_KEYS.has(parsed.action)
    ) {
      throw new PreviewError('invalid_request')
    }
    const stateCheck = validateGenUiState(parsed.state)
    if (!stateCheck.ok) throw new PreviewError('invalid_request')

    let payload: GenUiState | undefined
    if (parsed.payload !== undefined) {
      const payloadCheck = validateGenUiState(parsed.payload)
      if (!payloadCheck.ok) throw new PreviewError('invalid_request')
      payload = payloadCheck.value
    }

    let label: string | undefined
    if (parsed.label !== undefined) {
      if (
        typeof parsed.label !== 'string' ||
        parsed.label.length === 0 ||
        parsed.label.length > GENUI_LIMITS.maxLabelChars
      ) {
        throw new PreviewError('invalid_request')
      }
      label = parsed.label
    }

    let summary: string | undefined
    if (parsed.summary !== undefined) {
      if (
        typeof parsed.summary !== 'string' ||
        parsed.summary.length === 0 ||
        parsed.summary.length > GENUI_LIMITS.maxSummaryChars
      ) {
        throw new PreviewError('invalid_request')
      }
      summary = parsed.summary
    }

    return {
      kind: 'submit',
      action: parsed.action,
      state: stateCheck.value,
      ...(label !== undefined ? { label } : {}),
      ...(summary !== undefined ? { summary } : {}),
      ...(payload !== undefined ? { payload } : {}),
    }
  }

  throw new PreviewError('invalid_request')
}

export class LiveReviewHtmlManager {
  private readonly allowLocalHtmlWindow: boolean
  private readonly ttlMs: number
  private readonly maxHandles: number
  private readonly now: () => number
  private readonly codec: GenUiHtmlWindowCodec
  private readonly handles = new Map<string, HtmlWindowHandle>()
  private closed = false

  constructor(options: LiveReviewHtmlOptions = {}) {
    this.allowLocalHtmlWindow = options.allowLocalHtmlWindow === true
    this.ttlMs =
      typeof options.ttlMs === 'number' && Number.isFinite(options.ttlMs) && options.ttlMs > 0
        ? Math.trunc(options.ttlMs)
        : DEFAULT_HTML_HANDLE_TTL_MS
    this.maxHandles =
      typeof options.maxHandles === 'number' &&
      Number.isInteger(options.maxHandles) &&
      options.maxHandles > 0
        ? options.maxHandles
        : DEFAULT_MAX_HTML_HANDLES
    this.now = options.now ?? (() => Date.now())
    this.codec = options.codec ?? { buildGenUiWindow, parseGenUiWindowResult }
  }

  isAllowed(): boolean {
    return this.allowLocalHtmlWindow
  }

  activeHandleCount(): number {
    this.pruneExpired()
    return this.handles.size
  }

  close(): void {
    this.closed = true
    this.handles.clear()
  }

  open(args: {
    rowId: number
    sessionId: string
    anchor: string
    entryId: string
    entry: ThreadEntry
    projected: WireReview
    req: ParsedOpenHtmlRequest
  }): WireGenUiHtmlOpenResult {
    if (this.closed) throw new PreviewError('request_failed')
    if (!this.allowLocalHtmlWindow) throw new PreviewError('operation_restricted')

    const { rowId, sessionId, anchor, entryId, entry, projected, req } = args
    if (projected.digest !== req.digest) {
      throw new PreviewError('conflict')
    }
    if (entry.kind !== 'genui' || entry.mode !== 'html') {
      throw new PreviewError('operation_restricted')
    }
    const isInteractive = entry.status === 'waiting' || entry.status === 'active'
    const isSettledReadOnly = entry.status === 'submitted' || entry.status === 'dismissed'
    if (!isInteractive && !isSettledReadOnly) {
      throw new PreviewError('operation_restricted')
    }

    const htmlCheck = validateGenUiHtml(entry.html)
    if (!htmlCheck.ok) {
      throw new PreviewError('operation_restricted')
    }
    const rawState = isRecord(entry.state) ? entry.state : {}
    const stateCheck = validateGenUiState(rawState)
    if (!stateCheck.ok) {
      throw new PreviewError('operation_restricted')
    }

    this.pruneExpired()
    const priorKeys = this.findSameCardHandles(rowId, sessionId, entryId)
    if (priorKeys.length === 0 && this.handles.size >= this.maxHandles) {
      throw new PreviewError('operation_restricted')
    }

    let built: { document: string; bridgeToken: string }
    try {
      built = this.codec.buildGenUiWindow({
        html: htmlCheck.value,
        state: stateCheck.value,
        ...(platform === 'win32' ? { inline: true } : {}),
        theme: req.theme,
        locale: req.locale,
        ...(isSettledReadOnly ? { readOnly: true } : {}),
      })
    } catch (error: unknown) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }

    if (
      !isRecord(built) ||
      typeof built.document !== 'string' ||
      built.document.length === 0 ||
      Buffer.byteLength(built.document, 'utf8') > MAX_WINDOW_DOCUMENT_BYTES ||
      typeof built.bridgeToken !== 'string' ||
      !HEX_64_RE.test(built.bridgeToken)
    ) {
      throw new PreviewError('request_failed')
    }

    for (const key of priorKeys) {
      this.handles.delete(key)
    }

    const handle = this.allocateHandle(built.bridgeToken)
    this.handles.set(handle, {
      handle,
      rowId,
      sessionId,
      anchor,
      entryId,
      digest: req.digest,
      readOnly: isSettledReadOnly,
      expiresAt: this.now() + this.ttlMs,
    })

    return {
      ok: true,
      window: true,
      anchor,
      digest: req.digest,
      handle,
      document: built.document,
      bridgeToken: built.bridgeToken,
      ...(isSettledReadOnly ? { readOnly: true } : {}),
    }
  }

  consumeForAnswer(args: {
    rowId: number
    sessionId: string
    anchor: string
    entryId: string
    entry: ThreadEntry
    projected: WireReview
    req: ParsedAnswerHtmlRequest
  }): ValidatedHtmlAnswer {
    if (this.closed) throw new PreviewError('request_failed')
    if (!this.allowLocalHtmlWindow) throw new PreviewError('operation_restricted')

    const { rowId, sessionId, anchor, entryId, entry, projected, req } = args

    let parsed: GenUiWindowResult | null
    try {
      parsed = this.codec.parseGenUiWindowResult(req.result)
    } catch {
      throw new PreviewError('invalid_request')
    }
    const verified = verifyParsedWindowResult(parsed)

    if (projected.digest !== req.digest) {
      throw new PreviewError('conflict')
    }
    if (entry.kind !== 'genui' || entry.mode !== 'html') {
      throw new PreviewError('operation_restricted')
    }
    if (entry.status !== 'waiting' && entry.status !== 'active') {
      throw new PreviewError('operation_restricted')
    }

    this.pruneExpired()
    const record = this.handles.get(req.handle)
    if (record?.readOnly) {
      throw new PreviewError('operation_restricted')
    }
    if (
      !record ||
      record.rowId !== rowId ||
      record.sessionId !== sessionId ||
      record.anchor !== anchor ||
      record.entryId !== entryId ||
      record.digest !== req.digest
    ) {
      throw new PreviewError('conflict')
    }

    // Consume synchronously before any async host RPC so every handle is strictly one-time use.
    this.handles.delete(req.handle)
    return verified
  }

  cancel(args: { rowId: number; req: ParsedCancelHtmlRequest }): WireGenUiHtmlCancelResult {
    if (this.closed) throw new PreviewError('request_failed')
    if (!this.allowLocalHtmlWindow) throw new PreviewError('operation_restricted')

    const { rowId, req } = args
    this.pruneExpired()
    const record = this.handles.get(req.handle)
    if (record) {
      if (record.rowId !== rowId || record.anchor !== req.anchor || record.digest !== req.digest) {
        throw new PreviewError('conflict')
      }
      this.handles.delete(req.handle)
    }

    return {
      ok: true,
      cancelled: true,
      anchor: req.anchor,
      digest: req.digest,
    }
  }

  private pruneExpired(): void {
    const current = this.now()
    for (const [key, record] of this.handles.entries()) {
      if (record.expiresAt <= current) {
        this.handles.delete(key)
      }
    }
  }

  private findSameCardHandles(rowId: number, sessionId: string, entryId: string): string[] {
    const matches: string[] = []
    for (const [key, record] of this.handles.entries()) {
      if (record.rowId === rowId && record.sessionId === sessionId && record.entryId === entryId) {
        matches.push(key)
      }
    }
    return matches
  }

  private allocateHandle(bridgeToken: string): string {
    for (let attempt = 0; attempt < 8; attempt++) {
      const candidate = randomBytes(32).toString('hex')
      if (candidate !== bridgeToken && !this.handles.has(candidate)) {
        return candidate
      }
    }
    throw new PreviewError('request_failed')
  }
}
