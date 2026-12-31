// Native component Stream Bus bridging engine (host & client):
// - Integrates with DataLaneRouter (`registerPluginWildcard`) and `openDataStream`;
// - Enforces per-component namespace isolation (`{ kind: 'plugin', pluginId: P, channel }`)
//   and `remote.stream` permission checks;
// - Bridges local binary sockets (POSIX 0600 Unix Domain Socket / Windows Named Pipe,
//   constant-time 32-byte one-time session token handshake, zero JSON/base64 bulk data
//   over MuxStream, per-stream credit backpressure, half-close, cancel, and socket cleanup).

import { randomBytes, timingSafeEqual } from 'node:crypto'
import { chmod, mkdir, rm } from 'node:fs/promises'
import net, { type Server, type Socket } from 'node:net'
import path from 'node:path'
import {
  decodeAckPayload,
  decodeCreditPayload,
  decodeErrorPayload,
  decodeOpenPayload,
  encodeAckPayload,
  encodeBusFrame,
  encodeCreditPayload,
  encodeErrorPayload,
  encodeOpenPayload,
  MAX_BUS_FRAME_PAYLOAD_BYTES,
  PLUGIN_STREAM_TOKEN_BYTES,
  PluginStreamFrameDecoder,
  PluginStreamFrameType,
  type PluginStreamFrame,
} from '@shared/plugin-stream-bus'
import { PortRequestError, type PortError } from '@shared/port-rpc'
import {
  isInitiatorStreamId,
  isResponderStreamId,
  isValidChannelName,
  isValidPluginId,
  MAX_LANE_STREAMS,
  type LaneTarget,
} from '@shared/remote/data-lane'
import type { MuxStream } from '@shared/remote/stream-mux'
import type { LogFn } from '../agent-host/storage'
import {
  allocateNativePluginDataSocketPath,
  type NativePluginDataSocketLease,
} from '../host-services/native-plugins/host'
import type { DataLaneRouter, IncomingLaneRequest, OpenDataStreamOptions } from './data-lane'

const DEFAULT_AUTH_TIMEOUT_MS = 5_000
const DEFAULT_OPEN_TIMEOUT_MS = 15_000
const MAX_AUTH_FAILURES = 5
const EMPTY_BYTES = new Uint8Array(0)
const WINDOWS_PIPE_PREFIX = '\\\\.\\pipe\\kettu-np-'

/** Permission and runtime state checker for native stream-bus components. */
export interface PluginPermissionChecker {
  /** Returns true when the native component is installed and enabled. */
  isEnabled(pluginId: string): boolean
  /** Returns true when the native component holds the requested permission (e.g. `'remote.stream'`). */
  hasPermission(pluginId: string, permission: string): boolean
}

/** Optional parameters when opening an outbound native component stream. */
export interface OpenPluginStreamOptions extends OpenDataStreamOptions {
  /** Lightweight metadata forwarded on stream open (serialized <= 16 KiB). */
  meta?: Record<string, unknown>
  /**
   * Optional explicit target component ID: rejected with `forbidden` if it differs from
   * `callerPluginId` to prevent cross-namespace access.
   */
  targetPluginId?: string
}

/** Lease handle returned after binding a local binary data socket for a native component. */
export interface NativePluginSocketBinding extends NativePluginDataSocketLease {
  readonly pluginId: string
  /** 当前是否已有通过 32 字节令牌认证的原生插件本地连接。 */
  readonly connected: boolean
}

export interface BindNativeSocketOptions {
  /** 指定本地 Unix Domain Socket 路径或 Windows Named Pipe 路径（缺省自动分配）。 */
  socketPath?: string
  /** 指定 32 字节一次性会话认证令牌（缺省自动随机生成）。 */
  token?: Uint8Array
  /** Hands every frame to the system at once instead of letting Node queue it, see `writeAtOnce`. */
  writesAtOnce?: boolean
}

export interface PluginStreamBusDeps {
  /** 可选数据面路由器；传入时自动通过 `registerPluginWildcard` 挂载全局插件通配处理器。 */
  router?: DataLaneRouter
  /** 作为客户端向已配对主机按需打开独立数据面逻辑流（对接 `HostClient.openDataStream`）。 */
  openDataStream: (
    hostId: string,
    target: LaneTarget,
    meta?: Record<string, unknown>,
    options?: OpenDataStreamOptions,
  ) => Promise<MuxStream>
  /** Permission and enabled-state checker for native stream-bus components. */
  permissions: PluginPermissionChecker
  /** Local Unix socket directory (falls back to OS temp dir if POSIX path exceeds limit). */
  socketDir?: string
  platform?: NodeJS.Platform
  log?: LogFn
  /** 本地 socket 建连后等待 32 字节一次性认证令牌的超时毫秒数（默认 5000）。 */
  authTimeoutMs?: number
  /** 向 Tier 3 本地插件投递入站 `OPEN` 后等待 `ACK` 的超时毫秒数（默认 15000）。 */
  openTimeoutMs?: number
}

const NOOP_LOG: LogFn = () => {}

function toPortError(error: unknown, fallbackMessage: string): PortError {
  if (error instanceof PortRequestError) {
    return {
      code: error.code,
      message: error.message,
      ...(error.data !== undefined ? { data: error.data } : {}),
    }
  }
  return {
    code: 'internal',
    message: error instanceof Error && error.message ? error.message : fallbackMessage,
  }
}

interface BridgedNativeStream {
  readonly localStreamId: number
  readonly muxStream: MuxStream
  readonly sendWindow: number
  localCreditRemaining: number
  remoteToLocalInFlight: number
  localEndQueued: boolean
  localEndFlushed: boolean
  remoteEnded: boolean
  closed: boolean
  writeQueue: Promise<void>
  unsubData: () => void
  unsubEnd: () => void
  unsubClose: () => void
}

interface PendingInboundOpen {
  readonly localStreamId: number
  readonly request: IncomingLaneRequest
  readonly timer: ReturnType<typeof setTimeout>
  readonly done: () => void
}

/**
 * `socket.write` holds bytes back while the ones before them are still on their way out, until the
 * event loop turns again. A frame that has to leave while the loop stands still, as it does when
 * Windows moves a window of this app, goes straight to the system instead, in the same order.
 */
function writeAtOnce(socket: Socket, bytes: Buffer): void {
  socket._write(bytes, 'buffer' as BufferEncoding, (error) => {
    if (error) socket.destroy(error)
  })
}

/** 单个已通过 32 字节一次性令牌认证的 Tier 3 原生插件本地连接会话。 */
class NativeSocketSession {
  private readonly decoder = new PluginStreamFrameDecoder()
  private readonly streams = new Map<number, BridgedNativeStream>()
  private readonly pendingInbound = new Map<number, PendingInboundOpen>()
  private readonly pendingOutbound = new Set<number>()
  private readonly abortController = new AbortController()
  private nextHostStreamId = 2
  private closed = false

  constructor(
    readonly pluginId: string,
    private readonly socket: Socket,
    private readonly bus: PluginStreamBus,
    private readonly openTimeoutMs: number,
    private readonly log: LogFn,
    private readonly onClosed: () => void,
    private readonly writesAtOnce: boolean,
  ) {
    socket.on('data', (chunk: Buffer) => this.handleChunk(chunk))
    socket.on('close', () => this.close('Native plugin local socket closed'))
    socket.on('error', (error) => {
      this.log('warn', `Native plugin ${this.pluginId} stream socket error: ${error.message}`)
      this.close('Native plugin local socket error')
    })
  }

  get isClosed(): boolean {
    return this.closed
  }

  /** 将认证帧后粘连在同一个数据块里的首批字节喂入帧解码器。 */
  feedInitial(rest: Uint8Array): void {
    if (rest.byteLength > 0) this.handleChunk(rest)
  }

  /** 将一条已通过权限校验的入站数据面流请求转发给本地 Tier 3 原生插件，等待其完成 ACK 或终止。 */
  dispatchIncoming(request: IncomingLaneRequest): Promise<void> {
    if (this.closed) {
      request.reject({
        code: 'unavailable',
        message: `Native plugin ${this.pluginId} stream socket is not connected`,
      })
      return Promise.resolve()
    }
    if (request.target.kind !== 'plugin') {
      request.reject({ code: 'invalid_params', message: 'Expected plugin lane target' })
      return Promise.resolve()
    }
    const target = request.target
    if (this.activeStreamCount() >= MAX_LANE_STREAMS) {
      request.reject({
        code: 'busy',
        message: `Plugin ${this.pluginId} reached maximum concurrent streams`,
      })
      return Promise.resolve()
    }

    const localStreamId = this.nextHostStreamId
    this.nextHostStreamId += 2
    if (!isResponderStreamId(localStreamId)) {
      request.reject({ code: 'unavailable', message: 'Plugin stream ids exhausted' })
      return Promise.resolve()
    }

    return new Promise<void>((resolve) => {
      let finished = false
      const done = (): void => {
        if (finished) return
        finished = true
        resolve()
      }

      const timer = setTimeout(() => {
        const pending = this.pendingInbound.get(localStreamId)
        if (!pending) return
        this.pendingInbound.delete(localStreamId)
        pending.request.reject({
          code: 'timeout',
          message: `Native plugin ${this.pluginId} timed out answering OPEN`,
        })
        this.sendFrame({
          type: PluginStreamFrameType.CANCEL,
          streamId: localStreamId,
          payload: encodeErrorPayload({ code: 'timeout', message: 'Timed out waiting for ACK' }),
        })
        pending.done()
      }, this.openTimeoutMs)
      timer.unref?.()

      this.pendingInbound.set(localStreamId, { localStreamId, request, timer, done })

      const ok = this.sendFrame({
        type: PluginStreamFrameType.OPEN,
        streamId: localStreamId,
        payload: encodeOpenPayload({
          channel: target.channel,
          initWindow: request.initWindow,
          ...(request.meta !== undefined ? { meta: request.meta } : {}),
          peerDeviceId: request.device.id,
          peerDeviceName: request.device.name,
          via: request.via,
        }),
      })
      if (!ok) {
        clearTimeout(timer)
        this.pendingInbound.delete(localStreamId)
        request.reject({
          code: 'unavailable',
          message: `Failed to forward OPEN to native plugin ${this.pluginId}`,
        })
        done()
      }
    })
  }

  /** 主动关闭该本地连接并取消其上所有未决与活跃逻辑流（幂等）。 */
  close(reason = 'Native plugin stream session closed'): void {
    if (this.closed) return
    this.closed = true
    this.abortController.abort(new Error(reason))

    const closeError: PortError = { code: 'unavailable', message: reason }
    for (const [id, pending] of [...this.pendingInbound]) {
      clearTimeout(pending.timer)
      this.pendingInbound.delete(id)
      pending.request.reject(closeError)
      pending.done()
    }
    this.pendingOutbound.clear()

    for (const bridged of [...this.streams.values()]) {
      this.teardownBridged(bridged, true, closeError)
    }
    this.streams.clear()

    if (!this.socket.destroyed) this.socket.destroy()
    this.onClosed()
  }

  private activeStreamCount(): number {
    return this.streams.size + this.pendingInbound.size + this.pendingOutbound.size
  }

  private handleChunk(chunk: Uint8Array): void {
    if (this.closed) return
    const result = this.decoder.push(chunk)
    if (!result.ok) {
      this.log('warn', `Protocol violation from native plugin ${this.pluginId}: ${result.message}`)
      this.sendFrame({
        type: PluginStreamFrameType.ERROR,
        streamId: 0,
        payload: encodeErrorPayload({ code: 'invalid_params', message: result.message }),
      })
      this.close(result.message)
      return
    }
    for (const frame of result.frames) {
      if (this.closed) return
      this.handleFrame(frame)
    }
  }

  private handleFrame(frame: PluginStreamFrame): void {
    switch (frame.type) {
      case PluginStreamFrameType.OPEN:
        void this.handleLocalOpen(frame)
        return
      case PluginStreamFrameType.ACK:
        this.handleLocalAck(frame)
        return
      case PluginStreamFrameType.DATA:
        this.handleLocalData(frame)
        return
      case PluginStreamFrameType.CREDIT:
        this.handleLocalCredit(frame)
        return
      case PluginStreamFrameType.END:
        this.handleLocalEnd(frame)
        return
      case PluginStreamFrameType.CANCEL:
        this.handleLocalCancel(frame)
        return
      case PluginStreamFrameType.ERROR:
        this.handleLocalError(frame)
        return
    }
  }

  private async handleLocalOpen(frame: PluginStreamFrame): Promise<void> {
    const streamId = frame.streamId
    if (
      !isInitiatorStreamId(streamId) ||
      this.streams.has(streamId) ||
      this.pendingOutbound.has(streamId)
    ) {
      this.sendAck(streamId, {
        ok: false,
        error: { code: 'invalid_params', message: `Invalid or duplicate stream id ${streamId}` },
      })
      return
    }
    if (this.activeStreamCount() >= MAX_LANE_STREAMS) {
      this.sendAck(streamId, {
        ok: false,
        error: { code: 'busy', message: 'Maximum concurrent streams reached' },
      })
      return
    }

    const open = decodeOpenPayload(frame.payload)
    if (!open || !open.hostId) {
      this.sendAck(streamId, {
        ok: false,
        error: { code: 'invalid_params', message: 'Malformed OPEN frame payload' },
      })
      return
    }

    // 严格命名空间隔离：本地插件绝不能冒充其他插件 ID 发起出向流。
    if (open.pluginId !== undefined && open.pluginId !== this.pluginId) {
      this.sendAck(streamId, {
        ok: false,
        error: {
          code: 'forbidden',
          message: `Plugin ${this.pluginId} may not open streams for ${open.pluginId}`,
        },
      })
      return
    }

    this.pendingOutbound.add(streamId)
    try {
      const muxStream = await this.bus.openStream(this.pluginId, open.hostId, open.channel, {
        ...(open.initWindow !== undefined ? { initWindow: open.initWindow } : {}),
        ...(open.meta !== undefined ? { meta: open.meta } : {}),
        signal: this.abortController.signal,
      })
      this.pendingOutbound.delete(streamId)
      if (this.closed) {
        void muxStream.cancel({ code: 'unavailable', message: 'Native plugin socket closed' })
        return
      }
      const sendWindow = muxStream.sendCredit
      this.sendAck(streamId, { ok: true, initWindow: sendWindow })
      this.attachBridgedStream(streamId, muxStream, sendWindow)
    } catch (error) {
      this.pendingOutbound.delete(streamId)
      if (!this.closed) {
        this.sendAck(streamId, {
          ok: false,
          error: toPortError(error, 'Failed to open remote plugin stream'),
        })
      }
    }
  }

  private handleLocalAck(frame: PluginStreamFrame): void {
    const pending = this.pendingInbound.get(frame.streamId)
    if (!pending) return
    clearTimeout(pending.timer)
    this.pendingInbound.delete(frame.streamId)

    try {
      const ack = decodeAckPayload(frame.payload)
      if (!ack) {
        pending.request.reject({
          code: 'invalid_params',
          message: 'Native plugin sent malformed ACK payload',
        })
        return
      }
      if (!ack.ok) {
        pending.request.reject(
          ack.error ?? { code: 'forbidden', message: 'Native plugin rejected incoming stream' },
        )
        return
      }

      let muxStream: MuxStream
      try {
        muxStream = pending.request.accept({ initWindow: ack.initWindow })
      } catch (error) {
        this.sendFrame({
          type: PluginStreamFrameType.CANCEL,
          streamId: frame.streamId,
          payload: encodeErrorPayload(toPortError(error, 'Failed to accept incoming stream')),
        })
        return
      }
      this.attachBridgedStream(frame.streamId, muxStream, muxStream.sendCredit)
    } finally {
      pending.done()
    }
  }

  private attachBridgedStream(
    localStreamId: number,
    muxStream: MuxStream,
    sendWindow: number,
  ): void {
    const bridged: BridgedNativeStream = {
      localStreamId,
      muxStream,
      sendWindow,
      localCreditRemaining: sendWindow,
      remoteToLocalInFlight: 0,
      localEndQueued: false,
      localEndFlushed: false,
      remoteEnded: false,
      closed: false,
      writeQueue: Promise.resolve(),
      unsubData: () => {},
      unsubEnd: () => {},
      unsubClose: () => {},
    }

    this.streams.set(localStreamId, bridged)

    bridged.unsubData = muxStream.onData((chunk) => {
      if (bridged.closed || this.closed) return
      let offset = 0
      while (offset < chunk.byteLength) {
        const end = Math.min(chunk.byteLength, offset + MAX_BUS_FRAME_PAYLOAD_BYTES)
        const slice = chunk.subarray(offset, end)
        bridged.remoteToLocalInFlight += slice.byteLength
        if (
          !this.sendFrame({
            type: PluginStreamFrameType.DATA,
            streamId: localStreamId,
            payload: slice,
          })
        ) {
          this.teardownBridged(bridged, true, {
            code: 'unavailable',
            message: 'Failed writing DATA to native plugin socket',
          })
          return
        }
        offset = end
      }
    })

    bridged.unsubEnd = muxStream.onEnd(() => {
      if (bridged.closed || bridged.remoteEnded) return
      bridged.remoteEnded = true
      this.sendFrame({
        type: PluginStreamFrameType.END,
        streamId: localStreamId,
        payload: EMPTY_BYTES,
      })
      if (bridged.localEndFlushed) {
        this.teardownBridged(bridged, false)
      }
    })

    bridged.unsubClose = muxStream.onClose((error) => {
      if (bridged.closed) return
      const cleanHalfClose = bridged.localEndFlushed && bridged.remoteEnded && !error
      this.teardownBridged(bridged, false)
      if (!cleanHalfClose && !this.closed) {
        this.sendFrame({
          type: PluginStreamFrameType.CANCEL,
          streamId: localStreamId,
          payload: encodeErrorPayload(error),
        })
      }
    })
  }

  private handleLocalData(frame: PluginStreamFrame): void {
    const bridged = this.streams.get(frame.streamId)
    if (!bridged || bridged.closed) return
    if (bridged.localEndQueued) {
      this.cancelBridgedAndNotifyLocal(bridged, {
        code: 'invalid_params',
        message: `Received DATA after END on stream ${frame.streamId}`,
      })
      return
    }
    const len = frame.payload.byteLength
    if (len === 0) return
    if (len > bridged.localCreditRemaining) {
      this.cancelBridgedAndNotifyLocal(bridged, {
        code: 'invalid_params',
        message: `Native plugin exceeded send credit on stream ${frame.streamId}`,
      })
      return
    }
    bridged.localCreditRemaining -= len
    const data = frame.payload

    const task = async (): Promise<void> => {
      if (bridged.closed) return
      try {
        await bridged.muxStream.write(data, { signal: this.abortController.signal })
      } catch (error) {
        if (!bridged.closed) {
          this.cancelBridgedAndNotifyLocal(
            bridged,
            toPortError(error, 'Failed forwarding DATA to Data Lane'),
          )
        }
        return
      }
      if (bridged.closed || bridged.localEndQueued || this.closed) return
      // 当远端 MuxStream 接收该分片并完成写入后，按需归还等量本地发送信用，保持严格背压且零死锁。
      const grant = Math.min(len, Math.max(0, bridged.sendWindow - bridged.localCreditRemaining))
      if (grant > 0) {
        bridged.localCreditRemaining += grant
        this.sendFrame({
          type: PluginStreamFrameType.CREDIT,
          streamId: bridged.localStreamId,
          payload: encodeCreditPayload(grant),
        })
      }
    }

    const next = bridged.writeQueue.then(task, task)
    bridged.writeQueue = next.catch(() => {})
  }

  private handleLocalCredit(frame: PluginStreamFrame): void {
    const bridged = this.streams.get(frame.streamId)
    if (!bridged || bridged.closed || bridged.remoteEnded) return
    const addBytes = decodeCreditPayload(frame.payload)
    if (addBytes === null) {
      this.cancelBridgedAndNotifyLocal(bridged, {
        code: 'invalid_params',
        message: 'Invalid CREDIT payload',
      })
      return
    }
    // 严格按本端已发往本地套接字的在途字节数回收信用，防止恶意本地进程无限扩窗。
    const reclaimed = Math.min(addBytes, bridged.remoteToLocalInFlight)
    if (reclaimed > 0) {
      bridged.remoteToLocalInFlight -= reclaimed
      bridged.muxStream.grantCredit(reclaimed)
    }
  }

  private handleLocalEnd(frame: PluginStreamFrame): void {
    const bridged = this.streams.get(frame.streamId)
    if (!bridged || bridged.closed || bridged.localEndQueued) return
    bridged.localEndQueued = true
    const task = async (): Promise<void> => {
      if (bridged.closed) return
      try {
        await bridged.muxStream.end()
      } catch (error) {
        if (!bridged.closed) {
          this.cancelBridgedAndNotifyLocal(
            bridged,
            toPortError(error, 'Failed sending half-close END to Data Lane'),
          )
        }
        return
      }
      bridged.localEndFlushed = true
      if (bridged.remoteEnded) {
        this.teardownBridged(bridged, false)
      }
    }
    const next = bridged.writeQueue.then(task, task)
    bridged.writeQueue = next.catch(() => {})
  }

  private handleLocalCancel(frame: PluginStreamFrame): void {
    const pending = this.pendingInbound.get(frame.streamId)
    if (pending) {
      clearTimeout(pending.timer)
      this.pendingInbound.delete(frame.streamId)
      const err = decodeErrorPayload(frame.payload)
      pending.request.reject(
        err ?? { code: 'unavailable', message: 'Native plugin cancelled pending stream' },
      )
      pending.done()
      return
    }
    const bridged = this.streams.get(frame.streamId)
    if (!bridged || bridged.closed) return
    const parsedErr = decodeErrorPayload(frame.payload)
    this.teardownBridged(bridged, true, parsedErr ?? undefined)
  }

  private handleLocalError(frame: PluginStreamFrame): void {
    const parsedErr = decodeErrorPayload(frame.payload)
    const err = parsedErr ?? { code: 'internal' as const, message: 'Native plugin reported error' }
    if (frame.streamId === 0) {
      this.close(err.message)
      return
    }
    const bridged = this.streams.get(frame.streamId)
    if (bridged && !bridged.closed) {
      this.teardownBridged(bridged, true, err)
    }
  }

  private cancelBridgedAndNotifyLocal(bridged: BridgedNativeStream, error: PortError): void {
    this.teardownBridged(bridged, true, error)
    if (!this.closed) {
      this.sendFrame({
        type: PluginStreamFrameType.CANCEL,
        streamId: bridged.localStreamId,
        payload: encodeErrorPayload(error),
      })
    }
  }

  private teardownBridged(
    bridged: BridgedNativeStream,
    cancelMux: boolean,
    error?: PortError,
  ): void {
    if (bridged.closed) return
    bridged.closed = true
    bridged.unsubData()
    bridged.unsubEnd()
    bridged.unsubClose()
    this.streams.delete(bridged.localStreamId)
    if (cancelMux && !bridged.muxStream.closed) {
      void bridged.muxStream.cancel(error)
    }
  }

  private sendAck(
    streamId: number,
    payload: { ok: true; initWindow: number } | { ok: false; error?: PortError },
  ): void {
    this.sendFrame({
      type: PluginStreamFrameType.ACK,
      streamId,
      payload: encodeAckPayload(payload),
    })
  }

  private sendFrame(frame: PluginStreamFrame): boolean {
    if (this.closed || this.socket.destroyed) return false
    try {
      const encoded = encodeBusFrame(frame)
      if (this.writesAtOnce)
        writeAtOnce(
          this.socket,
          Buffer.from(encoded.buffer, encoded.byteOffset, encoded.byteLength),
        )
      else this.socket.write(encoded)
      return true
    } catch {
      return false
    }
  }
}

interface NativeSocketEndpoint {
  readonly pluginId: string
  readonly socketPath: string
  readonly expectedToken: Buffer
  readonly server: Server
  readonly writesAtOnce: boolean
  readonly unauthSockets: Set<Socket>
  tokenConsumed: boolean
  failedAuthAttempts: number
  session: NativeSocketSession | null
  disposed: boolean
  dispose(): Promise<void>
}

/**
 * Native component Stream Bus (`PluginStreamBus`):
 * Bridges local binary sockets over Data Lane with namespace isolation and permission checks.
 */
export class PluginStreamBus {
  private readonly log: LogFn
  private readonly platform: NodeJS.Platform
  private readonly authTimeoutMs: number
  private readonly openTimeoutMs: number
  private readonly nativeEndpoints = new Map<string, NativeSocketEndpoint>()
  private routerUnsub: (() => void) | null = null
  private disposed = false

  constructor(private readonly deps: PluginStreamBusDeps) {
    this.log = deps.log ?? NOOP_LOG
    this.platform = deps.platform ?? process.platform
    this.authTimeoutMs = deps.authTimeoutMs ?? DEFAULT_AUTH_TIMEOUT_MS
    this.openTimeoutMs = deps.openTimeoutMs ?? DEFAULT_OPEN_TIMEOUT_MS
    if (deps.router) {
      this.attachRouter(deps.router)
    }
  }

  /** Attaches this bus as the wildcard handler on `DataLaneRouter` and returns an unsubscribe fn. */
  attachRouter(router: DataLaneRouter): () => void {
    this.routerUnsub?.()
    const unsub = router.registerPluginWildcard((request) =>
      this.handleIncomingLaneRequest(request),
    )
    this.routerUnsub = unsub
    return () => {
      if (this.routerUnsub === unsub) this.routerUnsub = null
      unsub()
    }
  }

  /**
   * Opens an encrypted Data Lane stream scoped to `{ kind: 'plugin', pluginId: callerPluginId, channel }`
   * after checking enabled state and `'remote.stream'` permission.
   */
  async openStream(
    callerPluginId: string,
    hostId: string,
    channel: string,
    options: OpenPluginStreamOptions = {},
  ): Promise<MuxStream> {
    if (this.disposed) {
      throw new PortRequestError({ code: 'unavailable', message: 'Plugin stream bus is closed' })
    }
    this.assertAuthorized(callerPluginId, 'remote.stream')
    if (options.targetPluginId !== undefined && options.targetPluginId !== callerPluginId) {
      throw new PortRequestError({
        code: 'forbidden',
        message: `Plugin ${callerPluginId} may not access plugin namespace ${options.targetPluginId}`,
      })
    }
    if (typeof hostId !== 'string' || hostId.trim() === '') {
      throw new PortRequestError({ code: 'invalid_params', message: 'hostId must be non-empty' })
    }
    if (!isValidChannelName(channel)) {
      throw new PortRequestError({
        code: 'invalid_params',
        message: `Invalid plugin stream channel name: ${channel}`,
      })
    }

    const target: LaneTarget = {
      kind: 'plugin',
      pluginId: callerPluginId,
      channel,
    }
    return this.deps.openDataStream(hostId, target, options.meta, {
      ...(options.initWindow !== undefined ? { initWindow: options.initWindow } : {}),
      ...(options.timeoutMs !== undefined ? { timeoutMs: options.timeoutMs } : {}),
      ...(options.signal !== undefined ? { signal: options.signal } : {}),
    })
  }

  /**
   * Creates a `0600` local Unix Domain Socket (or Windows Named Pipe) with a one-time 32-byte
   * session token for a native component and returns a `NativePluginSocketBinding` lease.
   */
  async bindNativePluginSocket(
    pluginId: string,
    options: BindNativeSocketOptions = {},
  ): Promise<NativePluginSocketBinding> {
    if (this.disposed) {
      throw new PortRequestError({ code: 'unavailable', message: 'Plugin stream bus is closed' })
    }
    if (!isValidPluginId(pluginId)) {
      throw new PortRequestError({
        code: 'invalid_params',
        message: `Invalid pluginId: ${pluginId}`,
      })
    }

    const tokenBytes =
      options.token !== undefined
        ? Buffer.from(options.token)
        : randomBytes(PLUGIN_STREAM_TOKEN_BYTES)
    if (tokenBytes.byteLength !== PLUGIN_STREAM_TOKEN_BYTES) {
      throw new PortRequestError({
        code: 'invalid_params',
        message: `Native plugin session token must be exactly ${PLUGIN_STREAM_TOKEN_BYTES} bytes`,
      })
    }

    const socketPath =
      options.socketPath ??
      allocateNativePluginDataSocketPath({
        platform: this.platform,
        socketDir: this.deps.socketDir,
      })
    if (this.platform === 'win32') {
      if (!socketPath.startsWith(WINDOWS_PIPE_PREFIX)) {
        throw new PortRequestError({
          code: 'invalid_params',
          message: `Windows named pipe must start with ${WINDOWS_PIPE_PREFIX}`,
        })
      }
    } else {
      await mkdir(path.dirname(socketPath), { recursive: true, mode: 0o700 })
      await rm(socketPath, { force: true })
    }

    // 若同插件已有旧的本地监听实例，先彻底释放，保证单插件仅有一个活跃绑定。
    const existing = this.nativeEndpoints.get(pluginId)
    if (existing) {
      await existing.dispose()
    }

    const expectedToken = Buffer.from(tokenBytes)
    const server = net.createServer()

    const endpoint: NativeSocketEndpoint = {
      pluginId,
      socketPath,
      expectedToken,
      server,
      writesAtOnce: options.writesAtOnce === true,
      unauthSockets: new Set<Socket>(),
      tokenConsumed: false,
      failedAuthAttempts: 0,
      session: null,
      disposed: false,
      dispose: async () => {
        if (endpoint.disposed) return
        endpoint.disposed = true
        endpoint.expectedToken.fill(0)
        if (this.nativeEndpoints.get(pluginId) === endpoint) {
          this.nativeEndpoints.delete(pluginId)
        }
        for (const sock of [...endpoint.unauthSockets]) {
          sock.destroy()
        }
        endpoint.unauthSockets.clear()
        endpoint.session?.close(`Native plugin ${pluginId} stopped`)
        endpoint.session = null
        await new Promise<void>((resolve) => {
          try {
            server.close(() => resolve())
          } catch {
            resolve()
          }
        })
        if (this.platform !== 'win32') {
          await rm(socketPath, { force: true }).catch(() => {})
        }
      },
    }

    server.on('connection', (socket) => this.handleLocalConnection(endpoint, socket))
    server.on('error', (error) => {
      this.log('warn', `Native plugin ${pluginId} socket server error: ${error.message}`)
    })

    try {
      await new Promise<void>((resolve, reject) => {
        const onError = (error: Error): void => {
          server.off('listening', onListening)
          reject(error)
        }
        const onListening = (): void => {
          server.off('error', onError)
          resolve()
        }
        server.once('error', onError)
        server.once('listening', onListening)
        server.listen(socketPath)
      })

      if (this.platform !== 'win32') {
        await chmod(socketPath, 0o600)
      }
    } catch (error) {
      await endpoint.dispose()
      throw error
    }

    this.nativeEndpoints.set(pluginId, endpoint)

    // 返回独立拷贝的 token 给握手帧，避免 endpoint 认证成功后清零影响外部引用。
    const returnedToken = Buffer.from(tokenBytes)
    return {
      pluginId,
      socketPath,
      token: returnedToken,
      get connected() {
        return Boolean(endpoint.session && !endpoint.session.isClosed)
      },
      dispose: () => endpoint.dispose(),
    }
  }

  /**
   * Handles an inbound `{ kind: 'plugin', pluginId, channel }` Data Lane request:
   * validates enabled state and `'remote.stream'` permission, then dispatches to the
   * component's authenticated local native socket session.
   */
  async handleIncomingLaneRequest(request: IncomingLaneRequest): Promise<void> {
    if (this.disposed) {
      request.reject({ code: 'unavailable', message: 'Plugin stream bus is closed' })
      return
    }
    if (request.target.kind !== 'plugin') {
      request.reject({ code: 'invalid_params', message: 'Expected plugin data lane target' })
      return
    }

    const { pluginId, channel } = request.target
    if (!this.deps.permissions.isEnabled(pluginId)) {
      request.reject({
        code: 'forbidden',
        message: `Plugin ${pluginId} is not installed or enabled`,
      })
      return
    }
    if (!this.deps.permissions.hasPermission(pluginId, 'remote.stream')) {
      request.reject({
        code: 'forbidden',
        message: `Plugin ${pluginId} lacks required permission "remote.stream"`,
      })
      return
    }

    const endpoint = this.nativeEndpoints.get(pluginId)
    if (endpoint?.session && !endpoint.session.isClosed) {
      await endpoint.session.dispatchIncoming(request)
      return
    }

    request.reject({
      code: 'not_found',
      message: `No active listener registered for plugin ${pluginId} on channel ${channel}`,
    })
  }

  /** Detaches router hooks, closes all local native sockets, and removes socket files on disk. */
  async dispose(): Promise<void> {
    if (this.disposed) return
    this.disposed = true
    this.routerUnsub?.()
    this.routerUnsub = null
    const endpoints = [...this.nativeEndpoints.values()]
    this.nativeEndpoints.clear()
    await Promise.all(endpoints.map((endpoint) => endpoint.dispose()))
  }

  private assertAuthorized(pluginId: string, permission: string): void {
    if (!isValidPluginId(pluginId)) {
      throw new PortRequestError({
        code: 'invalid_params',
        message: `Invalid pluginId: ${pluginId}`,
      })
    }
    if (!this.deps.permissions.isEnabled(pluginId)) {
      throw new PortRequestError({
        code: 'forbidden',
        message: `Plugin ${pluginId} is not installed or enabled`,
      })
    }
    if (!this.deps.permissions.hasPermission(pluginId, permission)) {
      throw new PortRequestError({
        code: 'forbidden',
        message: `Plugin ${pluginId} lacks required permission "${permission}"`,
      })
    }
  }

  private handleLocalConnection(endpoint: NativeSocketEndpoint, socket: Socket): void {
    // 一次性会话令牌已被消费、已超过认证失败次数或绑定已销毁时，立即丢弃连接不作任何响应。
    if (
      endpoint.disposed ||
      endpoint.tokenConsumed ||
      endpoint.failedAuthAttempts >= MAX_AUTH_FAILURES
    ) {
      socket.destroy()
      return
    }

    endpoint.unauthSockets.add(socket)
    let authChunks: Buffer[] = []
    let authBytes = 0
    let done = false

    const cleanupAuth = (): void => {
      if (done) return
      done = true
      clearTimeout(authTimer)
      endpoint.unauthSockets.delete(socket)
      socket.off('data', onAuthData)
      socket.off('close', onAuthClose)
      socket.off('error', onAuthClose)
    }

    const onAuthClose = (): void => {
      cleanupAuth()
    }

    const authTimer = setTimeout(() => {
      cleanupAuth()
      socket.destroy()
    }, this.authTimeoutMs)
    authTimer.unref?.()

    const onAuthData = (chunk: Buffer): void => {
      if (done) return
      authChunks.push(chunk)
      authBytes += chunk.byteLength
      if (authBytes < PLUGIN_STREAM_TOKEN_BYTES) return

      cleanupAuth()
      const combined =
        authChunks.length === 1 ? authChunks[0]! : Buffer.concat(authChunks, authBytes)
      authChunks = []

      if (endpoint.disposed || endpoint.tokenConsumed) {
        socket.destroy()
        return
      }

      const candidate = combined.subarray(0, PLUGIN_STREAM_TOKEN_BYTES)
      const valid = timingSafeEqual(candidate, endpoint.expectedToken)
      if (!valid) {
        endpoint.failedAuthAttempts++
        this.log(
          'warn',
          `Rejected invalid session token on native plugin ${endpoint.pluginId} socket`,
        )
        socket.destroy()
        return
      }

      // 一次性令牌校验通过后立即消费并擦除内存中的明文令牌，禁止任何二次重放连接。
      endpoint.tokenConsumed = true
      endpoint.expectedToken.fill(0)

      const session = new NativeSocketSession(
        endpoint.pluginId,
        socket,
        this,
        this.openTimeoutMs,
        this.log,
        () => {
          if (endpoint.session === session) endpoint.session = null
        },
        endpoint.writesAtOnce,
      )
      endpoint.session = session

      const rest = combined.subarray(PLUGIN_STREAM_TOKEN_BYTES)
      if (rest.byteLength > 0) {
        session.feedInitial(rest)
      }
    }

    socket.on('data', onAuthData)
    socket.once('close', onAuthClose)
    socket.once('error', onAuthClose)
  }
}

/** 创建 `PluginStreamBus` 实例的工厂函数。 */
export function createPluginStreamBus(deps: PluginStreamBusDeps): PluginStreamBus {
  return new PluginStreamBus(deps)
}

/**
 * 一行式将 `PluginStreamBus` 挂载至 `DataLaneRouter` 的便捷助手：
 * 适用于 `remote-host/start.ts` 等入口在构建 `DataLaneRouter` 后直接启用插件流总线。
 */
export function attachPluginStreamBus(
  router: DataLaneRouter,
  deps: Omit<PluginStreamBusDeps, 'router'>,
): PluginStreamBus {
  return new PluginStreamBus({ ...deps, router })
}
