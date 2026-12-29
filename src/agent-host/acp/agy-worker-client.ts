// Client for the lazy Antigravity SQLite worker thread so synchronous SQLite opens and protobuf
// decodes stay off the agent host event loop.

import { Worker } from 'node:worker_threads'

export type AgyWorkerRequestBody =
  | { op: 'maxGenIdx'; dbFile: string }
  | { op: 'contextSnapshot'; dbFile: string; now: number; minGenIdx: number | null }
  | { op: 'stepSupplement'; dbFile: string; stepIndex: number; statSig: string | null }

export type AgyWorkerRequest = AgyWorkerRequestBody & { id: number }

export type AgyWorkerReply =
  { id: number; ok: true; value: unknown } | { id: number; ok: false; message: string }

export type AgyWorkerResult<T = unknown> = { handled: true; value: T } | { handled: false }

interface PendingCall {
  worker: Worker
  resolve: (result: AgyWorkerResult) => void
  reject: (error: Error) => void
}

const MAX_RESTARTS = 3
const RESTART_WINDOW_MS = 60_000
// Keep the worker warm across polling bursts but release it between sessions.
const IDLE_MS = 60_000

let workerPath: string | null = null
let worker: Worker | null = null
let idleTimer: ReturnType<typeof setTimeout> | null = null
const retiring = new WeakSet<Worker>()
let disabled = false
let nextId = 1
let crashes: number[] = []
const pending = new Map<number, PendingCall>()

function cancelIdle(): void {
  if (idleTimer) clearTimeout(idleTimer)
  idleTimer = null
}

function releaseWhenIdle(active: Worker): void {
  if (worker !== active || pending.size > 0) return
  idleTimer = setTimeout(() => {
    void stopAgyWorker().catch((error: unknown) => {
      process.emitWarning(`Could not stop the idle Antigravity worker: ${(error as Error).message}`)
    })
  }, IDLE_MS)
  idleTimer.unref()
}

function detach(active: Worker): void {
  if (worker === active) {
    cancelIdle()
    worker = null
  }
  fallbackPendingFor(active)
}

function fallbackPendingFor(target: Worker): void {
  for (const [id, call] of pending) {
    if (call.worker !== target) continue
    pending.delete(id)
    call.resolve({ handled: false })
  }
}

function ensureWorker(): Worker | null {
  if (disabled || !workerPath) return null
  if (worker) return worker
  let created: Worker
  try {
    created = new Worker(workerPath)
  } catch {
    disabled = true
    return null
  }
  created.unref()
  created.on('message', (reply: AgyWorkerReply) => {
    const call = pending.get(reply.id)
    if (!call) return
    pending.delete(reply.id)
    if (reply.ok) call.resolve({ handled: true, value: reply.value })
    else call.reject(new Error(reply.message))
    releaseWhenIdle(created)
  })
  created.on('error', () => detach(created))
  created.on('exit', () => {
    detach(created)
    if (retiring.has(created)) return
    const now = Date.now()
    crashes = [...crashes.filter((at) => now - at < RESTART_WINDOW_MS), now]
    if (crashes.length >= MAX_RESTARTS) disabled = true
  })
  worker = created
  return created
}

/** Configures the bundled agy worker script path from `host:init`. */
export function configureAgyWorker(path: string | null): void {
  if (workerPath === path) return
  workerPath = path && path.length > 0 ? path : null
  disabled = false
  crashes = []
}

/** Stop on idle or host shutdown. A replacement may start before this worker exits. */
export async function stopAgyWorker(): Promise<void> {
  const active = worker
  if (!active) return
  retiring.add(active)
  detach(active)
  await active.terminate()
}

/**
 * Sends a SQLite read + decode request to the lazy worker thread when configured.
 * Returns `{ handled: false }` when no worker is configured or available, or when the worker
 * crashes or fails transport, so callers fall back in-process immediately.
 */
export async function runAgyWorkerRequest<T>(
  body: AgyWorkerRequestBody,
): Promise<AgyWorkerResult<T>> {
  const active = ensureWorker()
  if (!active) return { handled: false }
  cancelIdle()
  const id = nextId++
  return await new Promise<AgyWorkerResult<T>>((resolve, reject) => {
    pending.set(id, {
      worker: active,
      resolve: resolve as (result: AgyWorkerResult) => void,
      reject,
    })
    try {
      active.postMessage({ ...body, id } satisfies AgyWorkerRequest)
    } catch {
      pending.delete(id)
      releaseWhenIdle(active)
      resolve({ handled: false })
    }
  })
}
