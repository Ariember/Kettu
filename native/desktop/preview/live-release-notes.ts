// Installed-version notes, requested explicitly from Settings. No update
// package, installer, repository, URL or version is accepted from the UI.
import { stat } from 'node:fs/promises'
import { join } from 'node:path'
import { version as appVersion } from '../../../package.json'
import { type Locale } from '@shared/locale'
import { redactLogText, writeLog } from '@shared/log/process-log'
import {
  formatReleaseEyebrowDate,
  parseInlineMarkdown,
  parseReleaseNotes,
} from '@shared/release-notes-parser'
import { normalizeReleaseVersion, releaseApiUrl, releaseUrl } from '@shared/updates'
import { applyProxy } from '../../../src/agent-host/shell-env'
import { proxyFetch, type Fetch } from '../../../src/agent-host/proxy-fetch'
import {
  normalizeEtag,
  normalizePublishedAt,
  RELEASE_NOTES_CACHE_FILE,
  RELEASE_NOTES_MAX_BYTES,
  ReleaseNotesCache,
  type CachedReleaseNotesEntry,
} from '../../../src/host-services/release-notes-cache'
import { checkStore } from './live-account'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

const FRESH_MS = 15 * 60 * 1_000
const MAX_RESPONSE = 2 * 1024 * 1024
const MAX_CACHE = 24 * 1024 * 1024
const RATE_LIMIT_DEFAULT_MS = 60_000
const RATE_LIMIT_MAX_MS = 60 * 60 * 1000

function rateLimitUntil(response: Response): number {
  const now = Date.now()
  const retryAfter = Number(response.headers.get('retry-after') ?? Number.NaN) * 1000
  const reset =
    response.headers.get('x-ratelimit-remaining') === '0'
      ? Number(response.headers.get('x-ratelimit-reset') ?? Number.NaN) * 1000 - now
      : Number.NaN
  const wait = [retryAfter, reset].find((ms) => Number.isFinite(ms) && ms > 0)
  return now + Math.min(wait ?? RATE_LIMIT_DEFAULT_MS, RATE_LIMIT_MAX_MS)
}

function display(value: string | null) {
  if (!value) return null
  const text = parseInlineMarkdown(value)
    .map((part) => part.text)
    .join('')
  return (
    redactLogText(text)
      .replace(/[\p{Cf}\p{Cc}]/gu, ' ')
      .trim() || null
  )
}

function project(entry: CachedReleaseNotesEntry, locale: Locale, stale: boolean) {
  const notes = parseReleaseNotes(entry.body, locale)
  // Project only labels and bounded positive PR numbers. Even a valid
  // cached note cannot cause an arbitrary hyperlink to become actionable.
  const items = notes.items.map((item) => ({
    category: item.category,
    area: display(item.area),
    lead: display(item.lead),
    body: display(item.body) ?? '',
    prs: item.prs
      .map((pr) => pr.number)
      .filter((n) => Number.isSafeInteger(n) && n > 0 && n <= 0xffff_ffff),
  }))
  return {
    version: entry.version,
    stale,
    date: formatReleaseEyebrowDate(entry.publishedAt, locale),
    highlight: notes.highlight
      ? { title: display(notes.highlight.title), line: display(notes.highlight.line) }
      : null,
    intro: display(notes.intro),
    lines:
      notes.mode === 'markdown'
        ? notes.markdown
            .split('\n')
            .map((line) => display(line))
            .filter((s): s is string => !!s)
        : [],
    items,
  }
}

async function read(response: Response, version: string) {
  const invalid = new PreviewError('request_failed')
  if (
    !response.ok ||
    !response.body ||
    Number(response.headers.get('content-length')) > MAX_RESPONSE
  ) {
    await response.body?.cancel()
    throw invalid
  }
  const reader = response.body.getReader()
  const chunks: Uint8Array[] = []
  let size = 0
  while (true) {
    const { value, done } = await reader.read()
    if (done) break
    size += value.byteLength
    if (size > MAX_RESPONSE) {
      await reader.cancel()
      throw invalid
    }
    chunks.push(value)
  }
  const data: unknown = JSON.parse(Buffer.concat(chunks).toString('utf8'))
  if (
    !data ||
    typeof data !== 'object' ||
    !('tag_name' in data) ||
    data.tag_name !== 'v' + version ||
    !('body' in data) ||
    typeof data.body !== 'string' ||
    !data.body.trim() ||
    Buffer.byteLength(data.body) > RELEASE_NOTES_MAX_BYTES
  )
    throw invalid
  return {
    version,
    body: redactLogText(data.body),
    htmlUrl: releaseUrl(version),
    publishedAt: normalizePublishedAt('published_at' in data ? data.published_at : null),
    etag: normalizeEtag(response.headers.get('etag')),
    source: 'github' as const,
    updatedAt: Date.now(),
  }
}

export class InstalledReleaseNotes {
  private readonly file: string
  private readonly cache: ReleaseNotesCache
  private readonly fetch: Fetch
  private rateLimitedUntil = 0
  private controller?: AbortController
  private closed = false

  constructor(
    profile: string,
    settings: LiveSettings,
    private readonly version = appVersion,
    request?: Fetch,
  ) {
    this.file = join(profile, RELEASE_NOTES_CACHE_FILE)
    const warn = () => writeLog('warn', 'release-notes', 'cache_unavailable')
    this.cache = new ReleaseNotesCache(this.file, {
      log: { debug: () => {}, info: () => {}, warn, error: warn },
    })
    const platform =
      process.platform === 'win32' || process.platform === 'darwin' ? process.platform : 'linux'
    this.fetch =
      request ??
      proxyFetch(() => applyProxy(process.env, settings.snapshot().proxy, platform), platform)
  }

  close() {
    this.closed = true
    this.controller?.abort()
  }

  async handle(data: Record<string, unknown>, locale: Locale) {
    if (Object.keys(data).some((key) => key !== 'action' && key !== 'refresh'))
      throw new PreviewError('unexpected_field')
    if (data.refresh !== undefined && typeof data.refresh !== 'boolean')
      throw new PreviewError('invalid_request')
    const version = normalizeReleaseVersion(this.version)
    if (this.closed || !version) throw new PreviewError('operation_restricted')
    if (version === '0.0.0') return { version, development: true }
    this.controller?.abort()
    const controller = new AbortController()
    this.controller = controller
    const current = () => {
      if (this.closed || controller.signal.aborted) throw new PreviewError('conflict')
    }
    try {
      await checkStore(this.file)
      const file = await stat(this.file).catch((e: NodeJS.ErrnoException) => {
        if (e.code === 'ENOENT') return null
        throw e
      })
      if (file && file.size > MAX_CACHE) throw new PreviewError('operation_restricted')
      const cached = await this.cache.get(version)
      current()
      if (
        cached &&
        !data.refresh &&
        cached.updatedAt <= Date.now() &&
        Date.now() - cached.updatedAt < FRESH_MS
      )
        return project(cached, locale, false)
      const headers = new Headers({
        Accept: 'application/vnd.github+json',
        'User-Agent': 'Oinas/' + version,
      })
      if (cached?.etag && !data.refresh) headers.set('If-None-Match', cached.etag)
      let entry: CachedReleaseNotesEntry
      try {
        if (Date.now() < this.rateLimitedUntil) {
          throw new PreviewError('request_failed')
        }
        const response = await this.fetch(releaseApiUrl(version), {
          headers,
          signal: AbortSignal.any([controller.signal, AbortSignal.timeout(12_000)]),
          redirect: 'error',
          credentials: 'omit',
          referrerPolicy: 'no-referrer',
        })
        if (
          response.status === 429 ||
          (response.status === 403 &&
            (response.headers.get('x-ratelimit-remaining') === '0' ||
              response.headers.has('retry-after')))
        ) {
          this.rateLimitedUntil = rateLimitUntil(response)
        }
        if (response.status === 304 && cached && headers.has('If-None-Match'))
          entry = { ...cached, updatedAt: Date.now() }
        else entry = await read(response, version)
      } catch {
        current()
        if (cached) return project(cached, locale, true)
        throw new PreviewError('request_failed')
      }
      current()
      await checkStore(this.file)
      await this.cache.set(entry)
      current()
      return project(entry, locale, false)
    } catch (e) {
      if (e instanceof PreviewError) throw e
      throw new PreviewError('request_failed')
    } finally {
      if (this.controller === controller) this.controller = undefined
    }
  }
}
