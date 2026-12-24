// Local agent-terminal helpers: upstream reply-block command normalization/validation,
// trusted single-use runReply handoff grants, TerminalCall shape checks, and cross-tab
// idle reuse / session & global agent terminal limit coordination.
import { Buffer } from 'node:buffer'
import process from 'node:process'
import type { Platform } from '@shared/platform'
import {
  MAX_TERMINAL_COMMAND,
  MAX_TERMINAL_READ_LINES,
  replyCommandProblem,
  type TerminalCall,
  type TerminalCallAnswer,
  type TerminalCallErrorCode,
} from '@shared/terminal-agent'
import { TERMINAL_FLOW, terminalName, type TerminalInfo } from '@shared/terminal-host'
import { projectScriptCommandProblem } from '@shared/project-scripts'
import { invalidTerminalRequest } from './live-terminal-screen'

const POSIX_COMMAND_LANGUAGES: ReadonlySet<string> = new Set([
  'sh',
  'bash',
  'zsh',
  'shell',
  'console',
  'shell-session',
  'shellsession',
])

const WINDOWS_COMMAND_LANGUAGES: ReadonlySet<string> = new Set([
  'powershell',
  'pwsh',
  'ps1',
  'cmd',
  'bat',
])

const TRANSCRIPT_LANGUAGES: ReadonlySet<string> = new Set([
  'console',
  'shell-session',
  'shellsession',
])

// Mirrors TerminalManager's single-line control rejection for agent tool calls.
// eslint-disable-next-line no-control-regex
const AGENT_CONTROL = /[\x00-\x08\x0a-\x1f\x7f]/
const ISOLATED_SURROGATE = /[\ud800-\udfff]/u
// Unicode Tag characters (U+E0000..U+E007F) render invisibly and can hide command text.
const UNICODE_TAG = /[\u{E0000}-\u{E007F}]/u
const MAX_ANCHOR_CHARS = 256
const MAX_CALL_ID_CHARS = 128

export const AGENT_TAB_IDLE_AFTER_MS = 1_500

export function isCommandLanguage(
  language: string,
  platform: Platform = process.platform,
): boolean {
  const lang = language.trim().toLowerCase()
  return (
    POSIX_COMMAND_LANGUAGES.has(lang) ||
    (platform === 'win32' && WINDOWS_COMMAND_LANGUAGES.has(lang))
  )
}

export function isTranscriptLanguage(language: string): boolean {
  return TRANSCRIPT_LANGUAGES.has(language.trim().toLowerCase())
}

/** Normalizes CRLF to LF without rewriting lone CR characters. */
export function normalizeReplyCrlf(text: string): string {
  return text.replace(/\r\n/g, '\n')
}

export function isSafeReplyCommand(command: string): boolean {
  if (typeof command !== 'string') return false
  if (!command.isWellFormed() || ISOLATED_SURROGATE.test(command)) return false
  if (UNICODE_TAG.test(command)) return false
  return replyCommandProblem(command) === null
}

/**
 * Standardizes CRLF to LF, strips at most one trailing newline, and rejects empty,
 * overlong, control-character, stray-CR, invisible/bidi, Unicode-Tag, or isolated-surrogate
 * commands.
 */
export function normalizeReplyCommand(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const normalized = normalizeReplyCrlf(raw).replace(/\n$/, '')
  return isSafeReplyCommand(normalized) ? normalized : null
}

/**
 * Extracts and validates the executable command from a markdown code block according to
 * upstream command.ts semantics: transcript blocks take only `$ ` lines.
 */
export function extractReplyBlockCommand(
  code: string,
  language: string,
  platform: Platform = process.platform,
): string | null {
  if (typeof code !== 'string' || !code.isWellFormed() || ISOLATED_SURROGATE.test(code)) {
    return null
  }
  if (!isCommandLanguage(language, platform)) return null
  const text = normalizeReplyCrlf(code).replace(/\n$/, '')
  const command = isTranscriptLanguage(language)
    ? text
        .split('\n')
        .filter((line) => line.startsWith('$ '))
        .map((line) => line.slice(2))
        .join('\n')
    : text
  return isSafeReplyCommand(command) ? command : null
}

export interface ParsedRunReplyRequest {
  anchor: string
  command: string
  notify: boolean
}

export function parseRunReplyRequest(raw: Record<string, unknown>): ParsedRunReplyRequest {
  if (raw.confirmed !== undefined && raw.confirmed !== true) invalidTerminalRequest()
  if (typeof raw.notify !== 'boolean') invalidTerminalRequest()
  const { anchor } = raw
  if (
    typeof anchor !== 'string' ||
    anchor.length === 0 ||
    anchor.length > MAX_ANCHOR_CHARS ||
    anchor.trim().length === 0 ||
    /[\p{Cc}\ud800-\udfff]/u.test(anchor)
  ) {
    invalidTerminalRequest()
  }
  const command = normalizeReplyCommand(raw.command)
  if (command === null) invalidTerminalRequest()
  return { anchor, command, notify: raw.notify }
}

const MAX_RELATIVE_FOLDER_CHARS = 512

/**
 * Validates and normalizes an optional relative subfolder inside the session workspace for
 * `create`. Backslashes are normalized to POSIX `/` separators so Windows clients targeting
 * POSIX remote hosts and POSIX clients targeting Windows remote hosts both resolve reliably via
 * `ProjectRegistry.folderIn` on the host. Returns `undefined` for the workspace root (`.`).
 */
export function parseCreateFolder(raw: unknown): string | undefined {
  if (raw === undefined || raw === null || raw === '') return undefined
  if (
    typeof raw !== 'string' ||
    raw.length > MAX_RELATIVE_FOLDER_CHARS ||
    /[\p{Cc}\ud800-\udfff]/u.test(raw) ||
    UNICODE_TAG.test(raw)
  ) {
    invalidTerminalRequest()
  }
  const trimmed = raw.trim()
  if (!trimmed) return undefined
  if (trimmed.startsWith('/') || trimmed.startsWith('\\') || /^[a-zA-Z]:/.test(trimmed)) {
    invalidTerminalRequest()
  }
  const parts: string[] = []
  for (const segment of trimmed.split(/[\\/]+/)) {
    if (!segment || segment === '.') continue
    if (segment === '..') invalidTerminalRequest()
    parts.push(segment)
  }
  return parts.length > 0 ? parts.join('/') : undefined
}

/**
 * Validates an optional Put-in-terminal command (`run: false` only, never auto-executed)
 * matching upstream `run-in-terminal` (`createTerminal(..., { text, run: false })`).
 */
export function parsePutCommand(raw: unknown): { text: string; run: false } | undefined {
  if (raw === undefined) return undefined
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) invalidTerminalRequest()
  const record = raw as Record<string, unknown>
  if (Object.keys(record).some((key) => key !== 'text' && key !== 'run')) {
    invalidTerminalRequest()
  }
  if (record.run !== false) invalidTerminalRequest()
  const text = normalizeReplyCommand(record.text)
  if (text === null) invalidTerminalRequest()
  return { text, run: false }
}

export function parseRunProjectScriptRequest(raw: Record<string, unknown>): { scriptId: string } {
  const { scriptId } = raw
  if (!isNonEmptyId(scriptId)) invalidTerminalRequest()
  return { scriptId }
}

export function agentFailure(code: TerminalCallErrorCode, message: string): TerminalCallAnswer {
  return { error: { code, message } }
}

function isNonEmptyId(value: unknown, maxLen = MAX_CALL_ID_CHARS): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= maxLen &&
    !/[\p{Cc}\ud800-\udfff]/u.test(value)
  )
}

export function validateTerminalCallShape(call: unknown): call is TerminalCall {
  if (!call || typeof call !== 'object' || Array.isArray(call)) return false
  const record = call as Record<string, unknown>
  if (record.kind === 'running') return record.sessionId === ''
  if (!isNonEmptyId(record.sessionId)) return false
  switch (record.kind) {
    case 'list':
      return true
    case 'run':
      return (
        typeof record.agentId === 'string' &&
        record.agentId.length > 0 &&
        typeof record.folder === 'string' &&
        record.folder.length > 0 &&
        typeof record.command === 'string' &&
        (record.name === undefined || typeof record.name === 'string') &&
        (record.terminalId === undefined || isNonEmptyId(record.terminalId)) &&
        (record.readOnly === undefined || typeof record.readOnly === 'boolean') &&
        (record.passwords === undefined || typeof record.passwords === 'boolean')
      )
    case 'reply':
      return (
        typeof record.agentId === 'string' &&
        record.agentId.length > 0 &&
        typeof record.folder === 'string' &&
        record.folder.length > 0 &&
        typeof record.command === 'string' &&
        typeof record.fromDevice === 'boolean'
      )
    case 'script':
      return (
        typeof record.folder === 'string' &&
        record.folder.length > 0 &&
        typeof record.command === 'string' &&
        typeof record.name === 'string' &&
        typeof record.fromDevice === 'boolean'
      )
    case 'allow':
      return isNonEmptyId(record.terminalId) && typeof record.allowed === 'boolean'
    case 'asking':
      return isNonEmptyId(record.terminalId) && typeof record.asking === 'boolean'
    case 'rename':
      return (
        isNonEmptyId(record.terminalId) &&
        typeof record.name === 'string' &&
        typeof record.asked === 'boolean'
      )
    case 'read':
    case 'wait':
      return (
        isNonEmptyId(record.terminalId) &&
        typeof record.lines === 'number' &&
        Number.isInteger(record.lines) &&
        record.lines >= 1 &&
        record.lines <= MAX_TERMINAL_READ_LINES
      )
    case 'input':
      return (
        isNonEmptyId(record.terminalId) &&
        typeof record.text === 'string' &&
        !ISOLATED_SURROGATE.test(record.text) &&
        !UNICODE_TAG.test(record.text) &&
        Buffer.byteLength(record.text) <= TERMINAL_FLOW.maxInputBytes &&
        typeof record.enter === 'boolean' &&
        (record.readOnly === undefined || typeof record.readOnly === 'boolean') &&
        (record.passwords === undefined || typeof record.passwords === 'boolean')
      )
    case 'stop':
      return (
        isNonEmptyId(record.terminalId) &&
        typeof record.close === 'boolean' &&
        (record.readOnly === undefined || typeof record.readOnly === 'boolean') &&
        (record.passwords === undefined || typeof record.passwords === 'boolean')
      )
    default:
      return false
  }
}

export function validateAgentRunCall(
  call: Extract<TerminalCall, { kind: 'run' }>,
): { name: string | null } | { error: TerminalCallAnswer } {
  if (
    call.command.length === 0 ||
    call.command.length > MAX_TERMINAL_COMMAND ||
    ISOLATED_SURROGATE.test(call.command) ||
    UNICODE_TAG.test(call.command) ||
    AGENT_CONTROL.test(call.command)
  ) {
    return {
      error: agentFailure('failed', 'The command must be one line without control characters'),
    }
  }
  const rawName = call.name ?? ''
  if (ISOLATED_SURROGATE.test(rawName) || UNICODE_TAG.test(rawName)) {
    return { error: agentFailure('failed', 'Invalid terminal name') }
  }
  const named = terminalName(rawName)
  if ('problem' in named) {
    return { error: agentFailure('failed', named.problem) }
  }
  return { name: named.name }
}

export function validateScriptCommand(command: string): TerminalCallAnswer | null {
  if (ISOLATED_SURROGATE.test(command) || UNICODE_TAG.test(command)) {
    return agentFailure('failed', 'Invalid project script command')
  }
  const problem = projectScriptCommandProblem(command)
  if (problem !== null) {
    return agentFailure('failed', `Project script cannot run (${problem})`)
  }
  return null
}

export interface PendingReplyTarget {
  rowId: number
  sessionId: string
  workspace: string
  command: string
}

interface PendingReplyGrant extends PendingReplyTarget {
  consumed: boolean
}

/**
 * Single-use in-memory grants authorizing `agentCall({ kind: 'reply' })` only while
 * a confirmed local `handle({ action: 'runReply' })` request is actively in flight.
 */
export class PendingReplyRegistry {
  private readonly grants = new Set<PendingReplyGrant>()

  register(target: PendingReplyTarget): { release(): void } {
    const grant: PendingReplyGrant = { ...target, consumed: false }
    this.grants.add(grant)
    return {
      release: () => {
        grant.consumed = true
        this.grants.delete(grant)
      },
    }
  }

  consume(target: PendingReplyTarget): boolean {
    for (const grant of this.grants) {
      if (
        !grant.consumed &&
        grant.rowId === target.rowId &&
        grant.sessionId === target.sessionId &&
        grant.workspace === target.workspace &&
        grant.command === target.command
      ) {
        grant.consumed = true
        this.grants.delete(grant)
        return true
      }
    }
    return false
  }

  clear(): void {
    for (const grant of this.grants) grant.consumed = true
    this.grants.clear()
  }
}

export interface AgentTabCandidate {
  id: number
  workspace: string
  session: string | null
  detached: boolean
  info: TerminalInfo
  lastUsedAt: number
  lastOutputAt: number
  commandTypedAt: number | null
  commandCompleted: boolean
  activeWaiters: number
}

export function isAgentOwnedInfo(info: Pick<TerminalInfo, 'owner'>): boolean {
  return info.owner !== null && !info.owner.fromReply
}

export function isAgentTabIdle(
  tab: AgentTabCandidate,
  now: number,
  options: { forReuse: boolean; platform?: Platform },
): boolean {
  if (tab.detached || tab.info.waiting !== null || tab.activeWaiters > 0) return false
  const control = tab.info.control
  if (
    control.kind === 'you' ||
    control.kind === 'asks' ||
    (control.kind === 'agent' && control.acting)
  ) {
    return false
  }
  if (tab.info.exitCode !== null) {
    return !options.forReuse
  }
  const quietLongEnough =
    tab.commandTypedAt !== null &&
    now - tab.commandTypedAt >= AGENT_TAB_IDLE_AFTER_MS &&
    now - tab.lastOutputAt >= AGENT_TAB_IDLE_AFTER_MS
  if (tab.info.busy) return false
  if (tab.commandCompleted) return true
  if (options.forReuse && (options.platform ?? process.platform) === 'win32') return false
  return quietLongEnough
}

export function selectReusableAgentTab<T extends AgentTabCandidate>(
  sessionAgents: readonly T[],
  workspace: string,
  name: string | null,
  now: number,
  platform: Platform = process.platform,
): T | undefined {
  const candidates = sessionAgents
    .filter(
      (tab) =>
        tab.workspace === workspace &&
        tab.info.namedBy !== 'user' &&
        isAgentTabIdle(tab, now, { forReuse: true, platform }),
    )
    .sort((a, b) => b.lastUsedAt - a.lastUsedAt)
  const exact = candidates.find((tab) =>
    name === null ? tab.info.name === null : tab.info.name === name,
  )
  return exact ?? candidates[0]
}

export function selectEvictionVictims<T extends AgentTabCandidate>(
  candidates: readonly T[],
  needed: number,
  preferKeepSessionId: string,
  now: number,
  platform: Platform = process.platform,
): T[] {
  if (needed <= 0) return []
  return candidates
    .filter((tab) => isAgentTabIdle(tab, now, { forReuse: false, platform }))
    .sort((a, b) => {
      const aOther = a.session !== preferKeepSessionId ? 0 : 1
      const bOther = b.session !== preferKeepSessionId ? 0 : 1
      if (aOther !== bOther) return aOther - bOther
      const aExited = a.info.exitCode !== null ? 0 : 1
      const bExited = b.info.exitCode !== null ? 0 : 1
      if (aExited !== bExited) return aExited - bExited
      const aDone = a.commandCompleted ? 0 : 1
      const bDone = b.commandCompleted ? 0 : 1
      if (aDone !== bDone) return aDone - bDone
      return a.lastUsedAt - b.lastUsedAt
    })
    .slice(0, needed)
}
