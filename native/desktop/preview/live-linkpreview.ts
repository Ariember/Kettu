// Explicit, user-initiated plain-text metadata preview for one seen public HTTP(S) URL
// in the current synced session. Never called on render; never exposes media or raw HTML.
import { parse as parseDomain } from 'tldts'
import type { SettingsFile } from '@shared/settings'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

interface LinkCardShape {
  title?: unknown
  body?: unknown
  label?: unknown
  end?: unknown
  footer?: { text?: unknown }
}

const MAX_URL_CHARS = 2048
const MAX_TITLE_CHARS = 160
const MAX_DESC_CHARS = 280
const MAX_SITE_CHARS = 80
const MAX_HOST_CHARS = 120
const MAX_KIND_CHARS = 24

const WHITESPACE_RE = /\s/
const HTML_TAG_RE = /<[^>]*>/g

function isUnsafeCharCode(code: number): boolean {
  return (
    code <= 0x1f ||
    code === 0x7f ||
    (code >= 0x80 && code <= 0x9f) ||
    (code >= 0x202a && code <= 0x202e) ||
    (code >= 0x2066 && code <= 0x2069)
  )
}

function hasUnsafeChars(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    if (isUnsafeCharCode(value.charCodeAt(i))) return true
  }
  return false
}

function replaceUnsafeChars(value: string): string {
  let out = ''
  for (let i = 0; i < value.length; i++) {
    out += isUnsafeCharCode(value.charCodeAt(i)) ? ' ' : value[i]
  }
  return out
}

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
    hasUnsafeChars(raw) ||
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

/**
 * Extracts only complete, safe, canonicalized HTTP(S) URLs from one projected message text.
 * Never performs substring matching against arbitrary message text.
 */
export function extractCompleteUrlsFromText(text: string): Set<string> {
  const urls = new Set<string>()
  collectCompleteUrlsFromText(text, urls)
  return urls
}

export function textContainsCompleteUrl(text: string, canonicalUrl: string): boolean {
  return extractCompleteUrlsFromText(text).has(canonicalUrl)
}

function sanitizePlainText(raw: unknown, max: number): string | undefined {
  if (typeof raw !== 'string') return undefined
  const stripped = replaceUnsafeChars(raw.replace(HTML_TAG_RE, ' ')).replace(/\s+/g, ' ').trim()
  if (!stripped) return undefined
  return stripped.slice(0, max)
}

/**
 * Projects a host `links.preview` result into strictly whitelisted plain-text fields.
 * Discards all images, icons, media, badges, fields, templates, and raw HTML.
 */
export function projectPlainTextPreview(result: unknown, fallbackHost: string): LinkPreviewReply {
  if (!result || typeof result !== 'object' || (result as { ok?: unknown }).ok !== true) {
    return { status: 'unavailable' }
  }
  const card = (result as { card?: LinkCardShape }).card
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

  private ensurePaintedUrl(id: number, canonicalUrl: string): void {
    if (typeof this.context.paintedLinkMatch !== 'function') {
      throw new PreviewError('session_not_started')
    }
    const seen = this.context.paintedLinkMatch(id, (text) =>
      textContainsCompleteUrl(text, canonicalUrl),
    )
    if (!seen) {
      throw new PreviewError('invalid_request')
    }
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
    this.ensurePaintedUrl(id, canonicalUrl)

    const fallbackHost = new URL(canonicalUrl).hostname.replace(/^www\./i, '')
    const result = await this.context.port.request('links.preview', { url: canonicalUrl })

    // Re-check preference and synced session ownership before returning a response.
    this.ensureEnabled()
    if (this.ensureSyncedSession(id) !== sessionId) {
      throw new PreviewError('session_not_started')
    }
    return projectPlainTextPreview(result, fallbackHost)
  }
}
