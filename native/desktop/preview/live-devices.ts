// Local-only mobile devices service (`devices`) for GPUI `--live` mode.
// Strictly scoped to started local sessions bound by row id, session-local opaque
// device handles, real device-host auto-discovery (`devices.watchList`), live streaming
// (`devices.watch`/`ack`), screenshot & MP4 recording saves to Downloads, cross-session
// `devices.move`, simulator/emulator `devices.shutdown`, light/dark `appearance`, and
// bounded image/input validation with safe PreviewError codes.
import { Buffer } from 'node:buffer'
import { randomBytes } from 'node:crypto'
import { mkdir, open } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { clearTimeout, setTimeout } from 'node:timers'
import type { HostEvent } from '@shared/agent-host'
import {
  DEVICE_FLOW,
  type DeviceAppearance,
  type DeviceEnvironment,
  type DeviceEvent,
  type DeviceInfo,
  type DeviceKind,
  type DeviceMethod,
  type DeviceParams,
  type DevicePlatform,
  type DeviceProblem,
  type DeviceResult,
  type DeviceScreen,
  type DeviceState,
} from '@shared/device-host'
import { safeName } from '@shared/file-name'
import { redactLogText } from '@shared/log/process-log'
import { portErrorCode } from '@shared/port-rpc'
import { inspectImageBytes } from './live-files'
import type { ServiceContext } from './live-services'
import { parseSessionIndex, parseU32, PreviewError, toSafeErrorCode } from './protocol'

export const MAX_DEVICE_PNG_BYTES = 3 * 1024 * 1024
export const MAX_DEVICE_IMAGE_DIMENSION = 8_192
export const MAX_DEVICE_IMAGE_PIXELS = 12_000_000
export const MAX_DEVICE_TEXT_CHARS = 512

const DEFAULT_FRAME_INTERVAL_MS = 250
const PREVIEW_ACK_STALE_MS = 1_500
const MAX_DEVICES = 128
const MAX_RAW_ID_CHARS = 256
const MAX_SESSION_ID_CHARS = 256
const MAX_NAME_CHARS = 120
const MAX_OS_VERSION_CHARS = 40
const MAX_HOLDER_TITLE_CHARS = 120
const MAX_AGENT_NAME_CHARS = 80
const MAX_CAPTURE_TRIES = 1_000
const MAX_RECORDING_BYTES = 256 * 1024 * 1024
const MAX_RECORDING_SAMPLES = 36_000
const MP4_TIMESCALE = 90_000
const DEFAULT_FRAME_TICKS = 3_000 // 30 fps at 90 kHz
const OPAQUE_HANDLE_RE = /^dev_[0-9a-f]{12}$/
const CONTROL_OR_SURROGATE_RE = /[\p{Cc}\p{Cs}]/u
const BIDI_OVERRIDE_RE = /[\u202a-\u202e\u2066-\u2069]/gu

const DEVICE_PLATFORMS: ReadonlySet<string> = new Set<DevicePlatform>(['android', 'ios'])
const DEVICE_KINDS: ReadonlySet<string> = new Set<DeviceKind>(['emulator', 'simulator', 'physical'])
const DEVICE_STATES: ReadonlySet<string> = new Set<DeviceState>([
  'booted',
  'booting',
  'shutdown',
  'connected',
  'unavailable',
])
const DEVICE_PROBLEMS: ReadonlySet<string> = new Set<DeviceProblem>([
  'xcode-missing',
  'apple-silicon-required',
  'android-sdk-missing',
  'developer-mode-off',
  'not-paired',
  'ddi-not-mounted',
  'usb-required',
  'ios-27-for-input',
  'runner-unsigned',
  'runner-untrusted',
  'ui-automation-off',
  'usb-debugging-unauthorized',
  'offline',
])
const ALLOWED_BUTTONS: ReadonlySet<string> = new Set<WireDeviceButton>([
  'home',
  'back',
  'recents',
  'lock',
  'rotate',
  'volumeUp',
  'volumeDown',
])
const ALLOWED_KEY_CODES: ReadonlySet<string> = new Set([
  'Enter',
  'NumpadEnter',
  'Backspace',
  'Delete',
  'Tab',
  'Escape',
  'ArrowUp',
  'ArrowDown',
  'ArrowLeft',
  'ArrowRight',
  'Home',
  'End',
  'PageUp',
  'PageDown',
])

const ACTION_ONLY_KEYS = new Set(['action'])
const DEVICE_ACTION_KEYS = new Set(['action', 'deviceId', 'revision', 'confirmed'])
const CLOSE_ACTION_KEYS = new Set(['action', 'deviceId', 'revision', 'shutdown', 'confirmed'])
const REVISION_DEVICE_KEYS = new Set(['action', 'deviceId', 'revision'])
const SET_APPEARANCE_KEYS = new Set(['action', 'deviceId', 'revision', 'appearance'])
const OPTIONAL_DEVICE_KEYS = new Set(['action', 'deviceId'])
const ACK_KEYS = new Set(['action', 'deviceId', 'seq'])
const INPUT_KEYS = new Set(['action', 'deviceId', 'revision', 'input'])
const TAP_INPUT_KEYS = new Set(['type', 'x', 'y'])
const TOUCH_INPUT_KEYS = new Set(['type', 'phase', 'x', 'y', 'finger'])
const SCROLL_INPUT_KEYS = new Set(['type', 'x', 'y', 'dx', 'dy'])
const BUTTON_INPUT_KEYS = new Set(['type', 'button'])
const TEXT_INPUT_KEYS = new Set(['type', 'text'])
const KEY_INPUT_KEYS = new Set(['type', 'phase', 'code'])

/** Structurally compatible with `Pick<LiveDeviceHost, 'request' | 'onEvent'>`. */
export interface DeviceHostRequester {
  request<M extends DeviceMethod>(method: M, params: DeviceParams<M>): Promise<DeviceResult<M>>
  onEvent?(listener: (event: DeviceEvent) => void): () => void
}

export interface DevicesServiceOptions {
  downloadsDir?: () => string
  frameIntervalMs?: number
  now?: () => number
}

export type DeviceAction =
  | 'list'
  | 'watchList'
  | 'unwatchList'
  | 'open'
  | 'move'
  | 'close'
  | 'shutdown'
  | 'takeOver'
  | 'handBack'
  | 'appearance'
  | 'setAppearance'
  | 'watch'
  | 'unwatch'
  | 'ack'
  | 'capture'
  | 'saveScreenshot'
  | 'startRecording'
  | 'stopRecording'
  | 'input'

export type DeviceHolder = 'free' | 'here' | 'other'
export type DeviceControlKind = 'idle' | 'agent' | 'you' | 'asks'
export type WireDeviceButton =
  'home' | 'back' | 'recents' | 'lock' | 'rotate' | 'volumeUp' | 'volumeDown'

export type WireDeviceInput =
  | { type: 'tap'; x: number; y: number }
  | { type: 'touch'; phase: 'begin' | 'move' | 'end'; x: number; y: number; finger?: number }
  | { type: 'scroll'; x: number; y: number; dx: number; dy: number }
  | { type: 'button'; button: WireDeviceButton }
  | { type: 'text'; text: string }
  | { type: 'key'; phase: 'down' | 'up'; code: string }

export interface WireDeviceEnvironment {
  android: boolean
  ios: boolean
  iosStream: boolean
  problems: DeviceProblem[]
}

export interface WireDeviceItem {
  id: string
  name: string
  platform: DevicePlatform
  kind: DeviceKind
  state: DeviceState
  osVersion?: string
  holder: DeviceHolder
  holderTitle?: string
  holderStatus?: string
  bootedByHost: boolean
  input: boolean
  control: DeviceControlKind
  agentName?: string
  problems: DeviceProblem[]
}

export interface WireDeviceFrame {
  deviceId: string
  width: number
  height: number
  png: string
}

export interface WireDeviceStream {
  deviceId: string
  state: 'starting' | 'live' | 'stopped' | 'error'
  error?: string
  screen?: DeviceScreen
  canRecord: boolean
}

export interface WireDeviceRecording {
  deviceId: string
  since: number
}

export interface WireSavedCapture {
  kind: 'png' | 'mp4'
  path: string
  fileName: string
}

export interface WireDevicesResponse {
  action: DeviceAction
  session: string
  revision: number
  environment: WireDeviceEnvironment
  devices: WireDeviceItem[]
  frame?: WireDeviceFrame
  targetDeviceId?: string
  appearance?: DeviceAppearance | null
  stream?: WireDeviceStream
  recording?: WireDeviceRecording | null
  savedCapture?: WireSavedCapture
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'watchList' }
  | { action: 'unwatchList' }
  | { action: 'open'; deviceId: string; revision: number }
  | { action: 'move'; deviceId: string; revision: number }
  | { action: 'shutdown'; deviceId: string; revision: number }
  | { action: 'takeOver'; deviceId: string; revision: number }
  | { action: 'handBack'; deviceId: string; revision: number }
  | { action: 'close'; deviceId: string; revision: number; shutdown: boolean }
  | { action: 'appearance'; deviceId: string; revision: number }
  | { action: 'watch'; deviceId: string; revision: number }
  | { action: 'capture'; deviceId: string; revision: number }
  | { action: 'saveScreenshot'; deviceId: string; revision: number }
  | { action: 'startRecording'; deviceId: string; revision: number }
  | {
      action: 'setAppearance'
      deviceId: string
      revision: number
      appearance: DeviceAppearance
    }
  | { action: 'unwatch'; deviceId?: string }
  | { action: 'stopRecording'; deviceId?: string }
  | { action: 'ack'; deviceId: string; seq: number }
  | { action: 'input'; deviceId: string; revision: number; input: WireDeviceInput }

interface DeviceSnapshot {
  rawId: string
  name: string
  kind: DeviceKind
  holder: DeviceHolder
  state: DeviceState
  input: boolean
  control: DeviceControlKind
  problems: DeviceProblem[]
}

interface RecordedVideoSample {
  data: Uint8Array
  key: boolean
  atMs: number
}

interface ActiveRecording {
  since: number
  deviceName: string
  codec: string
  description: Uint8Array
  width: number
  height: number
  samples: RecordedVideoSample[]
  totalBytes: number
  awaitingKey: boolean
}

interface ActiveWatch {
  handle: string
  rawId: string
  sessionId: string
  state: 'starting' | 'live' | 'stopped' | 'error'
  error: string | null
  screen: DeviceScreen | null
  description: { codec: string; config: Uint8Array } | null
  lastKeyframe: { data: Uint8Array; atMs: number } | null
  hasVideoFrames: boolean
  hostAckSeq: number
  hostAckQueued: boolean
  previewSeq: number
  previewAckedSeq: number
  previewLastSentAt: number
  pumpTimer: ReturnType<typeof setTimeout> | null
  pumpInFlight: boolean
  recording: ActiveRecording | null
}

interface RowState {
  sessionId: string
  revision: number
  inFlight: boolean
  environment: WireDeviceEnvironment | null
  items: WireDeviceItem[]
  handleByRawId: Map<string, string>
  rawIdByHandle: Map<string, string>
  devicesByHandle: Map<string, DeviceSnapshot>
  watch: ActiveWatch | null
}

function assertUnreachable(value: never): never {
  void value
  throw new PreviewError('unsupported_op')
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(record: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(record)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRevision(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOpaqueDeviceId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > 64 ||
    CONTROL_OR_SURROGATE_RE.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalConfirmed(value: unknown): void {
  if (value === undefined || value === true) return
  if (value === false) throw new PreviewError('operation_restricted')
  throw new PreviewError('invalid_request')
}

function parseOptionalBoolean(value: unknown): boolean {
  if (value === undefined) return false
  if (typeof value === 'boolean') return value
  throw new PreviewError('invalid_request')
}

function parseUnitCoord(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseScrollDelta(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || Math.abs(value) > 10_000) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseWireInput(raw: unknown): WireDeviceInput {
  if (!isPlainObject(raw)) throw new PreviewError('invalid_request')
  const { type } = raw
  switch (type) {
    case 'tap':
      assertAllowedKeys(raw, TAP_INPUT_KEYS)
      return {
        type: 'tap',
        x: parseUnitCoord(raw.x),
        y: parseUnitCoord(raw.y),
      }
    case 'touch': {
      assertAllowedKeys(raw, TOUCH_INPUT_KEYS)
      if (raw.phase !== 'begin' && raw.phase !== 'move' && raw.phase !== 'end') {
        throw new PreviewError('invalid_request')
      }
      const finger = raw.finger
      if (
        finger !== undefined &&
        (typeof finger !== 'number' || !Number.isInteger(finger) || finger < 0 || finger > 9)
      ) {
        throw new PreviewError('invalid_request')
      }
      return {
        type: 'touch',
        phase: raw.phase,
        x: parseUnitCoord(raw.x),
        y: parseUnitCoord(raw.y),
        ...(finger !== undefined ? { finger } : {}),
      }
    }
    case 'scroll':
      assertAllowedKeys(raw, SCROLL_INPUT_KEYS)
      return {
        type: 'scroll',
        x: parseUnitCoord(raw.x),
        y: parseUnitCoord(raw.y),
        dx: parseScrollDelta(raw.dx),
        dy: parseScrollDelta(raw.dy),
      }
    case 'button':
      assertAllowedKeys(raw, BUTTON_INPUT_KEYS)
      if (typeof raw.button !== 'string' || !ALLOWED_BUTTONS.has(raw.button)) {
        throw new PreviewError('invalid_request')
      }
      return {
        type: 'button',
        button: raw.button as WireDeviceButton,
      }
    case 'text': {
      assertAllowedKeys(raw, TEXT_INPUT_KEYS)
      if (typeof raw.text !== 'string') throw new PreviewError('invalid_request')
      if (raw.text.length === 0) throw new PreviewError('empty_text')
      if (CONTROL_OR_SURROGATE_RE.test(raw.text)) throw new PreviewError('invalid_request')
      if (
        Array.from(raw.text).length > MAX_DEVICE_TEXT_CHARS ||
        Buffer.byteLength(raw.text, 'utf8') > DEVICE_FLOW.maxTextBytes
      ) {
        throw new PreviewError('text_too_long')
      }
      return { type: 'text', text: raw.text }
    }
    case 'key': {
      assertAllowedKeys(raw, KEY_INPUT_KEYS)
      if (raw.phase !== 'down' && raw.phase !== 'up') {
        throw new PreviewError('invalid_request')
      }
      if (typeof raw.code !== 'string' || !ALLOWED_KEY_CODES.has(raw.code)) {
        throw new PreviewError('invalid_request')
      }
      return { type: 'key', phase: raw.phase, code: raw.code }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isPlainObject(data)) throw new PreviewError('invalid_request')
  // Clients bind a session strictly through the row id; reject any wire-supplied sessionId.
  if (Object.hasOwn(data, 'sessionId')) throw new PreviewError('unexpected_field')
  const { action } = data
  if (typeof action !== 'string') throw new PreviewError('invalid_request')
  switch (action) {
    case 'list':
    case 'watchList':
    case 'unwatchList':
      assertAllowedKeys(data, ACTION_ONLY_KEYS)
      return { action }
    case 'open':
    case 'move':
    case 'shutdown':
    case 'takeOver':
    case 'handBack':
      assertAllowedKeys(data, DEVICE_ACTION_KEYS)
      parseOptionalConfirmed(data.confirmed)
      return {
        action,
        deviceId: parseOpaqueDeviceId(data.deviceId),
        revision: parseRevision(data.revision),
      }
    case 'close':
      assertAllowedKeys(data, CLOSE_ACTION_KEYS)
      parseOptionalConfirmed(data.confirmed)
      return {
        action,
        deviceId: parseOpaqueDeviceId(data.deviceId),
        revision: parseRevision(data.revision),
        shutdown: parseOptionalBoolean(data.shutdown),
      }
    case 'appearance':
    case 'watch':
    case 'capture':
    case 'saveScreenshot':
    case 'startRecording':
      assertAllowedKeys(data, REVISION_DEVICE_KEYS)
      return {
        action,
        deviceId: parseOpaqueDeviceId(data.deviceId),
        revision: parseRevision(data.revision),
      }
    case 'setAppearance':
      assertAllowedKeys(data, SET_APPEARANCE_KEYS)
      if (data.appearance !== 'light' && data.appearance !== 'dark') {
        throw new PreviewError('invalid_request')
      }
      return {
        action,
        deviceId: parseOpaqueDeviceId(data.deviceId),
        revision: parseRevision(data.revision),
        appearance: data.appearance,
      }
    case 'unwatch':
    case 'stopRecording':
      assertAllowedKeys(data, OPTIONAL_DEVICE_KEYS)
      return {
        action,
        ...(data.deviceId !== undefined ? { deviceId: parseOpaqueDeviceId(data.deviceId) } : {}),
      }
    case 'ack': {
      assertAllowedKeys(data, ACK_KEYS)
      const seq = data.seq
      if (typeof seq !== 'number' || !Number.isSafeInteger(seq) || seq < 0) {
        throw new PreviewError('invalid_request')
      }
      return {
        action,
        deviceId: parseOpaqueDeviceId(data.deviceId),
        seq,
      }
    }
    case 'input':
      assertAllowedKeys(data, INPUT_KEYS)
      return {
        action,
        deviceId: parseOpaqueDeviceId(data.deviceId),
        revision: parseRevision(data.revision),
        input: parseWireInput(data.input),
      }
    default:
      throw new PreviewError('unsupported_op')
  }
}

function sanitizeSingleLine(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = redactLogText(
    value
      .replace(/[\p{Cc}]/gu, ' ')
      .replace(BIDI_OVERRIDE_RE, '')
      .replace(/\p{Cs}/gu, '\uFFFD')
      .replace(/\s+/g, ' ')
      .trim(),
  )
  if (cleaned.length <= maxChars) return cleaned
  const chars = Array.from(cleaned)
  return chars.length <= maxChars ? cleaned : chars.slice(0, maxChars).join('')
}

function sanitizeProblems(raw: unknown): DeviceProblem[] {
  if (!Array.isArray(raw)) return []
  const out: DeviceProblem[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (typeof item !== 'string' || !DEVICE_PROBLEMS.has(item) || seen.has(item)) continue
    seen.add(item)
    out.push(item as DeviceProblem)
  }
  return out
}

function projectEnvironment(raw: DeviceEnvironment): WireDeviceEnvironment {
  if (
    !isPlainObject(raw) ||
    typeof raw.android !== 'boolean' ||
    typeof raw.ios !== 'boolean' ||
    typeof raw.iosStream !== 'boolean'
  ) {
    throw new PreviewError('request_failed')
  }
  return {
    android: raw.android,
    ios: raw.ios,
    iosStream: raw.iosStream,
    problems: sanitizeProblems(raw.problems),
  }
}

function fallbackDeviceName(platform: DevicePlatform, kind: DeviceKind): string {
  if (platform === 'ios') {
    return kind === 'simulator' ? 'iOS simulator' : 'iOS device'
  }
  return kind === 'emulator' ? 'Android emulator' : 'Android device'
}

function safeDeviceName(
  rawName: unknown,
  rawId: string,
  platform: DevicePlatform,
  kind: DeviceKind,
): string {
  const cleaned = sanitizeSingleLine(rawName, MAX_NAME_CHARS)
  if (!cleaned) return fallbackDeviceName(platform, kind)
  const sep = rawId.indexOf(':')
  if (sep > 0) {
    const prefix = rawId.slice(0, sep)
    const target = rawId.slice(sep + 1)
    if (
      (prefix === 'android' || prefix === 'ios' || prefix === 'ios-sim') &&
      target.length > 0 &&
      (cleaned.toLowerCase() === target.toLowerCase() ||
        cleaned.toLowerCase() === rawId.toLowerCase())
    ) {
      return fallbackDeviceName(platform, kind)
    }
  }
  return cleaned
}

function validRawDeviceId(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= MAX_RAW_ID_CHARS &&
    !CONTROL_OR_SURROGATE_RE.test(value)
  )
}

function holderOf(rawSessionId: unknown, sessionId: string): DeviceHolder {
  if (rawSessionId === null || rawSessionId === undefined || rawSessionId === '') return 'free'
  if (typeof rawSessionId === 'string' && rawSessionId === sessionId) return 'here'
  return 'other'
}

function controlOf(raw: DeviceInfo, holder: DeviceHolder, sessionId: string): DeviceControlKind {
  // Never expose another session's agent/user control state.
  if (holder !== 'here') return 'idle'
  const operator = raw.operator
  if (!operator || typeof operator !== 'object') return 'idle'
  if (operator.sessionId !== null && operator.sessionId !== sessionId) return 'idle'
  const kind = operator.control?.kind
  if (kind === 'agent' || kind === 'you' || kind === 'asks') return kind
  return operator.user === true ? 'you' : 'idle'
}

function agentNameOf(raw: DeviceInfo, holder: DeviceHolder, sessionId: string): string | undefined {
  if (holder !== 'here') return undefined
  const operator = raw.operator
  if (!operator || typeof operator !== 'object') return undefined
  if (operator.sessionId !== null && operator.sessionId !== sessionId) return undefined
  const cleaned = sanitizeSingleLine(operator.agentName, MAX_AGENT_NAME_CHARS)
  return cleaned || undefined
}

function isRunningDevice(state: DeviceState, problems: readonly DeviceProblem[]): boolean {
  return problems.length === 0 && (state === 'booted' || state === 'connected')
}

function isWatchActive(watch: ActiveWatch): boolean {
  return watch.state !== 'stopped' && watch.state !== 'error'
}

function mapHostError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  const code = portErrorCode(error)
  if (code) {
    switch (code) {
      case 'invalid_params':
        return new PreviewError('invalid_request')
      case 'not_found':
        return new PreviewError('not_found')
      case 'busy':
        return new PreviewError('session_busy')
      case 'forbidden':
      case 'restricted':
      case 'window_revoked':
        return new PreviewError('operation_restricted')
      case 'conflict':
        return new PreviewError('conflict')
      case 'auth_required':
        return new PreviewError('auth_required')
      case 'agent_unavailable':
        return new PreviewError('agent_unavailable')
      default:
        return new PreviewError('request_failed')
    }
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function bytesFromBinary(raw: unknown): Buffer | null {
  if (raw instanceof ArrayBuffer) return Buffer.from(raw)
  if (ArrayBuffer.isView(raw)) return Buffer.from(raw.buffer, raw.byteOffset, raw.byteLength)
  return null
}

function validateImageBytes(
  mime: 'image/png' | 'image/jpeg',
  buf: Buffer | null,
): { width: number; height: number; base64: string; bytes: Buffer } {
  if (!buf || buf.byteLength === 0 || buf.byteLength > MAX_DEVICE_PNG_BYTES) {
    throw new PreviewError('request_failed')
  }
  const inspected = inspectImageBytes(mime, buf)
  if (inspected.kind !== 'ok') throw new PreviewError('request_failed')
  const { width, height } = inspected
  if (
    !Number.isSafeInteger(width) ||
    !Number.isSafeInteger(height) ||
    width < 1 ||
    height < 1 ||
    width > MAX_DEVICE_IMAGE_DIMENSION ||
    height > MAX_DEVICE_IMAGE_DIMENSION ||
    width * height > MAX_DEVICE_IMAGE_PIXELS
  ) {
    throw new PreviewError('request_failed')
  }
  return { width, height, base64: buf.toString('base64'), bytes: buf }
}

function validatePngScreenshot(result: unknown): {
  width: number
  height: number
  png: string
  bytes: Buffer
} {
  if (!isPlainObject(result)) throw new PreviewError('request_failed')
  const validated = validateImageBytes('image/png', bytesFromBinary(result.png))
  return {
    width: validated.width,
    height: validated.height,
    png: validated.base64,
    bytes: validated.bytes,
  }
}

function inferAvcCodec(config: Uint8Array): string {
  const hex = (byte: number): string => byte.toString(16).padStart(2, '0')
  return `avc1.${hex(config[1] ?? 0x42)}${hex(config[2] ?? 0xe0)}${hex(config[3] ?? 0x1e)}`
}

function defaultDownloadsDir(): string {
  const home = os.homedir()
  return home ? path.join(home, 'Downloads') : process.cwd()
}

function captureFileName(deviceName: string, kind: 'png' | 'mp4', now: Date): string {
  const two = (value: number): string => String(value).padStart(2, '0')
  const date = `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}`
  const time = `${two(now.getHours())}.${two(now.getMinutes())}.${two(now.getSeconds())}`
  return `${safeName(deviceName, 'Device')} ${date} at ${time}.${kind}`
}

async function writeUniqueCapture(
  folder: string,
  deviceName: string,
  kind: 'png' | 'mp4',
  bytes: Uint8Array,
  nowMs: number,
): Promise<WireSavedCapture> {
  await mkdir(folder, { recursive: true })
  const baseName = captureFileName(deviceName, kind, new Date(nowMs))
  const extension = path.extname(baseName)
  const stem = baseName.slice(0, -extension.length)
  for (let attempt = 1; attempt <= MAX_CAPTURE_TRIES; attempt += 1) {
    const fileName = attempt === 1 ? baseName : `${stem} ${attempt}${extension}`
    const filePath = path.join(folder, fileName)
    const handle = await open(filePath, 'wx').catch((error: NodeJS.ErrnoException) => {
      if (error.code === 'EEXIST') return null
      throw error
    })
    if (!handle) continue
    try {
      await handle.writeFile(bytes)
    } finally {
      await handle.close()
    }
    return { kind, path: filePath, fileName }
  }
  throw new PreviewError('request_failed')
}

function mp4Box(type: string, ...parts: Uint8Array[]): Buffer {
  let size = 8
  for (const part of parts) size += part.byteLength
  const out = Buffer.alloc(size)
  out.writeUInt32BE(size, 0)
  out.write(type, 4, 4, 'ascii')
  let offset = 8
  for (const part of parts) {
    out.set(part, offset)
    offset += part.byteLength
  }
  return out
}

function mp4FullBox(type: string, version: number, flags: number, ...parts: Uint8Array[]): Buffer {
  const header = Buffer.alloc(4)
  header[0] = version & 0xff
  header[1] = (flags >>> 16) & 0xff
  header[2] = (flags >>> 8) & 0xff
  header[3] = flags & 0xff
  return mp4Box(type, header, ...parts)
}

/**
 * Muxes ISO/IEC 14496-15 length-prefixed H.264 (`avcC`) or HEVC (`hvcC`) access units from
 * `devices.watch` into a standard, self-contained ISO BMFF `.mp4` recording.
 */
export function muxIsoBmffMp4(input: {
  codec: string
  description: Uint8Array
  width: number
  height: number
  samples: readonly RecordedVideoSample[]
}): Buffer {
  const { codec, description, samples } = input
  if (samples.length === 0 || description.byteLength === 0) {
    throw new PreviewError('request_failed')
  }
  const width = Math.max(1, Math.min(MAX_DEVICE_IMAGE_DIMENSION, Math.round(input.width)))
  const height = Math.max(1, Math.min(MAX_DEVICE_IMAGE_DIMENSION, Math.round(input.height)))
  const isHevc = codec.startsWith('hvc1') || codec.startsWith('hev1')
  const sampleEntryType = isHevc ? 'hvc1' : 'avc1'
  const configBoxType = isHevc ? 'hvcC' : 'avcC'

  // Compute sample durations at 90 kHz timescale.
  const deltas: number[] = []
  let totalDuration = 0
  for (let i = 0; i < samples.length; i += 1) {
    let ticks = DEFAULT_FRAME_TICKS
    if (i + 1 < samples.length) {
      const dtMs = Math.max(1, Math.min(10_000, samples[i + 1]!.atMs - samples[i]!.atMs))
      ticks = Math.max(90, Math.round((dtMs * MP4_TIMESCALE) / 1_000))
    } else if (deltas.length > 0) {
      ticks = deltas[deltas.length - 1]!
    }
    deltas.push(ticks)
    totalDuration += ticks
  }

  // `ftyp` box.
  const ftypBody = Buffer.alloc(20)
  ftypBody.write('isom', 0, 4, 'ascii')
  ftypBody.writeUInt32BE(0x200, 4)
  ftypBody.write('isom', 8, 4, 'ascii')
  ftypBody.write('iso2', 12, 4, 'ascii')
  ftypBody.write(sampleEntryType, 16, 4, 'ascii')
  const ftyp = mp4Box('ftyp', ftypBody)

  // `mdat` payload starts at `ftyp.byteLength + 8`.
  let mdatPayloadBytes = 0
  for (const sample of samples) mdatPayloadBytes += sample.data.byteLength
  const mdatPayload = Buffer.allocUnsafe(mdatPayloadBytes)
  let writePos = 0
  for (const sample of samples) {
    mdatPayload.set(sample.data, writePos)
    writePos += sample.data.byteLength
  }
  const mdat = mp4Box('mdat', mdatPayload)
  const chunkOffset = ftyp.byteLength + 8

  // `mvhd` v0
  const mvhdBody = Buffer.alloc(96)
  mvhdBody.writeUInt32BE(MP4_TIMESCALE, 8)
  mvhdBody.writeUInt32BE(Math.min(0xffff_ffff, totalDuration), 12)
  mvhdBody.writeUInt32BE(0x0001_0000, 16) // rate 1.0
  mvhdBody.writeUInt16BE(0x0100, 20) // volume 1.0
  mvhdBody.writeUInt32BE(0x0001_0000, 32) // matrix[0]
  mvhdBody.writeUInt32BE(0x0001_0000, 48) // matrix[4]
  mvhdBody.writeUInt32BE(0x4000_0000, 64) // matrix[8]
  mvhdBody.writeUInt32BE(2, 92) // next_track_id
  const mvhd = mp4FullBox('mvhd', 0, 0, mvhdBody)

  // `tkhd` v0 (flags = 3: enabled + in_movie)
  const tkhdBody = Buffer.alloc(80)
  tkhdBody.writeUInt32BE(1, 8) // track_id
  tkhdBody.writeUInt32BE(Math.min(0xffff_ffff, totalDuration), 16)
  tkhdBody.writeUInt32BE(0x0001_0000, 36) // matrix[0]
  tkhdBody.writeUInt32BE(0x0001_0000, 52) // matrix[4]
  tkhdBody.writeUInt32BE(0x4000_0000, 68) // matrix[8]
  tkhdBody.writeUInt32BE((width & 0xffff) << 16, 72)
  tkhdBody.writeUInt32BE((height & 0xffff) << 16, 76)
  const tkhd = mp4FullBox('tkhd', 0, 3, tkhdBody)

  // `mdhd` v0
  const mdhdBody = Buffer.alloc(20)
  mdhdBody.writeUInt32BE(MP4_TIMESCALE, 8)
  mdhdBody.writeUInt32BE(Math.min(0xffff_ffff, totalDuration), 12)
  mdhdBody.writeUInt16BE(0x55c4, 16) // 'und'
  const mdhd = mp4FullBox('mdhd', 0, 0, mdhdBody)

  // `hdlr`
  const hdlrName = Buffer.from('VideoHandler\0', 'ascii')
  const hdlrBody = Buffer.alloc(20 + hdlrName.byteLength)
  hdlrBody.write('vide', 4, 4, 'ascii')
  hdlrName.copy(hdlrBody, 20)
  const hdlr = mp4FullBox('hdlr', 0, 0, hdlrBody)

  // `vmhd`, `dinf` -> `dref` -> `url `
  const vmhd = mp4FullBox('vmhd', 0, 1, Buffer.alloc(8))
  const urlBox = mp4FullBox('url ', 0, 1)
  const drefCount = Buffer.alloc(4)
  drefCount.writeUInt32BE(1, 0)
  const dinf = mp4Box('dinf', mp4FullBox('dref', 0, 0, drefCount, urlBox))

  // `stsd` -> `avc1`/`hvc1` -> `avcC`/`hvcC`
  const visualHeader = Buffer.alloc(78)
  visualHeader.writeUInt16BE(1, 6) // data_reference_index
  visualHeader.writeUInt16BE(width, 24)
  visualHeader.writeUInt16BE(height, 26)
  visualHeader.writeUInt32BE(0x0048_0000, 28) // horizresolution 72 dpi
  visualHeader.writeUInt32BE(0x0048_0000, 32) // vertresolution 72 dpi
  visualHeader.writeUInt16BE(1, 40) // frame_count
  visualHeader.writeUInt16BE(0x0018, 74) // depth 24-bit
  visualHeader.writeInt16BE(-1, 76) // pre_defined
  const configBox = mp4Box(configBoxType, description)
  const sampleEntry = mp4Box(sampleEntryType, visualHeader, configBox)
  const stsdCount = Buffer.alloc(4)
  stsdCount.writeUInt32BE(1, 0)
  const stsd = mp4FullBox('stsd', 0, 0, stsdCount, sampleEntry)

  // `stts` (run-length encoded)
  const sttsRuns: Array<{ count: number; delta: number }> = []
  for (const delta of deltas) {
    const last = sttsRuns[sttsRuns.length - 1]
    if (last && last.delta === delta) last.count += 1
    else sttsRuns.push({ count: 1, delta })
  }
  const sttsBody = Buffer.alloc(4 + sttsRuns.length * 8)
  sttsBody.writeUInt32BE(sttsRuns.length, 0)
  for (let i = 0; i < sttsRuns.length; i += 1) {
    sttsBody.writeUInt32BE(sttsRuns[i]!.count, 4 + i * 8)
    sttsBody.writeUInt32BE(sttsRuns[i]!.delta, 8 + i * 8)
  }
  const stts = mp4FullBox('stts', 0, 0, sttsBody)

  // `stss` (1-based sync sample indices)
  const syncIndices: number[] = []
  for (let i = 0; i < samples.length; i += 1) {
    if (samples[i]!.key) syncIndices.push(i + 1)
  }
  const stssBody = Buffer.alloc(4 + syncIndices.length * 4)
  stssBody.writeUInt32BE(syncIndices.length, 0)
  for (let i = 0; i < syncIndices.length; i += 1) {
    stssBody.writeUInt32BE(syncIndices[i]!, 4 + i * 4)
  }
  const stss = mp4FullBox('stss', 0, 0, stssBody)

  // `stsc` (single chunk holding all samples)
  const stscBody = Buffer.alloc(16)
  stscBody.writeUInt32BE(1, 0) // entry_count
  stscBody.writeUInt32BE(1, 4) // first_chunk
  stscBody.writeUInt32BE(samples.length, 8) // samples_per_chunk
  stscBody.writeUInt32BE(1, 12) // sample_description_index
  const stsc = mp4FullBox('stsc', 0, 0, stscBody)

  // `stsz`
  const stszBody = Buffer.alloc(8 + samples.length * 4)
  stszBody.writeUInt32BE(0, 0) // variable sample sizes
  stszBody.writeUInt32BE(samples.length, 4)
  for (let i = 0; i < samples.length; i += 1) {
    stszBody.writeUInt32BE(samples[i]!.data.byteLength, 8 + i * 4)
  }
  const stsz = mp4FullBox('stsz', 0, 0, stszBody)

  // `stco`
  const stcoBody = Buffer.alloc(8)
  stcoBody.writeUInt32BE(1, 0)
  stcoBody.writeUInt32BE(chunkOffset, 4)
  const stco = mp4FullBox('stco', 0, 0, stcoBody)

  const stbl = mp4Box('stbl', stsd, stts, stss, stsc, stsz, stco)
  const minf = mp4Box('minf', vmhd, dinf, stbl)
  const mdia = mp4Box('mdia', mdhd, hdlr, minf)
  const trak = mp4Box('trak', tkhd, mdia)
  const moov = mp4Box('moov', mvhd, trak)

  return Buffer.concat([ftyp, mdat, moov])
}

export class DevicesService {
  private readonly rows = new Map<number, RowState>()
  private readonly listWatchers = new Set<number>()
  private readonly downloadsDir: () => string
  private readonly frameIntervalMs: number
  private readonly now: () => number
  private cachedEnvironment: WireDeviceEnvironment | null = null
  private unsubHostEvents: (() => void) | null = null
  private hostListWatching = false
  private revisionCounter = 0
  private closed = false

  constructor(
    private readonly context: ServiceContext,
    private readonly host: DeviceHostRequester,
    options: DevicesServiceOptions = {},
  ) {
    this.downloadsDir = options.downloadsDir ?? defaultDownloadsDir
    this.frameIntervalMs =
      typeof options.frameIntervalMs === 'number' &&
      Number.isFinite(options.frameIntervalMs) &&
      options.frameIntervalMs >= 16
        ? Math.floor(options.frameIntervalMs)
        : DEFAULT_FRAME_INTERVAL_MS
    this.now = options.now ?? Date.now
  }

  async handle(id: number, token: number, data: unknown): Promise<WireDevicesResponse> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseSessionIndex(id)
    if (rowId === undefined) throw new PreviewError('invalid_session_id')
    const validToken = parseU32(token)
    if (validToken === undefined || validToken === 0) throw new PreviewError('invalid_token')

    const request = parseRequest(data)
    const sessionId = this.resolveBoundSession(rowId)

    let state = this.rows.get(rowId)
    if (state && state.sessionId !== sessionId) {
      if (state.inFlight) throw new PreviewError('conflict')
      this.cleanupRow(rowId, state)
      this.rows.delete(rowId)
      state = undefined
    }

    // Fast-path lightweight stream/lifecycle teardown controls that must not be blocked by
    // an in-flight snapshot or fail with session_busy during continuous frame streaming.
    if (request.action === 'ack') {
      return this.runAck(rowId, sessionId, state, request.deviceId, request.seq)
    }
    if (request.action === 'unwatch') {
      return this.runUnwatch(rowId, sessionId, state, request.deviceId)
    }
    if (request.action === 'unwatchList') {
      return this.runUnwatchList(rowId, sessionId, state)
    }

    if (state?.inFlight) throw new PreviewError('session_busy')
    this.ensureHostEventSubscription()

    if (request.action === 'list') {
      const target = state ?? this.createRowState(rowId, sessionId)
      target.inFlight = true
      try {
        return await this.runList(rowId, sessionId, target)
      } finally {
        target.inFlight = false
      }
    }

    if (request.action === 'watchList') {
      const target = state ?? this.createRowState(rowId, sessionId)
      target.inFlight = true
      try {
        return await this.runWatchList(rowId, sessionId, target)
      } finally {
        target.inFlight = false
      }
    }

    if (request.action === 'stopRecording') {
      if (!state) throw new PreviewError('conflict')
      state.inFlight = true
      try {
        return await this.runStopRecording(rowId, sessionId, state, request.deviceId)
      } finally {
        state.inFlight = false
      }
    }

    if (!state || state.revision !== request.revision) {
      throw new PreviewError('conflict')
    }
    const targetDevice = this.resolveHandle(state, request.deviceId)
    state.inFlight = true
    try {
      switch (request.action) {
        case 'open':
          return await this.runOpen(rowId, sessionId, state, request.deviceId, targetDevice)
        case 'move':
          return await this.runMove(rowId, sessionId, state, request.deviceId, targetDevice)
        case 'close':
          return await this.runClose(rowId, sessionId, state, targetDevice, request.shutdown)
        case 'shutdown':
          return await this.runShutdown(rowId, sessionId, state, request.deviceId, targetDevice)
        case 'takeOver':
          return await this.runTakeOver(rowId, sessionId, state, targetDevice)
        case 'handBack':
          return await this.runHandBack(rowId, sessionId, state, targetDevice)
        case 'appearance':
          return await this.runAppearance(rowId, sessionId, state, request.deviceId, targetDevice)
        case 'setAppearance':
          return await this.runSetAppearance(
            rowId,
            sessionId,
            state,
            request.deviceId,
            targetDevice,
            request.appearance,
          )
        case 'watch':
          return await this.runWatch(rowId, sessionId, state, request.deviceId, targetDevice)
        case 'capture':
          return await this.runCapture(rowId, sessionId, state, request.deviceId, targetDevice)
        case 'saveScreenshot':
          return await this.runSaveScreenshot(
            rowId,
            sessionId,
            state,
            request.deviceId,
            targetDevice,
          )
        case 'startRecording':
          return await this.runStartRecording(
            rowId,
            sessionId,
            state,
            request.deviceId,
            targetDevice,
          )
        case 'input':
          return await this.runInput(rowId, sessionId, state, targetDevice, request.input)
        default:
          return assertUnreachable(request)
      }
    } finally {
      state.inFlight = false
      if (state.watch && this.rows.get(rowId) === state) {
        this.schedulePreviewPump(rowId, state, state.watch, this.frameIntervalMs)
      }
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'session.removed') {
      this.clearSessionState(event.sessionId)
      return
    }
    if (event.type === 'session.summary' && event.summary.archivedAt != null) {
      this.clearSessionState(event.summary.id)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    const unsub = this.unsubHostEvents
    this.unsubHostEvents = null
    if (unsub) {
      try {
        unsub()
      } catch {
        // Ignore unsubscribe failures on shutdown.
      }
    }
    for (const [rowId, state] of [...this.rows.entries()]) {
      this.cleanupRow(rowId, state, false)
    }
    this.rows.clear()
    this.listWatchers.clear()
    if (this.hostListWatching) {
      this.hostListWatching = false
      void this.host.request('devices.unwatchList', {}).catch(() => undefined)
    }
  }

  private ensureHostEventSubscription(): void {
    if (this.closed || this.unsubHostEvents || typeof this.host.onEvent !== 'function') return
    this.unsubHostEvents = this.host.onEvent((event) => {
      this.handleHostEvent(event)
    })
  }

  private syncHostListWatching(): void {
    const want = !this.closed && this.listWatchers.size > 0
    if (want === this.hostListWatching) return
    this.hostListWatching = want
    const method = want ? 'devices.watchList' : 'devices.unwatchList'
    void this.host.request(method, {}).catch(() => {
      if (want) this.hostListWatching = false
    })
  }

  private createRowState(rowId: number, sessionId: string): RowState {
    const state: RowState = {
      sessionId,
      revision: 0,
      inFlight: false,
      environment: this.cachedEnvironment,
      items: [],
      handleByRawId: new Map(),
      rawIdByHandle: new Map(),
      devicesByHandle: new Map(),
      watch: null,
    }
    this.rows.set(rowId, state)
    return state
  }

  private cleanupRow(rowId: number, state: RowState, notifyHost = true): void {
    this.stopWatch(rowId, state, notifyHost)
    if (this.listWatchers.delete(rowId) && notifyHost) {
      this.syncHostListWatching()
    }
  }

  private clearSessionState(sessionId: string): void {
    for (const [rowId, state] of [...this.rows.entries()]) {
      if (state.sessionId === sessionId) {
        this.cleanupRow(rowId, state, true)
        this.rows.delete(rowId)
      }
    }
  }

  private dropRowIfState(rowId: number, state: RowState): void {
    if (this.rows.get(rowId) === state) {
      this.cleanupRow(rowId, state, true)
      this.rows.delete(rowId)
    }
  }

  private resolveBoundSession(rowId: number): string {
    if (this.closed) throw new PreviewError('request_failed')
    const sessionId = this.context.session(rowId)
    if (
      typeof sessionId !== 'string' ||
      sessionId.length === 0 ||
      sessionId.length > MAX_SESSION_ID_CHARS ||
      CONTROL_OR_SURROGATE_RE.test(sessionId)
    ) {
      throw new PreviewError('session_not_started')
    }
    if (typeof this.context.listed === 'function' && !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    const summary = this.context.sessionDirectory?.get(sessionId)
    if (summary && summary.archivedAt != null) {
      this.clearSessionState(sessionId)
      throw new PreviewError('session_closed')
    }
    return sessionId
  }

  private isRowStillBound(rowId: number, expectedSessionId: string, state: RowState): boolean {
    if (this.closed || this.rows.get(rowId) !== state) return false
    try {
      return this.resolveBoundSession(rowId) === expectedSessionId
    } catch {
      return false
    }
  }

  private assertBoundSession(rowId: number, expectedSessionId: string, state: RowState): void {
    if (this.closed) {
      this.dropRowIfState(rowId, state)
      throw new PreviewError('request_failed')
    }
    let current: string
    try {
      current = this.resolveBoundSession(rowId)
    } catch (error) {
      this.dropRowIfState(rowId, state)
      throw error
    }
    if (current !== expectedSessionId || this.rows.get(rowId) !== state) {
      this.dropRowIfState(rowId, state)
      throw new PreviewError('conflict')
    }
  }

  private resolveHandle(state: RowState, handle: string): DeviceSnapshot {
    if (!OPAQUE_HANDLE_RE.test(handle)) throw new PreviewError('not_found')
    const snapshot = state.devicesByHandle.get(handle)
    if (!snapshot || state.rawIdByHandle.get(handle) !== snapshot.rawId) {
      throw new PreviewError('not_found')
    }
    return snapshot
  }

  private allocateHandle(state: RowState, reserved: ReadonlyMap<string, string>): string {
    for (let attempt = 0; attempt < 8; attempt += 1) {
      const candidate = `dev_${randomBytes(6).toString('hex')}`
      if (!state.rawIdByHandle.has(candidate) && !reserved.has(candidate)) return candidate
    }
    throw new PreviewError('request_failed')
  }

  private rebindHandle(state: RowState, handle: string, oldRawId: string, newRawId: string): void {
    if (oldRawId === newRawId) return
    if (state.handleByRawId.has(newRawId)) return
    if (state.handleByRawId.get(oldRawId) === handle) state.handleByRawId.delete(oldRawId)
    state.handleByRawId.set(newRawId, handle)
    state.rawIdByHandle.set(handle, newRawId)
  }

  private async callHost<M extends DeviceMethod>(
    method: M,
    params: DeviceParams<M>,
  ): Promise<DeviceResult<M>> {
    try {
      return await this.host.request(method, params)
    } catch (error) {
      throw mapHostError(error)
    }
  }

  private holderMeta(
    rawSessionId: unknown,
    holder: DeviceHolder,
  ): { holderTitle?: string; holderStatus?: string } {
    if (holder !== 'other' || typeof rawSessionId !== 'string' || !rawSessionId) return {}
    const summary = this.context.sessionDirectory?.get(rawSessionId)
    if (!summary) {
      return { holderStatus: 'unknown' }
    }
    const status = summary.archivedAt != null ? 'archived' : summary.status
    const title = sanitizeSingleLine(summary.title, MAX_HOLDER_TITLE_CHARS)
    return {
      ...(title ? { holderTitle: title } : {}),
      holderStatus: typeof status === 'string' && status ? status : 'unknown',
    }
  }

  private applyRawSnapshot(
    state: RowState,
    sessionId: string,
    environment: WireDeviceEnvironment,
    rawList: readonly unknown[],
  ): { environment: WireDeviceEnvironment; devices: WireDeviceItem[] } {
    const nextHandleByRawId = new Map<string, string>()
    const nextRawIdByHandle = new Map<string, string>()
    const nextDevicesByHandle = new Map<string, DeviceSnapshot>()
    const devices: WireDeviceItem[] = []
    const seenRaw = new Set<string>()

    for (const raw of rawList) {
      if (devices.length >= MAX_DEVICES) break
      if (!isPlainObject(raw) || !validRawDeviceId(raw.id) || seenRaw.has(raw.id)) continue
      if (
        typeof raw.platform !== 'string' ||
        !DEVICE_PLATFORMS.has(raw.platform) ||
        typeof raw.kind !== 'string' ||
        !DEVICE_KINDS.has(raw.kind) ||
        typeof raw.state !== 'string' ||
        !DEVICE_STATES.has(raw.state)
      ) {
        continue
      }
      seenRaw.add(raw.id)

      const existingHandle = state.handleByRawId.get(raw.id)
      const handle =
        existingHandle && !nextRawIdByHandle.has(existingHandle)
          ? existingHandle
          : this.allocateHandle(state, nextRawIdByHandle)
      nextHandleByRawId.set(raw.id, handle)
      nextRawIdByHandle.set(handle, raw.id)

      const holder = holderOf(raw.sessionId, sessionId)
      const deviceInfo = raw as unknown as DeviceInfo
      const control = controlOf(deviceInfo, holder, sessionId)
      const agentName = agentNameOf(deviceInfo, holder, sessionId)
      const problems = sanitizeProblems(raw.problems)
      const platform = raw.platform as DevicePlatform
      const kind = raw.kind as DeviceKind
      const deviceState = raw.state as DeviceState
      const input = holder === 'here' && raw.input === true
      const bootedByHost = raw.bootedByHost === true
      const name = safeDeviceName(raw.name, raw.id, platform, kind)
      const osVersion = sanitizeSingleLine(raw.osVersion, MAX_OS_VERSION_CHARS)
      const holderInfo = this.holderMeta(raw.sessionId, holder)

      nextDevicesByHandle.set(handle, {
        rawId: raw.id,
        name,
        kind,
        holder,
        state: deviceState,
        input,
        control,
        problems,
      })

      devices.push({
        id: handle,
        name,
        platform,
        kind,
        state: deviceState,
        ...(osVersion ? { osVersion } : {}),
        holder,
        ...holderInfo,
        bootedByHost,
        input,
        control,
        ...(agentName ? { agentName } : {}),
        problems,
      })
    }

    state.handleByRawId = nextHandleByRawId
    state.rawIdByHandle = nextRawIdByHandle
    state.devicesByHandle = nextDevicesByHandle
    state.environment = environment
    state.items = devices
    state.revision = ++this.revisionCounter
    this.cachedEnvironment = environment
    return { environment, devices }
  }

  private async fetchSnapshot(
    rowId: number,
    sessionId: string,
    state: RowState,
  ): Promise<{ environment: WireDeviceEnvironment; devices: WireDeviceItem[] }> {
    this.assertBoundSession(rowId, sessionId, state)
    const [rawEnv, rawList] = await Promise.all([
      this.callHost('devices.environment', {}),
      this.callHost('devices.list', { sessionId }),
    ])
    this.assertBoundSession(rowId, sessionId, state)
    if (!Array.isArray(rawList)) throw new PreviewError('request_failed')
    const environment = projectEnvironment(rawEnv)
    const projected = this.applyRawSnapshot(state, sessionId, environment, rawList)
    this.validateWatchAfterSnapshot(rowId, state)
    return projected
  }

  private validateWatchAfterSnapshot(rowId: number, state: RowState): void {
    const watch = state.watch
    if (!watch) return
    const current = state.devicesByHandle.get(watch.handle)
    if (
      !current ||
      current.rawId !== watch.rawId ||
      current.holder !== 'here' ||
      !isRunningDevice(current.state, current.problems)
    ) {
      const hadRecording = watch.recording !== null
      this.stopWatch(rowId, state, false)
      if (hadRecording) {
        this.emitRow(rowId, {
          event: 'recording',
          session: state.sessionId,
          recording: null,
        })
      }
    }
  }

  private emitRow(rowId: number, payload: unknown): void {
    if (this.closed) return
    try {
      this.context.emit(rowId, payload)
    } catch {
      // Ignore disconnected emit errors.
    }
  }

  private projectStream(watch: ActiveWatch): WireDeviceStream {
    return {
      deviceId: watch.handle,
      state: watch.state,
      ...(watch.error ? { error: watch.error } : {}),
      ...(watch.screen ? { screen: watch.screen } : {}),
      canRecord: watch.state === 'live' && watch.description !== null && watch.hasVideoFrames,
    }
  }

  private projectRecording(watch: ActiveWatch | null): WireDeviceRecording | null {
    if (!watch?.recording) return null
    return { deviceId: watch.handle, since: watch.recording.since }
  }

  private cachedSnapshotResponse(
    action: DeviceAction,
    sessionId: string,
    state: RowState | undefined,
  ): WireDevicesResponse {
    return {
      action,
      session: sessionId,
      revision: Math.max(1, state?.revision ?? this.revisionCounter + 1),
      environment: state?.environment ??
        this.cachedEnvironment ?? { android: false, ios: false, iosStream: false, problems: [] },
      devices: state?.items ?? [],
    }
  }

  private stopWatch(rowId: number, state: RowState, notifyHost: boolean): void {
    const watch = state.watch
    if (!watch) return
    state.watch = null
    if (watch.pumpTimer) {
      clearTimeout(watch.pumpTimer)
      watch.pumpTimer = null
    }
    watch.recording = null
    if (notifyHost && !this.closed) {
      // Only unwatch on host if no other row watches the same raw device.
      const stillWatchedElsewhere = [...this.rows.entries()].some(
        ([otherRow, otherState]) => otherRow !== rowId && otherState.watch?.rawId === watch.rawId,
      )
      if (!stillWatchedElsewhere) {
        void this.host
          .request('devices.unwatch', { deviceId: watch.rawId, sessionId: watch.sessionId })
          .catch(() => undefined)
      }
    }
  }

  private queueHostAck(watch: ActiveWatch, seq: number): void {
    watch.hostAckSeq = Math.max(watch.hostAckSeq, seq)
    if (watch.hostAckQueued) return
    watch.hostAckQueued = true
    setTimeout(() => {
      watch.hostAckQueued = false
      if (this.closed) return
      const stillActive = [...this.rows.values()].some((row) => row.watch === watch)
      if (!stillActive) return
      void this.host
        .request('devices.ack', {
          deviceId: watch.rawId,
          sessionId: watch.sessionId,
          seq: watch.hostAckSeq,
        })
        .catch(() => undefined)
    }, 0)
  }

  private schedulePreviewPump(
    rowId: number,
    state: RowState,
    watch: ActiveWatch,
    delayMs: number,
  ): void {
    if (this.closed || state.watch !== watch) return
    if (watch.state === 'stopped' || watch.state === 'error') return
    if (watch.pumpTimer || watch.pumpInFlight) return
    watch.pumpTimer = setTimeout(() => {
      watch.pumpTimer = null
      void this.runPreviewPumpStep(rowId, state, watch)
    }, delayMs)
  }

  private reschedulePreviewPump(
    rowId: number,
    state: RowState,
    watch: ActiveWatch,
    delayMs: number,
  ): void {
    if (this.closed || state.watch !== watch) return
    if (!isWatchActive(watch) || watch.pumpInFlight) return
    if (watch.pumpTimer) {
      clearTimeout(watch.pumpTimer)
      watch.pumpTimer = null
    }
    this.schedulePreviewPump(rowId, state, watch, delayMs)
  }

  private async runPreviewPumpStep(
    rowId: number,
    state: RowState,
    watch: ActiveWatch,
  ): Promise<void> {
    if (this.closed || state.watch !== watch) return
    if (watch.state === 'stopped' || watch.state === 'error') return
    if (!this.isRowStillBound(rowId, watch.sessionId, state)) {
      this.dropRowIfState(rowId, state)
      return
    }
    if (state.inFlight || watch.pumpInFlight) {
      this.schedulePreviewPump(rowId, state, watch, this.frameIntervalMs)
      return
    }
    const now = this.now()
    if (
      watch.previewSeq > watch.previewAckedSeq &&
      now - watch.previewLastSentAt < PREVIEW_ACK_STALE_MS
    ) {
      this.schedulePreviewPump(rowId, state, watch, Math.min(this.frameIntervalMs, 100))
      return
    }

    watch.pumpInFlight = true
    try {
      const shot = await this.host.request('devices.screenshot', {
        deviceId: watch.rawId,
        sessionId: watch.sessionId,
      })
      if (this.closed || state.watch !== watch) return
      if (!this.isRowStillBound(rowId, watch.sessionId, state)) {
        this.dropRowIfState(rowId, state)
        return
      }
      const validated = validatePngScreenshot(shot)
      watch.previewSeq += 1
      watch.previewLastSentAt = this.now()
      this.emitRow(rowId, {
        event: 'frame',
        session: watch.sessionId,
        deviceId: watch.handle,
        seq: watch.previewSeq,
        format: 'png',
        width: validated.width,
        height: validated.height,
        data: validated.png,
      })
    } catch (error) {
      const code = portErrorCode(error)
      if (code === 'forbidden' || code === 'not_found') {
        watch.state = 'error'
        watch.error = code === 'forbidden' ? 'operation_restricted' : 'not_found'
        watch.recording = null
        this.emitRow(rowId, {
          event: 'stream',
          session: watch.sessionId,
          ...this.projectStream(watch),
        })
        return
      }
    } finally {
      watch.pumpInFlight = false
    }
    if (state.watch === watch && isWatchActive(watch)) {
      this.schedulePreviewPump(rowId, state, watch, this.frameIntervalMs)
    }
  }

  private handleHostEvent(event: DeviceEvent): void {
    if (this.closed) return
    switch (event.type) {
      case 'devices.changed': {
        if (!Array.isArray(event.devices)) return
        const fallbackEnv: WireDeviceEnvironment = this.cachedEnvironment ?? {
          android: false,
          ios: false,
          iosStream: false,
          problems: [],
        }
        for (const [rowId, state] of [...this.rows.entries()]) {
          if (!this.isRowStillBound(rowId, state.sessionId, state)) {
            this.dropRowIfState(rowId, state)
            continue
          }
          const env = state.environment ?? fallbackEnv
          const { environment, devices } = this.applyRawSnapshot(
            state,
            state.sessionId,
            env,
            event.devices,
          )
          this.validateWatchAfterSnapshot(rowId, state)
          this.emitRow(rowId, {
            event: 'changed',
            session: state.sessionId,
            revision: state.revision,
            environment,
            devices,
          })
        }
        return
      }
      case 'device.opened': {
        if (!validRawDeviceId(event.deviceId) || typeof event.sessionId !== 'string') return
        for (const [rowId, state] of [...this.rows.entries()]) {
          if (state.sessionId !== event.sessionId) continue
          if (!this.isRowStillBound(rowId, state.sessionId, state)) continue
          void this.fetchSnapshot(rowId, state.sessionId, state)
            .then(({ environment, devices }) => {
              const handle = state.handleByRawId.get(event.deviceId)
              if (!handle) return
              this.emitRow(rowId, {
                event: 'opened',
                session: state.sessionId,
                revision: state.revision,
                deviceId: handle,
                environment,
                devices,
              })
            })
            .catch(() => undefined)
        }
        return
      }
      case 'devices.restarted': {
        if (this.listWatchers.size > 0) {
          this.hostListWatching = false
          this.syncHostListWatching()
        }
        for (const [rowId, state] of [...this.rows.entries()]) {
          const watch = state.watch
          if (!watch) continue
          if (!this.isRowStillBound(rowId, watch.sessionId, state)) {
            this.dropRowIfState(rowId, state)
            continue
          }
          watch.state = 'starting'
          watch.error = null
          watch.description = null
          watch.lastKeyframe = null
          watch.hasVideoFrames = false
          void this.host
            .request('devices.watch', { deviceId: watch.rawId, sessionId: watch.sessionId })
            .then((result) => {
              if (this.closed || state.watch !== watch) return
              if (result?.screen) {
                watch.screen = result.screen
                watch.state = 'live'
              }
              this.emitRow(rowId, {
                event: 'stream',
                session: watch.sessionId,
                ...this.projectStream(watch),
              })
              this.schedulePreviewPump(rowId, state, watch, 0)
            })
            .catch(() => {
              if (this.closed || state.watch !== watch) return
              watch.state = 'error'
              watch.error = 'request_failed'
              this.emitRow(rowId, {
                event: 'stream',
                session: watch.sessionId,
                ...this.projectStream(watch),
              })
            })
        }
        return
      }
      case 'device.screen': {
        for (const [rowId, state] of this.rows.entries()) {
          const watch = state.watch
          if (!watch || watch.rawId !== event.deviceId) continue
          watch.screen = event.screen
          this.emitRow(rowId, {
            event: 'screen',
            session: watch.sessionId,
            deviceId: watch.handle,
            screen: event.screen,
          })
          this.reschedulePreviewPump(rowId, state, watch, 0)
        }
        return
      }
      case 'device.stream': {
        for (const [rowId, state] of this.rows.entries()) {
          const watch = state.watch
          if (!watch || watch.rawId !== event.deviceId) continue
          watch.state = event.state
          watch.error = event.error ? sanitizeSingleLine(event.error, 200) || null : null
          if (event.state === 'stopped' || event.state === 'error') {
            if (watch.pumpTimer) {
              clearTimeout(watch.pumpTimer)
              watch.pumpTimer = null
            }
            if (watch.recording) {
              watch.recording = null
              this.emitRow(rowId, {
                event: 'recording',
                session: watch.sessionId,
                recording: null,
              })
            }
          } else {
            this.schedulePreviewPump(rowId, state, watch, 0)
          }
          this.emitRow(rowId, {
            event: 'stream',
            session: watch.sessionId,
            ...this.projectStream(watch),
          })
        }
        return
      }
      case 'device.act': {
        for (const [rowId, state] of this.rows.entries()) {
          const watch = state.watch
          if (!watch || watch.rawId !== event.deviceId) continue
          this.emitRow(rowId, {
            event: 'act',
            session: watch.sessionId,
            deviceId: watch.handle,
            at: event.at,
          })
        }
        return
      }
      case 'device.frame': {
        const bytes = bytesFromBinary(event.data)
        for (const [rowId, state] of this.rows.entries()) {
          const watch = state.watch
          if (!watch || watch.rawId !== event.deviceId) continue
          this.queueHostAck(watch, event.seq)
          if (!bytes || bytes.byteLength === 0) continue

          if (event.kind === 'seed') {
            try {
              const validated = validateImageBytes('image/jpeg', bytes)
              watch.previewSeq += 1
              watch.previewLastSentAt = this.now()
              this.emitRow(rowId, {
                event: 'frame',
                session: watch.sessionId,
                deviceId: watch.handle,
                seq: watch.previewSeq,
                format: 'jpeg',
                width: validated.width,
                height: validated.height,
                data: validated.base64,
              })
            } catch {
              // Ignore malformed seed frames.
            }
            continue
          }

          if (event.kind === 'description') {
            const copy = new Uint8Array(bytes)
            const codec = watch.screen?.codec ?? inferAvcCodec(copy)
            watch.description = { codec, config: copy }
            continue
          }

          if (event.kind === 'key' || event.kind === 'delta') {
            const copy = new Uint8Array(bytes)
            const wasRecordable =
              watch.state === 'live' && watch.description !== null && watch.hasVideoFrames
            watch.hasVideoFrames = true
            watch.state = 'live'
            watch.error = null
            const nowMs = this.now()
            if (event.kind === 'key') {
              watch.lastKeyframe = { data: copy, atMs: nowMs }
            }
            if (watch.recording) {
              const rec = watch.recording
              if (!rec.awaitingKey || event.kind === 'key') {
                rec.awaitingKey = false
                if (
                  rec.samples.length < MAX_RECORDING_SAMPLES &&
                  rec.totalBytes + copy.byteLength <= MAX_RECORDING_BYTES
                ) {
                  rec.samples.push({ data: copy, key: event.kind === 'key', atMs: nowMs })
                  rec.totalBytes += copy.byteLength
                }
              }
            }
            const nowRecordable =
              watch.state === 'live' && watch.description !== null && watch.hasVideoFrames
            if (!wasRecordable && nowRecordable) {
              this.emitRow(rowId, {
                event: 'stream',
                session: watch.sessionId,
                ...this.projectStream(watch),
              })
            }
          }
        }
        return
      }
    }
  }

  private async runList(
    rowId: number,
    sessionId: string,
    state: RowState,
  ): Promise<WireDevicesResponse> {
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'list',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
      ...(state.watch ? { stream: this.projectStream(state.watch) } : {}),
      recording: this.projectRecording(state.watch),
    }
  }

  private async runWatchList(
    rowId: number,
    sessionId: string,
    state: RowState,
  ): Promise<WireDevicesResponse> {
    this.listWatchers.add(rowId)
    this.syncHostListWatching()
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'watchList',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
      ...(state.watch ? { stream: this.projectStream(state.watch) } : {}),
      recording: this.projectRecording(state.watch),
    }
  }

  private runUnwatchList(
    rowId: number,
    sessionId: string,
    state: RowState | undefined,
  ): WireDevicesResponse {
    if (this.listWatchers.delete(rowId)) {
      this.syncHostListWatching()
    }
    return this.cachedSnapshotResponse('unwatchList', sessionId, state)
  }

  private runAck(
    rowId: number,
    sessionId: string,
    state: RowState | undefined,
    handle: string,
    seq: number,
  ): WireDevicesResponse {
    if (state?.watch && state.watch.handle === handle && state.watch.sessionId === sessionId) {
      state.watch.previewAckedSeq = Math.max(state.watch.previewAckedSeq, seq)
      this.schedulePreviewPump(rowId, state, state.watch, this.frameIntervalMs)
    }
    return this.cachedSnapshotResponse('ack', sessionId, state)
  }

  private runUnwatch(
    rowId: number,
    sessionId: string,
    state: RowState | undefined,
    handle?: string,
  ): WireDevicesResponse {
    if (state?.watch && (!handle || state.watch.handle === handle)) {
      this.stopWatch(rowId, state, true)
    }
    return {
      ...this.cachedSnapshotResponse('unwatch', sessionId, state),
      recording: this.projectRecording(state?.watch ?? null),
    }
  }

  private async runOpen(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder === 'other') throw new PreviewError('session_busy')
    this.assertBoundSession(rowId, sessionId, state)
    const opened = await this.callHost('devices.open', {
      deviceId: target.rawId,
      sessionId,
    })
    this.assertBoundSession(rowId, sessionId, state)
    if (!isPlainObject(opened) || !validRawDeviceId(opened.id)) {
      throw new PreviewError('request_failed')
    }
    if (opened.sessionId !== sessionId) throw new PreviewError('conflict')
    this.rebindHandle(state, handle, target.rawId, opened.id)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'open',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
      targetDeviceId: state.handleByRawId.get(opened.id) ?? handle,
    }
  }

  private async runMove(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    this.assertBoundSession(rowId, sessionId, state)
    const moved = await this.callHost('devices.move', {
      deviceId: target.rawId,
      sessionId,
    })
    this.assertBoundSession(rowId, sessionId, state)
    if (!isPlainObject(moved) || !validRawDeviceId(moved.id)) {
      throw new PreviewError('request_failed')
    }
    if (moved.sessionId !== sessionId) throw new PreviewError('conflict')
    this.rebindHandle(state, handle, target.rawId, moved.id)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'move',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
      targetDeviceId: state.handleByRawId.get(moved.id) ?? handle,
    }
  }

  private async runClose(
    rowId: number,
    sessionId: string,
    state: RowState,
    target: DeviceSnapshot,
    shutdown: boolean,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    this.assertBoundSession(rowId, sessionId, state)
    if (state.watch?.rawId === target.rawId) {
      this.stopWatch(rowId, state, false)
    }
    await this.callHost('devices.close', {
      deviceId: target.rawId,
      sessionId,
      shutdown,
    })
    this.assertBoundSession(rowId, sessionId, state)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'close',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
      recording: this.projectRecording(state.watch),
    }
  }

  private async runShutdown(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (target.kind === 'physical') throw new PreviewError('unsupported_op')
    this.assertBoundSession(rowId, sessionId, state)
    const prevHereHandles = new Set(
      [...state.devicesByHandle.entries()]
        .filter(([, dev]) => dev.holder === 'here')
        .map(([id]) => id),
    )
    if (state.watch?.rawId === target.rawId) {
      this.stopWatch(rowId, state, false)
    }
    await this.callHost('devices.shutdown', {
      deviceId: target.rawId,
      sessionId,
    })
    this.assertBoundSession(rowId, sessionId, state)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    let targetDeviceId: string | undefined = state.devicesByHandle.has(handle) ? handle : undefined
    if (!targetDeviceId && target.kind === 'emulator') {
      // Android emulators revert from `android:<serial>` back to `avd:<name>` while keeping the lease.
      const rebound = devices.find(
        (d) =>
          d.holder === 'here' &&
          d.kind === 'emulator' &&
          d.state === 'shutdown' &&
          !prevHereHandles.has(d.id),
      )
      if (rebound) targetDeviceId = rebound.id
    }
    return {
      action: 'shutdown',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
      targetDeviceId,
      recording: this.projectRecording(state.watch),
    }
  }

  private async runTakeOver(
    rowId: number,
    sessionId: string,
    state: RowState,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (target.control !== 'agent') throw new PreviewError('conflict')
    this.assertBoundSession(rowId, sessionId, state)
    await this.callHost('devices.takeOver', { deviceId: target.rawId, sessionId })
    this.assertBoundSession(rowId, sessionId, state)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'takeOver',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
    }
  }

  private async runHandBack(
    rowId: number,
    sessionId: string,
    state: RowState,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (target.control !== 'you' && target.control !== 'asks') throw new PreviewError('conflict')
    this.assertBoundSession(rowId, sessionId, state)
    await this.callHost('devices.handBack', { deviceId: target.rawId, sessionId })
    this.assertBoundSession(rowId, sessionId, state)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'handBack',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
    }
  }

  private async runAppearance(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (!isRunningDevice(target.state, target.problems)) {
      return {
        ...this.cachedSnapshotResponse('appearance', sessionId, state),
        targetDeviceId: handle,
        appearance: null,
      }
    }
    this.assertBoundSession(rowId, sessionId, state)
    const result = await this.callHost('devices.appearance', {
      deviceId: target.rawId,
      sessionId,
    })
    this.assertBoundSession(rowId, sessionId, state)
    const appearance =
      isPlainObject(result) && (result.appearance === 'light' || result.appearance === 'dark')
        ? result.appearance
        : null
    return {
      ...this.cachedSnapshotResponse('appearance', sessionId, state),
      targetDeviceId: handle,
      appearance,
    }
  }

  private async runSetAppearance(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
    appearance: DeviceAppearance,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (!isRunningDevice(target.state, target.problems)) throw new PreviewError('conflict')
    this.assertBoundSession(rowId, sessionId, state)
    await this.callHost('devices.setAppearance', {
      deviceId: target.rawId,
      sessionId,
      appearance,
    })
    this.assertBoundSession(rowId, sessionId, state)
    if (state.watch && state.watch.rawId === target.rawId) {
      this.reschedulePreviewPump(rowId, state, state.watch, Math.min(this.frameIntervalMs, 80))
    }
    return {
      ...this.cachedSnapshotResponse('setAppearance', sessionId, state),
      targetDeviceId: handle,
      appearance,
    }
  }

  private async runWatch(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (!isRunningDevice(target.state, target.problems)) throw new PreviewError('conflict')
    this.assertBoundSession(rowId, sessionId, state)

    if (state.watch && state.watch.rawId !== target.rawId) {
      this.stopWatch(rowId, state, true)
    }

    let watch = state.watch
    if (!watch || watch.rawId !== target.rawId) {
      watch = {
        handle,
        rawId: target.rawId,
        sessionId,
        state: 'starting',
        error: null,
        screen: null,
        description: null,
        lastKeyframe: null,
        hasVideoFrames: false,
        hostAckSeq: 0,
        hostAckQueued: false,
        previewSeq: 0,
        previewAckedSeq: 0,
        previewLastSentAt: 0,
        pumpTimer: null,
        pumpInFlight: false,
        recording: null,
      }
      state.watch = watch
    } else {
      watch.handle = handle
      watch.state = 'starting'
      watch.error = null
    }

    try {
      const result = await this.callHost('devices.watch', {
        deviceId: target.rawId,
        sessionId,
      })
      this.assertBoundSession(rowId, sessionId, state)
      if (state.watch === watch && isPlainObject(result) && isPlainObject(result.screen)) {
        watch.screen = result.screen as unknown as DeviceScreen
        watch.state = 'live'
      }
    } catch (error) {
      if (state.watch === watch) {
        this.stopWatch(rowId, state, false)
      }
      throw error
    }

    this.schedulePreviewPump(rowId, state, watch, 0)
    return {
      ...this.cachedSnapshotResponse('watch', sessionId, state),
      targetDeviceId: handle,
      stream: this.projectStream(watch),
      recording: this.projectRecording(watch),
    }
  }

  private async runCapture(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (!isRunningDevice(target.state, target.problems)) throw new PreviewError('conflict')
    this.assertBoundSession(rowId, sessionId, state)
    const shot = await this.callHost('devices.screenshot', {
      deviceId: target.rawId,
      sessionId,
    })
    this.assertBoundSession(rowId, sessionId, state)
    const validated = validatePngScreenshot(shot)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    const current = state.devicesByHandle.get(handle)
    if (!current || current.rawId !== target.rawId) throw new PreviewError('not_found')
    if (current.holder !== 'here') throw new PreviewError('operation_restricted')
    if (!isRunningDevice(current.state, current.problems)) throw new PreviewError('conflict')
    return {
      action: 'capture',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
      frame: {
        deviceId: handle,
        width: validated.width,
        height: validated.height,
        png: validated.png,
      },
    }
  }

  private async runSaveScreenshot(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (!isRunningDevice(target.state, target.problems)) throw new PreviewError('conflict')
    this.assertBoundSession(rowId, sessionId, state)
    const shot = await this.callHost('devices.screenshot', {
      deviceId: target.rawId,
      sessionId,
    })
    this.assertBoundSession(rowId, sessionId, state)
    const validated = validatePngScreenshot(shot)
    const savedCapture = await writeUniqueCapture(
      this.downloadsDir(),
      target.name,
      'png',
      validated.bytes,
      this.now(),
    )
    return {
      ...this.cachedSnapshotResponse('saveScreenshot', sessionId, state),
      targetDeviceId: handle,
      savedCapture,
    }
  }

  private async runStartRecording(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (!isRunningDevice(target.state, target.problems)) throw new PreviewError('conflict')
    this.assertBoundSession(rowId, sessionId, state)
    const watch = state.watch
    if (!watch || watch.handle !== handle || watch.rawId !== target.rawId) {
      throw new PreviewError('conflict')
    }
    if (watch.recording) throw new PreviewError('session_busy')
    if (watch.state !== 'live' || !watch.description || !watch.hasVideoFrames) {
      throw new PreviewError('conflict')
    }
    const since = this.now()
    const samples: RecordedVideoSample[] = []
    let totalBytes = 0
    let awaitingKey = true
    if (watch.lastKeyframe) {
      samples.push({ data: watch.lastKeyframe.data, key: true, atMs: since })
      totalBytes = watch.lastKeyframe.data.byteLength
      awaitingKey = false
    }
    watch.recording = {
      since,
      deviceName: target.name,
      codec: watch.description.codec,
      description: watch.description.config,
      width: watch.screen?.width ?? 1080,
      height: watch.screen?.height ?? 1920,
      samples,
      totalBytes,
      awaitingKey,
    }
    return {
      ...this.cachedSnapshotResponse('startRecording', sessionId, state),
      targetDeviceId: handle,
      stream: this.projectStream(watch),
      recording: this.projectRecording(watch),
    }
  }

  private async runStopRecording(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle?: string,
  ): Promise<WireDevicesResponse> {
    this.assertBoundSession(rowId, sessionId, state)
    const watch = state.watch
    if (!watch || !watch.recording || (handle && watch.handle !== handle)) {
      throw new PreviewError('not_found')
    }
    const rec = watch.recording
    watch.recording = null
    if (rec.samples.length === 0) {
      throw new PreviewError('request_failed')
    }
    const mp4Bytes = muxIsoBmffMp4({
      codec: rec.codec,
      description: rec.description,
      width: rec.width,
      height: rec.height,
      samples: rec.samples,
    })
    const savedCapture = await writeUniqueCapture(
      this.downloadsDir(),
      rec.deviceName,
      'mp4',
      mp4Bytes,
      this.now(),
    )
    return {
      ...this.cachedSnapshotResponse('stopRecording', sessionId, state),
      targetDeviceId: watch.handle,
      stream: this.projectStream(watch),
      recording: null,
      savedCapture,
    }
  }

  private async runInput(
    rowId: number,
    sessionId: string,
    state: RowState,
    target: DeviceSnapshot,
    input: WireDeviceInput,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    if (target.control === 'agent' || !target.input) throw new PreviewError('operation_restricted')
    if (!isRunningDevice(target.state, target.problems)) throw new PreviewError('conflict')

    // Re-verify live lease, control, and readiness before dispatching input.
    // Intermediate `touch: move` events skip redundant `devices.list` polling so dragging stays smooth.
    const skipPreFlight = input.type === 'touch' && input.phase === 'move'
    this.assertBoundSession(rowId, sessionId, state)
    if (!skipPreFlight) {
      const preList = await this.callHost('devices.list', { sessionId })
      this.assertBoundSession(rowId, sessionId, state)
      if (!Array.isArray(preList)) throw new PreviewError('request_failed')

      const live = preList.find((item) => isPlainObject(item) && item.id === target.rawId)
      if (!live) {
        this.dropRowIfState(rowId, state)
        throw new PreviewError('not_found')
      }
      const liveHolder = holderOf(live.sessionId, sessionId)
      if (liveHolder !== 'here') {
        this.dropRowIfState(rowId, state)
        throw new PreviewError('operation_restricted')
      }
      const liveControl = controlOf(live, liveHolder, sessionId)
      if (liveControl === 'agent' || live.input !== true) {
        this.dropRowIfState(rowId, state)
        throw new PreviewError('operation_restricted')
      }
      const liveState =
        typeof live.state === 'string' && DEVICE_STATES.has(live.state)
          ? (live.state as DeviceState)
          : null
      const liveProblems = sanitizeProblems(live.problems)
      if (!liveState || !isRunningDevice(liveState, liveProblems)) {
        this.dropRowIfState(rowId, state)
        throw new PreviewError('conflict')
      }
    }

    if (input.type === 'tap') {
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: { type: 'touch', phase: 'begin', x: input.x, y: input.y },
      })
      // Re-check row binding and closure before completing the touch pair.
      this.assertBoundSession(rowId, sessionId, state)
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: { type: 'touch', phase: 'end', x: input.x, y: input.y },
      })
    } else if (input.type === 'touch') {
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: {
          type: 'touch',
          phase: input.phase,
          x: input.x,
          y: input.y,
          ...(input.finger !== undefined ? { finger: input.finger } : {}),
        },
      })
      if (input.phase !== 'end') {
        this.assertBoundSession(rowId, sessionId, state)
        return this.cachedSnapshotResponse('input', sessionId, state)
      }
    } else if (input.type === 'scroll') {
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: { type: 'scroll', x: input.x, y: input.y, dx: input.dx, dy: input.dy },
      })
    } else if (input.type === 'button') {
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: { type: 'button', button: input.button },
      })
    } else if (input.type === 'key') {
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: { type: 'key', phase: input.phase, code: input.code },
      })
    } else {
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: { type: 'text', text: input.text },
      })
    }

    this.assertBoundSession(rowId, sessionId, state)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    if (state.watch && state.watch.rawId === target.rawId) {
      this.reschedulePreviewPump(rowId, state, state.watch, Math.min(this.frameIntervalMs, 60))
    }
    return {
      action: 'input',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
    }
  }
}
