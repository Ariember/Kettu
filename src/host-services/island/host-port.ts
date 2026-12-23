// Adapted from Kettu upstream src/main/island/host-port.ts (https://github.com/KettuAI/kettu).
// Copyright (c) KettuAI contributors. Licensed under the project LICENSE.
//
// Scoped AgentHost connection for Dynamic Island: permits only `ISLAND_HOST_METHODS`,
// enforces per-method timeouts, and forwards host events. Provides both a MessagePort-style
// client (`IslandHostPort`) and an in-process `PortChannel` adapter (`InProcessIslandPort`)
// for the GPUI Node.js live service.

import type { HostEvent, HostParams, HostResult } from '@shared/agent-host'
import { hostRequestLimit } from '@shared/host-request-limits'
import type { PortChannel } from '@shared/port-channel'
import type { FromPort, PortError } from '@shared/port-rpc'
import { t } from '../i18n'
import type { IslandConnection } from './bridge'
import { isIslandHostMethod, type IslandHostMethod } from './host-feed'

/** Minimal MessagePort contract used by `IslandHostPort` and tests. */
export interface IslandPort {
  postMessage(message: unknown): void
  on(event: 'message', listener: (event: { data: unknown }) => void): unknown
  on(event: 'close', listener: () => void): unknown
  start(): void
  close(): void
}

interface Pending {
  resolve(value: unknown): void
  reject(error: PortError): void
  timer: ReturnType<typeof setTimeout> | null
}

function notConnectedError(): PortError {
  return {
    code: 'host_restarted',
    message: t('island.hostNotConnected'),
    log: 'The agent host is not connected',
  }
}

function hostStoppedError(): PortError {
  return {
    code: 'host_restarted',
    message: t('island.hostStopped'),
    log: 'The agent host stopped',
  }
}

export class IslandHostPort implements IslandConnection {
  private readonly pending = new Map<number, Pending>()
  private nextId = 1
  private closed = false

  constructor(
    private readonly port: IslandPort,
    private readonly onEvent: (event: HostEvent) => void,
    private readonly onClose: () => void,
  ) {
    port.on('message', ({ data }) => this.receive(data))
    port.on('close', () => this.ended())
    port.start()
  }

  request<M extends IslandHostMethod>(method: M, params: HostParams<M>): Promise<HostResult<M>> {
    if (!isIslandHostMethod(method)) {
      return Promise.reject({ code: 'forbidden', message: `${String(method)} is not allowed` })
    }
    if (this.closed) {
      return Promise.reject(notConnectedError())
    }
    const id = this.nextId++
    return new Promise<HostResult<M>>((resolve, reject) => {
      const limit = hostRequestLimit(method)
      const timer =
        limit === null
          ? null
          : setTimeout(() => {
              this.pending.delete(id)
              reject({
                code: 'timeout',
                message: t('island.hostSilent'),
                log: `${method} got no answer within ${limit} ms`,
              })
            }, limit)
      this.pending.set(id, { resolve: resolve as (value: unknown) => void, reject, timer })
      this.port.postMessage({ type: 'request', id, method, params })
    })
  }

  close(): void {
    if (this.closed) return
    this.port.close()
    this.ended()
  }

  private receive(data: unknown): void {
    if (typeof data !== 'object' || data === null) return
    const message = data as FromPort<HostEvent>
    if (message.type === 'event') {
      this.onEvent(message.event)
      return
    }
    const pending = this.pending.get(message.id)
    if (!pending) return
    this.pending.delete(message.id)
    if (pending.timer) clearTimeout(pending.timer)
    if (message.type === 'response') pending.resolve(message.result)
    else pending.reject(message.error)
  }

  private ended(): void {
    if (this.closed) return
    this.closed = true
    for (const pending of this.pending.values()) {
      if (pending.timer) clearTimeout(pending.timer)
      pending.reject(hostStoppedError())
    }
    this.pending.clear()
    this.onClose()
  }
}

/**
 * In-process `PortChannel` + `IslandConnection` for connecting `IslandBridge` directly to
 * `AgentHost.connect(channel, null, ISLAND_HOST_EVENTS)` without extra IPC layers.
 */
export class InProcessIslandPort implements PortChannel<FromPort<HostEvent>>, IslandConnection {
  private listener: ((data: unknown) => void) | null = null
  private closeListener: (() => void) | null = null
  private readonly pending = new Map<number, Pending>()
  private nextId = 1
  private closed = false

  constructor(
    private readonly onEvent: (event: HostEvent) => void,
    private readonly onClosed: () => void,
  ) {}

  send(message: FromPort<HostEvent>): void {
    if (this.closed) return
    const copy = structuredClone(message)
    if (copy.type === 'event') {
      this.onEvent(copy.event)
      return
    }
    const pending = this.pending.get(copy.id)
    if (!pending) return
    this.pending.delete(copy.id)
    if (pending.timer) clearTimeout(pending.timer)
    if (copy.type === 'response') pending.resolve(copy.result)
    else pending.reject(copy.error)
  }

  onMessage(listener: (data: unknown) => void): void {
    this.listener = listener
  }

  onClose(listener: () => void): void {
    this.closeListener = listener
  }

  request<M extends IslandHostMethod>(method: M, params: HostParams<M>): Promise<HostResult<M>> {
    if (!isIslandHostMethod(method)) {
      return Promise.reject({ code: 'forbidden', message: `${String(method)} is not allowed` })
    }
    const listener = this.listener
    if (this.closed || !listener) {
      return Promise.reject(notConnectedError())
    }
    const id = this.nextId++
    return new Promise<HostResult<M>>((resolve, reject) => {
      const limit = hostRequestLimit(method)
      const timer =
        limit === null
          ? null
          : setTimeout(() => {
              this.pending.delete(id)
              reject({
                code: 'timeout',
                message: t('island.hostSilent'),
                log: `${method} got no answer within ${limit} ms`,
              })
            }, limit)
      this.pending.set(id, { resolve: resolve as (value: unknown) => void, reject, timer })
      try {
        listener(structuredClone({ type: 'request', id, method, params }))
      } catch (error) {
        this.pending.delete(id)
        if (timer) clearTimeout(timer)
        reject({
          code: 'internal',
          message: error instanceof Error ? error.message : String(error),
        })
      }
    })
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    const notifyHost = this.closeListener
    this.closeListener = null
    this.listener = null
    for (const pending of this.pending.values()) {
      if (pending.timer) clearTimeout(pending.timer)
      pending.reject(hostStoppedError())
    }
    this.pending.clear()
    notifyHost?.()
    this.onClosed()
  }
}
