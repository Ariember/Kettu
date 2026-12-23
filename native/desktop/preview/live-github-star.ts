// Settings > About and prompt banners operate on one repository through the local agent host.
// The UI cannot supply repository names, commands, paths or GitHub credentials.
import type { GitHubStarState } from '@shared/agent-host'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

type State = Pick<GitHubStarState, 'gh' | 'starred'> & { revision: number }

export interface RepositoryStarPromptState extends State {
  card: boolean
  line: boolean
}

export class RepositoryStar {
  private state?: State
  private prompt: { card: boolean; line: boolean } = { card: false, line: false }
  private revision = 0
  private watched = false
  private promptWatched = false
  private closed = false

  constructor(private readonly ctx: ServiceContext) {}

  close() {
    this.closed = true
    this.watched = false
    this.promptWatched = false
    this.state = undefined
    this.prompt = { card: false, line: false }
  }

  private project(
    value: Pick<GitHubStarState, 'gh' | 'starred'> &
      Partial<Pick<GitHubStarState, 'card' | 'line'>>,
  ): {
    state: State
    promptChanged: boolean
  } {
    if (this.closed) throw new PreviewError('operation_restricted')
    if ((value.gh !== null && typeof value.gh !== 'boolean') || typeof value.starred !== 'boolean')
      throw new PreviewError('request_failed')
    const { gh, starred } = value
    const card = typeof value.card === 'boolean' ? value.card : this.prompt.card
    const line = typeof value.line === 'boolean' ? value.line : this.prompt.line
    const coreChanged = !this.state || this.state.gh !== gh || this.state.starred !== starred
    const promptFlagsChanged = card !== this.prompt.card || line !== this.prompt.line
    this.prompt = { card, line }
    if (coreChanged) {
      this.state = { gh, starred, revision: ++this.revision }
    }
    return { state: this.state!, promptChanged: coreChanged || promptFlagsChanged }
  }

  private promptPayload(state: State): RepositoryStarPromptState {
    return {
      ...state,
      card: this.prompt.card,
      line: this.prompt.line,
    }
  }

  changed(value: GitHubStarState) {
    if ((!this.watched && !this.promptWatched) || this.closed) return
    const prev = this.state
    const { state, promptChanged } = this.project(value)
    if (this.watched && (!prev || state.revision !== prev.revision)) {
      this.ctx.emit(0, { event: 'repositoryStar', ...state })
    }
    if (this.promptWatched && promptChanged) {
      this.ctx.emit(0, { event: 'repositoryStarPrompt', ...this.promptPayload(state) })
    }
  }

  private latest() {
    return this.state
  }

  private async read(includePrompt = false): Promise<State> {
    const revision = this.revision
    if (includePrompt) this.promptWatched = true
    else this.watched = true
    const state = await this.ctx.port.request('star.state', undefined)
    // The asynchronous gh probe can finish before the initial read returns.
    if (this.state && this.revision !== revision) return this.state
    return this.project(state).state
  }

  async handle(data: Record<string, unknown>) {
    if (this.closed) throw new PreviewError('operation_restricted')
    const op = data.operation
    if (op !== 'status' && op !== 'prompt' && op !== 'add' && op !== 'opened' && op !== 'dismiss')
      throw new PreviewError('invalid_request')
    const keys = [
      'action',
      'operation',
      ...(op === 'status' || op === 'prompt' || op === 'dismiss' ? [] : ['revision', 'confirmed']),
    ]
    if (Object.keys(data).some((key) => !keys.includes(key)))
      throw new PreviewError('unexpected_field')
    if (op === 'status') return this.read(false)
    if (op === 'prompt') {
      const state = await this.read(true)
      return this.promptPayload(state)
    }
    if (op === 'dismiss') {
      await this.ctx.port.request('star.dismiss', undefined)
      if (this.closed) throw new PreviewError('operation_restricted')
      this.prompt = { card: false, line: false }
      const current = this.state ?? { gh: null, starred: false, revision: ++this.revision }
      this.state = current
      const payload = this.promptPayload(current)
      if (this.promptWatched) {
        this.ctx.emit(0, { event: 'repositoryStarPrompt', ...payload })
      }
      return { dismissed: true, ...payload }
    }
    const prior = this.state
    if (!prior || data.confirmed !== true || data.revision !== prior.revision || prior.starred)
      throw new PreviewError('operation_restricted')
    if (op === 'opened') {
      if (prior.gh === true) throw new PreviewError('operation_restricted')
      await this.ctx.port.request('star.opened', undefined)
      this.prompt = { card: false, line: false }
      if (this.promptWatched && this.state) {
        this.ctx.emit(0, { event: 'repositoryStarPrompt', ...this.promptPayload(this.state) })
      }
      return { recorded: true }
    }
    if (prior.gh !== true || (await this.read()) !== prior || this.closed)
      throw new PreviewError('operation_restricted')
    this.state = undefined
    const added = await this.ctx.port.request('star.add', undefined)
    if (typeof added !== 'boolean' || this.closed) throw new PreviewError('request_failed')
    // A gh recheck or account change can race the CLI reply. Never overwrite
    // that newer snapshot, or open a browser after a successful recheck.
    const latest = this.latest()
    if (latest && latest.revision > prior.revision) {
      return { ...latest, browser: !added && !latest.starred && latest.gh !== true }
    }
    // gh may become unavailable after the user has confirmed. Only report a
    // successful star for a positive reply; otherwise the client opens GitHub.
    const next = this.project({
      gh: added,
      starred: added,
      ...(added ? { card: false, line: false } : {}),
    }).state
    if (this.promptWatched && added) {
      this.ctx.emit(0, { event: 'repositoryStarPrompt', ...this.promptPayload(next) })
    }
    return { ...next, browser: !added }
  }
}
