// First-visit prompts are local to a desktop profile. Only the digests of a
// normalized host (including its port) and site arrive here. Never put them in
// SettingsFile, which feeds settings tools, exports and cloud sync.
import { lstat } from 'node:fs/promises'
import { join } from 'node:path'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import { PreviewError } from './protocol'

const MAX_VISITS = 200
const MAX_FILE_BYTES = 40 * 1024

type Visit = { host: string; site: string }

function digest(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f0-9]{64}$/.test(value)
}

function visit(value: unknown): value is Visit {
  return (
    value !== null &&
    typeof value === 'object' &&
    Object.keys(value).length === 2 &&
    'host' in value &&
    digest(value.host) &&
    'site' in value &&
    digest(value.site)
  )
}

async function checkFile(path: string, reading: boolean): Promise<void> {
  const stat = await lstat(path).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error
  })
  if (stat && (!stat.isFile() || stat.nlink !== 1 || (reading && stat.size > MAX_FILE_BYTES))) {
    throw new PreviewError('request_failed')
  }
}

async function readVisits(file: string): Promise<Visit[]> {
  await checkFile(file, true)
  const read = await readJsonFile(file)
  if (read.kind === 'missing') return []
  if (
    read.kind !== 'ok' ||
    !Array.isArray(read.value) ||
    read.value.length > MAX_VISITS ||
    !read.value.every(visit) ||
    new Set(read.value.map((entry: Visit) => entry.host)).size !== read.value.length
  ) {
    throw new PreviewError('request_failed')
  }
  return read.value
}

// Runs in LiveSettings' serial queue, including loads, forgets and clears.
export async function siteVisits(profile: string, data: Record<string, unknown>): Promise<unknown> {
  const count = Object.keys(data).length
  const file = join(profile, 'browser-visits.json')
  if (count === 2 && data.op === 'load') return { visits: await readVisits(file) }
  let next: Visit[]
  if (count === 3 && data.op === 'opened' && visit(data.visit)) {
    const entry = data.visit
    next = (await readVisits(file)).filter((record) => record.host !== entry.host)
    next.push(entry)
    next = next.slice(-MAX_VISITS)
  } else if (count === 3 && data.op === 'forget' && digest(data.site)) {
    next = (await readVisits(file)).filter((record) => record.site !== data.site)
  } else if (count === 3 && data.op === 'clear' && data.confirm === true) {
    // Confirmed reset can repair a corrupt file without parsing its contents.
    next = []
  } else {
    throw new PreviewError('invalid_request')
  }
  await checkFile(file, false)
  await checkFile(file + '.tmp', false)
  await writeFileAtomic(file, JSON.stringify(next), 0o600)
  return { saved: true }
}
