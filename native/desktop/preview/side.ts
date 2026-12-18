// The host owns side-chat execution, history, cancellation and undo. Only
// the text, queue handles and route needed by the native pane leave the adapter.
import { isDeepStrictEqual } from 'node:util'
import { harnessOf, isAgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import type {
  AgentId,
  SessionView,
  SideChatEntry,
  SideChatQueuedItem,
  SideChatView,
} from '@shared/thread'
import type { HostRequester } from './replica'

export type SideRequest =
  | {
      v: 1
      op: 'sideask'
      id: number
      token: number
      question: string
      quote?: string
      agent?: string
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
  agentId?: AgentId
}

interface Answer extends Question {
  status: SideChatEntry['status']
  answer: string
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
const HISTORY = 50
const QUEUE = 20
const HISTORY_UNITS = 128 * 1024
const ANSWER_UNITS = 32_000

export function sideIdentifier(value: unknown): value is string {
  return (
    typeof value === 'string' && /^[\w.-]{1,256}$/.test(value) && redactLogText(value) === value
  )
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

function question(
  item: Pick<SideChatQueuedItem, 'id' | 'question' | 'quote' | 'agentId'>,
  ownAgent: SessionView['agentId'],
  live: boolean,
): Question | null {
  if (!sideIdentifier(item.id) || typeof item.question !== 'string') return null
  let agentId: AgentId | undefined
  if (item.agentId != null) {
    if (!isAllowedSideAgent(item.agentId, ownAgent, live)) return null
    if (live && item.agentId !== ownAgent) agentId = item.agentId
  }
  return {
    id: item.id,
    question: displayText(item.question, SIDE_TEXT),
    quote: typeof item.quote === 'string' ? displayText(item.quote, SIDE_TEXT) : null,
    ...(agentId !== undefined ? { agentId } : {}),
  }
}

function answer(
  item: SideChatEntry,
  ownAgent: SessionView['agentId'],
  live: boolean,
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
  const asked = question(item, ownAgent, live)
  if (!asked) return null
  const result: Answer = { ...asked, status, answer: displayText(item.answer, ANSWER_UNITS) }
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
  for (const item of side.entries.slice(-HISTORY).reverse()) {
    const entry = answer(item, session.agentId, live)
    if (!entry) continue
    remaining -=
      entry.id.length + entry.question.length + (entry.quote?.length ?? 0) + entry.answer.length
    if (remaining < 0) break
    entries.push(entry)
  }
  for (const item of side.queue?.slice(0, QUEUE) ?? []) {
    const pending = question(item, session.agentId, live)
    if (pending) queue.push(pending)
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
            const result = await port.request('sessions.sideAsk', {
              sessionId,
              question: request.question,
              ...(request.quote !== undefined ? { quote: request.quote } : {}),
              ...(agentId !== undefined ? { agentId } : {}),
            })
            if (result.outcome !== 'started' && result.outcome !== 'queued') return false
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
