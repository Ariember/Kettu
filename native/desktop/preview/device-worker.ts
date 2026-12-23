// Isolated worker_threads entry for Kettu's local mobile device host (`device-worker.cjs`).
// Reuses `startDeviceHost` without opening network sockets, debug ports, or remote device
// ports, and without leaking stdout/stderr into the GPUI stdio pipe. Never runs on the main
// thread because `startDeviceHost` invokes `process.exit(0)` on shutdown.

import { isMainThread, parentPort } from 'node:worker_threads'
import type { DeviceEvent } from '@shared/device-host'
import type { DeviceHostToMain, MainToDeviceHost } from '@shared/host-control'
import { captureConsole, openProcessLogFromEnv } from '@shared/log/process-log'
import type { PortChannel } from '@shared/port-channel'
import type { FromPort } from '@shared/port-rpc'
import type { startDeviceHost, StartedDeviceHost } from '../../../src/device-host/start'

const LOCAL_WINDOW_ID = 1
const MAX_ENDED_SESSION_IDS = 512
const MAX_ID_CHARS = 256

export interface WorkerMessagePort {
  postMessage(message: unknown): void
  on(event: 'message', listener: (data: unknown) => void): unknown
  on(event: 'messageerror', listener: () => void): unknown
  on(event: 'close', listener: () => void): unknown
  close(): void
}

export interface WorkerParentPort {
  postMessage(message: DeviceHostToMain): void
  on(event: 'message', listener: (data: unknown) => void): unknown
  on(event: 'close', listener: () => void): unknown
}

export type WorkerControlIn =
  MainToDeviceHost | { type: 'device-host:connect'; port: WorkerMessagePort }

export type StartDeviceHostFn = typeof startDeviceHost

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function isWorkerMessagePort(value: unknown): value is WorkerMessagePort {
  if (typeof value !== 'object' || value === null) return false
  const candidate = value as Partial<WorkerMessagePort>
  return (
    typeof candidate.postMessage === 'function' &&
    typeof candidate.on === 'function' &&
    typeof candidate.close === 'function'
  )
}

function isValidSessionId(value: unknown): value is string {
  if (typeof value !== 'string' || value.length === 0 || value.length > MAX_ID_CHARS) return false
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return false
  }
  return true
}

function sanitizeEndedSessionIds(raw: unknown): string[] {
  if (!Array.isArray(raw)) return []
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of raw) {
    if (out.length >= MAX_ENDED_SESSION_IDS) break
    if (!isValidSessionId(item) || seen.has(item)) continue
    seen.add(item)
    out.push(item)
  }
  return out
}

function isValidInitMessage(
  raw: Record<string, unknown>,
): raw is Extract<MainToDeviceHost, { type: 'device-host:init' }> {
  const runtime = raw.nodeRuntime
  return (
    typeof raw.platform === 'string' &&
    typeof raw.appVersion === 'string' &&
    typeof raw.locale === 'string' &&
    typeof raw.dataDir === 'string' &&
    raw.dataDir.length > 0 &&
    !raw.dataDir.includes('\0') &&
    isPlainObject(runtime) &&
    typeof runtime.command === 'string' &&
    runtime.command.length > 0 &&
    isPlainObject(runtime.env)
  )
}

/**
 * Adapts a `node:worker_threads` `MessagePort` into `PortChannel`, preserving structured-clone
 * isolation, buffering early messages until `onMessage` is attached, and propagating close once.
 */
export function wrapMessagePort(port: WorkerMessagePort): PortChannel<FromPort<DeviceEvent>> {
  let open = true
  let closed = false
  let listener: ((data: unknown) => void) | null = null
  const waiting: unknown[] = []
  const closeListeners: (() => void)[] = []

  const finishClose = (): void => {
    if (closed) return
    open = false
    closed = true
    waiting.length = 0
    listener = null
    for (const notify of closeListeners.splice(0)) {
      try {
        notify()
      } catch {
        // Ignore close listener failures during worker teardown.
      }
    }
  }

  port.on('message', (data: unknown) => {
    if (!open) return
    if (listener) listener(data)
    else waiting.push(data)
  })
  port.on('messageerror', () => {
    if (!open) return
    open = false
    try {
      port.close()
    } catch {
      finishClose()
    }
  })
  port.on('close', finishClose)

  return {
    send(message: FromPort<DeviceEvent>): void {
      if (!open) return
      try {
        port.postMessage(message)
      } catch {
        open = false
        try {
          port.close()
        } catch {
          finishClose()
        }
      }
    },
    onMessage(next: (data: unknown) => void): void {
      if (!open) return
      listener = next
      for (const message of waiting.splice(0)) {
        if (!open) break
        next(message)
      }
    },
    onClose(next: () => void): void {
      if (closed) queueMicrotask(next)
      else closeListeners.push(next)
    },
    close(): void {
      if (!open) return
      open = false
      try {
        port.close()
      } catch {
        finishClose()
      }
    },
  }
}

function workerResourcesDir(): string | null {
  return typeof __dirname === 'string' && __dirname.length > 0 ? __dirname : null
}

/**
 * Wires `startDeviceHost` onto a worker parent port with strict local-only invariants:
 * remote device ports and network sockets are always refused while local window visibility
 * and ended-session lease cleanup pass through for on-demand local discovery (`devices.watchList`).
 */
export function attachDeviceWorker(
  parent: WorkerParentPort,
  startHost: StartDeviceHostFn,
  fallbackResourcesPath: string | null = workerResourcesDir(),
): { host: StartedDeviceHost } {
  let initialized = false
  let shuttingDown = false
  let controlListener: ((message: MainToDeviceHost) => void) | null = null

  const send = (message: DeviceHostToMain): void => {
    try {
      parent.postMessage(message)
    } catch {
      // Ignore parent disconnect errors during shutdown.
    }
  }

  const dispatchShutdown = (): void => {
    if (shuttingDown) return
    shuttingDown = true
    controlListener?.({ type: 'device-host:shutdown' })
  }

  const host = startHost({
    send,
    onMessage: (listener) => {
      controlListener = listener
      parent.on('message', (data: unknown) => {
        if (shuttingDown || !isPlainObject(data) || typeof data.type !== 'string') return

        if (data.type === 'device-host:connect') {
          const port = data.port
          if (!isWorkerMessagePort(port)) return
          // Local GPUI desktop never opens device ports for paired remote devices.
          if (
            !initialized ||
            (Object.hasOwn(data, 'device') && data.device !== undefined && data.device !== null)
          ) {
            try {
              port.close()
            } catch {
              // Ignore close errors on rejected ports.
            }
            return
          }
          host.connect(wrapMessagePort(port), LOCAL_WINDOW_ID, null)
          return
        }

        switch (data.type) {
          case 'device-host:init': {
            if (initialized || !isValidInitMessage(data)) return
            const resourcesPath =
              typeof data.resourcesPath === 'string' && data.resourcesPath.length > 0
                ? data.resourcesPath
                : fallbackResourcesPath
            const cleanEnv: Record<string, string> = {}
            for (const [k, v] of Object.entries(data.nodeRuntime.env)) {
              if (typeof v === 'string') cleanEnv[k] = v
            }
            const endedSessionIds = sanitizeEndedSessionIds(data.endedSessionIds)
            const sanitized: Extract<MainToDeviceHost, { type: 'device-host:init' }> = {
              type: 'device-host:init',
              platform: data.platform,
              appVersion: data.appVersion,
              locale: data.locale,
              nodeRuntime: { command: data.nodeRuntime.command, env: cleanEnv },
              dataDir: data.dataDir,
              resourcesPath,
              allowDevices: false,
              windowsVisible: data.windowsVisible !== false,
              ...(endedSessionIds.length > 0 ? { endedSessionIds } : {}),
            }
            initialized = true
            try {
              listener(sanitized)
            } catch {
              initialized = false
              send({ type: 'device-host:stopped' })
            }
            return
          }
          case 'device-host:allow-devices':
            if (initialized) listener({ type: 'device-host:allow-devices', allowed: false })
            return
          case 'device-host:windows-visible':
            if (initialized) {
              listener({ type: 'device-host:windows-visible', visible: Boolean(data.visible) })
            }
            return
          case 'device-host:locale':
          case 'device-host:sessions-ended':
          case 'device-host:turn-ended':
          case 'device-host:call':
            if (initialized) listener(data as MainToDeviceHost)
            return
          case 'device-host:shutdown':
            dispatchShutdown()
            return
        }
      })

      parent.on('close', () => {
        dispatchShutdown()
      })
    },
  })

  return { host }
}

if (!isMainThread && parentPort) {
  const port = parentPort
  delete process.env.KETTU_LOG_DIR
  delete process.env.KETTU_LOG_ECHO
  openProcessLogFromEnv('gpui-device-host')
  captureConsole()
  // Dynamic import keeps `src/device-host/start` (and its `process.exit` / CJS helpers)
  // completely unloaded when `device-worker.ts` is imported on the main thread.
  // `parentPort` buffers incoming messages until `on('message')` attaches.
  void import('../../../src/device-host/start').then(
    ({ startDeviceHost }) => {
      attachDeviceWorker(port, startDeviceHost)
    },
    () => {
      try {
        port.postMessage({ type: 'device-host:stopped' })
      } catch {
        // Ignore parent disconnect errors.
      }
      process.exit(1)
    },
  )
}
