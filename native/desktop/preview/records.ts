// The isolated ACP fixture is the only record source supported by the preview.
// Never forward a Raw object, even when the host has folded its long strings.
import { Buffer } from 'node:buffer'
import { REQUESTS_PAGE, type ModelRequestsPage } from '@shared/model-requests'
import type { HostRequester } from './replica'

const MAX_RECORDS = 160
const MAX_BYTES = 64 * 1024
const MAX_LINES = 4096
const HIDDEN = '<redacted>'

export interface WireRecords {
  text: string | null
  omitted: number
}

export const NO_RECORDS: WireRecords = { text: null, omitted: 0 }

type Project = (value: unknown) => string | number | SafeRecord
interface SafeRecord {
  [field: string]: ReturnType<Project>
}

function object(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}

const hide: Project = () => HIDDEN
const integer: Project = (value) =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : HIDDEN

function oneOf(...values: string[]): Project {
  const allowed = new Set(values)
  return (value) => (typeof value === 'string' && allowed.has(value) ? value : HIDDEN)
}

// Field names can also be user-controlled. Project only named fields, coalescing everything
// else under a fixed marker. No recursive traversal of payloads, errors or extension data.
function fields(schema: Record<string, Project>): Project {
  const names = Object.keys(schema)
  return (value) => {
    const source = object(value)
    if (!source) return HIDDEN
    const result: SafeRecord = {}
    for (const name of names) {
      if (Object.hasOwn(source, name)) result[name] = schema[name]!(source[name])
    }
    for (const name in source) {
      if (Object.hasOwn(source, name) && !Object.hasOwn(schema, name)) {
        result['...'] = HIDDEN
        break
      }
    }
    return result
  }
}

const usage = fields({
  inputTokens: integer,
  cachedReadTokens: integer,
  cachedWriteTokens: integer,
  outputTokens: integer,
  thoughtTokens: integer,
  totalTokens: integer,
})
const stopReason = oneOf(
  'end_turn',
  'max_tokens',
  'max_turn_requests',
  'refusal',
  'cancelled',
  'error',
)
const tool = {
  toolCallId: hide,
  kind: oneOf(
    'read',
    'edit',
    'delete',
    'move',
    'search',
    'execute',
    'think',
    'fetch',
    'switch_mode',
    'other',
  ),
  status: oneOf('pending', 'in_progress', 'completed', 'failed'),
  title: hide,
  content: hide,
  rawInput: hide,
  rawOutput: hide,
  locations: hide,
}
const update = fields({
  sessionUpdate: oneOf(
    'agent_message_chunk',
    'agent_message',
    'agent_thought_chunk',
    'agent_thought',
    'user_message',
    'user_message_chunk',
    'session_message',
    'session_message_chunk',
    'state_update',
    'usage_update',
    'tool_call',
    'tool_call_update',
    'plan',
    'plan_update',
    'available_commands_update',
    'current_mode_update',
    'config_option_update',
    'session_info_update',
    'terminal_update',
    'terminal_output_chunk',
    'subagent_update',
    'compaction_summary_chunk',
    'compaction_update',
    'notice',
  ),
  ...tool,
  state: oneOf('running', 'idle'),
  messageId: hide,
  stopReason,
  used: integer,
  size: integer,
  usage,
  cost: hide,
  _meta: hide,
})
const frame = fields({
  jsonrpc: oneOf('2.0'),
  id: integer,
  method: oneOf(
    'session/prompt',
    'session/update',
    'session/request_permission',
    'session/cancel',
    'session/set_mode',
    'session/set_model',
    'session/set_config_option',
    '_session/steering',
  ),
  params: fields({
    sessionId: hide,
    prompt: hide,
    update,
    toolCall: fields(tool),
    options: hide,
    _meta: hide,
  }),
  result: fields({ sessionId: hide, messageId: hide, stopReason, usage, _meta: hide }),
  error: hide,
})

function render(records: unknown[], acpSessionId: string): WireRecords {
  const first = object(records[0])
  if (first?.method !== 'session/prompt' || object(first.params)?.sessionId !== acpSessionId) {
    return NO_RECORDS
  }
  // Keep a valid, indented array of whole records, newest first when budgeting.
  const parts: string[] = []
  let bytes = 4 // "[\n" and "\n]"
  let lines = 2
  for (let i = records.length - 1; i >= 0 && parts.length < MAX_RECORDS; i--) {
    const record = object(records[i])
    if (!record || (i > 0 && record.method === 'session/prompt')) return NO_RECORDS
    for (const body of [object(record.params), object(record.result)]) {
      if (body && Object.hasOwn(body, 'sessionId') && body.sessionId !== acpSessionId)
        return NO_RECORDS
    }
    const block = JSON.stringify(frame(record), null, 2).replace(/^/gm, '  ')
    bytes += Buffer.byteLength(block) + (parts.length ? 2 : 0)
    lines += block.split('\n').length
    if (bytes > MAX_BYTES || lines > MAX_LINES) break
    parts.push(block)
  }
  if (!parts.length) return NO_RECORDS
  return {
    text: '[\n' + parts.reverse().join(',\n') + '\n]',
    omitted: records.length - parts.length,
  }
}

// The locator must come from this session's latest ACP page. Its first sequence number
// identifies the turn. Other readers, composite ranges and ambiguous ids are unsupported.
function resolveTurn(page: ModelRequestsPage | null, turnId: string) {
  if (page?.source !== 'acp') return null
  const matching = page.turns.slice(-REQUESTS_PAGE).filter((turn) => turn.id === turnId)
  if (matching.length !== 1 || matching[0]!.requests.length !== 1) return null
  const request = matching[0]!.requests[0]!
  if (request.id !== turnId || request.turnId !== turnId) return null
  if (typeof request.raw !== 'string') return null
  const match = /^([1-9]\d{0,15})-([1-9]\d{0,15})$/.exec(request.raw)
  if (!match || 'turn-' + match[1] !== turnId) return null
  const first = Number(match[1])
  const end = Number(match[2])
  if (!Number.isSafeInteger(first) || !Number.isSafeInteger(end) || end <= first) return null
  if (
    !Number.isSafeInteger(request.records) ||
    request.records < 1 ||
    request.records > end - first
  )
    return null
  return { raw: request.raw, count: request.records }
}

async function readTurn(
  port: HostRequester,
  sessionId: string,
  acpSessionId: string,
  turn: string,
  current: () => boolean,
): Promise<WireRecords> {
  if (!current()) return NO_RECORDS
  const request = resolveTurn(await port.request('sessions.modelRequests', { sessionId }), turn)
  if (!request || !current()) return NO_RECORDS
  const { records } = await port.request('sessions.modelRequestRaw', {
    sessionId,
    raw: request.raw,
    full: false,
  })
  if (!current() || !Array.isArray(records) || records.length !== request.count) return NO_RECORDS
  return render(records, acpSessionId)
}

// One read at a time per slot, separate from its interactive operations. Multiple tokens
// for the same turn share a lookup. Neither raw data nor rendered text is cached afterwards.
export class RecordReads {
  private readonly tokens = new Set<number>()
  private readonly pending = new Map<string, Promise<WireRecords>>()

  async read(
    port: HostRequester,
    sessionId: string,
    acpSessionId: string,
    turn: string,
    token: number,
    current: () => boolean,
  ): Promise<WireRecords | null> {
    if (this.tokens.has(token)) return null
    if (this.tokens.size >= REQUESTS_PAGE) return NO_RECORDS
    this.tokens.add(token)
    let task = this.pending.get(turn)
    if (!task) {
      const previous = [...this.pending.values()].at(-1) ?? Promise.resolve()
      task = previous
        .then(() => readTurn(port, sessionId, acpSessionId, turn, current))
        .catch(() => NO_RECORDS)
        .finally(() => this.pending.delete(turn))
      this.pending.set(turn, task)
    }
    const response = await task
    this.tokens.delete(token)
    return current() ? response : null
  }
}
