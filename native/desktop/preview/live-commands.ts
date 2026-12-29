// Live slash commands service for GPUI --live mode. Loads Kettu user/plugin commands
// via `commands.list` and agent commands from the draft's prepared session or
// the bound SessionView (or read-only `sessions.snapshot`), merges collisions per upstream
// slash-list semantics, verifies row/session ownership across awaits, and projects
// a strict credential- and path-free wire payload.
import type { HostEvent, KettuCommand } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { PortRequestError } from '@shared/port-rpc'
import {
  commandQualifier,
  isSkillCommand,
  type CommandOrigin,
  type SessionView,
  type SlashCommand,
} from '@shared/thread'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_U32 = 0xffff_ffff
const MAX_COMMANDS = 400
const MAX_NAME_CHARS = 80
const MAX_DESC_CHARS = 240
const MAX_HINT_CHARS = 120
const MAX_SOURCE_LABEL_CHARS = 64

const LIST_KEYS = new Set(['action', 'commandsHandle'])

const HARNESS_LABELS: Readonly<Record<string, string>> = {
  'claude-code': 'Claude Code',
  codex: 'Codex',
  opencode: 'OpenCode',
  cline: 'Cline',
  pi: 'Pi',
  deepseek: 'DeepSeek',
  antigravity: 'Antigravity',
  devin: 'Devin',
}

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
}

export type WireCommandKind = 'command' | 'skill'
export type WireCommandSourceKind = 'kettu' | 'user' | 'plugin' | 'agent'
export type WireAgentCommandsState = 'loaded' | 'draft' | 'archived' | 'failed'

export interface WireCommand {
  name: string
  description: string
  inputHint?: string
  kind: WireCommandKind
  sourceKind: WireCommandSourceKind
  sourceLabel?: string
}

export interface WireCommandsListResult {
  action: 'list'
  sessionBound: boolean
  agentId: string | null
  agentName: string | null
  agentState: WireAgentCommandsState
  agentError?: SafeErrorCode
  commands: WireCommand[]
}

export type CommandsServiceContext = ServiceContext

type ParsedRequest = { action: 'list'; commandsHandle?: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (isPortRequestErrorLike(error) && Object.hasOwn(HOST_ERROR_CODES, error.code)) {
    return HOST_ERROR_CODES[error.code]!
  }
  return toSafeErrorCode(error, fallback)
}

function hasForbiddenControl(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code === 0x7f || (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d)) {
      return true
    }
  }
  return false
}

function normalizeSingleLine(value: string, maxChars: number): string {
  const clean = value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length <= maxChars) return clean
  return `${clean.slice(0, Math.max(0, maxChars - 1)).trimEnd()}…`
}

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseRequestToken(token: number): number {
  if (typeof token !== 'number' || !Number.isSafeInteger(token) || token < 1 || token > MAX_U32) {
    throw new PreviewError('invalid_token')
  }
  return token
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const { action, commandsHandle } = data
  if (typeof action !== 'string') throw new PreviewError('invalid_request')
  if (action !== 'list') throw new PreviewError('unsupported_op')
  for (const key of Object.keys(data)) {
    if (!LIST_KEYS.has(key)) throw new PreviewError('unexpected_field')
  }
  if (commandsHandle === undefined) return { action }
  if (typeof commandsHandle !== 'string' || !/^[a-zA-Z0-9_-]{1,64}$/.test(commandsHandle)) {
    throw new PreviewError('invalid_request')
  }
  return { action, commandsHandle }
}

function parseCommandName(value: unknown): string | null {
  if (typeof value !== 'string' || hasForbiddenControl(value)) return null
  const clean = value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length === 0 || clean.length > MAX_NAME_CHARS || clean.includes('/')) {
    return null
  }
  return clean
}

function parseOrigin(value: unknown): CommandOrigin | null {
  if (!isRecord(value)) return null
  if (value.kind === 'user') return { kind: 'user' }
  if (value.kind === 'plugin') {
    if (
      typeof value.id !== 'string' ||
      typeof value.name !== 'string' ||
      typeof value.title !== 'string' ||
      hasForbiddenControl(value.name) ||
      hasForbiddenControl(value.title)
    ) {
      return null
    }
    const name = normalizeSingleLine(value.name, MAX_SOURCE_LABEL_CHARS)
    const title = normalizeSingleLine(value.title, MAX_SOURCE_LABEL_CHARS)
    if (!name) return null
    return { kind: 'plugin', id: value.id, name, title: title || name }
  }
  return null
}

function parseKettuCommands(raw: unknown): KettuCommand[] {
  if (!isRecord(raw) || !Array.isArray(raw.commands)) {
    throw new PreviewError('request_failed')
  }
  const out: KettuCommand[] = []
  for (const item of raw.commands) {
    if (!isRecord(item)) throw new PreviewError('request_failed')
    const name = parseCommandName(item.name)
    const origin = parseOrigin(item.origin)
    if (
      !name ||
      !origin ||
      typeof item.description !== 'string' ||
      hasForbiddenControl(item.description)
    ) {
      throw new PreviewError('request_failed')
    }
    const inputHint =
      item.inputHint === undefined
        ? undefined
        : typeof item.inputHint === 'string' && !hasForbiddenControl(item.inputHint)
          ? normalizeSingleLine(item.inputHint, MAX_HINT_CHARS) || undefined
          : undefined
    out.push({
      name,
      description: normalizeSingleLine(item.description, MAX_DESC_CHARS),
      ...(inputHint !== undefined ? { inputHint } : {}),
      origin,
    })
    if (out.length >= MAX_COMMANDS) break
  }
  return out
}

export function parseAgentCommands(raw: unknown): SlashCommand[] {
  if (!Array.isArray(raw)) throw new PreviewError('snapshot_failed')
  const out: SlashCommand[] = []
  for (const item of raw) {
    if (!isRecord(item)) continue
    const name = parseCommandName(item.name)
    if (!name) continue
    const description =
      typeof item.description === 'string' && !hasForbiddenControl(item.description)
        ? normalizeSingleLine(item.description, MAX_DESC_CHARS)
        : ''
    const inputHint =
      typeof item.inputHint === 'string' && !hasForbiddenControl(item.inputHint)
        ? normalizeSingleLine(item.inputHint, MAX_HINT_CHARS) || undefined
        : undefined
    const kind = item.kind === 'skill' ? 'skill' : 'command'
    out.push({
      name,
      description,
      ...(inputHint !== undefined ? { inputHint } : {}),
      kind,
    })
    if (out.length >= MAX_COMMANDS) break
  }
  return out
}

function agentDisplayName(agentId: AgentId): string {
  const harness = harnessOf(agentId)
  const base = HARNESS_LABELS[harness] ?? harness
  const tilde = agentId.indexOf('~')
  if (tilde < 0) return base
  const suffix = normalizeSingleLine(agentId.slice(tilde + 1), 32)
  return suffix ? `${base} · ${suffix}` : base
}

/**
 * Merges Kettu file commands and agent slash commands using upstream slash-list
 * qualification rules: duplicate names among Kettu commands or collisions with
 * agent commands are qualified as `<qualifier>:<name>`.
 */
export function mergeWireCommands(
  kettu: readonly KettuCommand[],
  agent: readonly SlashCommand[],
  agentName: string | null,
): WireCommand[] {
  const agentOwn = new Map<string, SlashCommand>()
  for (const command of agent) {
    if (!agentOwn.has(command.name)) {
      agentOwn.set(command.name, command)
    }
  }
  const counts = new Map<string, number>()
  for (const command of kettu) {
    counts.set(command.name, (counts.get(command.name) ?? 0) + 1)
  }

  const merged: WireCommand[] = []
  for (const command of kettu) {
    const clash = agentOwn.has(command.name) || (counts.get(command.name) ?? 0) > 1
    const qualified = clash ? `${commandQualifier(command.origin)}:${command.name}` : command.name
    const safeName = parseCommandName(qualified)
    if (!safeName) continue
    merged.push({
      name: safeName,
      description: normalizeSingleLine(command.description, MAX_DESC_CHARS),
      ...(command.inputHint
        ? { inputHint: normalizeSingleLine(command.inputHint, MAX_HINT_CHARS) }
        : {}),
      kind: 'command',
      sourceKind: command.origin.kind === 'plugin' ? 'plugin' : 'user',
      ...(command.origin.kind === 'plugin'
        ? { sourceLabel: normalizeSingleLine(command.origin.title, MAX_SOURCE_LABEL_CHARS) }
        : {}),
    })
    if (merged.length >= MAX_COMMANDS) return merged
  }

  for (const command of agentOwn.values()) {
    merged.push({
      name: command.name,
      description: normalizeSingleLine(command.description, MAX_DESC_CHARS),
      ...(command.inputHint
        ? { inputHint: normalizeSingleLine(command.inputHint, MAX_HINT_CHARS) }
        : {}),
      kind: isSkillCommand(command) ? 'skill' : 'command',
      sourceKind: 'agent',
      ...(agentName ? { sourceLabel: normalizeSingleLine(agentName, MAX_SOURCE_LABEL_CHARS) } : {}),
    })
    if (merged.length >= MAX_COMMANDS) break
  }

  return merged
}

export class CommandsService {
  private readonly watchedRows = new Map<number, string | null>()
  private closed = false

  constructor(private readonly context: CommandsServiceContext) {}

  private resolveBoundSession(rowId: number): string | null {
    try {
      const bound = this.context.session(rowId)
      if (typeof bound === 'string' && bound.length > 0 && this.context.listed(bound)) {
        return bound
      }
      return null
    } catch (error) {
      if (error instanceof PreviewError && error.code === 'session_not_started') {
        return null
      }
      throw error
    }
  }

  private assertLiveAgent(agentId: unknown): AgentId | null {
    if (!isAgentId(agentId)) return null
    if (harnessOf(agentId) === 'fake-agent') {
      throw new PreviewError('operation_restricted')
    }
    return agentId
  }

  async handle(id: number, token: number, data: unknown): Promise<WireCommandsListResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseRequestToken(token)
    const { commandsHandle } = parseRequest(data)

    const sessionId = this.resolveBoundSession(rowId)
    if (commandsHandle && sessionId !== null) throw new PreviewError('conflict')
    const summary = sessionId ? this.context.sessionDirectory.get(sessionId) : undefined
    let agentId: AgentId | null = summary ? this.assertLiveAgent(summary.agentId) : null
    let agentState: WireAgentCommandsState = 'draft'
    let agentError: SafeErrorCode | undefined
    let agentCommands: SlashCommand[] = []

    const rawKettu = await this.context.port.request('commands.list', undefined).catch((error) => {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    })
    if (this.closed) throw new PreviewError('request_failed')
    const kettuCommands = parseKettuCommands(rawKettu)

    // Re-check row ownership after awaiting commands.list.
    if (this.resolveBoundSession(rowId) !== sessionId) {
      throw new PreviewError('conflict')
    }

    if (commandsHandle) {
      // A replacement, discard or adoption can invalidate this handle during commands.list.
      const prepared = this.context.sessionDirectory
        .preparedSource()
        ?.preparedCommands(commandsHandle)
      if (!prepared) throw new PreviewError('conflict')
      agentId = this.assertLiveAgent(prepared.agentId)
      if (!agentId) throw new PreviewError('request_failed')
      if (prepared.commands === null) {
        agentState = 'failed'
        agentError = 'snapshot_failed'
      } else {
        agentCommands = prepared.commands
        agentState = 'loaded'
      }
    } else if (sessionId !== null) {
      if (summary?.archivedAt != null) {
        agentState = 'archived'
      } else {
        const replicaView: SessionView | undefined = this.context.recoverySession?.(rowId)
        if (replicaView && replicaView.id === sessionId && Array.isArray(replicaView.commands)) {
          agentId = this.assertLiveAgent(replicaView.agentId) ?? agentId
          agentCommands = parseAgentCommands(replicaView.commands)
          agentState = 'loaded'
        } else {
          try {
            const snapshot = await this.context.port.request('sessions.snapshot', { sessionId })
            if (this.closed) throw new PreviewError('request_failed')
            if (this.resolveBoundSession(rowId) !== sessionId) {
              throw new PreviewError('conflict')
            }
            if (
              !isRecord(snapshot) ||
              !isRecord(snapshot.session) ||
              snapshot.session.id !== sessionId
            ) {
              throw new PreviewError('snapshot_failed')
            }
            agentId = this.assertLiveAgent(snapshot.session.agentId) ?? agentId
            agentCommands = parseAgentCommands(snapshot.session.commands)
            agentState = 'loaded'
          } catch (error) {
            if (
              error instanceof PreviewError &&
              (error.code === 'conflict' || error.code === 'operation_restricted')
            ) {
              throw error
            }
            agentState = 'failed'
            agentError = mapHostError(error, 'snapshot_failed')
          }
        }
      }
    }

    this.watchedRows.set(rowId, sessionId)
    const agentName = agentId ? agentDisplayName(agentId) : null
    const commands = mergeWireCommands(kettuCommands, agentCommands, agentName)

    return {
      action: 'list',
      sessionBound: sessionId !== null,
      agentId,
      agentName,
      agentState,
      ...(agentError !== undefined ? { agentError } : {}),
      commands,
    }
  }

  receive(event: HostEvent): void {
    if (this.closed || !isRecord(event)) return
    if (event.type === 'plugins.changed') {
      if (this.watchedRows.size === 0) return
      for (const rowId of this.watchedRows.keys()) {
        this.context.emit(rowId, { event: 'changed', scope: 'all' })
      }
      return
    }
    if (event.type === 'session.removed' && typeof event.sessionId === 'string') {
      for (const [rowId, bound] of this.watchedRows.entries()) {
        if (bound === event.sessionId) {
          this.watchedRows.delete(rowId)
        }
      }
      return
    }
    if (
      event.type === 'session.patches' &&
      isRecord(event.batch) &&
      Array.isArray(event.batch.patches)
    ) {
      const hasCommandUpdate = event.batch.patches.some(
        (patch) =>
          isRecord(patch) &&
          patch.op === 'session.update' &&
          isRecord(patch.changes) &&
          'commands' in patch.changes,
      )
      if (!hasCommandUpdate) return
      const targetSessionId = event.batch.sessionId
      for (const [rowId, bound] of this.watchedRows.entries()) {
        if (bound === targetSessionId) {
          this.context.emit(rowId, { event: 'changed', scope: 'session' })
        }
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.watchedRows.clear()
  }
}
