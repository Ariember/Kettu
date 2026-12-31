// Client-side managed loopback port forward manager:
// - Opens local `127.0.0.1:<localPort>` listeners forwarded to a paired host's `core:forward`
//   Data Lane service (`127.0.0.1:<remotePort>` or an allowed LAN target);
// - Preflights target host policy over Data Lane `core:forward` before binding locally so a
//   rejected policy returns `forbidden` without leaving an orphan listener;
// - Enforces per-owner isolation, reserved local port checks, live authorization guards, and
//   in-flight open cancellation, while projecting active tunnels as `ActiveUserForwardTunnel`.

import net from 'node:net'
import { PortRequestError } from '@shared/port-rpc'
import type { LaneTarget } from '@shared/remote/data-lane'
import type { MuxStream } from '@shared/remote/stream-mux'
import type { ClientForwardTunnel } from '@shared/remote/transfers'
import {
  isValidForwardHost,
  isValidForwardPort,
  MAX_USER_FORWARDS_PER_DEVICE,
  type ActiveUserForwardTunnel,
  type RemoteForwardTunnel,
} from '@shared/remote/user-forwards'
import type { LogFn } from '../agent-host/storage'
import type { OpenDataStreamOptions } from './data-lane'

const LOOPBACK_V4 = '127.0.0.1'

export type ClientForwardOpenDataStreamFn = (
  hostId: string,
  target: LaneTarget,
  meta?: Record<string, unknown>,
  options?: OpenDataStreamOptions,
) => Promise<MuxStream>

export type ClientForwardListenLoopbackFn = (
  port: number,
  onConnection: (socket: net.Socket) => void,
) => Promise<{ server: net.Server; port: number }>

export interface ClientForwardsManagerOptions {
  openDataStream: ClientForwardOpenDataStreamFn
  /** Returns true when a requested local port is reserved by Oinas internal services. */
  isBlockedLocalPort?: (port: number) => boolean
  /** Resolves a display name for the tunnel owner in active tunnel summaries. */
  ownerNameOf?: (ownerId: string) => string
  /** Resolves the current transport path (`direct` / `relay`) to `hostId`. */
  viaOfHost?: (hostId: string) => 'direct' | 'relay'
  /** Optional live authorization check evaluated before and after async open steps. */
  canOpen?: (ownerId: string) => boolean
  /** Optional loopback listener factory (defaults to node:net on 127.0.0.1). */
  listenLoopback?: ClientForwardListenLoopbackFn
  /** Maximum concurrent tunnels per owner (defaults to `MAX_USER_FORWARDS_PER_DEVICE`). */
  maxPerOwner?: number
  /** Notified whenever the set of active tunnels changes. */
  onChanged?: () => void
  log?: LogFn
}

interface ManagedClientTunnel {
  readonly id: string
  readonly ownerId: string
  readonly hostId: string
  readonly localHost: '127.0.0.1'
  readonly localPort: number
  readonly remoteHost: string
  readonly remotePort: number
  readonly createdAt: number
  readonly via: 'direct' | 'relay'
  readonly server: net.Server
  readonly activeBridges: Set<() => void>
  readonly abortController: AbortController
  closed: boolean
}

interface PendingClientOpen {
  readonly ownerId: string
  readonly globalEpoch: number
  readonly controller: AbortController
  cancelled: boolean
  cancelReason: string | null
}

function listenLoopback(
  port: number,
  onConnection: (socket: net.Socket) => void,
): Promise<{ server: net.Server; port: number }> {
  return new Promise((resolve, reject) => {
    const server = net.createServer({ allowHalfOpen: true }, onConnection)
    const onError = (error: NodeJS.ErrnoException): void => {
      server.close()
      reject(error)
    }
    server.once('error', onError)
    server.listen({ host: LOOPBACK_V4, port, exclusive: true }, () => {
      server.off('error', onError)
      const address = server.address()
      const bound = typeof address === 'object' && address ? address.port : null
      if (bound === null) {
        server.close()
        reject(new Error('Loopback tunnel listener bound without a TCP port'))
        return
      }
      resolve({ server, port: bound })
    })
  })
}

/** Bridges a local TCP socket to a remote `core:forward` `MuxStream` with credit backpressure. */
function bridgeLocalSocketToMux(
  socket: net.Socket,
  stream: MuxStream,
  onDone: () => void,
): () => void {
  let cleaned = false
  let streamEnded = false
  let socketEnded = false
  let waitingDrain = false
  let deferredConsume = 0
  let pendingSocketWrites = 0
  let socketToStreamChain: Promise<void> = Promise.resolve()

  const flushDrain = (): void => {
    waitingDrain = false
    if (cleaned || deferredConsume <= 0) return
    const bytes = deferredConsume
    deferredConsume = 0
    stream.consume(bytes)
  }

  const cleanup = (): void => {
    if (cleaned) return
    cleaned = true
    socket.off('drain', flushDrain)
    onDone()
  }

  const teardown = (reason?: string): void => {
    if (cleaned) return
    cleanup()
    if (!socket.destroyed) socket.destroy()
    if (!stream.closed) {
      void stream
        .cancel({ code: 'unavailable', message: reason ?? 'Client tunnel closed' })
        .catch(() => {})
    }
  }

  // Remote MuxStream -> local TCP socket.
  stream.onData((chunk) => {
    if (cleaned || streamEnded || chunk.length === 0) return
    if (socket.destroyed || !socket.writable) {
      teardown('Local tunnel socket is no longer writable')
      return
    }
    const ok = socket.write(chunk)
    if (ok) {
      if (waitingDrain) deferredConsume += chunk.length
      else stream.consume(chunk.length)
    } else {
      deferredConsume += chunk.length
      if (!waitingDrain) {
        waitingDrain = true
        socket.once('drain', flushDrain)
      }
    }
  })

  stream.onEnd(() => {
    if (cleaned || streamEnded) return
    streamEnded = true
    if (!socket.destroyed && socket.writable) socket.end()
    if (socketEnded && socket.destroyed) cleanup()
  })

  stream.onClose((error) => {
    if (cleaned) return
    if (error || !(streamEnded && socketEnded)) {
      cleanup()
      if (!socket.destroyed) socket.destroy()
    } else {
      cleanup()
    }
  })

  // Local TCP socket -> remote MuxStream.
  socket.on('data', (buf: Buffer) => {
    if (cleaned || socketEnded || buf.length === 0) return
    const payload = new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength)
    pendingSocketWrites++
    if (pendingSocketWrites > 0 || stream.sendCredit < payload.length) {
      socket.pause()
    }
    socketToStreamChain = socketToStreamChain
      .then(async () => {
        if (cleaned) return
        await stream.write(payload)
      })
      .catch(() => {
        if (!cleaned) {
          cleanup()
          if (!socket.destroyed) socket.destroy()
        }
        if (!stream.closed) {
          void stream.cancel().catch(() => {})
        }
      })
      .finally(() => {
        pendingSocketWrites--
        if (!cleaned && !socketEnded && pendingSocketWrites === 0 && !socket.destroyed) {
          socket.resume()
        }
      })
  })

  socket.on('end', () => {
    if (cleaned || socketEnded) return
    socketEnded = true
    socketToStreamChain = socketToStreamChain
      .then(async () => {
        if (cleaned) return
        if (!stream.closed && !stream.localEnded) await stream.end()
      })
      .catch(() => {
        if (!cleaned) {
          cleanup()
          if (!socket.destroyed) socket.destroy()
        }
        if (!stream.closed) {
          void stream.cancel().catch(() => {})
        }
      })
  })

  socket.on('error', () => {
    // Cleanup runs in the subsequent `close` event.
  })

  socket.on('close', () => {
    if (cleaned) return
    if (streamEnded && socketEnded) {
      void socketToStreamChain.finally(() => cleanup())
      return
    }
    teardown('Local tunnel socket closed unexpectedly')
  })

  socket.resume()
  return () => teardown('Client tunnel closed')
}

export class ClientForwardsManager {
  private readonly tunnels = new Map<string, ManagedClientTunnel>()
  private readonly pendingOpens = new Map<string, Set<PendingClientOpen>>()
  private readonly maxPerOwner: number
  private globalEpoch = 0
  private disposed = false
  private disposeReason: string | null = null
  private nextId = 1

  constructor(private readonly options: ClientForwardsManagerOptions) {
    this.maxPerOwner = options.maxPerOwner ?? MAX_USER_FORWARDS_PER_DEVICE
  }

  /**
   * Opens a managed local loopback listener forwarded to `params.remotePort` on `params.hostId`.
   * Preflights `core:forward` on the target host before binding so policy rejections preserve
   * `forbidden` and never leave an orphan local port bound.
   */
  async open(
    ownerId: string,
    params: { hostId: string; remoteHost?: string; remotePort: number; localPort?: number },
  ): Promise<RemoteForwardTunnel> {
    if (this.disposed) {
      throw new PortRequestError({
        code: 'unavailable',
        message: this.disposeReason ?? 'Client forwards manager is closed',
      })
    }
    if (!params.hostId || typeof params.hostId !== 'string') {
      throw new PortRequestError({ code: 'invalid_params', message: 'hostId must be non-empty' })
    }
    const remoteHost = params.remoteHost?.trim() || LOOPBACK_V4
    if (!isValidForwardHost(remoteHost)) {
      throw new PortRequestError({
        code: 'invalid_params',
        message: 'remoteHost must be a valid loopback or LAN host address',
      })
    }
    if (!isValidForwardPort(params.remotePort)) {
      throw new PortRequestError({
        code: 'invalid_params',
        message: 'remotePort must be an integer between 1 and 65535',
      })
    }
    const requestedLocalPort = params.localPort ?? 0
    if (requestedLocalPort !== 0) {
      if (!isValidForwardPort(requestedLocalPort)) {
        throw new PortRequestError({
          code: 'invalid_params',
          message: 'localPort must be 0 or an integer between 1 and 65535',
        })
      }
      if (this.options.isBlockedLocalPort?.(requestedLocalPort)) {
        throw new PortRequestError({
          code: 'forbidden',
          message: `Local port ${requestedLocalPort} is reserved by Oinas`,
        })
      }
    }
    if (this.options.canOpen && !this.options.canOpen(ownerId)) {
      throw new PortRequestError({
        code: 'forbidden',
        message: `Owner ${ownerId} is not allowed to open forward tunnels`,
      })
    }

    const ownedCount = this.countOwnedTunnels(ownerId)
    const pendingCount = this.pendingOpens.get(ownerId)?.size ?? 0
    if (ownedCount + pendingCount >= this.maxPerOwner) {
      throw new PortRequestError({
        code: 'busy',
        message: `Owner ${ownerId} reached maximum concurrent tunnels (${this.maxPerOwner})`,
      })
    }

    // Reserve a per-owner slot before any await so concurrent opens cannot bypass maxPerOwner
    // and closeByOwner/closeAll/dispose can invalidate in-flight opens immediately.
    const pending: PendingClientOpen = {
      ownerId,
      globalEpoch: this.globalEpoch,
      controller: new AbortController(),
      cancelled: false,
      cancelReason: null,
    }
    let pendingSet = this.pendingOpens.get(ownerId)
    if (!pendingSet) {
      pendingSet = new Set()
      this.pendingOpens.set(ownerId, pendingSet)
    }
    pendingSet.add(pending)

    try {
      let probeStream: MuxStream
      try {
        probeStream = await this.options.openDataStream(
          params.hostId,
          { kind: 'core', service: 'forward' },
          { host: remoteHost, port: params.remotePort },
          { signal: pending.controller.signal },
        )
      } catch (error) {
        const cancelled = this.cancellationError(pending)
        if (cancelled) throw cancelled
        throw error
      }
      // Release the preflight stream immediately so it does not occupy a target host slot.
      void probeStream
        .cancel({ code: 'unavailable', message: 'Forward policy preflight complete' })
        .catch(() => {})

      const cancelledAfterProbe = this.cancellationError(pending)
      if (cancelledAfterProbe) throw cancelledAfterProbe

      const id = `cfwd-${this.nextId++}`
      const createdAt = Date.now()
      const via = this.options.viaOfHost?.(params.hostId) ?? 'relay'
      const activeBridges = new Set<() => void>()
      const bind = this.options.listenLoopback ?? listenLoopback

      let managed: ManagedClientTunnel | null = null
      let bound: { server: net.Server; port: number }
      try {
        bound = await bind(requestedLocalPort, (socket) => {
          if (!managed || managed.closed) {
            socket.destroy()
            return
          }
          // Pause reads until the remote Data Lane stream is open and bridged to avoid losing data.
          socket.pause()
          const tunnelRef = managed
          void this.options
            .openDataStream(
              tunnelRef.hostId,
              { kind: 'core', service: 'forward' },
              { host: tunnelRef.remoteHost, port: tunnelRef.remotePort },
              { signal: tunnelRef.abortController.signal },
            )
            .then(
              (stream) => {
                if (tunnelRef.closed || socket.destroyed) {
                  socket.destroy()
                  void stream
                    .cancel({ code: 'unavailable', message: 'Tunnel closed' })
                    .catch(() => {})
                  return
                }
                const closeBridge = bridgeLocalSocketToMux(socket, stream, () => {
                  tunnelRef.activeBridges.delete(closeBridge)
                })
                tunnelRef.activeBridges.add(closeBridge)
              },
              (error: unknown) => {
                if (!tunnelRef.closed) {
                  this.options.log?.(
                    'warn',
                    `Client tunnel ${tunnelRef.id} failed opening forward stream: ${
                      error instanceof Error ? error.message : String(error)
                    }`,
                  )
                }
                if (!socket.destroyed) socket.destroy()
              },
            )
        })
      } catch (error) {
        const cancelled = this.cancellationError(pending)
        if (cancelled) throw cancelled
        throw error
      }

      bound.server.on('error', (error) => {
        this.options.log?.('warn', `Client tunnel ${id} listener error: ${error.message}`)
      })

      const cancelledAfterBind = this.cancellationError(pending)
      if (cancelledAfterBind) {
        this.closeServerSafely(bound.server)
        throw cancelledAfterBind
      }

      if (this.countOwnedTunnels(ownerId) >= this.maxPerOwner) {
        this.closeServerSafely(bound.server)
        throw new PortRequestError({
          code: 'busy',
          message: `Owner ${ownerId} reached maximum concurrent tunnels (${this.maxPerOwner})`,
        })
      }

      managed = {
        id,
        ownerId,
        hostId: params.hostId,
        localHost: LOOPBACK_V4,
        localPort: bound.port,
        remoteHost,
        remotePort: params.remotePort,
        createdAt,
        via,
        server: bound.server,
        activeBridges,
        abortController: new AbortController(),
        closed: false,
      }
      this.tunnels.set(id, managed)
      this.releasePending(pending)
      this.options.onChanged?.()

      return this.toPublicTunnel(managed)
    } finally {
      this.releasePending(pending)
    }
  }

  /** Closes a tunnel owned by `ownerId`; rejects cross-owner attempts with `forbidden`. */
  close(ownerId: string, tunnelId: string): void {
    const tunnel = this.tunnels.get(tunnelId)
    if (!tunnel) {
      throw new PortRequestError({
        code: 'not_found',
        message: `Forward tunnel "${tunnelId}" was not found`,
      })
    }
    if (tunnel.ownerId !== ownerId) {
      throw new PortRequestError({
        code: 'forbidden',
        message: `Forward tunnel "${tunnelId}" does not belong to owner ${ownerId}`,
      })
    }
    this.teardownTunnel(tunnel)
    this.options.onChanged?.()
  }

  /** Returns active tunnels owned by `ownerId`. */
  list(ownerId: string): RemoteForwardTunnel[] {
    const out: RemoteForwardTunnel[] = []
    for (const tunnel of this.tunnels.values()) {
      if (tunnel.ownerId === ownerId && !tunnel.closed) {
        out.push(this.toPublicTunnel(tunnel))
      }
    }
    out.sort((a, b) => a.createdAt - b.createdAt || a.localPort - b.localPort)
    return out
  }

  /** Cancels in-flight opens and closes all active tunnels owned by `ownerId`. */
  closeByOwner(ownerId: string, reason = 'Tunnel owner closed'): number {
    this.cancelPendingForOwner(ownerId, reason)
    let closedCount = 0
    for (const tunnel of [...this.tunnels.values()]) {
      if (tunnel.ownerId !== ownerId) continue
      this.teardownTunnel(tunnel, reason)
      closedCount++
    }
    if (closedCount > 0) this.options.onChanged?.()
    return closedCount
  }

  /** Cancels all in-flight opens and closes every active client tunnel. */
  closeAll(reason = 'Closed by host owner'): number {
    this.globalEpoch++
    this.cancelAllPending(reason)
    if (this.tunnels.size === 0) return 0
    const count = this.tunnels.size
    for (const tunnel of [...this.tunnels.values()]) {
      this.teardownTunnel(tunnel, reason)
    }
    this.tunnels.clear()
    this.options.onChanged?.()
    return count
  }

  /** Permanently closes all active and in-flight tunnels and rejects future opens. */
  dispose(reason = 'Client forwards manager closed'): number {
    this.disposed = true
    this.disposeReason = reason
    return this.closeAll(reason)
  }

  /** Returns owner IDs with at least one in-flight `open()` call. */
  listPendingOwnerIds(): string[] {
    return [...this.pendingOpens.keys()]
  }

  /** Projects active client tunnels into the shared `ActiveUserForwardTunnel` view format. */
  listActiveAsUserForwards(): ActiveUserForwardTunnel[] {
    const out: ActiveUserForwardTunnel[] = []
    for (const tunnel of this.tunnels.values()) {
      if (tunnel.closed) continue
      out.push({
        id: tunnel.id,
        deviceId: `client:${tunnel.ownerId}`,
        deviceName: this.options.ownerNameOf?.(tunnel.ownerId) ?? tunnel.ownerId,
        host: tunnel.localHost,
        port: tunnel.localPort,
        via: tunnel.via,
        openedAt: tunnel.createdAt,
      })
    }
    out.sort((a, b) => a.openedAt - b.openedAt || a.port - b.port)
    return out
  }

  /** Returns whether any open tunnel currently targets `hostId`. */
  hasActiveForHost(hostId: string): boolean {
    for (const tunnel of this.tunnels.values()) {
      if (!tunnel.closed && tunnel.hostId === hostId) return true
    }
    return false
  }

  /** Returns client-facing tunnel records (including `remoteHost` & `via`) for built-in UI. */
  listClientTunnels(ownerId: string, hostId?: string): ClientForwardTunnel[] {
    const out: ClientForwardTunnel[] = []
    for (const tunnel of this.tunnels.values()) {
      if (tunnel.ownerId !== ownerId) continue
      if (hostId && tunnel.hostId !== hostId) continue
      out.push({
        id: tunnel.id,
        hostId: tunnel.hostId,
        localHost: tunnel.localHost,
        localPort: tunnel.localPort,
        remoteHost: tunnel.remoteHost,
        remotePort: tunnel.remotePort,
        via: tunnel.via,
        createdAt: tunnel.createdAt,
      })
    }
    out.sort((a, b) => a.createdAt - b.createdAt || a.localPort - b.localPort)
    return out
  }

  private toPublicTunnel(tunnel: ManagedClientTunnel): RemoteForwardTunnel {
    return {
      id: tunnel.id,
      hostId: tunnel.hostId,
      localHost: tunnel.localHost,
      localPort: tunnel.localPort,
      remotePort: tunnel.remotePort,
      createdAt: tunnel.createdAt,
    }
  }

  private countOwnedTunnels(ownerId: string): number {
    let count = 0
    for (const tunnel of this.tunnels.values()) {
      if (tunnel.ownerId === ownerId && !tunnel.closed) count++
    }
    return count
  }

  private releasePending(pending: PendingClientOpen): void {
    const entries = this.pendingOpens.get(pending.ownerId)
    if (!entries) return
    entries.delete(pending)
    if (entries.size === 0) this.pendingOpens.delete(pending.ownerId)
  }

  private cancelPendingForOwner(ownerId: string, reason: string): void {
    const entries = this.pendingOpens.get(ownerId)
    if (!entries || entries.size === 0) return
    this.pendingOpens.delete(ownerId)
    const snapshot = [...entries]
    for (const pending of snapshot) {
      pending.cancelled = true
      pending.cancelReason = reason
    }
    const abortReason = new PortRequestError({ code: 'unavailable', message: reason })
    for (const pending of snapshot) {
      if (!pending.controller.signal.aborted) {
        pending.controller.abort(abortReason)
      }
    }
  }

  private cancelAllPending(reason: string): void {
    if (this.pendingOpens.size === 0) return
    const snapshot: PendingClientOpen[] = []
    for (const entries of this.pendingOpens.values()) {
      for (const pending of entries) {
        pending.cancelled = true
        pending.cancelReason = reason
        snapshot.push(pending)
      }
    }
    this.pendingOpens.clear()
    const abortReason = new PortRequestError({ code: 'unavailable', message: reason })
    for (const pending of snapshot) {
      if (!pending.controller.signal.aborted) {
        pending.controller.abort(abortReason)
      }
    }
  }

  private cancellationError(pending: PendingClientOpen): PortRequestError | null {
    if (pending.cancelled || pending.globalEpoch !== this.globalEpoch) {
      const code =
        this.options.canOpen && !this.options.canOpen(pending.ownerId) ? 'forbidden' : 'unavailable'
      return new PortRequestError({
        code,
        message: pending.cancelReason ?? 'Client forward tunnel open was cancelled',
      })
    }
    if (this.disposed) {
      return new PortRequestError({
        code: 'unavailable',
        message: this.disposeReason ?? 'Client forwards manager is closed',
      })
    }
    if (this.options.canOpen && !this.options.canOpen(pending.ownerId)) {
      return new PortRequestError({
        code: 'forbidden',
        message: `Owner ${pending.ownerId} is not allowed to open forward tunnels`,
      })
    }
    return null
  }

  private closeServerSafely(server: net.Server): void {
    try {
      server.close()
    } catch {
      // Ignore when the listener is already closed.
    }
  }

  private teardownTunnel(tunnel: ManagedClientTunnel, reason?: string): void {
    if (tunnel.closed) return
    tunnel.closed = true
    this.tunnels.delete(tunnel.id)
    if (!tunnel.abortController.signal.aborted) {
      tunnel.abortController.abort(
        new PortRequestError({ code: 'unavailable', message: reason ?? 'Client tunnel closed' }),
      )
    }
    for (const closeBridge of [...tunnel.activeBridges]) {
      closeBridge()
    }
    tunnel.activeBridges.clear()
    this.closeServerSafely(tunnel.server)
    if (reason) {
      this.options.log?.('info', `Closed client forward tunnel ${tunnel.id}: ${reason}`)
    }
  }
}
