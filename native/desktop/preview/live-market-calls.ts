// Internal AgentHost <-> live-service Marketplace API & OAuth browser boundary for GPUI.
// Routes host:market-call through runMarketCall/marketCallOf with the shared AccountService
// (never returning tokens, raw exceptions or arbitrary URLs) and guards AgentHost.start's
// openBrowser callback strictly for explicit local marketplace OAuth sign-in URLs.
import { execFile } from 'node:child_process'
import { join } from 'node:path'
import { promisify } from 'node:util'
import type { HostToMain } from '@shared/host-control'
import type { MarketCall, MarketCallAnswer, MarketFailure } from '@shared/market-publish'
import { classifyHost } from '@shared/network-host'
import type { AgentHost } from '../../../src/agent-host/host'
import { isPublicHost } from '../../../src/agent-host/plugin-runtime/network'
import { NotSignedIn } from '../../../src/host-services/account'
import { ACCOUNT_URL, AccountNetworkError } from '../../../src/host-services/account/service'
import {
  MarketApiError,
  MarketUnauthorized,
  marketCallOf,
  runMarketCall,
  type Fetch,
} from '../../../src/host-services/market-api'
import { PreviewError } from './protocol'

export type MarketCallHost = Pick<AgentHost, 'marketResult'>

export interface MarketAccountBridge {
  cloudEnabled(): boolean
  isClosed(): boolean
  marketFetch(url: string, init: RequestInit): Promise<Response>
  withAccessToken<T>(
    call: (token: string) => Promise<T>,
    refused: (error: unknown) => boolean,
  ): Promise<T>
}

export interface LiveMarketCallsOptions {
  base?: string
  fetch?: Fetch
  openExternal?: (url: string, signal: AbortSignal) => Promise<void>
  canOpenBrowser?: () => boolean
}

const MARKET_API_PREFIX = '/api/v1/marketplace/'
const MAX_BROWSER_URL_CHARS = 16_384
const MAX_VERIFICATION_LOCATION_CHARS = 160
const MAX_ERROR_MESSAGE_CHARS = 500
const OPEN_BROWSER_TIMEOUT_MS = 15_000

const UNAVAILABLE_FAILURE: MarketFailure = {
  code: 'unavailable',
  status: null,
  message: 'Marketplace is unavailable.',
}

const INVALID_FAILURE: MarketFailure = {
  code: 'invalid',
  status: null,
  message: 'Not a Marketplace call.',
}

const NETWORK_FAILURE: MarketFailure = {
  code: 'network',
  status: null,
  message: 'Marketplace service is unreachable.',
}

const GENERIC_FAILURE: MarketFailure = {
  code: 'failed',
  status: null,
  message: 'Marketplace request failed.',
}

const system32 = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32')
const execFileAsync = promisify(execFile)

function isNotSignedInError(error: unknown): boolean {
  return error instanceof NotSignedIn || (error instanceof Error && error.name === 'NotSignedIn')
}

function isAccountNetworkError(error: unknown): boolean {
  return (
    error instanceof AccountNetworkError ||
    (error instanceof Error && error.name === 'AccountNetworkError')
  )
}

function isOperationRestrictedError(error: unknown): boolean {
  return (
    (error instanceof PreviewError && error.code === 'operation_restricted') ||
    (error instanceof Error &&
      error.name === 'PreviewError' &&
      'code' in error &&
      error.code === 'operation_restricted')
  )
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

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

function sanitizeErrorText(value: string): string {
  const cleaned = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
    .replace(/\bBearer\s+\S+/gi, 'Bearer [redacted]')
    .replace(/\s+/g, ' ')
    .trim()
  return cleaned.slice(0, MAX_ERROR_MESSAGE_CHARS)
}

function sanitizeMarketFailure(failure: MarketFailure): MarketFailure {
  if (failure.code === 'network') return { ...NETWORK_FAILURE }
  if (failure.code === 'failed' && failure.status === null) return { ...GENERIC_FAILURE }
  const message = sanitizeErrorText(failure.message) || GENERIC_FAILURE.message
  const problems = failure.problems?.map((problem) => ({
    ...(problem.path !== undefined ? { path: sanitizeErrorText(problem.path) } : {}),
    message: sanitizeErrorText(problem.message),
    ...(problem.text !== undefined ? { text: sanitizeErrorText(problem.text) } : {}),
  }))
  return {
    code: failure.code,
    status: failure.status,
    message,
    ...(problems ? { problems } : {}),
    ...(failure.bytes !== undefined ? { bytes: failure.bytes } : {}),
    ...(failure.limit !== undefined ? { limit: failure.limit } : {}),
  }
}

function sanitizeMarketAnswer(answer: MarketCallAnswer): MarketCallAnswer {
  if ('error' in answer) {
    return { error: sanitizeMarketFailure(answer.error) }
  }
  return answer
}

function normalizeMarketBase(raw?: string): { base: string; origin: string } {
  const candidate = raw ?? ACCOUNT_URL
  const parsed = URL.parse(candidate)
  if (
    !parsed ||
    (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') ||
    parsed.username !== '' ||
    parsed.password !== '' ||
    parsed.search !== '' ||
    parsed.hash !== ''
  ) {
    throw new PreviewError('invalid_request')
  }
  return {
    base: `${parsed.origin}${parsed.pathname}`.replace(/\/+$/, ''),
    origin: parsed.origin,
  }
}

/**
 * Validates an OAuth authorization URL for system-browser launch from local marketplace
 * connections. Defaults to public HTTPS hosts plus strict canonical loopback (`127.0.0.1`,
 * `[::1]`, `localhost`) for http/https, rejecting userinfo, non-http(s) schemes, control/space
 * characters, backslashes in authority, port 0, private/LAN/metadata/reserved hosts, and
 * single-label non-loopback hostnames.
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
  const normalizedHost = parsed.hostname.endsWith('.')
    ? parsed.hostname.slice(0, -1)
    : parsed.hostname
  if (classified.kind === 'hostname' && !normalizedHost.includes('.')) return null
  if (!isPublicHost(parsed.hostname)) return null
  return parsed.href
}

/**
 * Validates a device-flow verification URI with the OAuth URL policy and strips
 * query/hash so only the verified origin + pathname display location is exposed to UI.
 */
export function sanitizeDeviceVerificationLocation(target: unknown): string | null {
  const safeUrl = validateMarketBrowserUrl(target)
  if (!safeUrl) return null
  const parsed = URL.parse(safeUrl)
  if (!parsed) return null
  const location = `${parsed.origin}${parsed.pathname}`
  if (location.length > MAX_VERIFICATION_LOCATION_CHARS) return null
  return location
}

async function openSystemBrowser(url: string, signal: AbortSignal): Promise<void> {
  const options = { windowsHide: true, timeout: OPEN_BROWSER_TIMEOUT_MS, signal }
  if (process.platform === 'win32') {
    await execFileAsync(
      join(system32, 'rundll32.exe'),
      ['url.dll,FileProtocolHandler', url],
      options,
    )
  } else {
    await execFileAsync(
      process.platform === 'darwin' ? '/usr/bin/open' : 'xdg-open',
      [url],
      options,
    )
  }
}

function parseMarketCall(raw: unknown): MarketCall | null {
  if (!isPlainObject(raw)) return null
  return marketCallOf(raw)
}

// Standalone / unbound fallback: explicitly refuse every host:market-call without hanging callIds.
export function answerUnboundMarketCall(
  host: Partial<MarketCallHost>,
  message: HostToMain,
): boolean {
  if (message.type !== 'host:market-call') return false
  if (!Number.isSafeInteger(message.callId)) return true
  const valid = parseMarketCall(message.call) !== null
  try {
    host.marketResult?.(message.callId, {
      error: valid ? { ...UNAVAILABLE_FAILURE } : { ...INVALID_FAILURE },
    })
  } catch {
    // Ignore disconnected host errors.
  }
  return true
}

// Live-only internal Marketplace API & OAuth browser coordinator for GPUI.
// Construction and account binding perform zero I/O; calls settle exact-once across
// auth refresh, anonymous/offline fallback, failures and close().
export class LiveMarketCalls {
  private readonly base: string
  private readonly baseOrigin: string
  private readonly customFetch?: Fetch
  private readonly openExternal: (url: string, signal: AbortSignal) => Promise<void>
  private readonly canOpenBrowser?: () => boolean
  private readonly shutdown = new AbortController()
  private readonly pending = new Map<string, () => void>()
  private readonly inFlight = new Set<Promise<void>>()
  private getAccount: (() => MarketAccountBridge) | null = null
  private closed = false
  private seq = 0

  constructor(options: LiveMarketCallsOptions = {}) {
    const target = normalizeMarketBase(options.base)
    this.base = target.base
    this.baseOrigin = target.origin
    this.customFetch = options.fetch
    this.openExternal = options.openExternal ?? openSystemBrowser
    this.canOpenBrowser = options.canOpenBrowser
  }

  bindAccount(getAccount: () => MarketAccountBridge): void {
    if (this.closed) return
    this.getAccount = getAccount
  }

  handle(host: MarketCallHost, message: HostToMain): boolean {
    if (message.type !== 'host:market-call') return false
    if (!Number.isSafeInteger(message.callId)) return true
    this.handleMarketCall(host, message.callId, message.call)
    return true
  }

  async openBrowser(url: string): Promise<boolean> {
    if (this.closed || !this.getAccount) return false
    if (this.canOpenBrowser && !this.canOpenBrowser()) return false
    const safeUrl = validateMarketBrowserUrl(url)
    if (!safeUrl) return false
    let account: MarketAccountBridge
    try {
      account = this.getAccount()
    } catch {
      return false
    }
    if (this.closed || account.isClosed()) return false

    const task = (async (): Promise<boolean> => {
      try {
        await this.openExternal(safeUrl, this.shutdown.signal)
        return !this.closed && !account.isClosed()
      } catch {
        return false
      }
    })()
    const tracked = task.then(
      () => undefined,
      () => undefined,
    )
    this.inFlight.add(tracked)
    try {
      return await task
    } finally {
      this.inFlight.delete(tracked)
    }
  }

  private createSettler(host: MarketCallHost, callId: number): (answer: MarketCallAnswer) => void {
    const key = `market:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: MarketCallAnswer): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      try {
        host.marketResult(callId, answer)
      } catch {
        // Ignore disconnected host errors.
      }
    }
    this.pending.set(key, () => settle({ error: { ...UNAVAILABLE_FAILURE } }))
    return settle
  }

  private handleMarketCall(host: MarketCallHost, callId: number, raw: unknown): void {
    const settle = this.createSettler(host, callId)
    const call = parseMarketCall(raw)
    if (!call) {
      settle({ error: { ...INVALID_FAILURE } })
      return
    }
    if (this.closed || !this.getAccount) {
      settle({ error: { ...UNAVAILABLE_FAILURE } })
      return
    }
    const provider = this.getAccount
    const task = (async (): Promise<void> => {
      let account: MarketAccountBridge
      try {
        account = provider()
      } catch {
        settle({ error: { ...UNAVAILABLE_FAILURE } })
        return
      }
      if (this.closed || account.isClosed()) {
        settle({ error: { ...UNAVAILABLE_FAILURE } })
        return
      }
      const guardedFetch: Fetch = async (url, init) => {
        if (this.closed || account.isClosed() || !account.cloudEnabled()) {
          throw new MarketApiError({ ...UNAVAILABLE_FAILURE })
        }
        const parsed = URL.parse(url)
        if (
          !parsed ||
          parsed.origin !== this.baseOrigin ||
          !url.startsWith(`${this.base}${MARKET_API_PREFIX}`)
        ) {
          throw new MarketApiError({ ...INVALID_FAILURE })
        }
        const signal = init.signal
          ? AbortSignal.any([this.shutdown.signal, init.signal])
          : this.shutdown.signal
        const requestInit: RequestInit = { ...init, signal }
        try {
          return this.customFetch
            ? await this.customFetch(url, requestInit)
            : await account.marketFetch(url, requestInit)
        } catch {
          throw new Error(NETWORK_FAILURE.message)
        }
      }

      try {
        const answer = await runMarketCall(call, {
          base: this.base,
          fetch: guardedFetch,
          withToken: async (run) => {
            try {
              return await account.withAccessToken(
                run,
                (error) => error instanceof MarketUnauthorized,
              )
            } catch (error) {
              if (error instanceof MarketApiError || isNotSignedInError(error)) throw error
              if (isAccountNetworkError(error)) {
                throw new MarketApiError({ ...NETWORK_FAILURE })
              }
              if (isOperationRestrictedError(error)) {
                throw new MarketApiError({ ...UNAVAILABLE_FAILURE })
              }
              throw new MarketApiError({ ...GENERIC_FAILURE })
            }
          },
          signedOut: isNotSignedInError,
          allowAnonymous: () => !this.closed && !account.isClosed() && account.cloudEnabled(),
        })
        if (this.closed || account.isClosed()) {
          settle({ error: { ...UNAVAILABLE_FAILURE } })
          return
        }
        settle(sanitizeMarketAnswer(answer))
      } catch {
        settle({ error: { ...GENERIC_FAILURE } })
      }
    })().finally(() => {
      this.inFlight.delete(task)
    })
    this.inFlight.add(task)
  }

  async close(): Promise<void> {
    this.closed = true
    this.getAccount = null
    this.shutdown.abort()
    for (const abort of [...this.pending.values()]) abort()
    this.pending.clear()
    await Promise.allSettled([...this.inFlight])
  }
}
