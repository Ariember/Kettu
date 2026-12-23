// Strict request validation and address-change guards for live-providers service.
// Keeps endpoint URLs and API keys validated one-way on write without leaking secrets.
import {
  PROVIDER_ID_RE,
  PROVIDER_MAX_KEY_BYTES,
  PROVIDER_MAX_MODEL_ID_CHARS,
  PROVIDER_MAX_MODELS,
  PROVIDER_MAX_NAME_CHARS,
  PROVIDER_MAX_URL_CHARS,
  PROVIDER_NEW_MODELS,
  PROVIDER_PROTOCOLS,
  isProviderAuthKind,
  isProviderProtocol,
  type ProviderAuthKind,
  type ProviderEndpoints,
  type ProviderNewModels,
  type ProviderProtocol,
} from '@shared/providers'
import { PreviewError } from './protocol'

export type EndpointKeyPolicy = 'clear' | 'replace'

export interface ParsedModelInput {
  id: string
  name?: string
  contextWindow: number | null
  reasoning?: boolean
  enabled: boolean
  protocols?: ProviderProtocol[]
}

const ENDPOINT_PROTOCOL_KEYS = new Set<string>(PROVIDER_PROTOCOLS)
const MODEL_INPUT_KEYS = new Set<string>([
  'id',
  'name',
  'contextWindow',
  'reasoning',
  'enabled',
  'protocols',
])

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

export function checkAllowedKeys(
  data: Record<string, unknown>,
  allowed: ReadonlySet<string>,
): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

export function parseProviderNameParam(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > PROVIDER_MAX_NAME_CHARS || hasControlOrSurrogate(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

export function parseHttpEndpointUrlParam(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > PROVIDER_MAX_URL_CHARS || hasControlOrSurrogate(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  let parsed: URL
  try {
    parsed = new URL(trimmed)
  } catch {
    throw new PreviewError('invalid_request')
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new PreviewError('invalid_request')
  }
  if (parsed.username !== '' || parsed.password !== '') {
    throw new PreviewError('invalid_request')
  }
  if (
    parsed.search !== '' ||
    parsed.hash !== '' ||
    trimmed.includes('?') ||
    trimmed.includes('#')
  ) {
    throw new PreviewError('invalid_request')
  }
  if (!parsed.hostname.trim() || hasControlOrSurrogate(parsed.hostname)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

export function parseEndpointsParam(value: unknown): ProviderEndpoints {
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  checkAllowedKeys(value, ENDPOINT_PROTOCOL_KEYS)
  const out: ProviderEndpoints = {}
  let count = 0
  for (const proto of PROVIDER_PROTOCOLS) {
    if (!Object.hasOwn(value, proto)) continue
    const raw = value[proto]
    if (raw === undefined || raw === null) continue
    if (typeof raw === 'string' && raw.trim() === '') continue
    out[proto] = parseHttpEndpointUrlParam(raw)
    count++
  }
  if (count === 0) throw new PreviewError('invalid_request')
  return out
}

export function parseAuthKindParam(value: unknown): ProviderAuthKind {
  if (!isProviderAuthKind(value)) throw new PreviewError('invalid_request')
  return value
}

export function parseApiKeyParam(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (
    !trimmed ||
    Buffer.byteLength(trimmed, 'utf8') > PROVIDER_MAX_KEY_BYTES ||
    hasControlOrSurrogate(trimmed)
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

export function parseEndpointKeyPolicyParam(value: unknown): EndpointKeyPolicy {
  if (value !== 'clear' && value !== 'replace') {
    throw new PreviewError('invalid_request')
  }
  return value
}

export function parseNewModelsPolicyParam(value: unknown): ProviderNewModels {
  if (typeof value !== 'string' || !PROVIDER_NEW_MODELS.includes(value as ProviderNewModels)) {
    throw new PreviewError('invalid_request')
  }
  return value as ProviderNewModels
}

export function parseOptionalBindingModelParam(value: unknown): string | null {
  if (value === null || value === '') return null
  return parseModelIdParam(value)
}

export function parseOptionalContextWindowParam(value: unknown): number | null {
  if (value === null) return null
  if (
    typeof value !== 'number' ||
    !Number.isSafeInteger(value) ||
    value <= 0 ||
    value > 100_000_000
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

export function parseModelIdParam(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (
    !trimmed ||
    trimmed.length > PROVIDER_MAX_MODEL_ID_CHARS ||
    hasControlOrSurrogate(trimmed) ||
    /\s/.test(trimmed)
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

export function parseModelInputParam(value: unknown): ParsedModelInput {
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  checkAllowedKeys(value, MODEL_INPUT_KEYS)

  const id = parseModelIdParam(value.id)

  let name: string | undefined
  if (Object.hasOwn(value, 'name') && value.name !== undefined && value.name !== null) {
    if (typeof value.name !== 'string') throw new PreviewError('invalid_request')
    const trimmed = value.name.trim()
    if (trimmed.length > PROVIDER_MAX_NAME_CHARS || hasControlOrSurrogate(trimmed)) {
      throw new PreviewError('invalid_request')
    }
    if (trimmed && trimmed !== id) name = trimmed
  }

  let contextWindow: number | null = null
  if (
    Object.hasOwn(value, 'contextWindow') &&
    value.contextWindow !== undefined &&
    value.contextWindow !== null
  ) {
    if (
      typeof value.contextWindow !== 'number' ||
      !Number.isSafeInteger(value.contextWindow) ||
      value.contextWindow <= 0
    ) {
      throw new PreviewError('invalid_request')
    }
    contextWindow = value.contextWindow
  }

  let reasoning: boolean | undefined
  if (Object.hasOwn(value, 'reasoning') && value.reasoning !== undefined) {
    if (typeof value.reasoning !== 'boolean') throw new PreviewError('invalid_request')
    reasoning = value.reasoning
  }

  let enabled = true
  if (Object.hasOwn(value, 'enabled') && value.enabled !== undefined) {
    if (typeof value.enabled !== 'boolean') throw new PreviewError('invalid_request')
    enabled = value.enabled
  }

  let protocols: ProviderProtocol[] | undefined
  if (
    Object.hasOwn(value, 'protocols') &&
    value.protocols !== undefined &&
    value.protocols !== null
  ) {
    if (
      !Array.isArray(value.protocols) ||
      value.protocols.length === 0 ||
      value.protocols.length > PROVIDER_PROTOCOLS.length
    ) {
      throw new PreviewError('invalid_request')
    }
    const deduped: ProviderProtocol[] = []
    for (const item of value.protocols) {
      if (!isProviderProtocol(item)) throw new PreviewError('invalid_request')
      if (!deduped.includes(item)) deduped.push(item)
    }
    protocols = deduped
  }

  return {
    id,
    ...(name ? { name } : {}),
    contextWindow,
    ...(reasoning !== undefined ? { reasoning } : {}),
    enabled,
    ...(protocols ? { protocols } : {}),
  }
}

export function parseInitialModelsParam(
  value: unknown,
  endpoints: ProviderEndpoints,
): ParsedModelInput[] {
  if (!Array.isArray(value) || value.length > PROVIDER_MAX_MODELS) {
    throw new PreviewError('invalid_request')
  }
  const configured = new Set<ProviderProtocol>(
    PROVIDER_PROTOCOLS.filter(
      (proto) => typeof endpoints[proto] === 'string' && endpoints[proto]!.trim().length > 0,
    ),
  )
  const seen = new Set<string>()
  const out: ParsedModelInput[] = []
  for (const item of value) {
    const parsed = parseModelInputParam(item)
    if (seen.has(parsed.id)) throw new PreviewError('invalid_request')
    if (parsed.protocols && parsed.protocols.some((proto) => !configured.has(proto))) {
      throw new PreviewError('operation_restricted')
    }
    seen.add(parsed.id)
    out.push(parsed)
  }
  return out
}

export function isValidProviderId(value: unknown): value is string {
  return typeof value === 'string' && PROVIDER_ID_RE.test(value)
}

export function parseProviderIdsParam(value: unknown, maxCount: number): string[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > maxCount) {
    throw new PreviewError('invalid_request')
  }
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of value) {
    if (!isValidProviderId(item) || seen.has(item)) {
      throw new PreviewError('invalid_request')
    }
    seen.add(item)
    out.push(item)
  }
  return out
}

export function parseExpectedHostsParam(value: unknown): Partial<Record<ProviderProtocol, string>> {
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  checkAllowedKeys(value, ENDPOINT_PROTOCOL_KEYS)
  const out: Partial<Record<ProviderProtocol, string>> = {}
  let count = 0
  for (const proto of PROVIDER_PROTOCOLS) {
    if (!Object.hasOwn(value, proto)) continue
    const raw = value[proto]
    if (raw === undefined || raw === null) continue
    if (typeof raw !== 'string') throw new PreviewError('invalid_request')
    const trimmed = raw.trim().toLowerCase()
    if (
      !trimmed ||
      trimmed.length > PROVIDER_MAX_URL_CHARS ||
      hasControlOrSurrogate(trimmed) ||
      trimmed.includes('://') ||
      trimmed.includes('/') ||
      trimmed.includes('@') ||
      /\s/.test(trimmed)
    ) {
      throw new PreviewError('invalid_request')
    }
    out[proto] = trimmed
    count++
  }
  if (count === 0) throw new PreviewError('invalid_request')
  return out
}

function normalizeEndpointUrl(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > PROVIDER_MAX_URL_CHARS || hasControlOrSurrogate(trimmed)) {
    return null
  }
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null
    if (parsed.username !== '' || parsed.password !== '') return null
    const cleanPath = parsed.pathname.replace(/\/+$/, '')
    return `${parsed.origin.toLowerCase()}${cleanPath}${parsed.search}${parsed.hash}`
  } catch {
    return null
  }
}

/**
 * Returns true if any protocol URL in `next` differs from the previously stored endpoint
 * for that protocol (origin, port, scheme, path, query, or newly added protocol).
 */
export function hasEndpointAddressChange(
  prev: ProviderEndpoints,
  next: ProviderEndpoints,
): boolean {
  for (const proto of PROVIDER_PROTOCOLS) {
    const nextNorm = normalizeEndpointUrl(next[proto])
    if (!nextNorm) continue
    const prevNorm = normalizeEndpointUrl(prev[proto])
    if (prevNorm !== nextNorm) return true
  }
  return false
}
