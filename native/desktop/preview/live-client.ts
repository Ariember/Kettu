import { realpath, stat } from 'node:fs/promises'
import type { HostEvent, Project, SessionSummary } from '@shared/agent-host'
import { LiveAgents } from './live-agents'
import {
  liveProject,
  liveSummary,
  parseLiveRequest,
  type LiveRequest,
  type LiveResponse,
} from './live-protocol'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import { ReplicaManager, type HostRequester } from './replica'
import { LiveServices, type DesktopRuntime } from './live-services'

export { LiveAgents }
export { AccountService } from './live-account'
export { FilesService } from './live-files'
export { GitService } from './live-git'
export { LiveSettings } from './live-settings'
export { TerminalService } from './live-terminal'
export { UsageService } from './live-usage'

const fallback: Record<LiveRequest['op'], SafeErrorCode> = {
  service: 'request_failed',
  addproject: 'project_add_failed',
  checkagent: 'agent_check_failed',
  create: 'create_failed',
  open: 'watch_failed',
  detach: 'cleanup_failed',
  retry: 'retry_failed',
  prompt: 'prompt_failed',
  choose: 'permission_failed',
  cancel: 'cancel_failed',
  page: 'page_failed',
  queue: 'queue_failed',
  unqueue: 'unqueue_failed',
  sendnow: 'sendnow_failed',
  resume: 'resume_failed',
}

function listed(s: SessionSummary): boolean {
  return (
    s.origin === 'user' && !s.prepared && !s.archivedAt && !s.scratch && s.agentId !== 'fake-agent'
  )
}

// A desktop row never changes host identity in this connection. Only visible rows
// hold a replica. Each new subscription gets its own epoch, even for the same row.
export class LiveClient {
  private readonly drafts = new Map<number, LiveAgents>()
  private readonly replicas: ReplicaManager
  private readonly services: LiveServices
  private readonly projects = new Map<string, Project>()
  private readonly sessions = new Set<string>()
  private readonly bindings = new Map<number, string>()
  private readonly epochs = new Map<number, number>()
  private readonly pending = new Map<number, Promise<void>>()
  private closing = false

  constructor(
    private readonly port: HostRequester,
    private readonly emit: (frame: LiveResponse) => void,
    runtime?: DesktopRuntime,
  ) {
    this.services = new LiveServices(
      {
        port,
        listed: (session) => this.sessions.has(session),
        project: (path) => {
          if (typeof path !== 'string') throw new PreviewError('invalid_path')
          return this.project(path)
        },
        session: (id) => {
          const key = this.bindings.get(id)
          if (!key) throw new PreviewError('session_not_started')
          return key
        },
      },
      emit,
      runtime,
    )
    this.replicas = new ReplicaManager({
      port,
      projectPath: null,
      live: true,
      emit: (frame) => {
        if (this.closing || (frame.op !== 'thread' && frame.op !== 'error')) return
        const id = frame.id
        if (id === undefined) return
        const epoch = this.epochs.get(id)
        if (epoch === undefined) return
        if (frame.op === 'thread') this.emit({ ...frame, epoch })
        else this.emit({ v: 1, op: 'failure', action: 'snapshot', id, error: frame.error, epoch })
      },
    })
  }

  async start(): Promise<void> {
    const [projects, sessions, agents] = await Promise.all([
      this.port.request('projects.list', undefined),
      this.port.request('sessions.list', { excludeArchived: true }),
      new LiveAgents(this.port).list(),
    ])
    for (const project of projects) {
      if (!project.archivedAt) this.projects.set(project.path, project)
    }
    const visible = sessions.filter(listed)
    for (const session of visible) this.sessions.add(session.id)
    this.emit({
      v: 1,
      op: 'catalog',
      projects: [...this.projects.values()].map(liveProject),
      sessions: visible.map(liveSummary),
      agents,
    })
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    this.services.receive(event)
    if (event.type === 'session.patches') this.replicas.receivePatchBatch(event.batch)
    if (event.type === 'session.summary' && this.sessions.has(event.summary.id)) {
      // A new session is indexed only by its create response. This avoids a
      // duplicate row when the first summary beats the RPC response.
      if (listed(event.summary))
        this.emit({ v: 1, op: 'summary', session: liveSummary(event.summary) })
    }
  }

  processLine(line: string): void {
    if (this.closing) return
    let req: LiveRequest
    try {
      req = parseLiveRequest(line)
    } catch (error) {
      this.emit({ v: 1, op: 'error', error: toSafeErrorCode(error, 'invalid_request') })
      return
    }

    // Services have independent queues. A slow diff cannot hold up the terminal or Stop.
    if (req.op === 'service') {
      this.services.process(req)
      return
    }
    // Waiting for a model list or a snapshot must not block another row's Stop.
    const prior = this.pending.get(req.id) ?? Promise.resolve()
    const task = prior
      .then(() => this.dispatch(req))
      .catch((error: unknown) => {
        if (this.closing) return
        this.emit({
          v: 1,
          op: 'failure',
          id: req.id,
          action: req.op,
          error: toSafeErrorCode(error, fallback[req.op]),
          ...('epoch' in req ? { epoch: req.epoch } : {}),
          ...('token' in req ? { token: req.token } : {}),
          ...('entry' in req ? { entry: req.entry } : {}),
        })
      })
      .finally(() => {
        if (this.pending.get(req.id) === task) this.pending.delete(req.id)
      })
    this.pending.set(req.id, task)
  }

  private project(path: string): string {
    const project = this.projects.get(path)
    if (!project || project.missing) throw new PreviewError('project_unavailable')
    return project.path
  }

  private async open(id: number, epoch: number, session: string): Promise<void> {
    if (!this.sessions.has(session)) throw new PreviewError('not_found')
    if (this.bindings.get(id) !== session) {
      if (this.bindings.has(id) || [...this.bindings.values()].includes(session))
        throw new PreviewError('invalid_session_id')
      this.bindings.set(id, session)
    }
    if (this.replicas.hasSession(id)) await this.replicas.detach(id)
    this.epochs.set(id, epoch)
    try {
      await this.replicas.attachNewSession(id, session, { suppressInitialEmit: true })
      this.replicas.setSuppressEmit(id, false)
    } catch (error) {
      this.epochs.delete(id)
      await this.replicas.detach(id)
      throw error
    }
  }

  private async dispatch(req: Exclude<LiveRequest, { op: 'service' }>): Promise<void> {
    if (this.closing) return
    const { id } = req
    switch (req.op) {
      case 'addproject': {
        const path = await realpath(req.path)
        if (!(await stat(path)).isDirectory()) throw new PreviewError('invalid_path')
        const project = await this.port.request('projects.add', { path })
        this.projects.set(project.path, project)
        this.emit({ v: 1, op: 'project', id, project: liveProject(project) })
        return
      }
      case 'checkagent': {
        if (this.bindings.has(id)) throw new PreviewError('invalid_session_id')
        const draft = new LiveAgents(this.port)
        this.drafts.set(id, draft)
        const agent = await draft.check(req.agent, this.project(req.project))
        this.emit({ v: 1, op: 'agent', id, token: req.token, agent })
        return
      }
      case 'create': {
        if (this.bindings.has(id)) throw new PreviewError('invalid_session_id')
        const draft = this.drafts.get(id)
        if (!draft) throw new PreviewError('agent_unavailable')
        const options = draft.createParams(
          req.agent,
          this.project(req.project),
          req.model,
          req.mode,
        )
        const session = await this.port.request('sessions.create', {
          ...options,
          prompt: [{ type: 'text', text: req.text }],
        })
        this.sessions.add(session.id)
        this.drafts.delete(id)
        this.emit({ v: 1, op: 'created', id, session: liveSummary(session) })
        // Creation accepted the prompt. A failed subscription can only be
        // recovered by opening this session, never by repeating the prompt.
        try {
          await this.open(id, req.epoch, session.id)
        } catch (error) {
          this.emit({
            v: 1,
            op: 'failure',
            action: 'open',
            id,
            epoch: req.epoch,
            error: toSafeErrorCode(error, 'watch_failed'),
          })
        }
        return
      }
      case 'open':
        return this.open(id, req.epoch, req.session)
      case 'retry':
        if (this.epochs.get(id) !== req.epoch || !this.replicas.canRetry(id))
          throw new PreviewError('retry_failed')
        return this.port.request('sessions.retry', { sessionId: this.bindings.get(id)! })
      case 'detach':
        if (this.epochs.get(id) === req.epoch) {
          this.epochs.delete(id)
          await this.replicas.detach(id)
        }
        return
    }

    const sessionId = this.replicas.sessionIdOf(id)
    if (!sessionId || !this.epochs.has(id)) throw new PreviewError('session_not_started')
    switch (req.op) {
      case 'prompt':
        await this.port.request('sessions.prompt', {
          sessionId,
          content: [{ type: 'text', text: req.text }],
        })
        this.emit({ v: 1, op: 'accepted', id })
        return
      case 'choose':
        return this.replicas.respondPermission(id, req.entry, req)
      case 'cancel':
        return this.port.request('sessions.cancel', { sessionId })
      case 'page':
        return this.replicas.loadOlderPage(id)
      case 'queue': {
        const { itemId } = await this.port.request('sessions.queue', {
          sessionId,
          content: [{ type: 'text', text: req.text }],
        })
        this.emit({ v: 1, op: 'queued', id, token: req.token })
        if (req.now && itemId !== null) {
          try {
            await this.port.request('sessions.sendNow', { sessionId, itemId })
          } catch (error) {
            this.emit({
              v: 1,
              op: 'failure',
              id,
              action: 'sendnow',
              error: toSafeErrorCode(error, 'sendnow_failed'),
            })
          }
        }
        return
      }
      case 'unqueue':
        await this.port.request('sessions.unqueue', { sessionId, itemId: req.entry })
        this.emit({ v: 1, op: 'removed', id, entry: req.entry })
        return
      case 'sendnow':
        return this.port.request('sessions.sendNow', { sessionId, itemId: req.entry })
      case 'resume':
        return this.port.request('sessions.resumeQueue', { sessionId })
    }
  }

  async drain(): Promise<void> {
    await Promise.all([...this.pending.values(), this.services.drain()])
  }

  async close(): Promise<void> {
    this.closing = true
    try {
      await Promise.all([...this.pending.values(), this.services.close()])
    } finally {
      await this.replicas.close()
    }
  }
}
