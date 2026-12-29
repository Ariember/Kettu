// A request page belongs to the right pane, independent of the streamed thread
// and its pagination cursor. Live requests have no raw-record operation.
import { createHash } from 'node:crypto'
import { redactLogText } from '@shared/log/process-log'
import {
  REQUESTS_PAGE,
  type ModelRequest,
  type ModelRequestsPage,
  type ModelRequestsOverview,
  type RequestTokens,
  type RequestTurn,
  type RequestsSource,
  type RequestActionKind,
  type RequestPart,
} from '@shared/model-requests'

import type { HostRequester } from './replica'

export function promptPrefix(text: string): string {
  return text
    .slice(0, 400)
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 160)
    .replace(/[\ud800-\udbff]$/u, '')
}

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

export type WireRequestsPage =
  ReturnType<typeof requestsPage> | Awaited<ReturnType<LiveRequestPages['read']>>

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

const sources = new Set<RequestsSource>([
  'claude',
  'codex',
  'opencode',
  'cline',
  'antigravity',
  'pi',
  'omp',
  'acp',
])
const actionKinds = new Set<RequestActionKind>([
  'thinking',
  'read',
  'search',
  'edit',
  'run',
  'web',
  'agent',
  'reply',
  'tool',
])

// Never pass a free-form provider action label or its arguments through to the client.
const knownTools = new Set([
  'manage_task',
  'update_steps',
  'update_plan',
  'set_plan',
  'list_dir',
  'read_file',
  'view_file',
  'write_to_file',
  'replace_file_content',
  'run_command',
  'exec_command',
  'write_stdin',
  'grep_search',
  'find_by_name',
  'apply_patch',
  'spawn_agent',
  'send_message',
  'Read',
  'Write',
  'Edit',
  'Bash',
  'Grep',
  'Glob',
  'Task',
  'Agent',
])

function actionSummary(request: ModelRequest) {
  const kinds = new Set<RequestActionKind>()
  let main: string | undefined
  let calls = 0
  let tools = 0
  for (const action of request.actions) {
    const kind = actionKinds.has(action.kind) ? action.kind : 'tool'
    kinds.add(kind)
    if (kind === 'thinking' || kind === 'reply') continue
    if (calls === 0 && knownTools.has(action.label)) main = action.label
    calls++
    tools = count(tools + count(action.count))
  }
  return { actions: [...kinds], toolName: main, singleTool: calls === 1, tools }
}

const optional = (value: number | null | undefined) => (value == null ? null : count(value))

function liveTokens(tokens: RequestTokens) {
  return {
    input: optional(tokens.input),
    cacheRead: optional(tokens.cacheRead),
    cacheWrite: optional(tokens.cacheWrite),
    output: optional(tokens.output),
    reasoning: optional(tokens.reasoning),
  }
}

const opaque = (value: string) => createHash('sha256').update(value).digest('hex').slice(0, 32)

function rowKey(request: ModelRequest) {
  return opaque(JSON.stringify([request.turnId, request.id]))
}

function liveRow(
  request: ModelRequest,
  turn: RequestTurn,
  turnIndex: number | null,
  turnPrompt: string,
) {
  const { tokens, status, sentAt, endedAt } = request
  if (status !== 'done' && status !== 'running' && status !== 'failed') {
    throw new Error('Invalid request status')
  }
  return {
    id: rowKey(request),
    turn: opaque(turn.id ?? request.turnId),
    turnIndex,
    turnPrompt,
    startedAt: optional(turn.startedAt),
    ...actionSummary(request),
    prompt: request.model && /^[\w.-]{1,80}$/.test(request.model) ? preview(request.model) : '',
    sentAt: optional(sentAt),
    elapsed: sentAt !== null && endedAt !== null ? Math.max(0, count(endedAt) - sentAt) : null,
    status,
    stop: null,
    records: count(request.records),
    dropped: count(request.dropped ?? 0),
    tokens: liveTokens(tokens),
    sent: liveParts(request.sent),
    received: liveParts(request.received),
  }
}

interface Cursor {
  token: number
  before?: string
  first?: string
  source: RequestsSource
  ordinals?: Record<string, number> | null
}

// A growing last turn can move a split turn from the newest page to its predecessor.
function previousPage(page: ModelRequestsPage, cursor?: Cursor) {
  if (!cursor?.first || cursor.before || !page.before || cursor.source !== page.source) return
  if (!page.turns.some((turn) => turn.requests.some((row) => rowKey(row) === cursor.first)))
    return page.before
}

// A host page may run past REQUESTS_PAGE to reach a turn boundary. Resume inside it by
// stable request id so a new streamed request cannot shift the page under the reader.
function liveRequestsPage(
  page: ModelRequestsPage,
  overview: ModelRequestsOverview | null,
  prompts: Set<string>,
  cursor?: Cursor,
) {
  if (!sources.has(page.source) || (cursor && cursor.source !== page.source)) {
    throw new Error('Unexpected request source')
  }
  const ordinals = overview?.turns ?? cursor?.ordinals
  const rows: ReturnType<typeof liveRow>[] = []
  let seeking = cursor?.first
  let split = false
  turns: for (let i = page.turns.length - 1; i >= 0; i--) {
    const turn = page.turns[i]!
    const index =
      turn.index ?? (ordinals && Object.hasOwn(ordinals, turn.id) ? ordinals[turn.id] : null)
    const prefix = promptPrefix(turn.prompt ?? '')
    const prompt = prefix && prompts.has(prefix) ? preview(prefix) : ''
    for (let j = turn.requests.length - 1; j >= 0; j--) {
      const request = turn.requests[j]!
      if (seeking) {
        if (rowKey(request) === seeking) seeking = undefined
        continue
      }
      if (rows.length === REQUESTS_PAGE) {
        split = true
        break turns
      }
      rows.push(liveRow(request, turn, optional(index), prompt))
    }
  }
  if (seeking || (cursor && !rows.length)) throw new Error('Request page changed')
  const cost = overview?.costUsd
  const summary =
    overview?.source === page.source
      ? {
          requests: optional(overview.requests),
          tokens: overview.tokens && liveTokens(overview.tokens),
          costUsd: cost != null && Number.isFinite(cost) && cost >= 0 ? cost : null,
        }
      : null
  return {
    source: page.source,
    rows: rows.reverse(),
    more: split || page.before !== null,
    split,
    summary:
      page.source === 'acp' && page.whole
        ? { requests: page.turns.length, tokens: null, costUsd: null }
        : summary,
    latest: page.latest === true,
  }
}

/** One continuation per attached session. Neither provider cursors nor turn ids cross the pipe. */
export class LiveRequestPages {
  private next?: Cursor
  private generation = 0
  private overview?: ModelRequestsOverview
  private latest?: { token: number; source: RequestsSource; ids: Set<string>; acpHead?: string }

  async read(
    port: HostRequester,
    sessionId: string,
    req: { token: number; older?: number; refresh?: number },
    visible: { prompts: Set<string>; running: boolean },
  ) {
    let cursor = req.older === undefined ? undefined : this.next
    if (req.older !== cursor?.token) throw new Error('Expired request page')
    const generation = ++this.generation
    // A summary can scan the entire session file. Reuse its counts while a turn
    // streams and read it again when the turn finishes.
    const reuse = visible.running && req.refresh !== undefined && req.refresh === this.latest?.token
    const [hostPage, overview] = await Promise.all([
      port.request('sessions.modelRequests', {
        sessionId,
        ...(cursor?.before && { before: cursor.before }),
      }),
      cursor
        ? null
        : reuse && this.overview
          ? this.overview
          : port
              .request('sessions.modelRequestsOverview', { sessionId })
              .catch(() => 'failed' as const),
    ])
    let page = hostPage
    if (!page || generation !== this.generation) return null
    // The user can reach the top before the debounced refresh arrives.
    const before = previousPage(page, cursor)
    if (cursor && before) {
      cursor = { ...cursor, before }
      page = await port.request('sessions.modelRequests', { sessionId, before })
      if (!page || generation !== this.generation) return null
    }
    const summary = overview === 'failed' || overview?.source !== page.source ? null : overview
    const { split, ...result } = liveRequestsPage(page, summary, visible.prompts, cursor)
    if (!split && cursor?.before && cursor.before === page.before)
      throw new Error('Repeated request page')
    // A refresh replaces the overlapping tail only. Its cursor must still point above
    // the oldest page held by the view, including after a turn boundary split.
    // ACP returns a bounded snapshot. Completed turns stay immutable until the
    // first retained message changes, when we must discard the old prefix.
    const head = page.source === 'acp' && page.whole ? page.turns[0]?.requests[0] : undefined
    const acpHead = head && rowKey(head) + ':' + (head.dropped ?? 0)
    const merge =
      req.refresh !== undefined &&
      req.refresh === this.latest?.token &&
      (!page.whole || (acpHead !== undefined && acpHead === this.latest.acpHead)) &&
      result.more &&
      this.latest.source === result.source &&
      !!result.rows[0] &&
      this.latest.ids.has(result.rows[0].id)
    if (!cursor) {
      this.overview = summary ? { ...summary, system: null } : undefined
      this.latest = {
        token: req.token,
        source: result.source,
        ids: new Set(result.rows.map((row) => row.id)),
        acpHead,
      }
    } else if (this.latest) {
      this.latest.token = req.token
    }
    if (merge) {
      if (this.next) {
        this.next.token = req.token
        this.next.before ??= previousPage(page, this.next)
      }
      return { ...result, merge, more: !!this.next, overviewFailed: overview === 'failed' }
    }
    this.next = result.more
      ? {
          token: req.token,
          source: result.source,
          ordinals: summary?.turns ?? cursor?.ordinals,
          before: split ? cursor?.before : (page.before ?? undefined),
          first: split ? result.rows[0]?.id : undefined,
        }
      : undefined
    return { ...result, overviewFailed: overview === 'failed' }
  }
}
