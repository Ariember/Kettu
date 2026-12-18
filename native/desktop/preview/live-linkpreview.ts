// Explicit, user-initiated plain-text metadata preview for one seen public HTTP(S) URL
// in the current synced session. Never called on render; never exposes media or raw HTML.
import { parse as parseDomain } from 'tldts'
import type { ThreadEntry, UserContent } from '@shared/thread'
import type { SettingsFile } from '@shared/settings'
import type { PluginLinkCard, WebLinkPreviewResult } from '@shared/plugin-refs'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

const MAX_URL_CHARS = 2048
const MAX_OLDER_PAGES = 4
const MAX_TITLE_CHARS = 160
const MAX_DESC_CHARS = 280
const MAX_SITE_CHARS = 80
const MAX_HOST_CHARS = 120
const MAX_KIND_CHARS = 24

const UNSAFE_CHARS_RE = /[\u0000-\u001f\u007f\u202A-\u202E\u2066-\u2069]/
const WHITESPACE_RE = /\s/
const HTML_TAG_RE = /<[^>]*>/g

const BLOCKED_TLDS = new Set([
  'localhost',
  'local',
  'internal',
  'lan',
  'home',
  'arpa',
  'intranet',
  'corp',
  'localdomain',
  'onion',
  'test',
  'example',
  'invalid',
  'private',
  'localnet',
  'alt',
])

const SENSITIVE_PATH_FRAGMENTS = [
  '/oauth/',
  '/authorize',
  '/callback',
  '/reset-password',
  '/password-reset',
  '/magic-link',
  '/verify-email',
  '/invite/',
  '/token/',
  '/api-key',
  '/webhook/',
  '/webhooks/',
  'token=',
  'secret=',
  'api_key=',
  'apikey=',
  'auth=',
  'sk-',
  'ghp_',
  'gho_',
  'xoxb-',
  'xoxp-',
  'aiza',
]

export interface PlainTextLinkPreview {
  title: string
  description?: string
  siteName?: string
  host: string
  kind?: string
}

export type LinkPreviewReply =
  { status: 'ok'; preview: PlainTextLinkPreview } | { status: 'unavailable' }

export interface LinkpreviewSettings {
  snapshot(): Pick<SettingsFile, 'thread'>
}

function hasAuthorityCredentials(raw: string): boolean {
  const schemeEnd = raw.indexOf('://')
  if (schemeEnd < 0) return true
  const afterScheme = raw.slice(schemeEnd + 3)
  const slashIdx = afterScheme.search(/[/?#\\]/)
  const authority = slashIdx < 0 ? afterScheme : afterScheme.slice(0, slashIdx)
  return authority.includes('@')
}

function isSensitivePath(pathname: string): boolean {
  const lower = pathname.toLowerCase()
  return SENSITIVE_PATH_FRAGMENTS.some((frag) => lower.includes(frag))
}

function isPublicSafeHost(hostname: string): boolean {
  const host = hostname.toLowerCase()
  if (
    !host ||
    host.length > 253 ||
    host.endsWith('.') ||
    host.includes('[') ||
    host.includes(']') ||
    !host.includes('.')
  ) {
    return false
  }
  const labels = host.split('.')
  if (labels.some((label) => !label || label.length > 63)) return false
  const tld = labels[labels.length - 1]!
  if (BLOCKED_TLDS.has(tld) || /^\d+$/.test(tld)) return false
  if (labels.every((label) => /^(?:\d+|0x[0-9a-f]+)$/i.test(label))) return false

  const parsed = parseDomain(host)
  if (parsed.isIp !== false || parsed.domain === null || parsed.isIcann !== true) {
    return false
  }
  return true
}

/**
 * Validates and canonicalizes a single public HTTP(S) URL eligible for explicit plain-text
 * preview. Rejects credentials, queries, fragments, non-default ports, IPs, local/private
 * names, control/bidi characters, and sensitive paths.
 */
export function parseSafePreviewUrl(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  if (
    raw.length === 0 ||
    raw.length > MAX_URL_CHARS ||
    UNSAFE_CHARS_RE.test(raw) ||
    WHITESPACE_RE.test(raw) ||
    raw.includes('<redacted>') ||
    raw.includes('?') ||
    raw.includes('#') ||
    raw.includes('\\')
  ) {
    return null
  }
  const lower = raw.toLowerCase()
  if (!lower.startsWith('http://') && !lower.startsWith('https://')) return null
  if (hasAuthorityCredentials(raw)) return null

  const url = URL.parse(raw)
  if (!url) return null
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return null
  if (url.username !== '' || url.password !== '') return null
  if (url.port !== '') return null
  if (url.search !== '' || url.hash !== '') return null
  if (!isPublicSafeHost(url.hostname)) return null
  if (isSensitivePath(url.pathname)) return null
  return url.href
}

function trimBareToken(token: string): string {
  let out = token
  while (out.length > 0) {
    const last = out[out.length - 1]!
    if (last === ')' || last === ']') {
      const open = last === ')' ? '(' : '['
      let opens = 0
      let closes = 0
      for (const ch of out) {
        if (ch === open) opens++
        else if (ch === last) closes++
      }
      if (closes > opens) {
        out = out.slice(0, -1)
        continue
      }
      break
    }
    if (
      last === '.' ||
      last === ',' ||
      last === ';' ||
      last === ':' ||
      last === '!' ||
      last === '。' ||
      last === '，' ||
      last === '；' ||
      last === '：' ||
      last === '！' ||
      last === '）' ||
      last === '】' ||
      last === '」' ||
      last === '》'
    ) {
      out = out.slice(0, -1)
      continue
    }
    break
  }
  return out
}

function collectCompleteUrlsFromText(text: string, into: Set<string>): void {
  if (
    !text ||
    (!text.includes('http://') &&
      !text.includes('https://') &&
      !text.includes('HTTP://') &&
      !text.includes('HTTPS://'))
  ) {
    return
  }

  const addCandidate = (candidate: string) => {
    const canonical = parseSafePreviewUrl(candidate)
    if (canonical) into.add(canonical)
  }

  // 1. Markdown inline links & images: ](<url>) or ](url "title")
  const mdLinkRe =
    /\]\(\s*(?:<([^>\s]+)>|([^\s)]+(?:\([^\s)]*\)[^\s)]*)*))(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)/g
  for (const match of text.matchAll(mdLinkRe)) {
    const dest = match[1] ?? match[2]
    if (dest) addCandidate(dest)
  }

  // 2. Markdown reference link definitions: [label]: <url> or [label]: url
  const refDefRe = /^[ \t]{0,3}\[[^\]]+\]:[ \t]*(?:<([^>\s]+)>|(\S+))/gm
  for (const match of text.matchAll(refDefRe)) {
    const dest = match[1] ?? match[2]
    if (dest) addCandidate(dest)
  }

  // 3. Angle-bracket autolinks: <https://...>
  const autoRe = /<(https?:\/\/[^<>\s]+)>/gi
  for (const match of text.matchAll(autoRe)) {
    if (match[1]) addCandidate(match[1])
  }

  // 4. Bare complete URL tokens (never substring matches: stops only at delimiter/whitespace).
  const bareRe = /(?<![A-Za-z0-9+.-])https?:\/\/[^\s<>"'`]+/gi
  for (const match of text.matchAll(bareRe)) {
    const rawToken = match[0]
    if (!rawToken) continue
    // If embedded inside markdown link syntax `](url)` with a title or closing paren, trim unbalanced parens.
    const trimmed = trimBareToken(rawToken)
    if (trimmed) addCandidate(trimmed)
  }
}

function collectFromUserContent(content: UserContent[], into: Set<string>): void {
  for (const part of content) {
    if (part.type === 'text') {
      collectCompleteUrlsFromText(part.text, into)
    } else if (part.type === 'ref' && part.ref.kind === 'link') {
      const canonical = parseSafePreviewUrl(part.ref.uri)
      if (canonical) into.add(canonical)
    }
  }
}

/**
 * Extracts only complete, safe, canonicalized HTTP(S) URLs from thread entries.
 * Never performs substring matching against arbitrary message text.
 */
export function extractCompleteUrlsFromEntries(entries: readonly ThreadEntry[]): Set<string> {
  const urls = new Set<string>()
  for (const entry of entries) {
    switch (entry.kind) {
      case 'agent':
        collectCompleteUrlsFromText(entry.markdown, urls)
        for (const att of entry.attachments) {
          if (att.kind === 'link') {
            const canonical = parseSafePreviewUrl(att.uri)
            if (canonical) urls.add(canonical)
          }
        }
        break
      case 'thought':
        collectCompleteUrlsFromText(entry.markdown, urls)
        break
      case 'user':
        collectFromUserContent(entry.content, urls)
        break
      case 'session_message':
        collectFromUserContent(entry.content, urls)
        break
      case 'notice':
        collectCompleteUrlsFromText(entry.title, urls)
        if (entry.description) collectCompleteUrlsFromText(entry.description, urls)
        break
      default:
        break
    }
  }
  return urls
}

function sanitizePlainText(raw: unknown, max: number): string | undefined {
  if (typeof raw !== 'string') return undefined
  const stripped = raw
    .replace(HTML_TAG_RE, ' ')
    .replace(/[\u0000-\u001f\u007f\u202A-\u202E\u2066-\u2069]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (!stripped) return undefined
  return stripped.slice(0, max)
}

/**
 * Projects a host `links.preview` result into strictly whitelisted plain-text fields.
 * Discards all images, icons, media, badges, fields, templates, and raw HTML.
 */
export function projectPlainTextPreview(
  result: WebLinkPreviewResult | unknown,
  fallbackHost: string,
): LinkPreviewReply {
  if (!result || typeof result !== 'object' || (result as { ok?: unknown }).ok !== true) {
    return { status: 'unavailable' }
  }
  const card = (result as { card?: PluginLinkCard }).card
  if (!card || typeof card !== 'object') {
    return { status: 'unavailable' }
  }
  const title = sanitizePlainText(card.title, MAX_TITLE_CHARS)
  if (!title) return { status: 'unavailable' }

  const rawDesc = sanitizePlainText(card.body, MAX_DESC_CHARS)
  const description = rawDesc && rawDesc !== title ? rawDesc : undefined
  const siteName = sanitizePlainText(card.footer?.text, MAX_SITE_CHARS)
  const host =
    sanitizePlainText(card.label, MAX_HOST_CHARS) ??
    sanitizePlainText(fallbackHost, MAX_HOST_CHARS) ??
    fallbackHost.slice(0, MAX_HOST_CHARS)
  const rawKind = sanitizePlainText(card.end, MAX_KIND_CHARS)
  const kind = rawKind && /^[A-Za-z][A-Za-z0-9 -]{0,23}$/.test(rawKind) ? rawKind : undefined

  return {
    status: 'ok',
    preview: {
      title,
      ...(description ? { description } : {}),
      ...(siteName ? { siteName } : {}),
      host,
      ...(kind ? { kind } : {}),
    },
  }
}

export class LinkpreviewService {
  constructor(
    private readonly context: ServiceContext,
    private readonly settings: LinkpreviewSettings,
  ) {}

  private ensureEnabled(): void {
    if (this.settings.snapshot().thread.webLinkPreviews !== true) {
      throw new PreviewError('operation_restricted')
    }
  }

  private ensureSyncedSession(id: number): string {
    const sessionId = this.context.session(id)
    if (!this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    if (typeof this.context.recoverySession !== 'function') {
      throw new PreviewError('session_not_started')
    }
    const view = this.context.recoverySession(id)
    if (!view || view.id !== sessionId) {
      throw new PreviewError('session_not_started')
    }
    return sessionId
  }

  private async sessionContainsSeenUrl(sessionId: string, canonicalUrl: string): Promise<boolean> {
    const snapshot = await this.context.port.request('sessions.snapshot', {
      sessionId,
    })
    if (!snapshot || !Array.isArray(snapshot.entries)) return false
    if (extractCompleteUrlsFromEntries(snapshot.entries).has(canonicalUrl)) {
      return true
    }

    let cursor = typeof snapshot.older === 'number' ? snapshot.older : null
    for (let page = 0; page < MAX_OLDER_PAGES && cursor !== null; page++) {
      const older = await this.context.port.request('sessions.page', {
        sessionId,
        before: cursor,
      })
      if (!older || !Array.isArray(older.entries) || older.entries.length === 0) {
        return false
      }
      if (extractCompleteUrlsFromEntries(older.entries).has(canonicalUrl)) {
        return true
      }
      cursor = typeof older.older === 'number' && older.older < cursor ? older.older : null
    }
    return false
  }

  async handle(id: number, _token: number, data: unknown): Promise<LinkPreviewReply> {
    if (!data || typeof data !== 'object' || Array.isArray(data)) {
      throw new PreviewError('invalid_request')
    }
    const req = data as Record<string, unknown>
    if (req.action !== 'preview') {
      throw new PreviewError('invalid_request')
    }
    const canonicalUrl = parseSafePreviewUrl(req.url)
    if (!canonicalUrl) {
      throw new PreviewError('invalid_request')
    }

    this.ensureEnabled()
    const sessionId = this.ensureSyncedSession(id)

    const seen = await this.sessionContainsSeenUrl(sessionId, canonicalUrl)
    if (!seen) {
      throw new PreviewError('invalid_request')
    }

    // Re-check preference and synced session ownership right before contacting the host.
    this.ensureEnabled()
    if (this.ensureSyncedSession(id) !== sessionId) {
      throw new PreviewError('session_not_started')
    }

    const fallbackHost = new URL(canonicalUrl).hostname.replace(/^www\./i, '')
    const result = await this.context.port.request('links.preview', { url: canonicalUrl })
    return projectPlainTextPreview(result, fallbackHost)
  }
}
