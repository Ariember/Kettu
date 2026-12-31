import { harnessOf, isAgentId } from '@shared/agents'
import type { MemoryImportScan, MemoryImportSource } from '@shared/memory'
import { PreviewError } from './protocol'

export const BUILTIN_MEMORY_BACKEND_ID = 'builtin' as const
export const BUILTIN_MEMORY_CAPABILITIES = {
  semanticSearch: false,
  write: true,
  update: true,
  delete: true,
} as const
export const MEMORY_LIMITS = {
  maxQueryChars: 200,
  maxListLimit: 100,
} as const

export function isValidExternalMemoryUrl(url: unknown): url is string {
  if (typeof url !== 'string' || url.length === 0 || url.length > 2048) return false
  if (/[\p{Cc}\ud800-\udfff]/u.test(url)) return false
  try {
    const parsed = new URL(url)
    if (parsed.username || parsed.password) return false
    return parsed.protocol === 'https:' || parsed.protocol === 'http:'
  } catch {
    return false
  }
}

/** Keep host entry keys private. The UI only receives indices tied to one specific scan. */
export function importSelection(scan: MemoryImportScan, authorize: (path: string) => string) {
  const sources: Array<Pick<MemoryImportSource, 'agentId' | 'project'>> = []
  const entries: Array<{ key: string; aboutUser: boolean }> = []
  const groups = []
  if (!Array.isArray(scan?.sources)) throw new PreviewError('request_failed')
  for (const source of scan.sources) {
    if (!isAgentId(source.agentId) || harnessOf(source.agentId) === 'fake-agent') continue
    let project: string
    try {
      project = authorize(source.project)
    } catch {
      continue
    }
    if (!Array.isArray(source.entries) || !source.entries.length) continue
    const items = []
    for (const entry of source.entries) {
      if (typeof entry.key !== 'string' || !entry.key || typeof entry.title !== 'string') {
        throw new PreviewError('request_failed')
      }
      const index = entries.length
      const aboutUser = entry.aboutUser === true
      entries.push({ key: entry.key, aboutUser })
      if (aboutUser) {
        items.push({
          index,
          title: entry.title.replace(/\s+/g, ' ').slice(0, 200),
          description:
            typeof entry.description === 'string'
              ? entry.description.replace(/\s+/g, ' ').slice(0, 500)
              : '',
        })
      }
    }
    sources.push({ agentId: source.agentId, project })
    groups.push({
      agent: source.agentName.slice(0, 120),
      project: source.projectName.slice(0, 200),
      count: source.entries.length,
      items,
    })
  }
  return {
    sources,
    entries,
    groups,
    fingerprint: JSON.stringify([sources, entries, groups]),
  }
}

export function authorizeImport(selection: ReturnType<typeof importSelection>, global: number[]) {
  const count = selection.entries.length
  if (!count || new Set(global).size !== global.length) throw new PreviewError('invalid_request')
  const keys = global.map((index) => {
    const entry = selection.entries[index]
    if (!entry?.aboutUser) throw new PreviewError('operation_restricted')
    return entry.key
  })
  return { sources: selection.sources, global: keys }
}
