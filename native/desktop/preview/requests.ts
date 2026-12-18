// A request page belongs to the right pane, independent of the streamed thread
// and its pagination cursor. Live requests have no raw-record operation.
import { createHash } from 'node:crypto'
import { redactLogText } from '@shared/log/process-log'
import {
  REQUESTS_PAGE,
  type ModelRequest,
  type ModelRequestsPage,
  type RequestPart,
} from '@shared/model-requests'

const preview = (text: string) => Array.from(redactLogText(text)).slice(0, 240).join('')

function parts(items: RequestPart[], prompt: string) {
  return items.map((part) => ({
    label: preview(part.label),
    count: part.count ?? 1,
    error: part.error === true,
    // Only display the user-visible excerpt, never the injected session context
    // or a free-form error containing paths or agent internals.
    preview: part.error ? '' : part.label === 'session/prompt' ? prompt : preview(part.preview),
  }))
}

function row(request: ModelRequest, prompt: string) {
  const { sentAt, endedAt, tokens } = request
  return {
    id: request.id,
    prompt,
    sentAt,
    elapsed: sentAt !== null && endedAt !== null ? Math.max(0, endedAt - sentAt) : null,
    status: request.status,
    stop: request.stop === null ? null : preview(request.stop),
    records: request.records,
    tools: request.actions.reduce(
      (sum, action) =>
        sum + (action.kind === 'thinking' || action.kind === 'reply' ? 0 : action.count),
      0,
    ),
    tokens: {
      input: tokens.input,
      cacheRead: tokens.cacheRead,
      cacheWrite: tokens.cacheWrite,
      output: tokens.output,
      reasoning: tokens.reasoning,
    },
    sent: parts(request.sent, prompt),
    received: parts(request.received, prompt),
  }
}

/** ACP stores one request per turn. Never transfer raw JSON-RPC records, locators,
 * unbounded client-supplied ids, or a second copy of all prior turns on every event. */
export function requestsPage(page: ModelRequestsPage | null) {
  if (!page || page.source !== 'acp') return null
  const rows = page.turns.slice(-REQUESTS_PAGE).flatMap((turn) => {
    const request = turn.requests[0]
    if (!request || turn.requests.length !== 1 || !/^turn-\d+$/.test(request.id)) {
      throw new Error('Invalid ACP turn')
    }
    return row(request, preview(turn.prompt))
  })
  return { rows, more: page.before !== null || page.turns.length > REQUESTS_PAGE }
}

export type WireRequestsPage = ReturnType<typeof requestsPage>

function count(value: number): number {
  if (!Number.isSafeInteger(value) || value < 0) throw new Error('Invalid request count')
  return value
}

// Provider files can contain API arguments, injected instructions, environment
// variables and secrets even in the first line of a "preview". Only count kinds.
function liveParts(items: RequestPart[]) {
  const kinds = new Set(['prompt', 'tool-result', 'attachment', 'thinking', 'text', 'tool-call'])
  const groups = new Map<
    string,
    { label: string; count: number; error: boolean; preview: string }
  >()
  for (const part of items) {
    const label = kinds.has(part.kind) ? part.kind : 'other'
    const error = part.error === true
    const key = error ? label + '-error' : label
    const group = groups.get(key) ?? { label, count: 0, error, preview: '' }
    group.count = count(group.count + count(part.count ?? 1))
    groups.set(key, group)
  }
  return [...groups.values()]
}

function liveRow(request: ModelRequest) {
  const { tokens, status, sentAt, endedAt } = request
  if (status !== 'done' && status !== 'running' && status !== 'failed') {
    throw new Error('Invalid request status')
  }
  const id = createHash('sha256')
    .update(JSON.stringify([request.turnId, request.id]))
    .digest('hex')
    .slice(0, 32)
  const optional = (value: number | null) => (value === null ? null : count(value))
  return {
    id,
    prompt: request.model && /^[\w.-]{1,80}$/.test(request.model) ? preview(request.model) : '',
    sentAt: optional(sentAt),
    elapsed: sentAt !== null && endedAt !== null ? Math.max(0, count(endedAt) - sentAt) : null,
    status,
    stop: null,
    records: count(request.records),
    tools: request.actions.reduce(
      (sum, action) =>
        action.kind === 'thinking' || action.kind === 'reply'
          ? sum
          : count(sum + count(action.count)),
      0,
    ),
    tokens: {
      input: optional(tokens.input),
      cacheRead: optional(tokens.cacheRead),
      cacheWrite: optional(tokens.cacheWrite),
      output: optional(tokens.output),
      reasoning: optional(tokens.reasoning),
    },
    sent: liveParts(request.sent),
    received: liveParts(request.received),
  }
}

export function liveRequestsPage(page: ModelRequestsPage | null): WireRequestsPage {
  if (!page) return null
  const rows: ReturnType<typeof liveRow>[] = []
  for (let i = page.turns.length - 1; i >= 0; i--) {
    const requests = page.turns[i]!.requests
    for (let j = requests.length - 1; j >= 0; j--) {
      if (rows.length === REQUESTS_PAGE) return { rows: rows.reverse(), more: true }
      rows.push(liveRow(requests[j]!))
    }
  }
  return { rows: rows.reverse(), more: page.before !== null }
}
