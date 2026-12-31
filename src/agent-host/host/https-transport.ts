// Proxy-aware bounded HTTP/HTTPS text and binary transports shared by web link previews,
// session drawings, and public network checks.

import { createHttpOpener, readWhole, type HttpsTransportOptions } from './http-open'

export type { HttpsTransportOptions } from './http-open'
export { ResponseTooLarge } from './http-open'
export {
  formatNetworkError,
  isPublicAddress,
  isPublicClassifiedHost,
  isPublicHost,
  isTimeoutError,
  publicLookup,
} from './public-address'

export const FETCH_RESPONSE_BYTES = 256 * 1024

export interface HttpRequest {
  url: URL
  method: string
  headers: Record<string, string>
  body: string | Uint8Array | null
  /** Optional response body cap in bytes; defaults to `FETCH_RESPONSE_BYTES`. */
  maxResponseBytes?: number
  signal: AbortSignal
}

export interface HttpResponse {
  status: number
  /** Lowercase names; a header sent more than once is joined with ", ". */
  headers: Record<string, string>
  /** The body as UTF-8 text. */
  body: string
}

export type HttpTransport = (request: HttpRequest) => Promise<HttpResponse>

export interface BinaryHttpRequest {
  url: URL
  headers: Record<string, string>
  maxBytes: number
  /** When true, resolves with the first `maxBytes` prefix instead of rejecting larger responses. */
  truncate?: boolean
  signal: AbortSignal
}

export interface BinaryHttpResponse {
  status: number
  /** Lowercase names; a header sent more than once is joined with ", ". */
  headers: Record<string, string>
  body: Buffer
  truncated?: boolean
}

export type BinaryHttpTransport = (request: BinaryHttpRequest) => Promise<BinaryHttpResponse>

function textTransport(options: HttpsTransportOptions, custom: boolean): HttpTransport {
  const open = createHttpOpener(options)
  return async (request) => {
    const exchange = await open({ ...request, custom })
    const { status, headers, stream } = await exchange.answer
    const encoding = headers['content-encoding']
    if (encoding !== undefined && encoding.toLowerCase() !== 'identity') {
      stream.destroy()
      throw new Error(`The response is encoded as ${encoding.slice(0, 40)}`)
    }
    const limit = request.maxResponseBytes
    const maxBytes =
      typeof limit === 'number' && Number.isFinite(limit) && limit > 0
        ? Math.floor(limit)
        : FETCH_RESPONSE_BYTES
    const { body } = await readWhole(exchange, { maxBytes })
    return { status, headers, body: body.toString('utf8') }
  }
}

function binaryTransport(options: HttpsTransportOptions, custom: boolean): BinaryHttpTransport {
  const open = createHttpOpener(options)
  return async ({ url, headers, maxBytes, truncate, signal }) => {
    const exchange = await open({ url, method: 'GET', headers, body: null, custom, signal })
    const answer = await exchange.answer
    const { body, truncated } = await readWhole(exchange, { maxBytes, truncate })
    return {
      status: answer.status,
      headers: answer.headers,
      body,
      ...(truncated ? { truncated } : {}),
    }
  }
}

/**
 * Sends a text request to a public address, through the configured proxy or OS system proxy when
 * one applies and directly otherwise. Over https, or plain http too when `allowHttp` is true.
 */
export function createHttpsTransport(options: HttpsTransportOptions = {}): HttpTransport {
  return textTransport(options, false)
}

/** Sends a text request to an explicitly allowed local or custom origin. */
export function createCustomHttpTransport(options: HttpsTransportOptions = {}): HttpTransport {
  return textTransport(options, true)
}

/**
 * Sends a GET request over https (or http when `allowHttp` is true) to a public address, honoring
 * proxy settings and reading at most `request.maxBytes` raw bytes.
 */
export function createBinaryHttpsTransport(
  options: HttpsTransportOptions = {},
): BinaryHttpTransport {
  return binaryTransport(options, false)
}

/** Binary GET transport for explicitly allowed local or custom origins. */
export function createCustomBinaryTransport(
  options: HttpsTransportOptions = {},
): BinaryHttpTransport {
  return binaryTransport(options, true)
}

export const httpsTransport: HttpTransport = createHttpsTransport()
export const customHttpTransport: HttpTransport = createCustomHttpTransport()
export const customBinaryTransport: BinaryHttpTransport = createCustomBinaryTransport()
