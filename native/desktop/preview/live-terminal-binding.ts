// Internal AgentHost <-> local TerminalService bridge and reply command verifier for GPUI.
// Routes trusted local host:terminal-call / host:terminal-turn-ended messages directly to
// the single lazily-initialized local TerminalService instance without queuing on service
// lanes, settles every callId exact-once across failures/unbind/close, and verifies reply
// code blocks against CommonMark/GFM fenced code ASTs.
import { GFM, parser } from '@lezer/markdown'
import type { HostToMain } from '@shared/host-control'
import type { Platform } from '@shared/platform'
import type {
  TerminalCall,
  TerminalCallAnswer,
  TerminalCallErrorCode,
} from '@shared/terminal-agent'
import type { AgentHost } from '../../../src/agent-host/host'
import {
  extractReplyBlockCommand,
  isCommandLanguage,
  isSafeReplyCommand,
  isTranscriptLanguage,
  normalizeReplyCrlf,
} from './live-terminal-agent'

export {
  isCommandLanguage as isReplyCommandLanguage,
  isSafeReplyCommand,
  isTranscriptLanguage as isReplyTranscriptLanguage,
  normalizeReplyCrlf,
}

export type TerminalCallHost = Pick<AgentHost, 'terminalResult'>

export interface TerminalAgentService {
  agentCall(call: TerminalCall): Promise<TerminalCallAnswer>
  turnEnded(sessionId: string): void
  hasActiveTerminals?(): boolean
}

// Async providers must supply a synchronous peek so turn-ended never loads a terminal.
export type TerminalServiceProvider =
  | { get(): TerminalAgentService | null; peek?: undefined }
  | {
      get(): TerminalAgentService | null | Promise<TerminalAgentService | null>
      peek(): TerminalAgentService | null
    }

const markdown = parser.configure(GFM)

const TERMINAL_CALL_KINDS: ReadonlySet<TerminalCall['kind']> = new Set([
  'run',
  'reply',
  'script',
  'list',
  'allow',
  'rename',
  'asking',
  'read',
  'wait',
  'input',
  'stop',
])

const TERMINAL_ERROR_CODES: ReadonlySet<TerminalCallErrorCode> = new Set([
  'not_found',
  'restricted',
  'not_allowed',
  'stopped',
  'unavailable',
  'failed',
])

const TERMINAL_UNAVAILABLE = 'Agent terminal tools are unavailable in this desktop build.'
const TERMINAL_CLOSED = 'Terminal service is closed.'
const TERMINAL_INVALID = 'Invalid terminal call.'
const TERMINAL_FAILED = 'Terminal call failed.'

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function isTerminalCall(raw: unknown): raw is TerminalCall {
  if (!isPlainObject(raw)) return false
  if (typeof raw.kind !== 'string' || !TERMINAL_CALL_KINDS.has(raw.kind as TerminalCall['kind'])) {
    return false
  }
  return typeof raw.sessionId === 'string' && raw.sessionId.length > 0
}

function isValidTerminalAnswer(value: unknown): value is TerminalCallAnswer {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const candidate = value as Record<string, unknown>
  if ('result' in candidate) {
    const result = candidate.result
    return (
      typeof result === 'object' &&
      result !== null &&
      !Array.isArray(result) &&
      typeof (result as Record<string, unknown>).kind === 'string'
    )
  }
  if ('error' in candidate) {
    const error = candidate.error
    return (
      typeof error === 'object' &&
      error !== null &&
      !Array.isArray(error) &&
      typeof (error as Record<string, unknown>).code === 'string' &&
      TERMINAL_ERROR_CODES.has((error as Record<string, unknown>).code as TerminalCallErrorCode) &&
      typeof (error as Record<string, unknown>).message === 'string'
    )
  }
  return false
}

function lineStartOf(source: string, offset: number): number {
  const nl = source.lastIndexOf('\n', Math.max(0, offset - 1))
  return nl < 0 ? 0 : nl + 1
}

/**
 * Extracts runnable command strings from every complete balanced shell fenced code block in a
 * completed assistant markdown message, sharing language/transcript/safety rules with
 * `live-terminal-agent` and matching GPUI `command.rs` single trailing blank line handling.
 */
export function extractReplyCommands(source: string, platform: Platform): Set<string> {
  const commands = new Set<string>()
  if (typeof source !== 'string' || source.length === 0) return commands
  const normalized = normalizeReplyCrlf(source)
  const tree = markdown.parse(normalized)
  tree.iterate({
    enter(node) {
      if (node.name !== 'FencedCode') return
      const syntax = node.node
      const infoNode = syntax.getChild('CodeInfo')
      if (!infoNode) return false
      const info = normalized.slice(infoNode.from, infoNode.to).trim()
      const lang = info.split(/\s+/)[0]?.toLowerCase() ?? ''
      if (!lang || !isCommandLanguage(lang, platform)) return false

      const marks = syntax.getChildren('CodeMark')
      const openMark = marks[0]
      if (!openMark || marks.length < 2) return false

      const textNodes = syntax.getChildren('CodeText')
      if (textNodes.length === 0) return false

      const openCol = openMark.from - lineStartOf(normalized, openMark.from)
      let containerCol = 0
      if (openCol > 0) {
        for (const piece of textNodes) {
          const slice = normalized.slice(piece.from, piece.to)
          if (slice.replace(/\n/g, '').length === 0) continue
          containerCol = piece.from - lineStartOf(normalized, piece.from)
          break
        }
      }
      const fenceIndent = Math.max(0, Math.min(3, openCol - containerCol))

      let code = textNodes.map((piece) => normalized.slice(piece.from, piece.to)).join('')
      if (fenceIndent > 0) {
        const stripRe = new RegExp(`^ {1,${fenceIndent}}`)
        code = code
          .split('\n')
          .map((line) => line.replace(stripRe, ''))
          .join('\n')
      }

      const command = extractReplyBlockCommand(code, lang, platform)
      if (command !== null) {
        commands.add(command)
      }
      return false
    },
  })
  return commands
}

/**
 * Verifies that `command` matches the exact full extracted command of a runnable shell code block
 * in `markdownSource` for `platform`, after CRLF normalization and safety validation.
 */
export function hasReplyCommandInMarkdown(
  markdownSource: string,
  command: string,
  platform: Platform,
): boolean {
  if (typeof command !== 'string') return false
  const normalizedCommand = normalizeReplyCrlf(command)
  if (!isSafeReplyCommand(normalizedCommand)) return false
  return extractReplyCommands(markdownSource, platform).has(normalizedCommand)
}

/** Standalone / unbound fallback: refuse host:terminal-call immediately without hanging callIds. */
export function answerUnboundTerminalCall(
  host: Partial<TerminalCallHost>,
  message: HostToMain,
): boolean {
  if (message.type === 'host:terminal-turn-ended') return true
  if (message.type !== 'host:terminal-call') return false
  if (!Number.isSafeInteger(message.callId)) return true
  const answer: TerminalCallAnswer = isTerminalCall(message.call)
    ? { error: { code: 'unavailable', message: TERMINAL_UNAVAILABLE } }
    : { error: { code: 'failed', message: TERMINAL_INVALID } }
  try {
    host.terminalResult?.(message.callId, answer)
  } catch {
    // Ignore disconnected host errors.
  }
  return true
}

/**
 * Trusted local AgentHost -> TerminalService binding for GPUI live sessions.
 * Construction performs no I/O; TerminalService is created lazily on the first host:terminal-call.
 * Every callId settles exact-once across success, error, unbind and close without blocking shutdown.
 */
export class LiveTerminalBinding {
  private binding: { provider: TerminalServiceProvider } | null = null
  private readonly pending = new Map<string, (message: string) => void>()
  private closed = false
  private seq = 0

  bind(provider: TerminalServiceProvider): () => void {
    if (this.closed) return () => {}
    if (this.binding) {
      this.abortPending(TERMINAL_UNAVAILABLE)
    }
    const entry = { provider }
    this.binding = entry
    return () => {
      if (this.binding !== entry) return
      this.binding = null
      this.abortPending(TERMINAL_UNAVAILABLE)
    }
  }

  /** Whether any terminal tool call is pending or any local terminal tab is open (including detached). */
  hasActiveTerminals(): boolean {
    if (this.closed) return false
    if (this.pending.size > 0) return true
    const provider = this.binding?.provider
    if (!provider) return false
    try {
      const service = provider.peek ? provider.peek() : provider.get()
      return service?.hasActiveTerminals?.() === true
    } catch {
      // A failed inspection cannot establish that it is safe to park the process.
      return true
    }
  }

  handle(host: TerminalCallHost, message: HostToMain): boolean {
    if (message.type === 'host:terminal-turn-ended') {
      if (!this.closed && typeof message.sessionId === 'string' && message.sessionId.length > 0) {
        const provider = this.binding?.provider
        if (provider) {
          try {
            const service = provider.peek ? provider.peek() : provider.get()
            service?.turnEnded(message.sessionId)
          } catch {
            // Never propagate host event handler errors back into AgentHost.
          }
        }
      }
      return true
    }
    if (message.type !== 'host:terminal-call') return false
    if (!Number.isSafeInteger(message.callId)) return true
    void this.dispatchCall(host, message.callId, message.call)
    return true
  }

  private createSettler(
    host: TerminalCallHost,
    callId: number,
  ): (answer: TerminalCallAnswer) => void {
    const key = `terminal:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: TerminalCallAnswer): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      try {
        host.terminalResult(callId, answer)
      } catch {
        // Ignore disconnected host errors.
      }
    }
    this.pending.set(key, (message) => settle({ error: { code: 'unavailable', message } }))
    return settle
  }

  private abortPending(message: string): void {
    for (const abort of [...this.pending.values()]) abort(message)
    this.pending.clear()
  }

  private async dispatchCall(host: TerminalCallHost, callId: number, raw: unknown): Promise<void> {
    const settle = this.createSettler(host, callId)
    if (!isTerminalCall(raw)) {
      settle({ error: { code: 'failed', message: TERMINAL_INVALID } })
      return
    }
    if (this.closed) {
      settle({ error: { code: 'unavailable', message: TERMINAL_CLOSED } })
      return
    }
    const active = this.binding
    if (!active) {
      settle({ error: { code: 'unavailable', message: TERMINAL_UNAVAILABLE } })
      return
    }
    let service: TerminalAgentService | null
    try {
      service = await active.provider.get()
    } catch {
      settle({ error: { code: 'unavailable', message: TERMINAL_UNAVAILABLE } })
      return
    }
    if (!service || this.closed || this.binding !== active) {
      settle({
        error: {
          code: 'unavailable',
          message: this.closed ? TERMINAL_CLOSED : TERMINAL_UNAVAILABLE,
        },
      })
      return
    }
    try {
      const answer = await service.agentCall(raw)
      // Unbind and close have already settled pending calls.
      if (this.closed || this.binding !== active) return
      if (!isValidTerminalAnswer(answer)) {
        settle({ error: { code: 'failed', message: TERMINAL_FAILED } })
        return
      }
      settle(answer)
    } catch {
      settle({ error: { code: 'failed', message: TERMINAL_FAILED } })
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.binding = null
    this.abortPending(TERMINAL_CLOSED)
  }
}
