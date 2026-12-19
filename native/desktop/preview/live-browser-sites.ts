// Agent browser permissions are project-scoped, independent of the system link opener.
// A desktop client without an embedded browser can still revoke existing grants.
import { lstat, readFile } from 'node:fs/promises'
import { isAbsolute, join, win32 } from 'node:path'
import { originLabel } from '@shared/browser'
import { writeFileAtomic } from '../../../src/host-services/json-file'
import { checkStore } from './live-account'
import { PreviewError } from './protocol'

type Grants = Record<string, string[]>
type Site = { origin: string; projects: string[] }

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
}

function validOrigin(origin: unknown): origin is string {
  if (typeof origin !== 'string' || origin.length > 2048) return false
  const parsed = URL.parse(origin)
  return (
    !!parsed &&
    (parsed.protocol === 'https:' || parsed.protocol === 'http:') &&
    parsed.origin === origin
  )
}

function parseGrants(value: unknown): Grants {
  // Do not overwrite an unfamiliar file or silently discard a malformed grant.
  if (
    !record(value) ||
    value.version !== 1 ||
    !record(value.projects) ||
    Object.keys(value).some((key) => key !== 'version' && key !== 'projects')
  )
    throw new PreviewError('request_failed')
  const grants: Grants = Object.create(null)
  for (const [project, origins] of Object.entries(value.projects)) {
    if (
      !isAbsolute(project) ||
      /\p{Cc}/u.test(project) ||
      project.length > 4096 ||
      !Array.isArray(origins) ||
      !origins.every(validOrigin)
    )
      throw new PreviewError('request_failed')
    grants[project] = [...new Set(origins)]
  }
  return grants
}

function groupByOrigin(grants: Grants): Site[] {
  const projectsByOrigin = new Map<string, string[]>()
  for (const [project, origins] of Object.entries(grants).sort(([a], [b]) => a.localeCompare(b))) {
    for (const origin of origins) {
      const projects = projectsByOrigin.get(origin) ?? []
      projects.push(project)
      projectsByOrigin.set(origin, projects)
    }
  }
  return [...projectsByOrigin].map(([origin, projects]) => ({ origin, projects }))
}

export class BrowserSites {
  private rows: Site[] = []
  private revision = 0
  private readonly file: string
  constructor(profile: string) {
    this.file = join(profile, 'state', 'browser-origins.json')
  }

  private async load(): Promise<Grants> {
    if (!isAbsolute(this.file)) throw new PreviewError('operation_restricted')
    await checkStore(this.file)
    try {
      const stat = await lstat(this.file)
      if (stat.size > 512 * 1024) throw new PreviewError('request_failed')
      return parseGrants(JSON.parse(await readFile(this.file, 'utf8')))
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return {}
      throw new PreviewError('request_failed')
    }
  }

  async handle(data: Record<string, unknown>) {
    const remove = data.action === 'removeBrowserSite'
    const keys = remove ? ['action', 'revision', 'index'] : ['action']
    if (Object.keys(data).some((key) => !keys.includes(key)))
      throw new PreviewError('unexpected_field')
    const grants = await this.load()
    let removed: string | undefined
    if (remove) {
      const index = data.index
      const row =
        typeof index === 'number' && Number.isSafeInteger(index) ? this.rows[index] : undefined
      if (!row || data.revision !== this.revision) throw new PreviewError('operation_restricted')
      const current = groupByOrigin(grants).find((site) => site.origin === row.origin)
      if (!current || JSON.stringify(current.projects) !== JSON.stringify(row.projects))
        throw new PreviewError('operation_restricted')
      for (const project of row.projects) {
        const kept = grants[project].filter((origin) => origin !== row.origin)
        if (kept.length) grants[project] = kept
        else delete grants[project]
      }
      await checkStore(this.file)
      await writeFileAtomic(
        this.file,
        JSON.stringify({ version: 1, projects: grants }) + '\n',
        0o600,
      )
      removed = originLabel(row.origin)
    }
    this.rows = groupByOrigin(grants)
    return {
      revision: ++this.revision,
      removed,
      sites: this.rows.map(({ origin, projects }) => ({
        name: originLabel(origin),
        projects: projects.map((project) => win32.basename(project) || project),
      })),
    }
  }
}
