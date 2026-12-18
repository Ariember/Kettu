import { randomUUID } from 'node:crypto'
import type { HostEvent, Project } from '@shared/agent-host'
import { liveProject, projectPath } from './live-protocol'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

type ListedProject = Project & { handle?: string }

function validPin(value: unknown): value is number | null {
  return value === null || (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0)
}

function activeProject(projects: Project[], path: string): Project | undefined {
  const matches = projects.filter((project) => project.path === path)
  return matches.length === 1 && matches[0]?.archivedAt == null ? matches[0] : undefined
}

// Only catalog, add and restore may register roots. A pin is host metadata, so a
// missing folder can still be pinned without granting access to its files.
export class ProjectDirectory {
  private readonly projects = new Map<string, ListedProject>()

  get(path: string): ListedProject | undefined {
    return this.projects.get(path)
  }

  track(project: Project): ListedProject {
    if (project.archivedAt != null || !project.path) throw new PreviewError('project_unavailable')
    if (project.pinnedAt !== undefined && !validPin(project.pinnedAt))
      throw new PreviewError('request_failed')
    const handle = project.pinnedAt === undefined ? undefined : randomUUID()
    const row = { ...project, handle }
    this.projects.set(row.path, row)
    return row
  }

  catalog(projects: Project[]) {
    const seen = new Set<string>()
    return projects.flatMap((project) => {
      if (seen.has(project.path)) throw new PreviewError('conflict')
      seen.add(project.path)
      return project.archivedAt == null ? [liveProject(this.track(project))] : []
    })
  }

  forPin(handle: string): ListedProject | undefined {
    for (const row of this.projects.values()) {
      if (row.handle === handle) return row
    }
  }
}

export class ProjectsService {
  // LiveServices serializes these requests. A newer host event may invalidate
  // an outstanding read, but can never confirm the write on its own.
  private reading?: { path: string; changed?: number | null; invalid?: boolean }

  constructor(private readonly ctx: ServiceContext) {}

  receive(event: HostEvent): void {
    if (event.type !== 'projects.changed' || !this.reading) return
    const current = activeProject(event.projects, this.reading.path)
    if (!current || !validPin(current.pinnedAt)) this.reading.invalid = true
    else this.reading.changed = current.pinnedAt
  }

  private async read(path: string) {
    this.reading = { path }
    try {
      const projects = await this.ctx.port.request('projects.list', undefined)
      const current = activeProject(projects, path)
      if (!current) throw new PreviewError('project_unavailable')
      if (!validPin(current.pinnedAt)) throw new PreviewError('request_failed')
      const { invalid, changed } = this.reading
      if (invalid || (changed !== undefined && changed !== current.pinnedAt))
        throw new PreviewError('conflict')
      return current.pinnedAt
    } finally {
      this.reading = undefined
    }
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (id !== 0 || !data || typeof data !== 'object' || Array.isArray(data))
      throw new PreviewError('invalid_request')
    const { action, handle, pinned } = data as Record<string, unknown>
    if (action !== 'pin') throw new PreviewError('unsupported_op')
    if (Object.keys(data).some((key) => !['action', 'handle', 'pinned'].includes(key)))
      throw new PreviewError('unexpected_field')
    if (typeof handle !== 'string' || !handle || handle.length > 64 || typeof pinned !== 'boolean')
      throw new PreviewError('invalid_request')
    const row = this.ctx.projectForPin(handle)
    if (!row) throw new PreviewError('project_unavailable')
    const path = projectPath(row.path)
    const before = await this.read(path)
    if (this.ctx.projectForPin(handle) !== row || before !== row.pinnedAt)
      throw new PreviewError('conflict')
    await this.ctx.port.request('projects.pin', { path, pinned })
    // projects.pin returns void, and projects.changed can precede a failed reply.
    const after = await this.read(path)
    if (this.ctx.projectForPin(handle) !== row || (after !== null) !== pinned)
      throw new PreviewError('conflict')
    row.pinnedAt = after
    return { action, project: liveProject(row) }
  }
}
