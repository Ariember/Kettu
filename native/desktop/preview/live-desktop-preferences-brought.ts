// Brought sign-ins metadata (`state/brought-sign-ins.json`), listing sites previously brought
// from another browser and letting a desktop client without an embedded browser remove records.
// Holds no cookie values; cookie material never crosses the preview wire.
import { lstat, readFile } from 'node:fs/promises'
import { isAbsolute, join } from 'node:path'
import { writeFileAtomic } from '../../../src/host-services/json-file'
import { checkStore } from './live-account'
import { PreviewError } from './protocol'

export type SignInBrowserId = 'chrome' | 'edge' | 'brave' | 'arc' | 'firefox' | 'safari'

export const SIGN_IN_BROWSERS: readonly SignInBrowserId[] = [
  'chrome',
  'edge',
  'brave',
  'arc',
  'firefox',
  'safari',
]

export interface BroughtSite {
  site: string
  browser: SignInBrowserId
  profile: string
  at: number
}

function isSignInBrowserId(value: unknown): value is SignInBrowserId {
  return typeof value === 'string' && (SIGN_IN_BROWSERS as readonly string[]).includes(value)
}

const MAX_BROUGHT = 2_000
const MAX_NAME = 200
const MAX_SITE = 255
const MAX_FILE_BYTES = 512 * 1024

function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
}

function validSite(site: unknown): site is string {
  if (typeof site !== 'string' || site.length === 0 || site.length > MAX_SITE) return false
  if (/[\p{Cc}\s/\\:?#@]/u.test(site)) return false
  if (site !== site.toLowerCase()) return false
  if (site.startsWith('.') || site.endsWith('.') || site.includes('..')) return false
  return site.includes('.')
}

function newestFirst(sites: BroughtSite[]): BroughtSite[] {
  return sites.sort((a, b) => b.at - a.at || a.site.localeCompare(b.site)).slice(0, MAX_BROUGHT)
}

function parseBroughtFile(raw: unknown): BroughtSite[] {
  if (
    !isRecord(raw) ||
    raw.version !== 1 ||
    !Array.isArray(raw.sites) ||
    Object.keys(raw).some((key) => key !== 'version' && key !== 'sites')
  ) {
    throw new PreviewError('request_failed')
  }
  const bySite = new Map<string, BroughtSite>()
  for (const item of raw.sites) {
    if (!isRecord(item)) throw new PreviewError('request_failed')
    const { site, browser, profile, at } = item
    if (!validSite(site)) throw new PreviewError('request_failed')
    if (!isSignInBrowserId(browser)) throw new PreviewError('request_failed')
    if (typeof profile !== 'string' || profile.length > MAX_NAME || /[\p{Cc}]/u.test(profile)) {
      throw new PreviewError('request_failed')
    }
    if (typeof at !== 'number' || !Number.isFinite(at) || at < 0) {
      throw new PreviewError('request_failed')
    }
    const known = bySite.get(site)
    if (!known || known.at < at) {
      bySite.set(site, { site, browser, profile, at })
    }
  }
  return newestFirst([...bySite.values()])
}

export class BroughtSites {
  private rows: BroughtSite[] = []
  private revision = 0
  private readonly file: string

  constructor(profile: string) {
    this.file = join(profile, 'state', 'brought-sign-ins.json')
  }

  private async load(): Promise<BroughtSite[]> {
    if (!isAbsolute(this.file)) throw new PreviewError('operation_restricted')
    await checkStore(this.file)
    try {
      const stat = await lstat(this.file)
      if (stat.size > MAX_FILE_BYTES) throw new PreviewError('request_failed')
      return parseBroughtFile(JSON.parse(await readFile(this.file, 'utf8')))
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return []
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  async handle(data: Record<string, unknown>) {
    const remove = data.action === 'removeBroughtSite'
    const keys = remove ? ['action', 'revision', 'site'] : ['action']
    if (Object.keys(data).some((key) => !keys.includes(key))) {
      throw new PreviewError('unexpected_field')
    }
    const current = await this.load()
    let removed: string | undefined
    if (remove) {
      const site = data.site
      if (!validSite(site)) throw new PreviewError('invalid_request')
      if (data.revision !== this.revision) throw new PreviewError('operation_restricted')
      const known = this.rows.some((entry) => entry.site === site)
      if (!known) throw new PreviewError('not_found')
      const remaining = current.filter((entry) => entry.site !== site)
      if (remaining.length === current.length) throw new PreviewError('operation_restricted')
      await checkStore(this.file)
      await writeFileAtomic(
        this.file,
        JSON.stringify({ version: 1, sites: remaining }) + '\n',
        0o600,
      )
      removed = site
      this.rows = remaining
    } else {
      this.rows = current
    }
    return {
      revision: ++this.revision,
      ...(removed !== undefined ? { removed } : {}),
      sites: this.rows.map(({ site, browser, profile, at }) => ({
        site,
        browser,
        profile,
        at,
      })),
    }
  }
}
