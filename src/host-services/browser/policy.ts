// Based on https://github.com/KettuAI/Kettu/blob/main/src/main/browser/policy.ts (AGPL-3.0-only).
// Pure URL policy helpers for browser navigation and local-host checks (no Electron dependency).

import { isLoopbackOrUnspecifiedHost, normalizeHostName } from '@shared/network-host'

function effectivePort(url: URL): string {
  if (url.port !== '') return url.port
  switch (url.protocol) {
    case 'http:':
    case 'ws:':
      return '80'
    case 'https:':
    case 'wss:':
      return '443'
    default:
      return ''
  }
}

/** A request that never leaves the browser surface: a local file or one of Kettu's own schemes. */
export function isForbiddenRequest(
  url: string,
  servicePort: number | null,
  extraPorts?: readonly number[],
): boolean {
  const lower = url.trimStart().toLowerCase()
  if (lower.startsWith('file:') || lower.startsWith('kettu-')) return true
  const hasExtra = extraPorts !== undefined && extraPorts.length > 0
  if (servicePort === null && !hasExtra) return false
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return false
  }
  if (!isLocalHost(parsed.hostname)) return false
  const port = effectivePort(parsed)
  if (port === '') return false
  if (servicePort !== null && port === String(servicePort)) return true
  return hasExtra && extraPorts.some((extra) => port === String(extra))
}

/** Whether a top-level navigation may happen: http(s), and an empty document. */
export function isAllowedNavigation(url: string): boolean {
  return url === 'about:blank' || url === 'about:srcdoc' || isHttp(url)
}

/** Whether an address is an http(s) URL. */
export function isHttp(url: string): boolean {
  try {
    const { protocol } = new URL(url)
    return protocol === 'http:' || protocol === 'https:'
  } catch {
    return false
  }
}

/** Hosts an agent opens without asking: a dev server on this machine. */
export function isLocalHost(hostname: string): boolean {
  if (isLoopbackOrUnspecifiedHost(hostname)) return true
  const host = normalizeHostName(hostname)
  return host.length > 5 && host.endsWith('.test')
}

/** Whether a parsed address is an http(s) page on a local dev host, or the empty document. */
export function isLocalAddress(url: URL): boolean {
  if (url.href === 'about:blank') return true
  return (url.protocol === 'http:' || url.protocol === 'https:') && isLocalHost(url.hostname)
}

const NEVER_OPENED = new Set([
  'file:',
  'javascript:',
  'data:',
  'blob:',
  'chrome:',
  'chrome-extension:',
  'devtools:',
  'view-source:',
])

/** A scheme that never opens at the top level, whether an agent or the user asks. */
export function isNeverOpened(url: URL): boolean {
  return NEVER_OPENED.has(url.protocol) || url.protocol.startsWith('kettu-')
}
