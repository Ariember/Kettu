// Only the opt-in fake agent can be inspected. A request page belongs to the
// right pane, independent of the streamed thread and its pagination cursor.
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
