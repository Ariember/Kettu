// Live computer-use session control service for GPUI --live mode.
// Maps explicit user actions (status, stop, takeOver, handBack, show, remoteControl) to real
// AgentHost RPCs (`computer.stop`, `computer.takeOver`, `computer.handBack`, `computer.show`,
// `computer.remoteControl`) and local-hold routing with strict target `sessionId` verification so
// controlling a background or remote-caller hold never mis-targets the active chat row.
import type {
  ComputerControl,
  ComputerHold,
  RemoteComputerControlAction,
  RemoteComputerHoldSnapshot,
} from '@shared/computer-use'
import { PortRequestError } from '@shared/port-rpc'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

export type ComputerControlAction =
  'status' | 'stop' | 'takeOver' | 'handBack' | 'show' | 'remoteControl'

export type LocalComputerControlAction = 'take-over' | 'hand-back' | 'stop'

/**
 * Accepts either a full `ComputerHold` from AgentHost or a lightweight test snapshot.
 */
export type ComputerHoldSnapshot =
  | ComputerHold
  | {
      sessionId: string
      agentId?: string | null
      agentName?: string | null
      app?: string | null
      window?: { title?: string | null } | null
      control?: ComputerControl
      paused?: boolean
      sourceHostName?: string | null
      sourceSessionId?: string | null
      targetHostName?: string | null
    }

export interface WireComputerHoldFields {
  held: boolean
  sessionId: string | null
  agentId: string | null
  agentName: string | null
  app: string | null
  windowTitle: string | null
  hasWindow: boolean
  control: ComputerControl | null
  paused: boolean
  sourceHostName: string | null
  sourceSessionId: string | null
  targetHostName: string | null
}

export interface WireComputerHoldEvent extends WireComputerHoldFields {
  event: 'computerHold'
}

export interface WireComputerControlStatus extends WireComputerHoldFields {
  ok: true
  matchesSession: boolean
  platform: NodeJS.Platform
  supportsLocalShow: boolean
  remoteWorkspace: boolean
}

export interface WireComputerControlResult {
  ok: true
  action: Exclude<ComputerControlAction, 'status'>
  sessionId: string
  hold?: { app: string | null; paused: boolean } | null
}

export interface ComputerControlServiceOptions {
  remoteWorkspace?: boolean
  platform?: NodeJS.Platform
  getHold?: () => ComputerHoldSnapshot | null
  onStopLocal?: () => void
  /**
   * Routes local hold control directly through `AgentHost.computerControl` for holds owned by
   * incoming paired remote Agents (whose synthetic `sessionId` is not a local writable session).
   */
  controlLocalHold?: (sessionId: string, action: LocalComputerControlAction) => void
}

const SIMPLE_KEYS = new Set(['action', 'sessionId'])
const REMOTE_KEYS = new Set(['action', 'remoteAction', 'sessionId'])
const VALID_REMOTE_ACTIONS = new Set<RemoteComputerControlAction>([
  'take-over',
  'hand-back',
  'stop',
  'release',
])
const MAX_SESSION_ID_CHARS = 256

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function cleanOptionalText(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  return trimmed.length > 0 ? trimmed : null
}

function holdControlOf(hold: ComputerHoldSnapshot): ComputerControl {
  if (hold.control === 'you' || hold.control === 'agent') return hold.control
  if ('paused' in hold && hold.paused === true) return 'you'
  return 'agent'
}

/**
 * Projects a `ComputerHold` (or null) into the sanitized wire fields pushed on `computerHold`
 * events and returned by `status`, keeping `appPath` off the wire and deriving `paused`
 * consistently from `hold.control`.
 */
export function projectComputerHoldFields(
  hold: ComputerHoldSnapshot | null,
): WireComputerHoldFields {
  if (!hold) {
    return {
      held: false,
      sessionId: null,
      agentId: null,
      agentName: null,
      app: null,
      windowTitle: null,
      hasWindow: false,
      control: null,
      paused: false,
      sourceHostName: null,
      sourceSessionId: null,
      targetHostName: null,
    }
  }
  const control = holdControlOf(hold)
  return {
    held: true,
    sessionId: cleanOptionalText(hold.sessionId),
    agentId: cleanOptionalText(hold.agentId),
    agentName: cleanOptionalText(hold.agentName),
    app: cleanOptionalText(hold.app),
    windowTitle: cleanOptionalText(hold.window?.title),
    hasWindow: hold.window != null,
    control,
    paused: control === 'you',
    sourceHostName: cleanOptionalText(hold.sourceHostName),
    sourceSessionId: cleanOptionalText(hold.sourceSessionId),
    targetHostName: cleanOptionalText(hold.targetHostName),
  }
}

/** Builds the pushed `computerHold` event payload for `LocalComputer.listen` / `handle`. */
export function projectComputerHoldEvent(hold: ComputerHoldSnapshot | null): WireComputerHoldEvent {
  return {
    event: 'computerHold',
    ...projectComputerHoldFields(hold),
  }
}

function isPortRequestErrorLike(error: unknown): error is { code: string; data?: unknown } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function classifyError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  if (isPortRequestErrorLike(error)) {
    if (error.code === 'invalid_params') return new PreviewError('invalid_request')
    if (error.code === 'restricted' || error.code === 'forbidden') {
      return new PreviewError('operation_restricted')
    }
    if (error.code === 'not_found') return new PreviewError('not_found')
    if (error.code === 'conflict') return new PreviewError('conflict')
    if (error.code === 'busy') return new PreviewError('session_busy')
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function parseOptionalSessionId(raw: unknown): string | undefined {
  if (raw === undefined) return undefined
  if (typeof raw !== 'string') throw new PreviewError('invalid_request')
  const trimmed = raw.trim()
  if (trimmed.length === 0 || trimmed.length > MAX_SESSION_ID_CHARS || /[\p{Cc}]/u.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseAction(
  data: unknown,
):
  | { action: 'status' | 'stop' | 'takeOver' | 'handBack' | 'show'; sessionId?: string }
  | { action: 'remoteControl'; remoteAction: RemoteComputerControlAction; sessionId?: string } {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  if (action === 'remoteControl') {
    for (const key of Object.keys(data)) {
      if (!REMOTE_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    if (
      typeof data.remoteAction !== 'string' ||
      !VALID_REMOTE_ACTIONS.has(data.remoteAction as RemoteComputerControlAction)
    ) {
      throw new PreviewError('invalid_request')
    }
    return {
      action: 'remoteControl',
      remoteAction: data.remoteAction as RemoteComputerControlAction,
      sessionId: parseOptionalSessionId(data.sessionId),
    }
  }
  if (
    action !== 'status' &&
    action !== 'stop' &&
    action !== 'takeOver' &&
    action !== 'handBack' &&
    action !== 'show'
  ) {
    throw new PreviewError('unsupported_op')
  }
  for (const key of Object.keys(data)) {
    if (!SIMPLE_KEYS.has(key)) throw new PreviewError('unexpected_field')
  }
  return { action, sessionId: parseOptionalSessionId(data.sessionId) }
}

export class ComputerControlService {
  private readonly remoteWorkspace: boolean
  private readonly platform: NodeJS.Platform
  private readonly getHold: (() => ComputerHoldSnapshot | null) | undefined
  private readonly onStopLocal: (() => void) | undefined
  private readonly controlLocalHold:
    ((sessionId: string, action: LocalComputerControlAction) => void) | undefined
  private closed = false

  constructor(
    private readonly context: ServiceContext,
    options?: ComputerControlServiceOptions,
  ) {
    this.remoteWorkspace = options?.remoteWorkspace === true
    this.platform = options?.platform ?? process.platform
    this.getHold = options?.getHold
    this.onStopLocal = options?.onStopLocal
    this.controlLocalHold = options?.controlLocalHold
  }

  async close(): Promise<void> {
    this.closed = true
  }

  private tryRowSession(id: number): string | null {
    try {
      return this.context.session(id)
    } catch {
      return null
    }
  }

  private resolveTargetSession(
    id: number,
    explicitSessionId: string | undefined,
    hold: ComputerHoldSnapshot | null,
  ): string {
    if (explicitSessionId !== undefined) {
      if (this.getHold) {
        if (!hold) throw new PreviewError('not_found')
        if (hold.sessionId !== explicitSessionId) throw new PreviewError('conflict')
      }
      return explicitSessionId
    }
    const rowSessionId = this.context.session(id)
    if (this.getHold && hold && hold.sessionId !== rowSessionId) {
      // Never silently redirect or operate on the wrong session when a background session holds
      // the computer; callers must pass the explicit holding `sessionId`.
      throw new PreviewError('conflict')
    }
    return rowSessionId
  }

  async handle(
    id: number,
    _token: number,
    data: unknown,
  ): Promise<WireComputerControlStatus | WireComputerControlResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const req = parseAction(data)
    const hold = this.getHold?.() ?? null

    if (req.action === 'status') {
      const rowSessionId = req.sessionId ?? this.tryRowSession(id)
      const fields = projectComputerHoldFields(hold)
      return {
        ok: true,
        ...fields,
        matchesSession: fields.held && rowSessionId !== null && fields.sessionId === rowSessionId,
        platform: this.platform,
        supportsLocalShow:
          !this.remoteWorkspace && fields.hasWindow && fields.targetHostName === null,
        remoteWorkspace: this.remoteWorkspace,
      }
    }

    const sessionId = this.resolveTargetSession(id, req.sessionId, hold)

    if (req.action === 'show' && (this.remoteWorkspace || hold?.targetHostName)) {
      // `computer.show` brings a local window to front and is restricted on remote workspaces
      // or when a local session is driving a paired remote computer.
      throw new PreviewError('operation_restricted')
    }

    const isIncomingRemoteHold = Boolean(hold?.sourceHostName) && hold?.sessionId === sessionId

    try {
      switch (req.action) {
        case 'stop':
          this.onStopLocal?.()
          if (isIncomingRemoteHold && this.controlLocalHold) {
            this.controlLocalHold(sessionId, 'stop')
          } else {
            await this.context.port.request('computer.stop', { sessionId })
          }
          return { ok: true, action: 'stop', sessionId, hold: null }
        case 'takeOver':
          if (isIncomingRemoteHold && this.controlLocalHold) {
            this.controlLocalHold(sessionId, 'take-over')
          } else {
            await this.context.port.request('computer.takeOver', { sessionId })
          }
          return {
            ok: true,
            action: 'takeOver',
            sessionId,
            hold: { app: cleanOptionalText(hold?.app), paused: true },
          }
        case 'handBack':
          if (isIncomingRemoteHold && this.controlLocalHold) {
            this.controlLocalHold(sessionId, 'hand-back')
          } else {
            await this.context.port.request('computer.handBack', { sessionId })
          }
          return {
            ok: true,
            action: 'handBack',
            sessionId,
            hold: { app: cleanOptionalText(hold?.app), paused: false },
          }
        case 'show':
          await this.context.port.request('computer.show', { sessionId })
          return { ok: true, action: 'show', sessionId }
        case 'remoteControl': {
          const res = (await this.context.port.request('computer.remoteControl', {
            sourceSessionId: sessionId,
            action: req.remoteAction,
          })) as { hold?: RemoteComputerHoldSnapshot | null } | undefined
          const nextHold = res?.hold
            ? { app: cleanOptionalText(res.hold.app), paused: res.hold.control === 'you' }
            : null
          return { ok: true, action: 'remoteControl', sessionId, hold: nextHold }
        }
      }
    } catch (error: unknown) {
      throw classifyError(error)
    }
  }
}
