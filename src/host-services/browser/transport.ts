// Based on https://github.com/KettuAI/Kettu/blob/main/src/main/browser/transport.ts (AGPL-3.0-only).
// Transport abstraction for driving external Chromium DevTools Protocol (CDP) targets without Electron.

export type CdpMessageListener = (method: string, params: Record<string, unknown>) => void

/** Minimal CDP target contract required by `BrowserCdp`. */
export interface CdpTarget {
  getURL(): string
  getTitle(): string
  isDestroyed(): boolean
  isCrashed(): boolean
  sendCommand<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T>
  onMessage(listener: CdpMessageListener): () => void
}

/** Headless/external-only target alias matching `BrowserCdp` signatures. */
export type CdpTargetLike = CdpTarget

export function isCdpTarget(value: CdpTargetLike): value is CdpTarget {
  return typeof value.sendCommand === 'function'
}

export function asCdpTarget(source: CdpTargetLike): CdpTarget {
  return source
}
