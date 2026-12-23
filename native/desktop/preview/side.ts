// The host owns side-chat execution, history, cancellation and undo. Only
// the text, queue handles and route needed by the native pane leave the adapter.
import { Buffer } from 'node:buffer'
import { isDeepStrictEqual } from 'node:util'
import type { SideChatImageInput } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import {
  IMAGE_BYTES,
  MODEL_IMAGE_TYPES,
  PROMPT_BYTES,
  SIDE_IMAGE_LIMIT,
  THUMB_CHARS,
} from '@shared/attachments'
import { redactLogText } from '@shared/log/process-log'
import type {
  AgentId,
  SessionView,
  SideChatEntry,
  SideChatImage,
  SideChatQueuedItem,
  SideChatSteer,
  SideChatView,
} from '@shared/thread'
import type { HostRequester } from './replica'

export { SIDE_IMAGE_LIMIT }

export type WireSideImageInput = SideChatImageInput

export interface WireSideImage {
  id: string
  name: string
  mimeType: string
  size: number
  thumb: string | null
  blob: string
}

export interface WireSideSteer {
  id: string
  question: string
  quote: string | null
  images?: WireSideImage[]
}

export type SideRequest =
  | {
      v: 1
      op: 'sideask'
      id: number
      token: number
      question: string
      quote?: string
      images?: WireSideImageInput[]
      agent?: string
      model?: string
      effort?: string
      fast?: boolean
      mode?: 'queue' | 'steer'
    }
  | { v: 1; op: 'sideclear'; id: number; token: number; undo: boolean }
  | { v: 1; op: 'sidestop'; id: number; token: number }
  | { v: 1; op: 'sideunqueue'; id: number; token: number; entry: string }

export function isSideOp(op: unknown): op is SideRequest['op'] {
  return op === 'sideask' || op === 'sideclear' || op === 'sidestop' || op === 'sideunqueue'
}

interface Question {
  id: string
  question: string
  quote: string | null
  images?: WireSideImage[]
  agentId?: AgentId
  model?: string
  effort?: string
  fast?: boolean
}

interface Answer extends Question {
  status: SideChatEntry['status']
  answer: string
  steers?: WireSideSteer[]
  elapsedMs?: number
  sawFork?: true
}

export interface WireSideChat {
  route: SideChatView['route']
  answerAgent?: AgentId
  canSteer?: true
  entries: Answer[]
  queue: Question[]
  omitted: number
}

// Match the host's 50-entry history and 20-item queue. Bound history independently
// so an answer can never displace a pending question or truncate its editable draft.
export const SIDE_TEXT = 16_000
export const MAX_SIDE_MODEL = 256
export const MAX_SIDE_EFFORT = 64
const MAX_SIDE_IMAGE_NAME = 256
const MAX_SIDE_IMAGE_BASE64 = Math.ceil((IMAGE_BYTES * 4) / 3) + 4
const MAX_WIRE_THUMB_BUDGET = 2 * 1024 * 1024
const SIDE_BLOB_HASH_RE = /^[0-9a-f]{64}$/
const SIDE_THUMB_URL_RE = /^data:image\/(webp|png|jpeg);base64,[A-Za-z0-9+/]+={0,2}$/
const BASE64_RE = /^[A-Za-z0-9+/]+={0,2}$/
const SIDE_IMAGE_INPUT_KEYS = new Set(['mimeType', 'data', 'blob', 'name', 'thumb'])
const HISTORY = 50
const QUEUE = 20
const HISTORY_UNITS = 128 * 1024
const ANSWER_UNITS = 32_000

export function parseSideImageInputs(
  value: unknown,
):
  { ok: true; images: WireSideImageInput[]; dataBytes: number } | { ok: false; tooLarge: boolean } {
  if (value === undefined) return { ok: true, images: [], dataBytes: 0 }
  if (!Array.isArray(value) || value.length > SIDE_IMAGE_LIMIT) {
    return { ok: false, tooLarge: false }
  }
  const images: WireSideImageInput[] = []
  let dataBytes = 0
  for (const item of value) {
    if (typeof item !== 'object' || item === null || Array.isArray(item)) {
      return { ok: false, tooLarge: false }
    }
    const rec = item as Record<string, unknown>
    for (const key of Object.keys(rec)) {
      if (!SIDE_IMAGE_INPUT_KEYS.has(key)) return { ok: false, tooLarge: false }
    }
    if (typeof rec.mimeType !== 'string') return { ok: false, tooLarge: false }
    const mimeType = rec.mimeType.trim().toLowerCase()
    if (!MODEL_IMAGE_TYPES.includes(mimeType)) return { ok: false, tooLarge: false }
    let name: string | undefined
    if (rec.name !== undefined) {
      if (
        typeof rec.name !== 'string' ||
        rec.name.length > MAX_SIDE_IMAGE_NAME ||
        /[\p{Cc}\ud800-\udfff]/u.test(rec.name)
      ) {
        return { ok: false, tooLarge: false }
      }
      const trimmed = rec.name.trim()
      if (trimmed.length > 0) name = trimmed
    }
    let thumb: string | null | undefined
    if (rec.thumb !== undefined) {
      if (rec.thumb === null) {
        thumb = null
      } else if (
        typeof rec.thumb === 'string' &&
        rec.thumb.length <= THUMB_CHARS &&
        SIDE_THUMB_URL_RE.test(rec.thumb)
      ) {
        thumb = rec.thumb
      } else {
        return { ok: false, tooLarge: false }
      }
    }
    const hasData = rec.data !== undefined
    const hasBlob = rec.blob !== undefined
    if (hasData === hasBlob) return { ok: false, tooLarge: false }
    if (hasData) {
      const data = rec.data
      if (typeof data !== 'string' || data.length === 0 || !BASE64_RE.test(data)) {
        return { ok: false, tooLarge: false }
      }
      const padding = data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0
      const decodedBytes = Math.floor((data.length * 3) / 4) - padding
      if (data.length > MAX_SIDE_IMAGE_BASE64 || decodedBytes <= 0 || decodedBytes > IMAGE_BYTES) {
        return { ok: false, tooLarge: true }
      }
      dataBytes += data.length
      images.push({
        mimeType,
        data,
        ...(name !== undefined ? { name } : {}),
        ...(thumb !== undefined ? { thumb } : {}),
      })
    } else {
      const blob = rec.blob
      if (typeof blob !== 'string' || !SIDE_BLOB_HASH_RE.test(blob)) {
        return { ok: false, tooLarge: false }
      }
      images.push({
        blob,
        mimeType,
        ...(name !== undefined ? { name } : {}),
        ...(thumb !== undefined ? { thumb } : {}),
      })
    }
  }
  return { ok: true, images, dataBytes }
}

export function sideAskExceedsPromptBytes(
  question: string,
  quote: string | undefined,
  imageDataBytes: number,
): boolean {
  const textBytes =
    Buffer.byteLength(question, 'utf8') + (quote ? Buffer.byteLength(quote, 'utf8') : 0)
  return textBytes + imageDataBytes > PROMPT_BYTES
}

export function sideIdentifier(value: unknown): value is string {
  return (
    typeof value === 'string' && /^[\w.-]{1,256}$/.test(value) && redactLogText(value) === value
  )
}

export function validSideOverrideText(value: unknown, max: number): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= max &&
    value === value.trim() &&
    !/[\p{Cc}\ud800-\udfff]/u.test(value)
  )
}

export function validSideAskMode(value: unknown): value is 'queue' | 'steer' {
  return value === 'queue' || value === 'steer'
}

function displayText(value: string, max: number): string {
  // A partial streaming string can end in a lone surrogate, invalid in Rust JSON.
  const safe = redactLogText(value).replace(/[\ud800-\udfff]/gu, '\uFFFD')
  if (safe.length <= max) return safe
  return safe.slice(0, max - 1).replace(/[\ud800-\udbff]$/, '') + '…'
}

function isAllowedSideAgent(
  value: unknown,
  ownAgent: SessionView['agentId'],
  live: boolean,
): value is AgentId {
  if (!live) return value === ownAgent
  return typeof value === 'string' && isAgentId(value) && harnessOf(value) !== 'fake-agent'
}

function projectSideImages(
  raw: readonly SideChatImage[] | undefined,
  thumbBudget: { remaining: number },
): WireSideImage[] | undefined {
  if (!Array.isArray(raw) || raw.length === 0) return undefined
  const out: WireSideImage[] = []
  for (const item of raw) {
    if (out.length >= SIDE_IMAGE_LIMIT) break
    if (
      !item ||
      typeof item !== 'object' ||
      !sideIdentifier(item.id) ||
      typeof item.name !== 'string' ||
      typeof item.mimeType !== 'string' ||
      !MODEL_IMAGE_TYPES.includes(item.mimeType.toLowerCase()) ||
      typeof item.size !== 'number' ||
      !Number.isFinite(item.size) ||
      item.size < 0 ||
      typeof item.blob !== 'string' ||
      !SIDE_BLOB_HASH_RE.test(item.blob)
    ) {
      continue
    }
    let thumb: string | null = null
    if (
      typeof item.thumb === 'string' &&
      item.thumb.length <= THUMB_CHARS &&
      SIDE_THUMB_URL_RE.test(item.thumb) &&
      item.thumb.length <= thumbBudget.remaining
    ) {
      thumb = item.thumb
      thumbBudget.remaining -= item.thumb.length
    }
    out.push({
      id: item.id,
      name: displayText(item.name, MAX_SIDE_IMAGE_NAME) || 'Image',
      mimeType: item.mimeType.toLowerCase(),
      size: Math.floor(item.size),
      thumb,
      blob: item.blob,
    })
  }
  return out.length > 0 ? out : undefined
}

function projectSideSteers(
  raw: readonly SideChatSteer[] | undefined,
  thumbBudget: { remaining: number },
): WireSideSteer[] | undefined {
  if (!Array.isArray(raw) || raw.length === 0) return undefined
  const out: WireSideSteer[] = []
  for (const steer of raw.slice(0, QUEUE)) {
    if (!steer || typeof steer !== 'object' || !sideIdentifier(steer.id)) continue
    if (typeof steer.question !== 'string') continue
    const images = projectSideImages(steer.images, thumbBudget)
    out.push({
      id: steer.id,
      question: displayText(steer.question, SIDE_TEXT),
      quote: typeof steer.quote === 'string' ? displayText(steer.quote, SIDE_TEXT) : null,
      ...(images !== undefined ? { images } : {}),
    })
  }
  return out.length > 0 ? out : undefined
}

function question(
  item: Pick<
    SideChatQueuedItem,
    'id' | 'question' | 'quote' | 'images' | 'agentId' | 'model' | 'effort' | 'fast'
  >,
  ownAgent: SessionView['agentId'],
  live: boolean,
  thumbBudget: { remaining: number },
): Question | null {
  if (!sideIdentifier(item.id) || typeof item.question !== 'string') return null
  let agentId: AgentId | undefined
  if (item.agentId != null) {
    if (!isAllowedSideAgent(item.agentId, ownAgent, live)) return null
    if (live && item.agentId !== ownAgent) agentId = item.agentId
  }
  const model =
    typeof item.model === 'string' && item.model.trim()
      ? displayText(item.model.trim(), MAX_SIDE_MODEL)
      : undefined
  const effort =
    typeof item.effort === 'string' && item.effort.trim()
      ? displayText(item.effort.trim(), MAX_SIDE_EFFORT)
      : undefined
  const fast = typeof item.fast === 'boolean' ? item.fast : undefined
  const images = projectSideImages(item.images, thumbBudget)
  return {
    id: item.id,
    question: displayText(item.question, SIDE_TEXT),
    quote: typeof item.quote === 'string' ? displayText(item.quote, SIDE_TEXT) : null,
    ...(images !== undefined ? { images } : {}),
    ...(agentId !== undefined ? { agentId } : {}),
    ...(model !== undefined ? { model } : {}),
    ...(effort !== undefined ? { effort } : {}),
    ...(fast !== undefined ? { fast } : {}),
  }
}

function answer(
  item: SideChatEntry,
  ownAgent: SessionView['agentId'],
  live: boolean,
  thumbBudget: { remaining: number },
): Answer | null {
  const { status } = item
  if (
    !isAllowedSideAgent(item.agentId, ownAgent, live) ||
    (status !== 'answering' &&
      status !== 'answered' &&
      status !== 'stopped' &&
      status !== 'failed') ||
    typeof item.answer !== 'string'
  )
    return null
  const asked = question(item, ownAgent, live, thumbBudget)
  if (!asked) return null
  const steers = projectSideSteers(item.steers, thumbBudget)
  const result: Answer = {
    ...asked,
    status,
    answer: displayText(item.answer, ANSWER_UNITS),
    ...(steers !== undefined ? { steers } : {}),
  }
  const { askedAt, answeredAt, saw } = item
  if (
    Number.isSafeInteger(askedAt) &&
    askedAt > 0 &&
    answeredAt !== null &&
    Number.isSafeInteger(answeredAt) &&
    answeredAt >= askedAt
  ) {
    result.elapsedMs = answeredAt - askedAt
  }
  if (saw?.source === 'fork' && saw.compacted === 0) result.sawFork = true
  return result
}

export function canReadSession(session: SessionView, live: boolean): boolean {
  return live
    ? session.origin === 'user' &&
        isAgentId(session.agentId) &&
        harnessOf(session.agentId) !== 'fake-agent'
    : session.agentId === 'fake-agent' && session.origin !== 'subagent'
}

function sideOf(session: SessionView, live: boolean): SideChatView | undefined {
  return canReadSession(session, live) ? session.sideChat : undefined
}

function routeOf(side: SideChatView | undefined, live: boolean): WireSideChat['route'] {
  if (side?.route === 'fork' || side?.route === 'hidden') return side.route
  if (live && (side?.route === 'codex' || side?.route === 'claude')) return side.route
  return 'none'
}

export function displaySideChat(session: SessionView, live = false): WireSideChat {
  const side = sideOf(session, live)
  const route = routeOf(side, live)
  const entries: Answer[] = []
  const queue: Question[] = []
  if (!side) return { route, entries, queue, omitted: 0 }
  let remaining = HISTORY_UNITS
  const thumbBudget = { remaining: MAX_WIRE_THUMB_BUDGET }
  for (const item of side.queue?.slice(0, QUEUE) ?? []) {
    const pending = question(item, session.agentId, live, thumbBudget)
    if (pending) queue.push(pending)
  }
  for (const item of side.entries.slice(-HISTORY).reverse()) {
    const entry = answer(item, session.agentId, live, thumbBudget)
    if (!entry) continue
    remaining -=
      entry.id.length + entry.question.length + (entry.quote?.length ?? 0) + entry.answer.length
    if (remaining < 0) break
    entries.push(entry)
  }
  const omitted = side.entries.length - entries.length + (side.queue?.length ?? 0) - queue.length
  const answerAgent =
    live && side.answerAgent != null && isAllowedSideAgent(side.answerAgent, session.agentId, true)
      ? side.answerAgent
      : undefined
  const canSteer = live && side.canSteer === true
  return {
    route,
    ...(answerAgent !== undefined ? { answerAgent } : {}),
    ...(canSteer ? { canSteer: true as const } : {}),
    entries: entries.reverse(),
    queue,
    omitted,
  }
}

// Owned by one replica generation. Independent of the main prompt/permission queue,
// but side operations themselves must run in order (notably clear followed by undo).
export class SideChannel {
  constructor(private readonly live = false) {}

  private source: SideChatView | undefined
  private last: WireSideChat | undefined
  private tail: Promise<void> = Promise.resolve()
  private readonly pending = new Set<number>()
  private canUndo = false

  changed(session: SessionView, hasMessages: boolean): WireSideChat | null {
    const source = hasMessages ? sideOf(session, this.live) : undefined
    if (source === this.source) return null
    this.source = source
    const next = source
      ? displaySideChat(session, this.live)
      : { route: 'none' as const, entries: [], queue: [], omitted: 0 }
    if (isDeepStrictEqual(this.last, next)) return null
    this.last = next
    return next
  }

  private async resolveAllowedSideAgent(
    port: HostRequester,
    sessionId: string,
    ownAgentId: SessionView['agentId'],
    requested: string,
    session: () => SessionView | undefined,
    current: () => boolean,
  ): Promise<AgentId | null> {
    if (!isAllowedSideAgent(requested, ownAgentId, true) || requested === ownAgentId) return null
    const response = await port.request('sessions.sideAgents', { sessionId })
    if (!current() || session()?.id !== sessionId) return null
    if (!response || !Array.isArray(response.agents)) return null
    const matches = response.agents.filter(
      (candidate) =>
        candidate != null &&
        typeof candidate === 'object' &&
        isAllowedSideAgent(candidate.agentId, ownAgentId, true) &&
        candidate.agentId !== ownAgentId &&
        candidate.agentId === requested,
    )
    return matches.length === 1 ? matches[0]!.agentId : null
  }

  async dispatch(
    port: HostRequester,
    request: SideRequest,
    session: () => SessionView | undefined,
    current: () => boolean,
  ): Promise<boolean | null> {
    if (this.pending.has(request.token)) return null
    // At most one active question and the host's full pending queue.
    if (this.pending.size >= 1 + QUEUE) return false
    this.pending.add(request.token)
    const run = this.tail
      .then(async () => {
        const view = current() ? session() : undefined
        if (!view) return false
        const chat = sideOf(view, this.live)
        if (!chat) return false
        const route = routeOf(chat, this.live)
        if (!this.live && route === 'none') return false
        const sessionId = view.id
        switch (request.op) {
          case 'sideask': {
            let agentId: AgentId | undefined
            if (!this.live) {
              if (request.agent !== undefined) return false
              if (chat.answerAgent != null && chat.answerAgent !== view.agentId) return false
            } else if (request.agent !== undefined) {
              if (request.agent === view.agentId) {
                if (route === 'none') return false
              } else {
                const resolved = await this.resolveAllowedSideAgent(
                  port,
                  sessionId,
                  view.agentId,
                  request.agent,
                  session,
                  current,
                )
                if (!resolved) return false
                agentId = resolved
              }
            } else if (route === 'none') {
              if (!chat.answerAgent) return false
              const resolved = await this.resolveAllowedSideAgent(
                port,
                sessionId,
                view.agentId,
                chat.answerAgent,
                session,
                current,
              )
              if (!resolved) return false
              agentId = resolved
            } else if (chat.answerAgent != null && chat.answerAgent !== view.agentId) {
              return false
            }
            let model: string | undefined
            if (request.model !== undefined) {
              if (!validSideOverrideText(request.model, MAX_SIDE_MODEL)) return false
              model = request.model
            }
            let effort: string | undefined
            if (request.effort !== undefined) {
              if (!validSideOverrideText(request.effort, MAX_SIDE_EFFORT)) return false
              effort = request.effort
            }
            let fast: boolean | undefined
            if (request.fast !== undefined) {
              if (typeof request.fast !== 'boolean') return false
              fast = request.fast
            }
            let mode: 'queue' | 'steer' | undefined
            if (request.mode !== undefined) {
              if (!validSideAskMode(request.mode)) return false
              mode = request.mode
            }
            const parsedImages = parseSideImageInputs(request.images)
            if (!parsedImages.ok) return false
            if (!request.question.trim() && parsedImages.images.length === 0) {
              return false
            }
            if (
              sideAskExceedsPromptBytes(request.question, request.quote, parsedImages.dataBytes)
            ) {
              return false
            }
            const result = await port.request('sessions.sideAsk', {
              sessionId,
              question: request.question,
              ...(request.quote !== undefined ? { quote: request.quote } : {}),
              ...(parsedImages.images.length > 0 ? { images: parsedImages.images } : {}),
              ...(agentId !== undefined ? { agentId } : {}),
              ...(model !== undefined ? { model } : {}),
              ...(effort !== undefined ? { effort } : {}),
              ...(fast !== undefined ? { fast } : {}),
              ...(mode !== undefined ? { mode } : {}),
            })
            if (
              result.outcome !== 'started' &&
              result.outcome !== 'queued' &&
              result.outcome !== 'steered'
            ) {
              return false
            }
            this.canUndo = false
            return true
          }
          case 'sideunqueue': {
            if (!this.last?.queue.some((item) => item.id === request.entry)) return false
            const result = await port.request('sessions.sideUnqueue', {
              sessionId,
              itemId: request.entry,
            })
            return result.removed === true
          }
          case 'sidestop':
            if (!chat.queue?.length && !chat.entries.some((item) => item.status === 'answering'))
              return false
            await port.request('sessions.sideStop', { sessionId })
            return true
          case 'sideclear':
            if (request.undo ? !this.canUndo : !chat.entries.length && !chat.queue?.length)
              return false
            await port.request('sessions.sideClear', { sessionId, undo: request.undo })
            this.canUndo = !request.undo && chat.entries.length > 0
            return true
        }
      })
      .catch(() => false)
    this.tail = run.then(() => undefined)
    const ok = await run
    this.pending.delete(request.token)
    return current() ? ok : null
  }
}
