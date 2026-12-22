// ACP and usage scans share a single wire decoder in the host kernel.
import { hostKernel } from '../native-kernel'

export interface AgyProtoModelUsage {
  model: string | null
  inputTokens: number
  outputTokens: number
  cacheReadTokens: number
  thinkingOutputTokens: number | null
  responseOutputTokens: number | null
  apiProvider: string | null
  requestId: string | null
}

export interface AgyProtoRetryInfo {
  error: string | null
  reasonCode: number | null
  delayMs: number | null
  usage: AgyProtoModelUsage | null
}

export interface AgyProtoStepMetadata {
  createdAtMs: number | null
  viewableAtMs: number | null
  finishedGeneratingAtMs: number | null
  completedAtMs: number | null
  modelUsage: AgyProtoModelUsage | null
  generatorModel: string | null
  stepIndex: number
  genMetadataIdx: number | null
  originCascadeId: string | null
  retries: AgyProtoRetryInfo[]
}

export interface AgyContextTokenChild {
  name: string
  tokens: number
}

export interface AgyContextTokenGroup {
  name: string
  type: number
  source: number
  tokens: number
  children: AgyContextTokenChild[]
}

export interface AgyContextWindowMetadata {
  estimatedTokensUsed: number
  maxContextTokens: number
  totalTokens: number
  groups: AgyContextTokenGroup[]
}

export interface AgyProtoGenMetadata {
  model: string | null
  responseModel: string | null
  modelDisplayName: string | null
  usage: AgyProtoModelUsage | null
  ttftMs: number | null
  streamingDurationMs: number | null
  extraMeta: Record<string, string>
  retries: AgyProtoRetryInfo[]
  contextWindow: AgyContextWindowMetadata | null
}

export interface NativeAgyMetadataKernel {
  agyIsPlaceholder(model: string): boolean
  agyResolveResponse(model: string): string | null
  agyResolveModel(
    hints: Partial<Record<keyof AgyModelFields, string>> & { known?: Record<string, string> },
  ): string | null
  agyUsageMatches(step: AgyProtoModelUsage, generation: AgyProtoModelUsage): boolean
  decodeAgyStep(bytes: Uint8Array, fallbackIdx: number): string
  decodeAgyGeneration(bytes: Uint8Array, includeContext: boolean): string | null
  decodeAgyParentIds(bytes: Uint8Array): string[]
}

interface AgyModelFields {
  responseModel?: string | null
  model?: string | null
  extraModelEnum?: string | null
  displayName?: string | null
}

export function isAgyPlaceholderModel(model: string | null | undefined): boolean {
  return typeof model === 'string' && hostKernel().agyIsPlaceholder(model)
}

export function resolveAgyResponseModel(responseModel: string | null | undefined): string | null {
  return typeof responseModel === 'string' ? hostKernel().agyResolveResponse(responseModel) : null
}

function asBytes(raw: unknown): Uint8Array {
  if (raw instanceof Uint8Array) return raw
  if (ArrayBuffer.isView(raw)) return new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength)
  if (raw instanceof ArrayBuffer) return new Uint8Array(raw)
  return new Uint8Array(0)
}

export function decodeAgyStepMetadata(raw: unknown, fallbackIdx: number): AgyProtoStepMetadata {
  return JSON.parse(hostKernel().decodeAgyStep(asBytes(raw), fallbackIdx)) as AgyProtoStepMetadata
}

export function decodeAgyGenMetadata(
  raw: unknown,
  options: { includeContext?: boolean } = {},
): AgyProtoGenMetadata | null {
  const decoded = hostKernel().decodeAgyGeneration(asBytes(raw), options.includeContext === true)
  return decoded ? (JSON.parse(decoded) as AgyProtoGenMetadata) : null
}

export function decodeAgyParentIds(raw: unknown): string[] {
  return hostKernel().decodeAgyParentIds(asBytes(raw))
}

/**
 * Verifies that a decoded `gen_metadata` row belongs to `meta` by matching `requestId`
 * (when both sides carry one) or exact non-zero `(inputTokens, outputTokens, cacheReadTokens)`.
 * Prevents `CHECKPOINT` steps from adopting the next `PLANNER_RESPONSE`'s `gen_metadata`.
 */
export function matchesAgyStepGenMetadata(
  meta: AgyProtoStepMetadata,
  gen: AgyProtoGenMetadata | null | undefined,
): gen is AgyProtoGenMetadata {
  return (
    !!meta.modelUsage && !!gen?.usage && hostKernel().agyUsageMatches(meta.modelUsage, gen.usage)
  )
}

/**
 * Resolves the validated `gen_metadata` entry for a step.
 * When `meta.genMetadataIdx` is null (Protobuf 3 omits scalar default 0 on the first model call),
 * probes `gen_metadata[0]` and accepts it only if validation passes.
 */
export function matchAgyStepGenMetadata(
  meta: AgyProtoStepMetadata,
  lookupGen: (idx: number) => AgyProtoGenMetadata | null | undefined,
): AgyProtoGenMetadata | null {
  const candidateIdx = meta.genMetadataIdx ?? 0
  const candidate = lookupGen(candidateIdx)
  return matchesAgyStepGenMetadata(meta, candidate) ? candidate : null
}

/**
 * Builds an uppercase `MODEL_PLACEHOLDER_* -> resolvedModel` map from decoded `gen_metadata`
 * entries in a conversation database so steps without a matching `gen_metadata` row (such as
 * `CHECKPOINT`) can still resolve newly introduced placeholder enums.
 */
export function buildAgyPlaceholderModelMap(
  gens: Iterable<AgyProtoGenMetadata | null | undefined>,
): Map<string, string> {
  const map = new Map<string, string>()
  const authoritative = new Set<string>()
  for (const gen of gens) {
    if (!gen) continue
    const resolved = resolveAgyModelName({
      responseModel: gen.responseModel,
      model: gen.usage?.model ?? gen.model,
      extraModelEnum: gen.extraMeta.model_enum,
      displayName: gen.modelDisplayName,
    })
    if (!resolved || isAgyPlaceholderModel(resolved)) continue
    const hasResponseModel = resolveAgyResponseModel(gen.responseModel) !== null
    for (const raw of [gen.extraMeta.model_enum, gen.model, gen.usage?.model]) {
      if (!isAgyPlaceholderModel(raw)) continue
      const key = raw!.trim().toUpperCase()
      if (!map.has(key) || (hasResponseModel && !authoritative.has(key))) {
        map.set(key, resolved)
        if (hasResponseModel) authoritative.add(key)
      }
    }
  }
  return map
}

/** Resolves a canonical model id from responseModel, placeholder maps, enum candidates, and display name. */
export function resolveAgyModelName({
  placeholderMap,
  ...fields
}: AgyModelFields & { placeholderMap?: ReadonlyMap<string, string> }): string | null {
  const hints = {
    responseModel: fields.responseModel ?? undefined,
    model: fields.model ?? undefined,
    extraModelEnum: fields.extraModelEnum ?? undefined,
    displayName: fields.displayName ?? undefined,
  }
  if (!placeholderMap?.size) return hostKernel().agyResolveModel(hints)
  // Only these keys can influence the result. Do not marshal the full map on every lookup.
  const known: Record<string, string> = Object.create(null)
  for (const raw of [fields.model, fields.extraModelEnum, fields.responseModel]) {
    if (!raw) continue
    const key = raw.trim().toUpperCase()
    const value = placeholderMap.get(key)
    if (value) known[key] = value
  }
  return hostKernel().agyResolveModel({ ...hints, known })
}

function unescapePbtxt(raw: string): string {
  if (!raw.includes('\\')) return raw
  const bytes: number[] = []
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i]!
    if (ch !== '\\' || i + 1 >= raw.length) {
      for (const b of Buffer.from(ch, 'utf8')) bytes.push(b)
      continue
    }
    const next = raw[++i]!
    if (next >= '0' && next <= '7') {
      let oct = next
      if (i + 1 < raw.length && raw[i + 1]! >= '0' && raw[i + 1]! <= '7') oct += raw[++i]!
      if (i + 1 < raw.length && raw[i + 1]! >= '0' && raw[i + 1]! <= '7') oct += raw[++i]!
      bytes.push(parseInt(oct, 8) & 0xff)
    } else if ((next === 'x' || next === 'X') && i + 2 < raw.length) {
      const hex = raw.slice(i + 1, i + 3)
      if (/^[0-9a-fA-F]{2}$/.test(hex)) {
        bytes.push(parseInt(hex, 16))
        i += 2
      } else {
        bytes.push(next.charCodeAt(0))
      }
    } else if (next === 'n') {
      bytes.push(0x0a)
    } else if (next === 'r') {
      bytes.push(0x0d)
    } else if (next === 't') {
      bytes.push(0x09)
    } else {
      for (const b of Buffer.from(next, 'utf8')) bytes.push(b)
    }
  }
  return Buffer.from(bytes).toString('utf8')
}

/** Extract a title from the local annotation file. */
export function parsePbtxtTitle(text: string): string | null {
  if (!text) return null
  const match = /(?:^|\r?\n)\s*title\s*:\s*"((?:\\.|[^"\\])*)"/.exec(text)
  if (match?.[1] !== undefined) {
    const title = unescapePbtxt(match[1]).trim()
    return title || null
  }
  const single = /(?:^|\r?\n)\s*title\s*:\s*'((?:\\.|[^'\\])*)'/.exec(text)
  if (single?.[1] !== undefined) {
    const title = unescapePbtxt(single[1]).trim()
    return title || null
  }
  return null
}
