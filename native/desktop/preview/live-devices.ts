// Local-only mobile devices service (`devices`) for GPUI `--live` mode.
// Strictly scoped to started local sessions bound by row id, explicit user actions,
// session-local opaque device handles, single-shot validated PNG screenshots, and
// safe PreviewError codes. Never starts discovery polling, device shutdown, lease
// stealing, video streaming, or remote access.
import { Buffer } from 'node:buffer'
import { randomBytes } from 'node:crypto'
import type { HostEvent } from '@shared/agent-host'
import {
  DEVICE_FLOW,
  type DeviceEnvironment,
  type DeviceInfo,
  type DeviceKind,
  type DeviceMethod,
  type DeviceParams,
  type DevicePlatform,
  type DeviceProblem,
  type DeviceResult,
  type DeviceState,
} from '@shared/device-host'
import { redactLogText } from '@shared/log/process-log'
import { portErrorCode } from '@shared/port-rpc'
import { inspectImageBytes } from './live-files'
import type { ServiceContext } from './live-services'
import { parseSessionIndex, parseU32, PreviewError, toSafeErrorCode } from './protocol'

export const MAX_DEVICE_PNG_BYTES = 3 * 1024 * 1024
export const MAX_DEVICE_IMAGE_DIMENSION = 8_192
export const MAX_DEVICE_IMAGE_PIXELS = 12_000_000
export const MAX_DEVICE_TEXT_CHARS = 512

const MAX_DEVICES = 128
const MAX_RAW_ID_CHARS = 256
const MAX_SESSION_ID_CHARS = 256
const MAX_NAME_CHARS = 120
const MAX_OS_VERSION_CHARS = 40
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
  'rotate',
  'volumeUp',
  'volumeDown',
])

const LIST_KEYS = new Set(['action'])
const CONFIRMED_DEVICE_KEYS = new Set(['action', 'deviceId', 'revision', 'confirmed'])
const CAPTURE_KEYS = new Set(['action', 'deviceId', 'revision'])
const INPUT_KEYS = new Set(['action', 'deviceId', 'revision', 'input'])
const TAP_INPUT_KEYS = new Set(['type', 'x', 'y'])
const BUTTON_INPUT_KEYS = new Set(['type', 'button'])
const TEXT_INPUT_KEYS = new Set(['type', 'text'])

/** Structurally identical to `Pick<LiveDeviceHost, 'request'>`. */
export interface DeviceHostRequester {
  request<M extends DeviceMethod>(method: M, params: DeviceParams<M>): Promise<DeviceResult<M>>
}

export type DeviceAction = 'list' | 'open' | 'close' | 'takeOver' | 'handBack' | 'capture' | 'input'

export type DeviceHolder = 'free' | 'here' | 'other'
export type DeviceControlKind = 'idle' | 'agent' | 'you' | 'asks'
export type WireDeviceButton = 'home' | 'back' | 'recents' | 'rotate' | 'volumeUp' | 'volumeDown'

export type WireDeviceInput =
  | { type: 'tap'; x: number; y: number }
  | { type: 'button'; button: WireDeviceButton }
  | { type: 'text'; text: string }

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
  input: boolean
  control: DeviceControlKind
  problems: DeviceProblem[]
}

export interface WireDeviceFrame {
  deviceId: string
  width: number
  height: number
  png: string
}

export interface WireDevicesResponse {
  action: DeviceAction
  session: string
  revision: number
  environment: WireDeviceEnvironment
  devices: WireDeviceItem[]
  frame?: WireDeviceFrame
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'open' | 'close' | 'takeOver' | 'handBack'; deviceId: string; revision: number }
  | { action: 'capture'; deviceId: string; revision: number }
  | { action: 'input'; deviceId: string; revision: number; input: WireDeviceInput }

interface DeviceSnapshot {
  rawId: string
  holder: DeviceHolder
  state: DeviceState
  input: boolean
  control: DeviceControlKind
  problems: DeviceProblem[]
}

interface RowState {
  sessionId: string
  revision: number
  inFlight: boolean
  handleByRawId: Map<string, string>
  rawIdByHandle: Map<string, string>
  devicesByHandle: Map<string, DeviceSnapshot>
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

function parseConfirmed(value: unknown): void {
  if (value === true) return
  if (value === undefined || value === false) throw new PreviewError('operation_restricted')
  throw new PreviewError('invalid_request')
}

function parseUnitCoord(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > 1) {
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
      assertAllowedKeys(data, LIST_KEYS)
      return { action: 'list' }
    case 'open':
    case 'close':
    case 'takeOver':
    case 'handBack':
      assertAllowedKeys(data, CONFIRMED_DEVICE_KEYS)
      parseConfirmed(data.confirmed)
      return {
        action,
        deviceId: parseOpaqueDeviceId(data.deviceId),
        revision: parseRevision(data.revision),
      }
    case 'capture':
      assertAllowedKeys(data, CAPTURE_KEYS)
      return {
        action: 'capture',
        deviceId: parseOpaqueDeviceId(data.deviceId),
        revision: parseRevision(data.revision),
      }
    case 'input':
      assertAllowedKeys(data, INPUT_KEYS)
      return {
        action: 'input',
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

function isRunningDevice(state: DeviceState, problems: readonly DeviceProblem[]): boolean {
  return problems.length === 0 && (state === 'booted' || state === 'connected')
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

function pngBufferFromResult(result: unknown): Buffer {
  if (!isPlainObject(result)) throw new PreviewError('request_failed')
  const raw = result.png
  let buf: Buffer
  if (raw instanceof ArrayBuffer) {
    buf = Buffer.from(raw)
  } else if (ArrayBuffer.isView(raw)) {
    buf = Buffer.from(raw.buffer, raw.byteOffset, raw.byteLength)
  } else {
    throw new PreviewError('request_failed')
  }
  if (buf.byteLength === 0 || buf.byteLength > MAX_DEVICE_PNG_BYTES) {
    throw new PreviewError('request_failed')
  }
  return buf
}

function validatePngScreenshot(result: unknown): { width: number; height: number; png: string } {
  const buf = pngBufferFromResult(result)
  const inspected = inspectImageBytes('image/png', buf)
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
  return { width, height, png: buf.toString('base64') }
}

export class DevicesService {
  private readonly rows = new Map<number, RowState>()
  private revisionCounter = 0
  private closed = false

  constructor(
    private readonly context: ServiceContext,
    private readonly host: DeviceHostRequester,
  ) {}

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
      this.rows.delete(rowId)
      state = undefined
    }
    if (state?.inFlight) throw new PreviewError('session_busy')

    if (request.action === 'list') {
      const target = state ?? this.createRowState(rowId, sessionId)
      target.inFlight = true
      try {
        return await this.runList(rowId, sessionId, target)
      } finally {
        target.inFlight = false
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
        case 'close':
          return await this.runClose(rowId, sessionId, state, targetDevice)
        case 'takeOver':
          return await this.runTakeOver(rowId, sessionId, state, targetDevice)
        case 'handBack':
          return await this.runHandBack(rowId, sessionId, state, targetDevice)
        case 'capture':
          return await this.runCapture(rowId, sessionId, state, request.deviceId, targetDevice)
        case 'input':
          return await this.runInput(rowId, sessionId, state, targetDevice, request.input)
      }
    } finally {
      state.inFlight = false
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
    this.rows.clear()
  }

  private createRowState(rowId: number, sessionId: string): RowState {
    const state: RowState = {
      sessionId,
      revision: 0,
      inFlight: false,
      handleByRawId: new Map(),
      rawIdByHandle: new Map(),
      devicesByHandle: new Map(),
    }
    this.rows.set(rowId, state)
    return state
  }

  private clearSessionState(sessionId: string): void {
    for (const [rowId, state] of [...this.rows.entries()]) {
      if (state.sessionId === sessionId) this.rows.delete(rowId)
    }
  }

  private dropRowIfState(rowId: number, state: RowState): void {
    if (this.rows.get(rowId) === state) this.rows.delete(rowId)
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
      const control = controlOf(raw as unknown as DeviceInfo, holder, sessionId)
      const problems = sanitizeProblems(raw.problems)
      const platform = raw.platform as DevicePlatform
      const kind = raw.kind as DeviceKind
      const deviceState = raw.state as DeviceState
      const input = holder === 'here' && raw.input === true
      const name = safeDeviceName(raw.name, raw.id, platform, kind)
      const osVersion = sanitizeSingleLine(raw.osVersion, MAX_OS_VERSION_CHARS)

      nextDevicesByHandle.set(handle, {
        rawId: raw.id,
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
        input,
        control,
        problems,
      })
    }

    state.handleByRawId = nextHandleByRawId
    state.rawIdByHandle = nextRawIdByHandle
    state.devicesByHandle = nextDevicesByHandle
    state.revision = ++this.revisionCounter
    return { environment, devices }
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
    }
  }

  private async runOpen(
    rowId: number,
    sessionId: string,
    state: RowState,
    handle: string,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    // Never steal a device held by another session (never call `devices.move`).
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
    }
  }

  private async runClose(
    rowId: number,
    sessionId: string,
    state: RowState,
    target: DeviceSnapshot,
  ): Promise<WireDevicesResponse> {
    if (target.holder !== 'here') throw new PreviewError('operation_restricted')
    this.assertBoundSession(rowId, sessionId, state)
    // Explicitly release without shutting the simulator/emulator down.
    await this.callHost('devices.close', {
      deviceId: target.rawId,
      sessionId,
      shutdown: false,
    })
    this.assertBoundSession(rowId, sessionId, state)
    const { environment, devices } = await this.fetchSnapshot(rowId, sessionId, state)
    return {
      action: 'close',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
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
    if (target.control !== 'you') throw new PreviewError('conflict')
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
    // Single-shot PNG capture only; never subscribe to `devices.watch` video streams.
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

    // Re-verify live lease, control, and readiness right before dispatching input so revoked
    // authority or state transitions never receive further input.
    this.assertBoundSession(rowId, sessionId, state)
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
    } else if (input.type === 'button') {
      await this.callHost('devices.input', {
        deviceId: target.rawId,
        sessionId,
        input: { type: 'button', button: input.button },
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
    return {
      action: 'input',
      session: sessionId,
      revision: state.revision,
      environment,
      devices,
    }
  }
}
