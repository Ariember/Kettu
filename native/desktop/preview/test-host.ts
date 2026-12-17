// Development-only stdio test-host adapter for GPUI (`--test-host`).
// Runs Kettu's unmodified AgentHost + fake-agent inside an isolated temp directory.

import process from 'node:process'
import { createInterface } from 'node:readline'
import type { HostEvent, HostMethod, HostParams, HostResult } from '@shared/agent-host'
import { openProcessLogFromEnv } from '@shared/log/process-log'
import type { PortChannel } from '@shared/port-channel'
import { PortRequestError, type FromPort } from '@shared/port-rpc'
import { startTestHost, type TestHost } from '../../../src/agent-host/testing/harness'
import {
  encodeAdapterResponse,
  isLargeHistoryPrompt,
  parseAdapterRequest,
  PreviewError,
  toSafeErrorCode,
  type AdapterRequest,
  type AdapterResponse,
  type SafeErrorCode,
} from './protocol'
import { NO_RECORDS } from './records'
import { ReplicaManager, type HostRequester } from './replica'
import { requestsPage } from './requests'
import { isSideOp, type SideRequest } from './side'
import { createWorkingProject, disposeWorkingProject, type WorkingProject } from './working'

export { createWorkingProject, disposeWorkingProject, ReplicaManager }

type QueuedRequest = Exclude<
  AdapterRequest,
  { op: 'context' | 'records' | 'workingdiff' } | SideRequest
>

const OP_FALLBACK_ERROR: Readonly<Record<QueuedRequest['op'], SafeErrorCode>> = {
  prompt: 'prompt_failed',
  watch: 'watch_failed',
  page: 'page_failed',
  requests: 'request_failed',
  cancel: 'cancel_failed',
  permission: 'permission_failed',
  choose: 'permission_failed',
  queue: 'queue_failed',
  unqueue: 'unqueue_failed',
  sendnow: 'sendnow_failed',
  resume: 'resume_failed',
}

class AdapterPort implements PortChannel<FromPort<HostEvent>>, HostRequester {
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
    if (this.closed) return Promise.reject(new PreviewError('session_closed'))
    const id = ++this.nextRequestId
    return new Promise<HostResult<M>>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (value: unknown) => void, reject })
      this.listener?.(structuredClone({ type: 'request', id, method, params }))
    })
  }
}

export interface RequestProcessorDeps {
  port: HostRequester
  replicas: ReplicaManager
  projectPath: string
  emit: (response: AdapterResponse) => void
  isShuttingDown: () => boolean
}

export function createRequestProcessor(deps: RequestProcessorDeps): {
  processLine: (rawLine: string) => void
  drain: () => Promise<void>
} {
  let largeHistoryImported = false
  const idQueues = new Map<number, Promise<void>>()
  const parallelOperations = new Set<Promise<void>>()

  const ensureSessionReady = async (
    id: number,
    firstText: string,
  ): Promise<{
    sessionId: string
    createdHere: boolean
  }> => {
    let createdHere = false
    if (!deps.replicas.hasSession(id)) {
      createdHere = true
      let sessionId: string
      if (!largeHistoryImported && isLargeHistoryPrompt(firstText)) {
        largeHistoryImported = true
        const imported = await deps.port.request('sessions.import', {
          agentId: 'fake-agent',
          projectPath: deps.projectPath,
          acpSessionId: 'large-history-1',
        })
        sessionId = imported.id
      } else {
        const created = await deps.port.request('sessions.create', {
          agentId: 'fake-agent',
          projectPath: deps.projectPath,
        })
        sessionId = created.id
      }
      await deps.replicas.attachNewSession(id, sessionId, { suppressInitialEmit: true })
    }
    try {
      await deps.replicas.waitUntilPromptable(id)
      const sessionId = deps.replicas.sessionIdOf(id)
      if (!sessionId) throw new PreviewError('session_not_started')
      return { sessionId, createdHere }
    } catch (error) {
      if (createdHere) {
        deps.replicas.setSuppressEmit(id, false)
      }
      throw error
    }
  }

  const handleRequest = async (req: QueuedRequest): Promise<void> => {
    if (deps.isShuttingDown()) return
    switch (req.op) {
      case 'prompt': {
        const { sessionId, createdHere } = await ensureSessionReady(req.id, req.text)
        try {
          await deps.port.request('sessions.prompt', {
            sessionId,
            content: [{ type: 'text', text: req.text }],
          })
          if (createdHere) {
            deps.replicas.setSuppressEmit(req.id, false)
          }
        } catch (error) {
          if (createdHere) {
            deps.replicas.setSuppressEmit(req.id, false)
          }
          throw error
        }
        return
      }
      case 'queue': {
        const { sessionId, createdHere } = await ensureSessionReady(req.id, req.text)
        let itemId: string | null
        try {
          const queued = await deps.port.request('sessions.queue', {
            sessionId,
            content: [{ type: 'text', text: req.text }],
          })
          itemId = queued.itemId
        } catch (error) {
          if (createdHere) {
            deps.replicas.setSuppressEmit(req.id, false)
          }
          throw error
        }
        deps.emit({ v: 1, op: 'queued', id: req.id, token: req.token })
        if (createdHere) {
          deps.replicas.setSuppressEmit(req.id, false)
        }
        if (req.now && itemId !== null) {
          try {
            await deps.port.request('sessions.sendNow', { sessionId, itemId })
          } catch (sendNowError) {
            if (!deps.isShuttingDown()) {
              deps.emit({
                v: 1,
                op: 'error',
                id: req.id,
                error: toSafeErrorCode(sendNowError, 'sendnow_failed'),
              })
            }
          }
        }
        return
      }
      case 'unqueue': {
        const sessionId = deps.replicas.sessionIdOf(req.id)
        if (!sessionId) throw new PreviewError('session_not_started')
        await deps.port.request('sessions.unqueue', { sessionId, itemId: req.entry })
        deps.emit({ v: 1, op: 'removed', id: req.id, entry: req.entry })
        return
      }
      case 'sendnow': {
        const sessionId = deps.replicas.sessionIdOf(req.id)
        if (!sessionId) throw new PreviewError('session_not_started')
        await deps.port.request('sessions.sendNow', { sessionId, itemId: req.entry })
        return
      }
      case 'resume': {
        const sessionId = deps.replicas.sessionIdOf(req.id)
        if (!sessionId) throw new PreviewError('session_not_started')
        await deps.port.request('sessions.resumeQueue', { sessionId })
        return
      }
      case 'requests': {
        const sessionId = deps.replicas.sessionIdOf(req.id)
        if (!sessionId) throw new PreviewError('session_not_started')
        const page = requestsPage(await deps.port.request('sessions.modelRequests', { sessionId }))
        deps.emit({ ...req, page })
        return
      }
      case 'watch':
        await deps.replicas.watch(req.id)
        return
      case 'page':
        await deps.replicas.loadOlderPage(req.id)
        return
      case 'cancel': {
        const sessionId = deps.replicas.sessionIdOf(req.id)
        if (!sessionId) throw new PreviewError('session_not_started')
        await deps.port.request('sessions.cancel', { sessionId })
        return
      }
      case 'choose':
        await deps.replicas.respondPermission(req.id, req.entry, req)
        return
      case 'permission':
        await deps.replicas.respondPermission(req.id, req.entry, req.allow)
        return
    }
  }

  const enqueueForId = (req: QueuedRequest): void => {
    const prev = idQueues.get(req.id) ?? Promise.resolve()
    const next = prev
      .then(() => handleRequest(req))
      .catch((error: unknown) => {
        if (!deps.isShuttingDown()) {
          // A read failure must never be treated as a failed prompt or queue edit.
          if (req.op === 'requests') {
            deps.emit({
              ...req,
              page: null,
              error: toSafeErrorCode(error, OP_FALLBACK_ERROR.requests),
            })
            return
          }
          deps.emit({
            v: 1,
            op: 'error',
            id: req.id,
            error: toSafeErrorCode(error, OP_FALLBACK_ERROR[req.op]),
            ...(req.op === 'queue' ? { token: req.token } : {}),
            ...(req.op === 'unqueue' ||
            ((req.op === 'permission' || req.op === 'choose') &&
              deps.replicas.hasPermissionEntry(req.id, req.entry))
              ? { entry: req.entry }
              : {}),
          })
        }
      })
      .finally(() => {
        if (idQueues.get(req.id) === next) {
          idQueues.delete(req.id)
        }
      })
    idQueues.set(req.id, next)
  }

  const processLine = (rawLine: string): void => {
    if (deps.isShuttingDown()) return
    const trimmed = rawLine.trim()
    if (trimmed.length === 0) return
    const parsed = parseAdapterRequest(trimmed)
    if (!parsed.ok) {
      if (isSideOp(parsed.op)) {
        if (parsed.id !== undefined && parsed.token !== undefined) {
          deps.emit({ v: 1, op: 'sideack', id: parsed.id, token: parsed.token, ok: false })
        } else {
          process.stderr.write('Invalid side question key.\n')
        }
        return
      }
      if (parsed.op === 'workingdiff') {
        if (parsed.id !== undefined && parsed.token !== undefined) {
          deps.emit({
            v: 1,
            op: 'workingdiff',
            id: parsed.id,
            token: parsed.token,
            result: { kind: 'failed' },
          })
        } else {
          process.stderr.write('Invalid working diff key.\n')
        }
        return
      }
      if (parsed.op === 'records') {
        // Malformed reads must not be routed through draft or queue recovery. Never
        // manufacture an id or a token when the input cannot be correlated.
        if (parsed.id !== undefined && parsed.token !== undefined) {
          deps.emit({ v: 1, op: 'records', id: parsed.id, token: parsed.token, ...NO_RECORDS })
        } else {
          process.stderr.write('Invalid request record key.\n')
        }
        return
      }
      if (parsed.op === 'context' && parsed.id !== undefined) {
        deps.emit({ v: 1, op: 'context', id: parsed.id, failed: true })
        return
      }
      deps.emit({
        v: 1,
        op: 'error',
        ...(parsed.id !== undefined ? { id: parsed.id } : {}),
        error: parsed.error,
        ...(parsed.token !== undefined ? { token: parsed.token } : {}),
        ...(parsed.entry !== undefined ? { entry: parsed.entry } : {}),
      })
      return
    }
    const request = parsed.request
    switch (request.op) {
      case 'workingdiff': {
        const { id, op, token } = request
        const read = deps.replicas
          .readWorkingDiff(request, deps.isShuttingDown)
          .catch(() => ({ kind: 'failed' as const }))
          .then((result) => {
            if (result && !deps.isShuttingDown()) deps.emit({ v: 1, op, id, token, result })
          })
          .finally(() => parallelOperations.delete(read))
        parallelOperations.add(read)
        return
      }
      case 'sideask':
      case 'sidestop':
      case 'sideclear':
      case 'sideunqueue': {
        const { id, token } = request
        const action = deps.replicas
          .sideCommand(request, deps.isShuttingDown)
          .then((ok) => {
            if (ok !== null && !deps.isShuttingDown()) {
              deps.emit({ v: 1, op: 'sideack', id, token, ok })
            }
          })
          .finally(() => parallelOperations.delete(action))
        parallelOperations.add(action)
        return
      }
    }
    if (request.op === 'context' || request.op === 'records') {
      // Respect operations already queued for this session, but a read-only report must
      // never block subsequent prompts, queue/permission actions or cancellation.
      const read = async (): Promise<void> => {
        if (deps.isShuttingDown()) return
        if (request.op === 'records') {
          const result = await deps.replicas.readRecords(request, deps.isShuttingDown)
          if (result && !deps.isShuttingDown()) {
            deps.emit({ v: 1, op: 'records', id: request.id, token: request.token, ...result })
          }
          return
        }
        const status = await deps.replicas.readContext(request.id)
        if (status !== 'ignored' && !deps.isShuttingDown()) {
          deps.emit({ ...request, failed: status === 'failed' })
        }
      }
      const prior = idQueues.get(request.id)
      void (prior ? prior.then(read) : read())
      return
    }
    enqueueForId(request)
  }

  return {
    processLine,
    drain: async () => {
      await Promise.all([...idQueues.values(), ...parallelOperations])
    },
  }
}

export async function startPreviewTestHost(): Promise<void> {
  delete process.env.KETTU_LOG_DIR
  delete process.env.KETTU_LOG_ECHO
  openProcessLogFromEnv('preview-test-host')

  let stdoutClosed = false
  let lastWrite = Promise.resolve()

  process.stdout.on('error', () => {
    stdoutClosed = true
  })

  const emit = (response: AdapterResponse): void => {
    if (
      stdoutClosed ||
      (shuttingDown &&
        (response.op === 'context' ||
          response.op === 'records' ||
          response.op === 'workingdiff' ||
          response.op === 'thread' ||
          response.op === 'side' ||
          response.op === 'sideack'))
    )
      return
    const frame = encodeAdapterResponse(response)
    lastWrite = lastWrite.then(
      () =>
        new Promise<void>((resolve) => {
          if (stdoutClosed) {
            resolve()
            return
          }
          process.stdout.write(frame, 'utf8', (err) => {
            if (err) stdoutClosed = true
            resolve()
          })
        }),
    )
  }

  let rl: ReturnType<typeof createInterface> | null = null
  let working: WorkingProject | null = null
  let testHost: TestHost | null = null
  let adapterPort: AdapterPort | null = null
  let replicas: ReplicaManager | null = null
  let processor: ReturnType<typeof createRequestProcessor> | null = null
  let shuttingDown: Promise<void> | null = null

  const shutdown = (requestedExitCode = 0): Promise<void> => {
    if (shuttingDown) return shuttingDown
    shuttingDown = (async () => {
      rl?.close()
      rl = null
      process.stdin.pause()

      let cleanupFailed = false
      if (processor) {
        await processor.drain()
      }

      if (replicas) {
        try {
          await replicas.close()
        } catch {
          cleanupFailed = true
        }
      }

      adapterPort?.disconnect()

      if (testHost) {
        try {
          await testHost.stop()
        } catch {
          cleanupFailed = true
        }
      }

      if (working) {
        try {
          await disposeWorkingProject(working)
        } catch {
          cleanupFailed = true
        }
      }

      if (cleanupFailed) {
        emit({ v: 1, op: 'error', error: 'cleanup_failed' })
      }
      await lastWrite
      const finalExitCode = requestedExitCode !== 0 ? requestedExitCode : cleanupFailed ? 1 : 0
      process.exit(finalExitCode)
    })()
    return shuttingDown
  }

  for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK'] as const) {
    process.on(sig, () => {
      void shutdown(0)
    })
  }

  try {
    working = await createWorkingProject()
    const delayScale = process.env.FAKE_AGENT_DELAY_SCALE ?? '1'
    testHost = await startTestHost({
      userDataPath: working.dir,
      agentEnv: { FAKE_AGENT_DELAY_SCALE: delayScale },
    })
    if (testHost.project !== working.project) throw new PreviewError('host_start_failed')

    let managerRef: ReplicaManager | null = null
    let requestedPlan = false
    adapterPort = new AdapterPort((event) => {
      if (event.type === 'session.patches') {
        managerRef?.receivePatchBatch(event.batch)
      } else if (event.type === 'agent.status') {
        const { status } = event
        managerRef?.receiveAgentStatus(status)
        // Turn events include only the global windows. Read the isolated agent's complete
        // report once its subscription is known, never once per session or stream frame.
        if (
          !requestedPlan &&
          !shuttingDown &&
          status.id === 'fake-agent' &&
          status.account?.kind === 'account'
        ) {
          requestedPlan = true
          void adapterPort?.request('agents.refreshLimits', { agentId: status.id }).catch(() => {
            if (!shuttingDown) process.stderr.write('Preview plan report unavailable.\n')
          })
        }
      }
    })
    replicas = new ReplicaManager({
      port: adapterPort,
      projectPath: testHost.project,
      working,
      emit,
    })
    managerRef = replicas
    testHost.host.connect(adapterPort, null)
    // Seed the display once without blocking ready. A status event is authoritative if it
    // races the initial read. A failed optional read leaves the plan absent until an event.
    void adapterPort.request('agents.list', undefined).then(
      (agents) => {
        const agent = agents.find((item) => item.id === 'fake-agent')
        if (agent) managerRef?.receiveAgentStatus(agent, true)
      },
      () => {
        if (!shuttingDown) process.stderr.write('Preview plan status unavailable.\n')
      },
    )
    processor = createRequestProcessor({
      port: adapterPort,
      replicas,
      projectPath: testHost.project,
      emit,
      isShuttingDown: () => shuttingDown !== null,
    })
  } catch (error) {
    emit({ v: 1, op: 'error', error: toSafeErrorCode(error, 'host_start_failed') })
    await shutdown(1)
    return
  }

  emit({ v: 1, op: 'ready' })

  process.stdin.setEncoding('utf8')
  rl = createInterface({
    input: process.stdin,
    crlfDelay: Infinity,
  })
  rl.on('line', processor.processLine)
  rl.on('close', () => {
    void shutdown(0)
  })
}
