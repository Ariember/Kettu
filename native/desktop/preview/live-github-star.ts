// Settings > About operates on one repository through the local agent host.
// The UI cannot supply repository names, commands, paths or GitHub credentials.
import type { GitHubStarState } from '@shared/agent-host'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

type State = Pick<GitHubStarState, 'gh' | 'starred'> & { revision: number }

export class RepositoryStar {
  private state?: State
  private revision = 0
  private watched = false
  private closed = false

  constructor(private readonly ctx: ServiceContext) {}

  close() {
    this.closed = true
    this.state = undefined
  }

  private project(value: Pick<GitHubStarState, 'gh' | 'starred'>) {
    if (this.closed) throw new PreviewError('operation_restricted')
    if ((value.gh !== null && typeof value.gh !== 'boolean') || typeof value.starred !== 'boolean')
      throw new PreviewError('request_failed')
    const { gh, starred } = value
    if (this.state?.gh === gh && this.state.starred === starred) return this.state
    return (this.state = { gh, starred, revision: ++this.revision })
  }

  changed(value: GitHubStarState) {
    if (!this.watched || this.closed) return
    this.ctx.emit(0, { event: 'repositoryStar', ...this.project(value) })
  }

  private latest() {
    return this.state
  }

  private async read() {
    const revision = this.revision
    this.watched = true
    const state = await this.ctx.port.request('star.state', undefined)
    // The asynchronous gh probe can finish before the initial read returns.
    if (this.state && this.revision !== revision) return this.state
    return this.project(state)
  }

  async handle(data: Record<string, unknown>) {
    if (this.closed) throw new PreviewError('operation_restricted')
    const op = data.operation
    if (op !== 'status' && op !== 'add' && op !== 'opened')
      throw new PreviewError('invalid_request')
    const keys = ['action', 'operation', ...(op === 'status' ? [] : ['revision', 'confirmed'])]
    if (Object.keys(data).some((key) => !keys.includes(key)))
      throw new PreviewError('unexpected_field')
    if (op === 'status') return this.read()
    const prior = this.state
    if (!prior || data.confirmed !== true || data.revision !== prior.revision || prior.starred)
      throw new PreviewError('operation_restricted')
    if (op === 'opened') {
      if (prior.gh === true) throw new PreviewError('operation_restricted')
      await this.ctx.port.request('star.opened', undefined)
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
    return { ...this.project({ gh: added, starred: added }), browser: !added }
  }
}
