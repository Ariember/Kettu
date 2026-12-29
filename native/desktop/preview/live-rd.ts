// Live Remote Desktop service (`rd`) for GPUI `--live` mode.
// Uses the shared lazy-started `RemoteHub` (`hub.list` + `hub.client`) and the existing
// `attachRemoteDesktopViewerPort` binary Data Lane (`rd/control` + `rd/video`), never bypassing
// relay restrictions and never enabling local computer remote control.
import { Buffer } from 'node:buffer'
import { performance } from 'node:perf_hooks'
import { clearInterval, clearTimeout, setInterval, setTimeout } from 'node:timers'
import type { PortChannel } from '@shared/port-channel'
import {
  isRemoteDesktopDisplay,
  isRemoteDesktopMode,
  isRemoteDesktopNoticeCode,
  isRemoteDesktopQuality,
  REMOTE_DESKTOP_CLOSE_REASONS,
  REMOTE_DESKTOP_CURSOR_SHAPES,
  REMOTE_DESKTOP_IDLE_SUSPEND_MS,
  REMOTE_DESKTOP_MAX_DISPLAY_INDEX,
  REMOTE_DESKTOP_MAX_VIDEO_PAYLOAD_BYTES,
  REMOTE_DESKTOP_VIDEO_HEADER_BYTES,
  sanitizeRemoteDesktopInputEvent,
  type RemoteDesktopAgentOperator,
  type RemoteDesktopBinaryViewerOpenParams,
  type RemoteDesktopCloseReason,
  type RemoteDesktopCodec,
  type RemoteDesktopControllerInfo,
  type RemoteDesktopCursorShape,
  type RemoteDesktopDisplay,
  type RemoteDesktopHostToViewerControl,
  type RemoteDesktopInputEvent,
  type RemoteDesktopMode,
  type RemoteDesktopNoticeCode,
  type RemoteDesktopQuality,
  type RemoteDesktopRouteKind,
  type RemoteDesktopSessionStats,
  type RemoteDesktopVideoPacket,
  type RemoteDesktopViewerError,
  type RemoteDesktopViewerInbound,
  type RemoteDesktopViewerOutbound,
  type RemoteDesktopViewerToHostControl,
} from '@shared/remote-desktop'
import {
  parseClipboardPart,
  type RemoteDesktopOwnClipboard,
} from '@shared/remote-desktop-clipboard'
import { ViewerClipboard } from '@shared/remote-desktop-viewer-clipboard'
import type { LogFn } from '../../../src/agent-host/storage'
import type { HostClient } from '../../../src/remote-host/client'
import { attachRemoteDesktopViewerPort } from '../../../src/remote-host/rd-viewer-bridge'
import {
  IMAGE_PREVIEW_LIMIT,
  inspectImageBytes,
  MAX_IMAGE_DIMENSION,
  MAX_IMAGE_PIXELS,
} from './live-files'
import type { RemoteEvent, RemoteHostRow, RemoteHub } from './live-remote-hub'
import type { ServiceContext } from './live-services'
import { parseEntryId, PreviewError, toSafeErrorCode } from './protocol'

const MAX_HOSTS = 128
const MAX_DISPLAYS = 16
const MAX_JPEG_BYTES = Math.min(REMOTE_DESKTOP_MAX_VIDEO_PAYLOAD_BYTES, IMAGE_PREVIEW_LIMIT)
const MAX_FRAME_DIM = MAX_IMAGE_DIMENSION
const MAX_FRAME_PIXELS = MAX_IMAGE_PIXELS
const MAX_INITIAL_INVALID_FRAMES = 5
const MAX_CONSECUTIVE_INVALID_FRAMES = 15
const MIN_FRAME_INTERVAL_MS = 50
const MAX_UNACKED_FRAMES = 2
const ACK_STALE_MS = 1_500
const KEYFRAME_THROTTLE_MS = 300
const RTT_PING_INTERVAL_MS = 2_000
const STATS_EMIT_INTERVAL_MS = 1_000
const MAX_RETRY_AFTER_MS = 3_600_000
const MAX_SAMPLE_HISTORY = 256
const MAX_PENDING_OUTBOUND = 64
const MAX_SESSION_SEQ = 0xffff_ffff

const LIST_KEYS = new Set(['action', 'refresh'])
const OPEN_KEYS = new Set(['action', 'hostId', 'quality', 'displayIndex', 'bypassP2pBackoff'])
const CLOSE_KEYS = new Set(['action', 'sessionSeq'])
const PAUSE_KEYS = new Set(['action', 'sessionSeq', 'paused'])
const SESSION_ONLY_KEYS = new Set(['action', 'sessionSeq'])
const SET_MODE_KEYS = new Set(['action', 'sessionSeq', 'mode'])
const SET_QUALITY_KEYS = new Set(['action', 'sessionSeq', 'quality'])
const SELECT_DISPLAY_KEYS = new Set(['action', 'sessionSeq', 'displayIndex'])
const INPUT_KEYS = new Set(['action', 'sessionSeq', 'event'])
const ACK_KEYS = new Set(['action', 'sessionSeq', 'seq', 'decodeMs'])

const ALLOWED_ROUTES: ReadonlySet<string> = new Set<RemoteDesktopRouteKind>([
  'lan-direct',
  'direct',
  'p2p',
  'own-relay',
  'ssh',
  'local',
  'relay',
])
const ALLOWED_CLOSE_REASONS: ReadonlySet<string> = new Set<string>(REMOTE_DESKTOP_CLOSE_REASONS)
const ALLOWED_CURSOR_SHAPES: ReadonlySet<string> = new Set<string>(REMOTE_DESKTOP_CURSOR_SHAPES)
const ALLOWED_P2P_REASONS: ReadonlySet<string> = new Set([
  'symmetric_nat',
  'udp_blocked',
  'timeout',
  'rate_limited',
  'unsupported',
  'ice_failed',
])

export type WireRdP2pReason =
  'symmetric_nat' | 'udp_blocked' | 'timeout' | 'rate_limited' | 'unsupported' | 'ice_failed'

export type WireRdErrorCode =
  | 'restricted'
  | 'host_offline'
  | 'not_found'
  | 'permission_denied'
  | 'busy'
  | 'timeout'
  | 'unavailable'
  | 'binary_unsupported'
  | 'unsupported_codec'
  | 'frame_too_large'
  | 'invalid_frame'
  | 'connection_failed'

export type WireRdCloseReason = RemoteDesktopCloseReason | 'user' | 'transport_dropped'

export interface WireRdError {
  code: WireRdErrorCode
  officialRelayRestricted?: boolean
  p2pReason?: WireRdP2pReason
  retryAfterMs?: number
}

export interface WireRdHost {
  id: string
  name: string
  platform: string
  online: boolean
  state: string
  version: string
  via: string | null
  supportsDataLane: boolean
  supportsP2p: boolean
  onBlockedRdRelay: boolean
}

export interface WireRdController {
  viewerId: string
  deviceName: string
  via: 'direct' | 'p2p' | 'relay' | 'local'
  callerKind?: 'local' | 'remote' | 'agent'
  agentName?: string
  sourceHostName?: string
}

export interface WireRdAgentOperator {
  agentName: string
  sourceHostName?: string
}

export interface WireRdSessionSummary {
  clipboard?: boolean
  sessionSeq: number
  hostId: string
  hostName: string
  phase: 'connecting' | 'p2p' | 'live' | 'paused' | 'closed' | 'error'
  mode: RemoteDesktopMode
  quality: RemoteDesktopQuality
  routeKind: RemoteDesktopRouteKind | null
  viewerId: string | null
  displays: RemoteDesktopDisplay[]
  activeDisplayIndex: number
  width: number | null
  height: number | null
  activeController: WireRdController | null
  agentOperator: WireRdAgentOperator | null
  idleRemainingMs?: number
}

export interface RdServiceOptions {
  clipboard?: {
    own: RemoteDesktopOwnClipboard
    enabled(): boolean
    onChange(listener: () => void): () => void
  }
  attachViewerPort?: typeof attachRemoteDesktopViewerPort
  monotonicMs?: () => number
  minFrameIntervalMs?: number
  maxUnackedFrames?: number
  ackStaleMs?: number
  pingIntervalMs?: number
  statsIntervalMs?: number
  idleSuspendMs?: number
}

type ParsedRequest =
  | { action: 'list'; refresh: boolean }
  | {
      action: 'open'
      hostId: string
      quality: RemoteDesktopQuality
      displayIndex?: number
      bypassP2pBackoff: boolean
    }
  | { action: 'close'; sessionSeq?: number }
  | { action: 'pause'; sessionSeq: number; paused: boolean }
  | { action: 'setMode'; sessionSeq: number; mode: RemoteDesktopMode }
  | { action: 'takeOver'; sessionSeq: number }
  | { action: 'setQuality'; sessionSeq: number; quality: RemoteDesktopQuality }
  | { action: 'selectDisplay'; sessionSeq: number; displayIndex: number }
  | { action: 'input'; sessionSeq: number; event: RemoteDesktopInputEvent }
  | { action: 'releaseAll'; sessionSeq: number }
  | { action: 'clipboardFocus' | 'clipboardPaste'; sessionSeq: number }
  | { action: 'requestKeyframe'; sessionSeq: number }
  | { action: 'ack'; sessionSeq: number; seq: number; decodeMs?: number }

interface PendingJpegFrame {
  seq: number
  displayIndex: number
  width: number
  height: number
  cursorIncluded: boolean
  payload: Uint8Array
}

interface ViewerBridgeEnd {
  send(message: RemoteDesktopViewerOutbound): void
  close(): void
}

interface ActiveSession {
  readonly sessionSeq: number
  readonly hostId: string
  hostName: string
  phase: 'connecting' | 'p2p' | 'live' | 'paused' | 'closed' | 'error'
  /** Explicit local user opt-in via `setMode('control')` or `takeOver`. Cleared on view/revoke. */
  userWantsControl: boolean
  /** Remote host confirmation of control mode for this session while `userWantsControl` is true. */
  remoteConfirmedControl: boolean
  readonly offeredClipboard: boolean
  sharesClipboard: boolean
  clipboard: { viewer: ViewerClipboard; lifetime: AbortController } | null
  quality: RemoteDesktopQuality
  codec: RemoteDesktopCodec
  routeKind: RemoteDesktopRouteKind | null
  viewerId: string | null
  displays: RemoteDesktopDisplay[]
  activeDisplayIndex: number
  width: number | null
  height: number | null
  hardware: boolean
  activeController: WireRdController | null
  agentOperator: WireRdAgentOperator | null
  bridge: ViewerBridgeEnd
  closed: boolean
  hasFrame: boolean
  lastFrameEmitAt: number
  lastEmittedSeq: number
  lastAckedSeq: number
  inFlightFrames: number
  pendingFrame: PendingJpegFrame | null
  frameTimer: ReturnType<typeof setTimeout> | null
  pausedAtMs: number | null
  idleTimer: ReturnType<typeof setTimeout> | null
  pingSeq: number
  pingTimer: ReturnType<typeof setInterval> | null
  statsTimer: ReturnType<typeof setInterval> | null
  lastKeyframeAt: number
  frameTimes: number[]
  byteSamples: { at: number; bytes: number }[]
  droppedFrames: number
  consecutiveInvalidFrames: number
  consecutiveNonJpegFrames: number
  rttMs: number | null
  decodeMs: number | null
  hostStats: RemoteDesktopSessionStats | null
}

const NOOP_LOG: LogFn = () => {}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(raw: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function cleanSingleLine(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  return value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
    .trim()
    .slice(0, maxLen)
}

function safeId(value: unknown): string {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) throw new PreviewError('invalid_request')
  return id
}

function parseSessionSeq(value: unknown): number {
  if (
    typeof value !== 'number' ||
    !Number.isInteger(value) ||
    value < 1 ||
    value > MAX_SESSION_SEQ
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function nonNegFinite(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null
}

function safeRouteKind(value: unknown): RemoteDesktopRouteKind | null {
  return typeof value === 'string' && ALLOWED_ROUTES.has(value)
    ? (value as RemoteDesktopRouteKind)
    : null
}

function safeCloseReason(value: unknown): RemoteDesktopCloseReason | null {
  return typeof value === 'string' && ALLOWED_CLOSE_REASONS.has(value)
    ? (value as RemoteDesktopCloseReason)
    : null
}

function safeCursorShape(value: unknown): RemoteDesktopCursorShape {
  return typeof value === 'string' && ALLOWED_CURSOR_SHAPES.has(value)
    ? (value as RemoteDesktopCursorShape)
    : 'arrow'
}

function safeP2pReason(value: unknown): WireRdP2pReason | undefined {
  return typeof value === 'string' && ALLOWED_P2P_REASONS.has(value)
    ? (value as WireRdP2pReason)
    : undefined
}

function effectiveModeOf(session: ActiveSession): RemoteDesktopMode {
  return session.userWantsControl && session.remoteConfirmedControl ? 'control' : 'view'
}

type JpegValidationResult =
  | { ok: true; width: number; height: number }
  | { ok: false; code: 'frame_too_large' | 'invalid_frame' }

function validateJpegFrame(packet: RemoteDesktopVideoPacket): JpegValidationResult {
  const bytes = packet.payload
  if (!(bytes instanceof Uint8Array) || bytes.byteLength < 4) {
    return { ok: false, code: 'invalid_frame' }
  }
  if (bytes.byteLength > MAX_JPEG_BYTES) {
    return { ok: false, code: 'frame_too_large' }
  }
  // Always inspect actual JPEG SOF header bytes first; never trust packet header dims alone.
  const buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const inspected = inspectImageBytes('image/jpeg', buf)
  if (inspected.kind === 'too-large') {
    return { ok: false, code: 'frame_too_large' }
  }
  if (inspected.kind !== 'ok') {
    return { ok: false, code: 'invalid_frame' }
  }
  const { width, height } = inspected
  if (
    !Number.isInteger(width) ||
    !Number.isInteger(height) ||
    width <= 0 ||
    height <= 0 ||
    width > MAX_FRAME_DIM ||
    height > MAX_FRAME_DIM ||
    width * height > MAX_FRAME_PIXELS
  ) {
    return { ok: false, code: 'frame_too_large' }
  }
  return { ok: true, width, height }
}

function projectDisplays(raw: unknown): RemoteDesktopDisplay[] {
  if (!Array.isArray(raw)) return []
  const out: RemoteDesktopDisplay[] = []
  for (const item of raw) {
    if (!isRemoteDesktopDisplay(item)) continue
    out.push({
      id: item.id,
      index: item.index,
      name: cleanSingleLine(item.name, 80) || `Display ${item.index + 1}`,
      width: item.width,
      height: item.height,
      scaleFactor: item.scaleFactor,
      primary: item.primary,
    })
    if (out.length >= MAX_DISPLAYS) break
  }
  return out
}

function projectController(
  raw: RemoteDesktopControllerInfo | null | undefined,
): WireRdController | null {
  if (!raw || typeof raw !== 'object') return null
  const viewerId = cleanSingleLine(raw.viewerId, 64)
  if (!viewerId) return null
  const via =
    raw.via === 'direct' || raw.via === 'p2p' || raw.via === 'relay' || raw.via === 'local'
      ? raw.via
      : 'direct'
  const callerKind =
    raw.callerKind === 'local' || raw.callerKind === 'remote' || raw.callerKind === 'agent'
      ? raw.callerKind
      : undefined
  const agentName = cleanSingleLine(raw.agentName, 80)
  const sourceHostName = cleanSingleLine(raw.sourceHostName, 80)
  return {
    viewerId,
    deviceName: cleanSingleLine(raw.deviceName, 80) || 'Device',
    via,
    ...(callerKind ? { callerKind } : {}),
    ...(agentName ? { agentName } : {}),
    ...(sourceHostName ? { sourceHostName } : {}),
  }
}

function projectAgentOperator(
  raw: RemoteDesktopAgentOperator | null | undefined,
): WireRdAgentOperator | null {
  if (!raw || typeof raw !== 'object') return null
  const agentName = cleanSingleLine(raw.agentName, 80)
  if (!agentName) return null
  const sourceHostName = cleanSingleLine(raw.sourceHostName, 80)
  return {
    agentName,
    ...(sourceHostName ? { sourceHostName } : {}),
  }
}

function projectViewerError(error: RemoteDesktopViewerError): WireRdError {
  const officialRelayRestricted = error.officialRelayRestricted === true
  const p2pReason = safeP2pReason(error.p2pReason)
  const retryAfterMs =
    typeof error.retryAfterMs === 'number' &&
    Number.isFinite(error.retryAfterMs) &&
    error.retryAfterMs > 0
      ? Math.min(MAX_RETRY_AFTER_MS, Math.round(error.retryAfterMs))
      : undefined

  let code: WireRdErrorCode
  if (officialRelayRestricted || error.code === 'restricted') {
    code = 'restricted'
  } else if (error.code === 'not_found') {
    code = 'not_found'
  } else if (error.code === 'forbidden' || error.code === 'permission_denied') {
    code = 'permission_denied'
  } else if (error.code === 'busy') {
    code = 'busy'
  } else if (error.code === 'timeout') {
    code = 'timeout'
  } else if (error.code === 'unavailable') {
    code = 'unavailable'
  } else {
    code = 'connection_failed'
  }

  return {
    code,
    ...(officialRelayRestricted ? { officialRelayRestricted: true } : {}),
    ...(p2pReason ? { p2pReason } : {}),
    ...(retryAfterMs !== undefined ? { retryAfterMs } : {}),
  }
}

function createLocalViewerPort(
  onInbound: (msg: RemoteDesktopViewerInbound) => void,
  onBridgeClose: () => void,
): { bridgePort: PortChannel<RemoteDesktopViewerInbound>; viewerEnd: ViewerBridgeEnd } {
  let closed = false
  let bridgeMessageHandler: ((data: unknown) => void) | null = null
  let bridgeCloseHandler: (() => void) | null = null
  const pendingToBridge: RemoteDesktopViewerOutbound[] = []

  const closeBoth = (notifyViewer: boolean, notifyBridge: boolean): void => {
    if (closed) return
    closed = true
    pendingToBridge.length = 0
    const bClose = bridgeCloseHandler
    bridgeMessageHandler = null
    bridgeCloseHandler = null
    if (notifyBridge && bClose) {
      try {
        bClose()
      } catch {
        // Ignore bridge cleanup errors.
      }
    }
    if (notifyViewer) {
      try {
        onBridgeClose()
      } catch {
        // Ignore viewer cleanup errors.
      }
    }
  }

  const bridgePort: PortChannel<RemoteDesktopViewerInbound> = {
    send(msg) {
      if (closed) return
      onInbound(msg)
    },
    onMessage(listener) {
      if (closed) return
      bridgeMessageHandler = listener
      for (const queued of pendingToBridge.splice(0)) {
        if (closed) break
        listener(queued)
      }
    },
    onClose(listener) {
      if (closed) return
      bridgeCloseHandler = listener
    },
    close() {
      closeBoth(true, false)
    },
  }

  const viewerEnd: ViewerBridgeEnd = {
    send(msg) {
      if (closed) return
      if (bridgeMessageHandler) {
        bridgeMessageHandler(msg)
      } else if (pendingToBridge.length < MAX_PENDING_OUTBOUND) {
        pendingToBridge.push(msg)
      }
    },
    close() {
      closeBoth(false, true)
    },
  }

  return { bridgePort, viewerEnd }
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'list': {
      assertAllowedKeys(data, LIST_KEYS)
      if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return { action: 'list', refresh: data.refresh === true }
    }
    case 'open': {
      assertAllowedKeys(data, OPEN_KEYS)
      const hostId = safeId(data.hostId)
      const quality: RemoteDesktopQuality =
        data.quality === undefined
          ? 'auto'
          : isRemoteDesktopQuality(data.quality)
            ? data.quality
            : (() => {
                throw new PreviewError('invalid_request')
              })()
      let displayIndex: number | undefined
      if (data.displayIndex !== undefined) {
        if (
          typeof data.displayIndex !== 'number' ||
          !Number.isInteger(data.displayIndex) ||
          data.displayIndex < 0 ||
          data.displayIndex > REMOTE_DESKTOP_MAX_DISPLAY_INDEX
        ) {
          throw new PreviewError('invalid_request')
        }
        displayIndex = data.displayIndex
      }
      if (data.bypassP2pBackoff !== undefined && typeof data.bypassP2pBackoff !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'open',
        hostId,
        quality,
        ...(displayIndex !== undefined ? { displayIndex } : {}),
        bypassP2pBackoff: data.bypassP2pBackoff === true,
      }
    }
    case 'close': {
      assertAllowedKeys(data, CLOSE_KEYS)
      const sessionSeq =
        data.sessionSeq === undefined ? undefined : parseSessionSeq(data.sessionSeq)
      return { action: 'close', ...(sessionSeq !== undefined ? { sessionSeq } : {}) }
    }
    case 'pause': {
      assertAllowedKeys(data, PAUSE_KEYS)
      const sessionSeq = parseSessionSeq(data.sessionSeq)
      if (typeof data.paused !== 'boolean') throw new PreviewError('invalid_request')
      return { action: 'pause', sessionSeq, paused: data.paused }
    }
    case 'setMode': {
      assertAllowedKeys(data, SET_MODE_KEYS)
      const sessionSeq = parseSessionSeq(data.sessionSeq)
      if (!isRemoteDesktopMode(data.mode)) throw new PreviewError('invalid_request')
      return { action: 'setMode', sessionSeq, mode: data.mode }
    }
    case 'takeOver': {
      assertAllowedKeys(data, SESSION_ONLY_KEYS)
      return { action: 'takeOver', sessionSeq: parseSessionSeq(data.sessionSeq) }
    }
    case 'setQuality': {
      assertAllowedKeys(data, SET_QUALITY_KEYS)
      const sessionSeq = parseSessionSeq(data.sessionSeq)
      if (!isRemoteDesktopQuality(data.quality)) throw new PreviewError('invalid_request')
      return { action: 'setQuality', sessionSeq, quality: data.quality }
    }
    case 'selectDisplay': {
      assertAllowedKeys(data, SELECT_DISPLAY_KEYS)
      const sessionSeq = parseSessionSeq(data.sessionSeq)
      if (
        typeof data.displayIndex !== 'number' ||
        !Number.isInteger(data.displayIndex) ||
        data.displayIndex < 0 ||
        data.displayIndex > REMOTE_DESKTOP_MAX_DISPLAY_INDEX
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'selectDisplay', sessionSeq, displayIndex: data.displayIndex }
    }
    case 'input': {
      assertAllowedKeys(data, INPUT_KEYS)
      const sessionSeq = parseSessionSeq(data.sessionSeq)
      const event = sanitizeRemoteDesktopInputEvent(data.event)
      if (!event) throw new PreviewError('invalid_request')
      return { action: 'input', sessionSeq, event }
    }
    case 'clipboardFocus':
    case 'clipboardPaste': {
      assertAllowedKeys(data, SESSION_ONLY_KEYS)
      return { action: data.action, sessionSeq: parseSessionSeq(data.sessionSeq) }
    }
    case 'releaseAll': {
      assertAllowedKeys(data, SESSION_ONLY_KEYS)
      return { action: 'releaseAll', sessionSeq: parseSessionSeq(data.sessionSeq) }
    }
    case 'requestKeyframe': {
      assertAllowedKeys(data, SESSION_ONLY_KEYS)
      return { action: 'requestKeyframe', sessionSeq: parseSessionSeq(data.sessionSeq) }
    }
    case 'ack': {
      assertAllowedKeys(data, ACK_KEYS)
      const sessionSeq = parseSessionSeq(data.sessionSeq)
      if (
        typeof data.seq !== 'number' ||
        !Number.isInteger(data.seq) ||
        data.seq < 0 ||
        data.seq > 0xffffffff
      ) {
        throw new PreviewError('invalid_request')
      }
      let decodeMs: number | undefined
      if (data.decodeMs !== undefined) {
        if (
          typeof data.decodeMs !== 'number' ||
          !Number.isFinite(data.decodeMs) ||
          data.decodeMs < 0 ||
          data.decodeMs > 60_000
        ) {
          throw new PreviewError('invalid_request')
        }
        decodeMs = data.decodeMs
      }
      return {
        action: 'ack',
        sessionSeq,
        seq: data.seq,
        ...(decodeMs !== undefined ? { decodeMs } : {}),
      }
    }
    default:
      throw new PreviewError('unsupported_op')
  }
}

export class RdService {
  private readonly clipboard: RdServiceOptions['clipboard']
  private readonly unsubscribeClipboard?: () => void
  private readonly attachViewerPort: typeof attachRemoteDesktopViewerPort
  private readonly monotonicMs: () => number
  private readonly minFrameIntervalMs: number
  private readonly maxUnackedFrames: number
  private readonly ackStaleMs: number
  private readonly pingIntervalMs: number
  private readonly statsIntervalMs: number
  private readonly idleSuspendMs: number

  private closing = false
  private hubStarted = false
  private hubUnsub: (() => void) | null = null
  private sessionSeq = 0
  private readonly sessions = new Map<number, ActiveSession>()
  private activeSessionSeq: number | null = null

  constructor(
    private readonly ctx: ServiceContext,
    private readonly hub: RemoteHub,
    options: RdServiceOptions = {},
  ) {
    this.attachViewerPort = options.attachViewerPort ?? attachRemoteDesktopViewerPort
    this.monotonicMs = options.monotonicMs ?? (() => performance.now())
    this.minFrameIntervalMs = options.minFrameIntervalMs ?? MIN_FRAME_INTERVAL_MS
    this.maxUnackedFrames = options.maxUnackedFrames ?? MAX_UNACKED_FRAMES
    this.ackStaleMs = options.ackStaleMs ?? ACK_STALE_MS
    this.pingIntervalMs = options.pingIntervalMs ?? RTT_PING_INTERVAL_MS
    this.statsIntervalMs = options.statsIntervalMs ?? STATS_EMIT_INTERVAL_MS
    this.idleSuspendMs = options.idleSuspendMs ?? REMOTE_DESKTOP_IDLE_SUSPEND_MS
    this.clipboard = options.clipboard
    this.unsubscribeClipboard = this.clipboard?.onChange(() => {
      if (!this.clipboard?.enabled()) {
        for (const session of this.sessions.values()) this.revokeClipboard(session)
      }
    })
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = parseRequest(data)
    switch (req.action) {
      case 'list':
        return this.handleList()
      case 'open':
        return this.handleOpen(req)
      case 'close':
        return this.handleClose(req.sessionSeq)
      case 'pause':
        return this.handlePause(req.sessionSeq, req.paused)
      case 'setMode':
        return this.handleSetMode(req.sessionSeq, req.mode)
      case 'takeOver':
        return this.handleTakeOver(req.sessionSeq)
      case 'setQuality':
        return this.handleSetQuality(req.sessionSeq, req.quality)
      case 'selectDisplay':
        return this.handleSelectDisplay(req.sessionSeq, req.displayIndex)
      case 'input':
        return this.handleInput(req.sessionSeq, req.event)
      case 'clipboardFocus':
      case 'clipboardPaste':
        return this.handleClipboard(req.sessionSeq, req.action)
      case 'releaseAll':
        return this.handleReleaseAll(req.sessionSeq)
      case 'requestKeyframe':
        return this.handleRequestKeyframe(req.sessionSeq)
      case 'ack':
        return this.handleAck(req.sessionSeq, req.seq, req.decodeMs)
    }
  }

  async close(): Promise<void> {
    if (this.closing) return
    this.closing = true
    this.unsubscribeClipboard?.()
    const unsub = this.hubUnsub
    this.hubUnsub = null
    unsub?.()
    this.teardownAll(null, false)
  }

  private activeSession(): ActiveSession | null {
    if (this.activeSessionSeq === null) return null
    const session = this.sessions.get(this.activeSessionSeq) ?? null
    if (!session || session.closed) {
      this.activeSessionSeq = null
      return null
    }
    return session
  }

  private sessionBySeq(sessionSeq: number): ActiveSession | null {
    const session = this.sessions.get(sessionSeq) ?? null
    return session && !session.closed ? session : null
  }

  private async ensureHubStarted(): Promise<void> {
    if (this.closing) throw new PreviewError('request_failed')
    try {
      await this.hub.start()
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (this.closing) throw new PreviewError('request_failed')
    this.hubStarted = true
    if (!this.hubUnsub) {
      this.hubUnsub = this.hub.subscribe((event) => this.onHubEvent(event))
    }
  }

  private safeClient(): HostClient | null {
    if (this.closing || !this.hubStarted) return null
    try {
      return this.hub.client()
    } catch {
      return null
    }
  }

  private localP2pAvailable(): boolean {
    if (this.closing || !this.hubStarted) return false
    const withP2p = this.hub as RemoteHub & { p2pAvailable?: () => boolean }
    if (typeof withP2p.p2pAvailable !== 'function') return false
    try {
      return withP2p.p2pAvailable() === true
    } catch {
      return false
    }
  }

  private projectHosts(): WireRdHost[] {
    if (this.closing || !this.hubStarted) {
      throw new PreviewError('session_closed')
    }
    let rows: RemoteHostRow[]
    try {
      rows = this.hub.list()
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (!Array.isArray(rows)) {
      throw new PreviewError('request_failed')
    }
    const client = this.safeClient()
    const localP2p = this.localP2pAvailable()
    const out: WireRdHost[] = []
    for (const row of rows) {
      if (!row || typeof row.id !== 'string' || !row.id) continue
      const id = cleanSingleLine(row.id, 128)
      if (!id || id !== row.id) continue
      let supportsDataLane = false
      let remoteSupportsP2p = false
      let onBlockedRdRelay = false
      if (client && typeof client.hostRouteInfo === 'function') {
        try {
          const info = client.hostRouteInfo(id)
          supportsDataLane = info.supportsDataLane === true
          remoteSupportsP2p = info.supportsP2p === true
          onBlockedRdRelay = info.onBlockedRdRelay === true || info.onOfficialRelay === true
        } catch {
          // Keep conservative defaults if route metadata is unavailable.
        }
      }
      const via = cleanSingleLine(row.via, 32)
      out.push({
        id,
        name: cleanSingleLine(row.name, 80) || 'Computer',
        platform: cleanSingleLine(row.platform, 32) || 'unknown',
        online: row.online === true,
        state: cleanSingleLine(row.state, 32) || (row.online ? 'online' : 'offline'),
        version: cleanSingleLine(row.version, 32),
        via: via || null,
        supportsDataLane,
        // P2P is only usable when BOTH local WebRTC peers are loaded and the remote host supports it.
        supportsP2p: localP2p && remoteSupportsP2p,
        onBlockedRdRelay,
      })
      if (out.length >= MAX_HOSTS) break
    }
    return out
  }

  private summaryOf(session: ActiveSession): WireRdSessionSummary {
    let idleRemainingMs: number | undefined
    if (session.phase === 'paused' && session.pausedAtMs !== null) {
      const elapsed = Math.max(0, this.monotonicMs() - session.pausedAtMs)
      idleRemainingMs = Math.max(0, Math.round(this.idleSuspendMs - elapsed))
    }
    return {
      sessionSeq: session.sessionSeq,
      hostId: session.hostId,
      hostName: session.hostName,
      phase: session.phase,
      mode: effectiveModeOf(session),
      ...(session.sharesClipboard && { clipboard: true }),
      quality: session.quality,
      routeKind: session.routeKind,
      viewerId: session.viewerId,
      displays: session.displays,
      activeDisplayIndex: session.activeDisplayIndex,
      width: session.width,
      height: session.height,
      activeController: session.activeController,
      agentOperator: session.agentOperator,
      ...(idleRemainingMs !== undefined ? { idleRemainingMs } : {}),
    }
  }

  private emitEvent(data: Record<string, unknown>): void {
    if (this.closing) return
    this.ctx.emit(0, data)
  }

  private emitProjectedHosts(): WireRdHost[] | null {
    if (this.closing || !this.hubStarted) return null
    try {
      const hosts = this.projectHosts()
      this.emitEvent({ event: 'hosts', hosts })
      return hosts
    } catch (error) {
      if (this.closing || !this.hubStarted) return null
      const code = toSafeErrorCode(error, 'request_failed')
      if (code !== 'session_closed' && code !== 'session_not_started') {
        this.emitEvent({ event: 'hostsError', error: code })
      }
      return null
    }
  }

  private onHubEvent(event: RemoteEvent): void {
    if (this.closing || !this.hubStarted) return
    if (event.type === 'changed') {
      const hosts = this.emitProjectedHosts()
      if (!hosts) return
      for (const session of [...this.sessions.values()]) {
        if (session.closed) continue
        const match = hosts.find((h) => h.id === session.hostId)
        if (!match) {
          this.teardownSession(session, 'host_disconnected', true)
        } else {
          session.hostName = match.name
          if (!match.online && session.phase !== 'closed' && session.phase !== 'error') {
            this.teardownSession(session, 'host_disconnected', true)
          }
        }
      }
    } else if (event.type === 'closed') {
      for (const session of [...this.sessions.values()]) {
        if (!session.closed && session.hostId === event.hostId) {
          this.teardownSession(session, 'host_disconnected', true)
        }
      }
      this.emitProjectedHosts()
    } else if (event.type === 'resync') {
      this.emitProjectedHosts()
    }
  }

  private async handleList(): Promise<{
    action: 'list'
    hosts: WireRdHost[]
    session: WireRdSessionSummary | null
    sessions: WireRdSessionSummary[]
  }> {
    await this.ensureHubStarted()
    const hosts = this.projectHosts()
    const active = this.activeSession()
    const summaries = [...this.sessions.values()]
      .filter((session) => !session.closed)
      .map((session) => this.summaryOf(session))
    return {
      action: 'list',
      hosts,
      session: active && active.phase !== 'paused' ? this.summaryOf(active) : null,
      sessions: summaries,
    }
  }

  private async handleOpen(req: Extract<ParsedRequest, { action: 'open' }>): Promise<{
    action: 'open'
    session: WireRdSessionSummary
  }> {
    await this.ensureHubStarted()
    const hosts = this.projectHosts()
    const host = hosts.find((h) => h.id === req.hostId)
    if (!host) throw new PreviewError('not_found')
    if (!host.online) throw new PreviewError('operation_restricted')

    const client = this.safeClient()
    if (!client) throw new PreviewError('request_failed')

    // Tear down any existing session for the same host (including a paused keep-alive one)
    // and any currently unpaused active session, while keeping other hosts' paused keep-alive
    // sessions intact in the pool.
    for (const existing of [...this.sessions.values()]) {
      if (existing.hostId === host.id) {
        this.teardownSession(existing, 'user', false)
      }
    }
    const prevActive = this.activeSession()
    if (prevActive && prevActive.phase !== 'paused') {
      this.teardownSession(prevActive, 'user', false)
    }

    const sessionSeq = ++this.sessionSeq
    let sessionRef: ActiveSession | null = null

    const { bridgePort, viewerEnd } = createLocalViewerPort(
      (msg) => {
        if (!sessionRef || this.sessions.get(sessionSeq) !== sessionRef || sessionRef.closed) {
          return
        }
        this.onBridgeMessage(sessionRef, msg)
      },
      () => {
        if (!sessionRef || this.sessions.get(sessionSeq) !== sessionRef || sessionRef.closed) {
          return
        }
        this.finishClosed(sessionRef, 'transport_dropped')
      },
    )

    const session: ActiveSession = {
      sessionSeq,
      hostId: host.id,
      hostName: host.name,
      phase: host.onBlockedRdRelay && host.supportsP2p ? 'p2p' : 'connecting',
      // Always start strictly read-only until the user explicitly switches to control mode
      // AND the remote host confirms control mode.
      userWantsControl: false,
      remoteConfirmedControl: false,
      offeredClipboard: this.clipboard?.enabled() === true,
      sharesClipboard: false,
      clipboard: null,
      quality: req.quality,
      codec: 'jpeg',
      routeKind: null,
      viewerId: null,
      displays: [],
      activeDisplayIndex: req.displayIndex ?? 0,
      width: null,
      height: null,
      hardware: false,
      activeController: null,
      agentOperator: null,
      bridge: viewerEnd,
      closed: false,
      hasFrame: false,
      lastFrameEmitAt: 0,
      lastEmittedSeq: -1,
      lastAckedSeq: -1,
      inFlightFrames: 0,
      pendingFrame: null,
      frameTimer: null,
      pausedAtMs: null,
      idleTimer: null,
      pingSeq: 0,
      pingTimer: null,
      statsTimer: null,
      lastKeyframeAt: 0,
      frameTimes: [],
      byteSamples: [],
      droppedFrames: 0,
      consecutiveInvalidFrames: 0,
      consecutiveNonJpegFrames: 0,
      rttMs: null,
      decodeMs: null,
      hostStats: null,
    }
    sessionRef = session
    this.sessions.set(sessionSeq, session)
    this.activeSessionSeq = sessionSeq

    const openParams: RemoteDesktopBinaryViewerOpenParams = {
      mode: 'view',
      codec: 'jpeg',
      quality: req.quality,
      localCursor: false,
      ...(session.offeredClipboard && { clipboard: true }),
      ...(req.displayIndex !== undefined ? { displayIndex: req.displayIndex } : {}),
      ...(req.bypassP2pBackoff ? { bypassP2pBackoff: true } : {}),
    }

    this.attachViewerPort(client, host.id, openParams, bridgePort, NOOP_LOG)

    return {
      action: 'open',
      session: this.summaryOf(session),
    }
  }

  private handleClose(sessionSeq?: number): {
    action: 'close'
    closed: boolean
    stale?: true
  } {
    if (sessionSeq !== undefined) {
      const target = this.sessionBySeq(sessionSeq)
      if (!target) {
        return {
          action: 'close',
          closed: false,
          ...(this.sessions.size > 0 || sessionSeq <= this.sessionSeq ? { stale: true } : {}),
        }
      }
      this.teardownSession(target, 'user', false)
      return { action: 'close', closed: true }
    }
    const current = this.activeSession()
    if (!current) {
      return { action: 'close', closed: false }
    }
    this.teardownSession(current, 'user', false)
    return { action: 'close', closed: true }
  }

  private handlePause(
    sessionSeq: number,
    paused: boolean,
  ): {
    action: 'pause'
    sessionSeq: number
    paused: boolean
    phase: 'live' | 'paused'
    idleSuspendMs?: number
  } {
    const session = this.sessionBySeq(sessionSeq)
    if (!session) {
      throw new PreviewError('session_closed')
    }
    if (paused) {
      if (session.phase === 'paused') {
        return {
          action: 'pause',
          sessionSeq: session.sessionSeq,
          paused: true,
          phase: 'paused',
          idleSuspendMs: this.idleSuspendMs,
        }
      }
      if (session.phase !== 'live') {
        throw new PreviewError('session_not_started')
      }
      this.pauseSession(session)
      return {
        action: 'pause',
        sessionSeq: session.sessionSeq,
        paused: true,
        phase: 'paused',
        idleSuspendMs: this.idleSuspendMs,
      }
    }

    if (session.phase === 'live') {
      this.activeSessionSeq = session.sessionSeq
      const now = this.monotonicMs()
      if (now - session.lastKeyframeAt >= KEYFRAME_THROTTLE_MS) {
        session.lastKeyframeAt = now
        this.sendControl(session, { type: 'video.requestKeyframe' })
      }
      return {
        action: 'pause',
        sessionSeq: session.sessionSeq,
        paused: false,
        phase: 'live',
      }
    }
    if (session.phase !== 'paused') {
      throw new PreviewError('session_not_started')
    }
    this.resumeSession(session)
    return {
      action: 'pause',
      sessionSeq: session.sessionSeq,
      paused: false,
      phase: 'live',
    }
  }

  private pauseSession(session: ActiveSession): void {
    if (session.closed || session.phase !== 'live') return
    this.revokeClipboard(session)
    this.sendControl(session, { type: 'input.releaseAll' })
    this.clearRuntimeTimers(session)
    session.phase = 'paused'
    session.pausedAtMs = this.monotonicMs()
    if (this.activeSessionSeq === session.sessionSeq) {
      this.activeSessionSeq = null
    }
    this.sendControl(session, { type: 'video.pause', paused: true })
    this.clearIdleTimer(session)
    if (this.idleSuspendMs > 0) {
      session.idleTimer = setTimeout(() => {
        session.idleTimer = null
        if (session.closed || session.phase !== 'paused') return
        if (this.sessions.get(session.sessionSeq) !== session) return
        this.teardownSession(session, 'idle_timeout', true)
      }, this.idleSuspendMs)
    }
    this.emitEvent({
      event: 'phase',
      sessionSeq: session.sessionSeq,
      hostId: session.hostId,
      phase: 'paused',
      ...(session.routeKind ? { routeKind: session.routeKind } : {}),
    })
  }

  private resumeSession(session: ActiveSession): void {
    if (session.closed || session.phase !== 'paused') return
    const otherActive = this.activeSession()
    if (otherActive && otherActive !== session) {
      if (otherActive.phase === 'live') {
        this.pauseSession(otherActive)
      } else {
        this.teardownSession(otherActive, 'user', true)
      }
    }
    this.clearIdleTimer(session)
    session.pausedAtMs = null
    session.phase = 'live'
    session.inFlightFrames = 0
    session.hasFrame = false
    this.activeSessionSeq = session.sessionSeq
    this.sendControl(session, { type: 'video.pause', paused: false })
    session.lastKeyframeAt = this.monotonicMs()
    this.sendControl(session, { type: 'video.requestKeyframe' })
    this.startDiagnosticsTimers(session)
    this.emitEvent({
      event: 'phase',
      sessionSeq: session.sessionSeq,
      hostId: session.hostId,
      phase: 'live',
      ...(session.routeKind ? { routeKind: session.routeKind } : {}),
    })
  }

  private requireLiveSession(sessionSeq: number): ActiveSession {
    const session = this.sessionBySeq(sessionSeq)
    if (!session) {
      throw new PreviewError('session_closed')
    }
    if (session.phase !== 'live') {
      throw new PreviewError('session_not_started')
    }
    return session
  }

  private sendControl(session: ActiveSession, message: RemoteDesktopViewerToHostControl): void {
    if (session.closed) return
    session.bridge.send({ type: 'control', message })
  }

  private handleSetMode(
    sessionSeq: number,
    mode: RemoteDesktopMode,
  ): { action: 'setMode'; sessionSeq: number; mode: RemoteDesktopMode } {
    const session = this.requireLiveSession(sessionSeq)
    if (mode === 'view') {
      this.revokeClipboard(session)
      this.sendControl(session, { type: 'input.releaseAll' })
      // Immediately clear both local intent and confirmed control when returning to read-only.
      session.userWantsControl = false
      session.remoteConfirmedControl = false
      this.sendControl(session, { type: 'session.setMode', mode: 'view' })
      this.emitEvent({
        event: 'mode',
        sessionSeq: session.sessionSeq,
        hostId: session.hostId,
        mode: 'view',
        activeController: session.activeController,
      })
      return { action: 'setMode', sessionSeq: session.sessionSeq, mode: 'view' }
    }
    session.userWantsControl = true
    this.sendControl(session, { type: 'session.setMode', mode: 'control' })
    return { action: 'setMode', sessionSeq: session.sessionSeq, mode: effectiveModeOf(session) }
  }

  private handleTakeOver(sessionSeq: number): { action: 'takeOver'; sessionSeq: number; ok: true } {
    const session = this.requireLiveSession(sessionSeq)
    session.userWantsControl = true
    this.sendControl(session, { type: 'session.takeOver' })
    return { action: 'takeOver', sessionSeq: session.sessionSeq, ok: true }
  }

  private handleSetQuality(
    sessionSeq: number,
    quality: RemoteDesktopQuality,
  ): {
    action: 'setQuality'
    sessionSeq: number
    quality: RemoteDesktopQuality
  } {
    const session = this.requireLiveSession(sessionSeq)
    session.quality = quality
    this.sendControl(session, { type: 'session.setQuality', quality })
    return { action: 'setQuality', sessionSeq: session.sessionSeq, quality }
  }

  private handleSelectDisplay(
    sessionSeq: number,
    displayIndex: number,
  ): {
    action: 'selectDisplay'
    sessionSeq: number
    displayIndex: number
  } {
    const session = this.requireLiveSession(sessionSeq)
    if (
      session.displays.length > 0 &&
      !session.displays.some((display) => display.index === displayIndex)
    ) {
      throw new PreviewError('invalid_request')
    }
    this.sendControl(session, { type: 'input.releaseAll' })
    session.activeDisplayIndex = displayIndex
    this.sendControl(session, { type: 'session.selectDisplay', displayIndex })
    return { action: 'selectDisplay', sessionSeq: session.sessionSeq, displayIndex }
  }

  private canShareClipboard(session: ActiveSession): boolean {
    return (
      !this.closing &&
      !session.closed &&
      session.phase === 'live' &&
      session.sharesClipboard &&
      this.activeSession() === session &&
      effectiveModeOf(session) === 'control' &&
      (!session.activeController || session.activeController.viewerId === session.viewerId) &&
      this.clipboard?.enabled() === true
    )
  }

  private revokeClipboard(session: ActiveSession): void {
    const previous = session.clipboard
    session.clipboard = null
    previous?.lifetime.abort()
  }

  private clipboardNotice(
    session: ActiveSession,
    kind: 'long' | 'blocked' | 'private' | null,
  ): void {
    this.emitEvent({
      event: 'clipboardNotice',
      sessionSeq: session.sessionSeq,
      hostId: session.hostId,
      code: kind,
    })
  }

  private handleClipboard(sessionSeq: number, action: 'clipboardFocus' | 'clipboardPaste') {
    const session = this.requireLiveSession(sessionSeq)
    const device = this.clipboard?.own
    if (!device || !this.canShareClipboard(session)) throw new PreviewError('operation_restricted')
    if (action === 'clipboardFocus' && !session.clipboard) {
      // A fresh assembler and abort signal belong to each focused, authorized interval.
      const lifetime = new AbortController()
      const current = () => !lifetime.signal.aborted && this.canShareClipboard(session)
      const viewer = new ViewerClipboard({
        own: {
          read: async () => {
            if (!current()) return { kind: 'private' }
            const held = await device.read(lifetime.signal)
            return current() ? held : { kind: 'private' }
          },
          write: async (text, signal) => {
            if (!current()) return
            const active = signal ? AbortSignal.any([signal, lifetime.signal]) : lifetime.signal
            await device.write(text, active)
          },
        },
        send: (part) => {
          if (current()) this.sendControl(session, part)
        },
        type: (event) => {
          if (current()) this.sendControl(session, { type: 'input', event })
        },
        say: (notice) => {
          if (current()) this.clipboardNotice(session, notice?.kind ?? null)
        },
      })
      session.clipboard = { viewer, lifetime }
    }
    const active = session.clipboard
    if (!active) throw new PreviewError('operation_restricted')
    // Keep the service lane free for revocation while a system clipboard operation waits.
    const sending = action === 'clipboardPaste' ? active.viewer.pasteOwn() : active.viewer.offer()
    void sending.catch(() => {
      if (session.clipboard === active) this.clipboardNotice(session, 'blocked')
    })
    return { action, ok: true }
  }

  private handleInput(
    sessionSeq: number,
    event: RemoteDesktopInputEvent,
  ): { action: 'input'; ok: true } {
    const session = this.requireLiveSession(sessionSeq)
    // Enforce dual-gated control: BOTH explicit user intent AND remote confirmation are required.
    if (!session.userWantsControl || !session.remoteConfirmedControl) {
      throw new PreviewError('operation_restricted')
    }
    const selected = session.clipboard
    const pending = selected?.viewer.pending
    if (pending) {
      const sendInput = () => {
        if (session.clipboard === selected && this.canShareClipboard(session)) {
          this.sendControl(session, { type: 'input', event })
        }
      }
      void pending.then(sendInput, sendInput)
    } else {
      this.sendControl(session, { type: 'input', event })
    }
    return { action: 'input', ok: true }
  }

  private handleReleaseAll(sessionSeq: number): {
    action: 'releaseAll'
    ok: true
    stale?: true
  } {
    const session = this.sessionBySeq(sessionSeq)
    if (!session) {
      return { action: 'releaseAll', ok: true, stale: true }
    }
    if (session.phase === 'live') {
      this.revokeClipboard(session)
      this.sendControl(session, { type: 'input.releaseAll' })
    }
    return { action: 'releaseAll', ok: true }
  }

  private handleRequestKeyframe(sessionSeq: number): { action: 'requestKeyframe'; ok: true } {
    const session = this.requireLiveSession(sessionSeq)
    const now = this.monotonicMs()
    if (now - session.lastKeyframeAt >= KEYFRAME_THROTTLE_MS) {
      session.lastKeyframeAt = now
      this.sendControl(session, { type: 'video.requestKeyframe' })
    }
    return { action: 'requestKeyframe', ok: true }
  }

  private handleAck(
    sessionSeq: number,
    seq: number,
    decodeMs?: number,
  ): { action: 'ack'; ok: true; stale?: true } {
    const session = this.sessionBySeq(sessionSeq)
    if (!session) {
      return { action: 'ack', ok: true, stale: true }
    }
    if (seq > session.lastAckedSeq) {
      session.lastAckedSeq = seq
      session.inFlightFrames =
        session.lastEmittedSeq <= seq
          ? 0
          : Math.min(this.maxUnackedFrames, Math.max(0, session.lastEmittedSeq - seq))
    }
    if (decodeMs !== undefined) {
      session.decodeMs = Math.max(1, Math.round(decodeMs))
    }
    if (session.phase === 'live') {
      this.maybeFlushPendingFrame(session)
    }
    return { action: 'ack', ok: true }
  }

  private clearIdleTimer(session: ActiveSession): void {
    if (session.idleTimer !== null) {
      clearTimeout(session.idleTimer)
      session.idleTimer = null
    }
  }

  private clearRuntimeTimers(session: ActiveSession): void {
    if (session.frameTimer !== null) {
      clearTimeout(session.frameTimer)
      session.frameTimer = null
    }
    if (session.pingTimer !== null) {
      clearInterval(session.pingTimer)
      session.pingTimer = null
    }
    if (session.statsTimer !== null) {
      clearInterval(session.statsTimer)
      session.statsTimer = null
    }
    session.pendingFrame = null
    session.frameTimes.length = 0
    session.byteSamples.length = 0
    session.hostStats = null
  }

  private clearSessionResources(session: ActiveSession): void {
    this.revokeClipboard(session)
    this.clearRuntimeTimers(session)
    this.clearIdleTimer(session)
    session.pausedAtMs = null
    session.userWantsControl = false
    session.remoteConfirmedControl = false
  }

  private teardownSession(
    session: ActiveSession,
    reason: WireRdCloseReason | null,
    emitClose: boolean,
  ): void {
    this.sessions.delete(session.sessionSeq)
    if (this.activeSessionSeq === session.sessionSeq) {
      this.activeSessionSeq = null
    }
    if (session.closed) return
    if (session.phase === 'live') {
      try {
        session.bridge.send({ type: 'control', message: { type: 'input.releaseAll' } })
      } catch {
        // Ignore teardown send errors.
      }
    }
    session.closed = true
    session.phase = 'closed'
    this.clearSessionResources(session)
    try {
      session.bridge.send({ type: 'close' })
    } catch {
      // Ignore teardown send errors.
    }
    session.bridge.close()
    if (emitClose && reason) {
      this.emitEvent({
        event: 'closed',
        sessionSeq: session.sessionSeq,
        hostId: session.hostId,
        reason,
      })
    }
  }

  private teardownAll(reason: WireRdCloseReason | null, emitClose: boolean): void {
    for (const session of [...this.sessions.values()]) {
      this.teardownSession(session, reason, emitClose)
    }
    this.activeSessionSeq = null
  }

  private finishClosed(session: ActiveSession, reason: WireRdCloseReason): void {
    this.sessions.delete(session.sessionSeq)
    if (this.activeSessionSeq === session.sessionSeq) {
      this.activeSessionSeq = null
    }
    if (session.closed) return
    session.closed = true
    session.phase = 'closed'
    this.clearSessionResources(session)
    this.emitEvent({
      event: 'closed',
      sessionSeq: session.sessionSeq,
      hostId: session.hostId,
      reason,
    })
  }

  private finishError(session: ActiveSession, error: WireRdError): void {
    this.sessions.delete(session.sessionSeq)
    if (this.activeSessionSeq === session.sessionSeq) {
      this.activeSessionSeq = null
    }
    if (session.closed) return
    session.closed = true
    session.phase = 'error'
    this.clearSessionResources(session)
    try {
      session.bridge.send({ type: 'close' })
    } catch {
      // Ignore close errors.
    }
    session.bridge.close()
    this.emitEvent({
      event: 'error',
      sessionSeq: session.sessionSeq,
      hostId: session.hostId,
      error,
    })
  }

  private startDiagnosticsTimers(session: ActiveSession): void {
    if (session.pingTimer === null && this.pingIntervalMs > 0) {
      session.pingTimer = setInterval(() => {
        if (session.closed || session.phase !== 'live') return
        this.sendControl(session, {
          type: 'session.ping',
          id: ++session.pingSeq,
          sentAtMs: Math.round(this.monotonicMs()),
        })
      }, this.pingIntervalMs)
    }
    if (session.statsTimer === null && this.statsIntervalMs > 0) {
      session.statsTimer = setInterval(() => {
        if (session.closed || session.phase !== 'live') return
        this.emitStats(session)
      }, this.statsIntervalMs)
    }
  }

  private emitStats(session: ActiveSession): void {
    const now = this.monotonicMs()
    const cutoff = now - 1_000
    while (session.frameTimes.length > 0 && session.frameTimes[0]! < cutoff) {
      session.frameTimes.shift()
    }
    while (session.byteSamples.length > 0 && session.byteSamples[0]!.at < cutoff) {
      session.byteSamples.shift()
    }
    const bytesPerSec = session.byteSamples.reduce((sum, item) => sum + item.bytes, 0)
    const measuredBitrateKbps = Math.round((bytesPerSec * 8) / 1_000)
    const hs = session.hostStats
    const fps =
      session.frameTimes.length > 0
        ? session.frameTimes.length
        : hs
          ? Math.round(nonNegFinite(hs.fps) ?? 0)
          : 0
    const rttMs =
      session.rttMs ??
      (hs && (nonNegFinite(hs.rttMs) ?? 0) > 0 ? Math.max(1, Math.round(hs.rttMs)) : null)
    const bitrateKbps =
      measuredBitrateKbps > 0
        ? measuredBitrateKbps
        : hs
          ? Math.round((nonNegFinite(hs.bitrateBps) ?? 0) / 1_000)
          : 0
    const encodeMs = hs ? nonNegFinite(hs.timing?.encodeMs) : null
    const bwe = hs ? nonNegFinite(hs.estimatedBandwidthBps) : null
    const idrPerMin = hs ? nonNegFinite(hs.keyframesLastMinute) : null
    const hostDropped = hs ? Math.round(nonNegFinite(hs.droppedFrames) ?? 0) : 0

    this.emitEvent({
      event: 'stats',
      sessionSeq: session.sessionSeq,
      hostId: session.hostId,
      fps,
      rttMs,
      decodeMs: session.decodeMs,
      bitrateKbps,
      width: session.width ?? (hs && hs.width > 0 ? hs.width : 0),
      height: session.height ?? (hs && hs.height > 0 ? hs.height : 0),
      droppedFrames: session.droppedFrames + hostDropped,
      hardware: hs ? hs.hardware === true : session.hardware,
      encodeMs: encodeMs !== null ? Math.round(encodeMs * 10) / 10 : null,
      estimatedBandwidthKbps: bwe !== null ? Math.round(bwe / 1_000) : null,
      keyframesLastMinute: idrPerMin !== null ? Math.round(idrPerMin) : null,
    })
  }

  private onBridgeMessage(session: ActiveSession, msg: RemoteDesktopViewerInbound): void {
    switch (msg.type) {
      case 'phase': {
        if (session.phase === 'paused') return
        if (msg.phase !== 'live') {
          this.revokeClipboard(session)
          session.sharesClipboard = false
        }
        const routeKind = safeRouteKind(msg.routeKind)
        if (routeKind) session.routeKind = routeKind
        session.phase = msg.phase
        if (msg.phase === 'live') {
          this.startDiagnosticsTimers(session)
        }
        this.emitEvent({
          event: 'phase',
          sessionSeq: session.sessionSeq,
          hostId: session.hostId,
          phase: msg.phase,
          ...(routeKind ? { routeKind } : {}),
        })
        return
      }
      case 'control':
        this.onControlMessage(session, msg.message)
        return
      case 'video':
        this.onVideoPacket(session, msg.packet)
        return
      case 'fallback-rpc':
        // Never bypass the binary Data Lane with arbitrary JSON/base64 RPC fallback.
        this.finishError(session, { code: 'binary_unsupported' })
        return
      case 'error':
        this.finishError(session, projectViewerError(msg.error))
        return
      case 'closed': {
        const reason: WireRdCloseReason =
          safeCloseReason(msg.reason) ??
          (msg.transportDropped ? 'transport_dropped' : 'host_disconnected')
        this.finishClosed(session, reason)
        return
      }
    }
  }

  private onControlMessage(
    session: ActiveSession,
    message: RemoteDesktopHostToViewerControl,
  ): void {
    switch (message.type) {
      case 'session.ready': {
        const viewerId = cleanSingleLine(message.viewerId, 64)
        this.revokeClipboard(session)
        if (session.viewerId && session.viewerId !== viewerId) {
          session.userWantsControl = false
          session.remoteConfirmedControl = false
        }
        session.sharesClipboard =
          !!viewerId && session.offeredClipboard && message.clipboard === true
        const displays = projectDisplays(message.displays)
        const activeDisplayIndex =
          typeof message.activeDisplayIndex === 'number' &&
          Number.isInteger(message.activeDisplayIndex) &&
          message.activeDisplayIndex >= 0 &&
          message.activeDisplayIndex <= REMOTE_DESKTOP_MAX_DISPLAY_INDEX
            ? message.activeDisplayIndex
            : 0
        const codec: RemoteDesktopCodec = message.codec === 'h264' ? 'h264' : 'jpeg'
        // Never allow unsolicited control escalation on ready.
        if (message.mode === 'control') {
          if (session.userWantsControl) {
            session.remoteConfirmedControl = true
          } else {
            session.remoteConfirmedControl = false
            this.sendControl(session, { type: 'session.setMode', mode: 'view' })
          }
        } else {
          session.remoteConfirmedControl = false
          session.userWantsControl = false
        }
        const effectiveMode = effectiveModeOf(session)
        session.viewerId = viewerId || session.viewerId
        session.displays = displays
        session.activeDisplayIndex = activeDisplayIndex
        session.codec = codec
        session.hardware = message.hardware === true
        session.width =
          typeof message.width === 'number' &&
          Number.isInteger(message.width) &&
          message.width > 0 &&
          message.width <= MAX_FRAME_DIM
            ? message.width
            : null
        session.height =
          typeof message.height === 'number' &&
          Number.isInteger(message.height) &&
          message.height > 0 &&
          message.height <= MAX_FRAME_DIM
            ? message.height
            : null
        session.activeController = projectController(message.activeController)
        session.agentOperator = projectAgentOperator(message.agentOperator)

        this.emitEvent({
          event: 'ready',
          ...(session.sharesClipboard && { clipboard: true }),
          sessionSeq: session.sessionSeq,
          hostId: session.hostId,
          viewerId: session.viewerId ?? '',
          mode: effectiveMode,
          displays: session.displays,
          activeDisplayIndex: session.activeDisplayIndex,
          codec: session.codec,
          hardware: session.hardware,
          width: session.width ?? 0,
          height: session.height ?? 0,
          activeController: session.activeController,
          agentOperator: session.agentOperator,
        })

        if (codec !== 'jpeg') {
          this.finishError(session, { code: 'unsupported_codec' })
        }
        return
      }
      case 'displays.changed': {
        const displays = projectDisplays(message.displays)
        const activeDisplayIndex =
          typeof message.activeDisplayIndex === 'number' &&
          Number.isInteger(message.activeDisplayIndex) &&
          message.activeDisplayIndex >= 0 &&
          message.activeDisplayIndex <= REMOTE_DESKTOP_MAX_DISPLAY_INDEX
            ? message.activeDisplayIndex
            : 0
        session.displays = displays
        session.activeDisplayIndex = activeDisplayIndex
        this.emitEvent({
          event: 'displays',
          sessionSeq: session.sessionSeq,
          hostId: session.hostId,
          displays,
          activeDisplayIndex,
        })
        return
      }
      case 'mode.changed': {
        if (message.viewerId !== session.viewerId) {
          this.revokeClipboard(session)
          session.sharesClipboard = false
        }
        const wasControlling = effectiveModeOf(session) === 'control'
        const incomingMode: RemoteDesktopMode = isRemoteDesktopMode(message.mode)
          ? message.mode
          : 'view'
        if (incomingMode === 'control') {
          if (session.userWantsControl) {
            session.remoteConfirmedControl = true
          } else {
            // Unsolicited escalation from remote host: refuse and explicitly reassert read-only.
            session.remoteConfirmedControl = false
            this.sendControl(session, { type: 'session.setMode', mode: 'view' })
          }
        } else {
          // Remote revoked control or confirmed view: clear both intent and confirmation.
          this.revokeClipboard(session)
          if (wasControlling && session.phase === 'live') {
            this.sendControl(session, { type: 'input.releaseAll' })
          }
          session.remoteConfirmedControl = false
          session.userWantsControl = false
        }
        session.activeController = projectController(message.activeController)
        if (!this.canShareClipboard(session)) this.revokeClipboard(session)
        this.emitEvent({
          event: 'mode',
          sessionSeq: session.sessionSeq,
          hostId: session.hostId,
          mode: effectiveModeOf(session),
          activeController: session.activeController,
        })
        return
      }
      case 'clipboard': {
        const active = session.clipboard
        if (!active || !this.canShareClipboard(session)) return
        const part = parseClipboardPart({ ...message })
        if (part && !part.paste) void active.viewer.receive(part)
        return
      }
      case 'clipboard.long':
        if (session.clipboard && this.canShareClipboard(session)) {
          this.clipboardNotice(session, 'long')
        }
        return
      case 'cursor.state': {
        const x =
          typeof message.x === 'number' && Number.isFinite(message.x)
            ? Math.max(0, Math.min(1, message.x))
            : 0.5
        const y =
          typeof message.y === 'number' && Number.isFinite(message.y)
            ? Math.max(0, Math.min(1, message.y))
            : 0.5
        this.emitEvent({
          event: 'cursor',
          sessionSeq: session.sessionSeq,
          hostId: session.hostId,
          x,
          y,
          visible: message.visible === true,
          shape: safeCursorShape(message.shape),
        })
        return
      }
      case 'notice': {
        if (!isRemoteDesktopNoticeCode(message.code)) return
        if (message.code === 'permission_lost') {
          this.revokeClipboard(session)
          session.sharesClipboard = false
        }
        // Forward only the whitelisted notice code; never untrusted free-form strings.
        this.emitEvent({
          event: 'notice',
          sessionSeq: session.sessionSeq,
          hostId: session.hostId,
          code: message.code as RemoteDesktopNoticeCode,
        })
        return
      }
      case 'session.stats': {
        session.hostStats = message
        return
      }
      case 'session.pong': {
        if (typeof message.sentAtMs === 'number' && Number.isFinite(message.sentAtMs)) {
          const rtt = Math.round(this.monotonicMs() - message.sentAtMs)
          if (rtt >= 0 && rtt < 60_000) {
            session.rttMs = Math.max(1, rtt)
          }
        }
        return
      }
      case 'session.closed': {
        const reason = safeCloseReason(message.reason) ?? 'host_disconnected'
        this.finishClosed(session, reason)
        return
      }
    }
  }

  private onVideoPacket(session: ActiveSession, packet: RemoteDesktopVideoPacket): void {
    const now = this.monotonicMs()
    const wireBytes = REMOTE_DESKTOP_VIDEO_HEADER_BYTES + packet.payload.byteLength
    this.sendControl(session, {
      type: 'video.ack',
      seq: packet.seq,
      recvAtUs: Math.max(0, Math.round(now * 1_000)),
      bytes: wireBytes,
      ...(session.decodeMs !== null ? { decodeMs: session.decodeMs } : {}),
    })

    // In-flight video packets arriving while suspended in keep-alive are acked for host
    // flow-control health but never emitted to the UI.
    if (session.phase !== 'live' || this.activeSessionSeq !== session.sessionSeq) {
      return
    }

    if (packet.kind !== 'jpeg') {
      session.droppedFrames += 1
      session.consecutiveNonJpegFrames += 1
      if (!session.hasFrame && session.consecutiveNonJpegFrames >= MAX_INITIAL_INVALID_FRAMES) {
        this.finishError(session, { code: 'unsupported_codec' })
      }
      return
    }
    session.consecutiveNonJpegFrames = 0

    const validated = validateJpegFrame(packet)
    if (!validated.ok) {
      session.droppedFrames += 1
      session.consecutiveInvalidFrames += 1
      const threshold = session.hasFrame
        ? MAX_CONSECUTIVE_INVALID_FRAMES
        : MAX_INITIAL_INVALID_FRAMES
      if (session.consecutiveInvalidFrames >= threshold) {
        this.finishError(session, { code: validated.code })
      }
      return
    }
    session.consecutiveInvalidFrames = 0

    session.byteSamples.push({ at: now, bytes: wireBytes })
    if (session.byteSamples.length > MAX_SAMPLE_HISTORY) {
      session.byteSamples.splice(0, session.byteSamples.length - MAX_SAMPLE_HISTORY)
    }
    session.width = validated.width
    session.height = validated.height

    const candidate: PendingJpegFrame = {
      seq: packet.seq,
      displayIndex: packet.displayIndex,
      width: validated.width,
      height: validated.height,
      cursorIncluded: packet.cursorIncluded,
      payload: packet.payload,
    }

    if (this.canEmitFrameNow(session, now)) {
      if (session.pendingFrame) {
        session.droppedFrames += 1
        session.pendingFrame = null
      }
      this.emitJpegFrame(session, candidate, now)
      return
    }

    // Coalesce strictly to a single latest frame slot (bounded depth = 1) while throttled or
    // waiting on GPUI acks, releasing older payloads immediately for GC.
    if (session.pendingFrame) {
      session.droppedFrames += 1
    }
    session.pendingFrame = candidate
    this.scheduleFrameFlush(session, now)
  }

  private canEmitFrameNow(session: ActiveSession, now: number): boolean {
    if (!session.hasFrame) return true
    const elapsed = now - session.lastFrameEmitAt
    if (elapsed < this.minFrameIntervalMs) return false
    if (session.inFlightFrames >= this.maxUnackedFrames && elapsed < this.ackStaleMs) {
      return false
    }
    return true
  }

  private scheduleFrameFlush(session: ActiveSession, now: number): void {
    if (session.frameTimer !== null || session.closed) return
    const elapsed = now - session.lastFrameEmitAt
    const waitMs =
      session.inFlightFrames >= this.maxUnackedFrames
        ? Math.max(this.minFrameIntervalMs, this.ackStaleMs - elapsed)
        : Math.max(1, this.minFrameIntervalMs - elapsed)
    session.frameTimer = setTimeout(() => {
      session.frameTimer = null
      if (
        session.closed ||
        session.phase !== 'live' ||
        this.sessions.get(session.sessionSeq) !== session ||
        this.activeSessionSeq !== session.sessionSeq
      ) {
        return
      }
      this.maybeFlushPendingFrame(session)
    }, waitMs)
  }

  private maybeFlushPendingFrame(session: ActiveSession): void {
    if (session.closed || session.phase !== 'live' || !session.pendingFrame) return
    const now = this.monotonicMs()
    if (!this.canEmitFrameNow(session, now)) {
      this.scheduleFrameFlush(session, now)
      return
    }
    if (session.frameTimer !== null) {
      clearTimeout(session.frameTimer)
      session.frameTimer = null
    }
    const next = session.pendingFrame
    session.pendingFrame = null
    this.emitJpegFrame(session, next, now)
  }

  private emitJpegFrame(session: ActiveSession, frame: PendingJpegFrame, now: number): void {
    if (session.closed) return
    if (typeof this.ctx.emitBinary !== 'function') {
      // Never silently downgrade live RD JPEG frames to Base64 JSON.
      this.finishError(session, { code: 'binary_unsupported' })
      return
    }
    session.hasFrame = true
    session.lastFrameEmitAt = now
    session.lastEmittedSeq = frame.seq
    session.inFlightFrames = Math.min(this.maxUnackedFrames, session.inFlightFrames + 1)
    session.frameTimes.push(now)
    if (session.frameTimes.length > MAX_SAMPLE_HISTORY) {
      session.frameTimes.splice(0, session.frameTimes.length - MAX_SAMPLE_HISTORY)
    }

    this.ctx.emitBinary(
      0,
      {
        event: 'frame',
        sessionSeq: session.sessionSeq,
        hostId: session.hostId,
        seq: frame.seq,
        displayIndex: frame.displayIndex,
        width: frame.width,
        height: frame.height,
        cursorIncluded: frame.cursorIncluded,
      },
      frame.payload,
    )
  }
}
