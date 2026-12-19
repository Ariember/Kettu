// Pure OAuth / web authorization URL validator and safe origin extractor shared by GPUI preview
// protocol mapping and Marketplace browser launch without pulling in account or network modules.
import { classifyHost } from '@shared/network-host'

const MAX_BROWSER_URL_CHARS = 16_384

// Reserved and local-only host suffixes matching plugin-runtime's public-host policy.
const PRIVATE_HOST_SUFFIXES = [
  'localhost',
  'local',
  'internal',
  'localdomain',
  'home.arpa',
  'in-addr.arpa',
  'ip6.arpa',
] as const

function hasUnsafeUrlChars(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (
      code <= 0x20 ||
      code === 0x7f ||
      (code >= 0x80 && code <= 0x9f) ||
      (code >= 0x202a && code <= 0x202e) ||
      (code >= 0x2066 && code <= 0x2069) ||
      (code >= 0xd800 && code <= 0xdfff)
    ) {
      return true
    }
  }
  return false
}

/**
 * Validates an OAuth or session web authorization URL for system-browser launch. Allows public
 * HTTPS hosts plus strict canonical loopback (`127.0.0.1`, `[::1]`, `localhost`) for http/https,
 * rejecting userinfo, non-http(s) schemes, control/space/bidi/surrogate characters, backslashes in
 * authority, port 0, private/LAN/metadata/reserved hosts, and single-label non-loopback hostnames.
 */
export function validateMarketBrowserUrl(target: unknown): string | null {
  if (typeof target !== 'string' || target.length === 0 || target.length > MAX_BROWSER_URL_CHARS) {
    return null
  }
  if (hasUnsafeUrlChars(target)) return null
  const schemeEnd = target.indexOf('://')
  if (schemeEnd <= 0) return null
  const afterScheme = target.slice(schemeEnd + 3)
  const slashIdx = afterScheme.search(/[/?#]/)
  const authority = slashIdx < 0 ? afterScheme : afterScheme.slice(0, slashIdx)
  if (!authority || authority.includes('@') || authority.includes('\\')) return null

  const parsed = URL.parse(target)
  if (!parsed) return null
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return null
  if (parsed.username !== '' || parsed.password !== '') return null
  if (!parsed.hostname || parsed.port === '0') return null

  const classified = classifyHost(parsed.hostname)
  if (classified.kind === 'invalid' || classified.hasZone || classified.nonStandardIpv4Embedding) {
    return null
  }

  let rawHost: string
  if (authority.startsWith('[')) {
    const closeIdx = authority.indexOf(']')
    if (closeIdx < 0) return null
    rawHost = authority.slice(0, closeIdx + 1).toLowerCase()
  } else {
    const colonIdx = authority.indexOf(':')
    rawHost = (colonIdx < 0 ? authority : authority.slice(0, colonIdx)).toLowerCase()
  }

  const legalLoopback =
    (rawHost === 'localhost' || rawHost === '127.0.0.1' || rawHost === '[::1]') &&
    (parsed.hostname === 'localhost' ||
      parsed.hostname === '127.0.0.1' ||
      parsed.hostname === '[::1]')

  if (parsed.protocol === 'http:') {
    return legalLoopback ? parsed.href : null
  }

  if (legalLoopback) return parsed.href
  if (classified.kind !== 'hostname' && classified.kind !== 'public') return null
  const normalizedHost = (
    parsed.hostname.endsWith('.') ? parsed.hostname.slice(0, -1) : parsed.hostname
  ).toLowerCase()
  if (classified.kind === 'hostname') {
    if (!normalizedHost.includes('.')) return null
    if (
      PRIVATE_HOST_SUFFIXES.some(
        (suffix) => normalizedHost === suffix || normalizedHost.endsWith(`.${suffix}`),
      )
    ) {
      return null
    }
  } else if (classified.family === 4 && classified.canonicalIp?.startsWith('192.0.0.')) {
    return null
  }
  return parsed.href
}

/**
 * Extracts only the verified `scheme://host[:port]` origin from a valid authorization URL,
 * stripping path, query, fragment, and credentials. Returns `null` for disallowed URLs.
 */
export function authorizationOrigin(target: unknown): string | null {
  const safeUrl = validateMarketBrowserUrl(target)
  if (!safeUrl) return null
  const parsed = URL.parse(safeUrl)
  if (!parsed || !parsed.origin || parsed.origin === 'null') return null
  return parsed.origin
}
