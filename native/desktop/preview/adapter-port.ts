import type { HostEvent, HostMethod, HostParams, HostResult } from '@shared/agent-host'
import type { PortChannel } from '@shared/port-channel'
import { PortRequestError, type FromPort } from '@shared/port-rpc'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export class AdapterPort implements PortChannel<FromPort<HostEvent>>, HostRequester {
  private listener: ((data: unknown) => void) | null = null
  private closeListener: (() => void) | null = null
  private readonly pending = new Map<
    number,
    { resolve: (value: unknown) => void; reject: (error: Error) => void }
  >()
  private nextRequestId = 0
  private closed = false

  constructor(private readonly onEvent: (event: HostEvent) => void) {}

  send(message: FromPort<HostEvent>): void {
    if (this.closed) return
    const copy = structuredClone(message)
    if (copy.type === 'event') {
      this.onEvent(copy.event)
      return
    }
    const pending = this.pending.get(copy.id)
    this.pending.delete(copy.id)
    if (!pending) return
    if (copy.type === 'response') pending.resolve(copy.result)
    else pending.reject(new PortRequestError(copy.error))
  }

  onMessage(listener: (data: unknown) => void): void {
    this.listener = listener
  }

  onClose(listener: () => void): void {
    this.closeListener = listener
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    for (const { reject } of this.pending.values()) {
      reject(new PreviewError('session_closed'))
    }
    this.pending.clear()
  }

  disconnect(): void {
    this.close()
    this.closeListener?.()
  }

  request<M extends HostMethod>(method: M, params: HostParams<M>): Promise<HostResult<M>> {
    const listener = this.listener
    if (this.closed || !listener) return Promise.reject(new PreviewError('session_closed'))
    const id = ++this.nextRequestId
    return new Promise<HostResult<M>>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (value: unknown) => void, reject })
      try {
        listener(structuredClone({ type: 'request', id, method, params }))
      } catch (error) {
        this.pending.delete(id)
        reject(error)
      }
    })
  }
}
