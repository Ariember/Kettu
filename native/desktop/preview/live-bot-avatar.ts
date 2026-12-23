// Live Bot avatar & pack service helper for GPUI `--live` mode.
// Supports sanitized SVG + raster data URLs, 5-state avatar pack expression reads
// (`idle`/`working`/`needs`/`paused`/`done`), cross-host `PackAvatarBundle` transfer
// via `@shared/avatar-packs`, and custom upload crop framing (`{ x, y, scale }`).

import { Buffer } from 'node:buffer'
import type { HostContract } from '@shared/agent-host'
import {
  AVATAR_PACK_MAX_IMAGE_BYTES,
  AVATAR_PACK_STATES,
  applyPackAvatarAcrossHosts,
  isValidAvatarPackAvatarId,
  isValidAvatarPackId,
  mergeAvatarPickerPacks,
  parsePackAvatarDataUrl,
  resolveAvatarLocalizedName,
  resolveAvatarPackLocaleText,
  validateAvatarSvg,
  validatePackAvatarBundle,
  type AvatarPackMode,
  type AvatarPackState,
  type AvatarPickerPackEntry,
  type InstalledAvatarPack,
  type PackAvatarAssetPayload,
  type PackAvatarBundle,
} from '@shared/avatar-packs'
import {
  BOT_AVATAR_MAX_BYTES,
  BOT_AVATAR_MIME_TYPES,
  BOT_AVATAR_PALETTES,
  BOT_AVATAR_STATES,
  botAvatarPreset,
  type BotAvatar,
  type BotAvatarExpressionState,
  type BotAvatarMimeType,
  type BotAvatarPalette,
  type BotAvatarPreset,
  type BotView,
} from '@shared/bots'
import { collectAvatarRigAssets } from '@shared/avatar-rig'
import { PortRequestError } from '@shared/port-rpc'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_AVATAR_DATA_URL_CHARS = 180_000
const MAX_UPLOAD_BASE64_CHARS = Math.ceil((BOT_AVATAR_MAX_BYTES * 4) / 3) + 16
const MAX_AVATAR_PACKS = 64
const MAX_PACK_AVATARS = 32
const MAX_ID_CHARS = 128

const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/
const SAFE_AVATAR_FILE_RE = /^[A-Za-z0-9._-]{1,80}$/
const BASE64_RE = /^[A-Za-z0-9+/]+={0,2}$/
const RASTER_DATA_URL_RE = /^data:image\/(?:png|jpeg|webp|gif);base64,([A-Za-z0-9+/]+={0,2})$/
const SVG_DATA_URL_RE = /^data:image\/svg\+xml;base64,([A-Za-z0-9+/]+={0,2})$/

const PALETTE_SET = new Set<string>(BOT_AVATAR_PALETTES)
const MIME_SET = new Set<string>(BOT_AVATAR_MIME_TYPES)
const STATE_SET = new Set<string>(BOT_AVATAR_STATES)

const UPLOAD_KEYS = new Set(['action', 'botId', 'mimeType', 'dataBase64', 'crop'])
const READ_KEYS = new Set(['action', 'botId', 'file', 'state'])
const LIST_PACKS_KEYS = new Set(['action'])
const APPLY_PACK_KEYS = new Set([
  'action',
  'botId',
  'packId',
  'avatarId',
  'palette',
  'sourceHostId',
  'bundle',
])
const READ_BUNDLE_KEYS = new Set(['action', 'packId', 'avatarId', 'sourceHostId'])
const CROP_KEYS = new Set(['x', 'y', 'scale'])

export const BOT_AVATAR_ACTIONS = [
  'uploadAvatar',
  'readAvatar',
  'listAvatarPacks',
  'applyPackAvatar',
  'readAvatarBundle',
] as const

export type BotAvatarAction = (typeof BOT_AVATAR_ACTIONS)[number]

export function isBotAvatarAction(action: unknown): action is BotAvatarAction {
  return typeof action === 'string' && (BOT_AVATAR_ACTIONS as readonly string[]).includes(action)
}

export interface WireBotAvatarCrop {
  x: number
  y: number
  scale: number
}

export interface WireBotAvatar {
  kind: 'preset' | 'monogram' | 'image' | 'pack'
  preset?: BotAvatarPreset
  text?: string
  palette: BotAvatarPalette
  packId?: string
  avatarId?: string
  mode?: AvatarPackMode
  states?: BotAvatarExpressionState[]
  crop?: WireBotAvatarCrop
  isImage?: true
}

export interface WireAvatarPackItem {
  id: string
  name: string
  mode: AvatarPackMode
  defaultPalette: BotAvatarPalette | null
  states: AvatarPackState[]
  previewDataUrl: string | null
}

export interface WireAvatarPack {
  id: string
  name: string
  sourceHostId: string | null
  avatars: WireAvatarPackItem[]
}

export type ParsedBotAvatarRequest =
  | {
      action: 'uploadAvatar'
      botId: string
      mimeType: BotAvatarMimeType
      dataBase64: string
      crop?: WireBotAvatarCrop
    }
  | {
      action: 'readAvatar'
      botId: string
      file?: string
      state?: BotAvatarExpressionState
    }
  | { action: 'listAvatarPacks' }
  | {
      action: 'applyPackAvatar'
      botId: string
      packId: string
      avatarId: string
      palette?: BotAvatarPalette
      sourceHostId?: string | null
      bundle?: PackAvatarBundle
    }
  | {
      action: 'readAvatarBundle'
      packId: string
      avatarId: string
      sourceHostId?: string | null
    }

type AvatarHostMethod =
  | 'bots.uploadAvatar'
  | 'bots.readAvatar'
  | 'bots.applyPackAvatar'
  | 'avatarPacks.list'
  | 'avatarPacks.readAvatar'
  | 'avatarPacks.asset'

export interface BotAvatarPort {
  request<M extends AvatarHostMethod>(
    method: M,
    params: HostContract[M]['params'],
  ): Promise<HostContract[M]['result']>
}

export interface LiveBotAvatarDeps<TWireBot> {
  /** Target host port (local host in local workspaces, remote host in remote workspaces). */
  port: BotAvatarPort
  /**
   * Optional local desktop host port when `targetHostId !== null`, enabling cross-host pack
   * listing and automatic bundle transfer from local avatar packs onto a remote Bot.
   */
  localPort?: BotAvatarPort
  /** Target host id (`null` for this computer / local host). */
  targetHostId?: string | null
  locale: () => string
  /** Ensures the Bot exists and returns its latest raw `BotView` (used to resolve state files). */
  ensureBot: (botId: string) => Promise<BotView | null>
  /** Projects and caches the updated `BotView` into the caller's wire representation. */
  trackBot: (updated: BotView) => TWireBot | null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(record: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(record)) {
    if (!allowed.has(key)) throw new PreviewError('invalid_request')
  }
}

function cleanSingleLine(value: unknown, max: number): string {
  if (typeof value !== 'string') return ''
  return value
    .replace(/\p{Cc}+/gu, ' ')
    .trim()
    .slice(0, max)
}

function safeId(value: unknown): string {
  if (typeof value !== 'string' || value.length === 0 || value.length > MAX_ID_CHARS) {
    throw new PreviewError('invalid_request')
  }
  if (!SAFE_ID_RE.test(value)) throw new PreviewError('invalid_request')
  return value
}

function decodeBase64Bounded(encoded: string, maxBytes: number): Uint8Array | null {
  if (encoded.length === 0 || encoded.length % 4 !== 0 || !BASE64_RE.test(encoded)) {
    return null
  }
  const pad = encoded.endsWith('==') ? 2 : encoded.endsWith('=') ? 1 : 0
  const expected = (encoded.length / 4) * 3 - pad
  if (expected <= 0 || expected > maxBytes) return null
  try {
    const buf = Buffer.from(encoded, 'base64')
    if (buf.byteLength !== expected) return null
    return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength)
  } catch {
    return null
  }
}

/**
 * Validates and returns a Bot avatar `data:` URL for PNG, JPEG, GIF, WebP, or safe SVG.
 * SVG payloads are decoded and verified through `@shared/avatar-packs`'s `validateAvatarSvg`.
 */
export function sanitizeAvatarDataUrl(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  if (raw.length === 0 || raw.length > MAX_AVATAR_DATA_URL_CHARS) return null

  const raster = RASTER_DATA_URL_RE.exec(raw)
  if (raster) {
    const bytes = decodeBase64Bounded(raster[1]!, AVATAR_PACK_MAX_IMAGE_BYTES)
    return bytes ? raw : null
  }

  const svg = SVG_DATA_URL_RE.exec(raw)
  if (svg) {
    const bytes = decodeBase64Bounded(svg[1]!, AVATAR_PACK_MAX_IMAGE_BYTES)
    if (!bytes) return null
    if (validateAvatarSvg(bytes) !== null) return null
    return raw
  }

  return null
}

/** Validates an optional image crop `{ x, y, scale }` matching `src/shared/bots.ts`. */
export function parseAvatarCrop(raw: unknown): WireBotAvatarCrop | undefined {
  if (raw === undefined || raw === null) return undefined
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, CROP_KEYS)
  const { x, y, scale } = raw
  if (
    typeof x !== 'number' ||
    typeof y !== 'number' ||
    typeof scale !== 'number' ||
    !Number.isFinite(x) ||
    !Number.isFinite(y) ||
    !Number.isFinite(scale) ||
    x < -100 ||
    x > 100 ||
    y < -100 ||
    y > 100 ||
    scale < 0.5 ||
    scale > 4
  ) {
    throw new PreviewError('invalid_request')
  }
  return { x, y, scale }
}

export function parseAvatarFileName(raw: unknown): string | undefined {
  if (raw === undefined || raw === null) return undefined
  if (typeof raw !== 'string' || !SAFE_AVATAR_FILE_RE.test(raw) || raw.includes('..')) {
    throw new PreviewError('invalid_request')
  }
  return raw
}

export function parseAvatarExpressionState(raw: unknown): BotAvatarExpressionState | undefined {
  if (raw === undefined || raw === null) return undefined
  if (typeof raw !== 'string' || !STATE_SET.has(raw)) {
    throw new PreviewError('invalid_request')
  }
  return raw as BotAvatarExpressionState
}

function parseOptionalSourceHostId(raw: unknown): string | null | undefined {
  if (raw === undefined) return undefined
  if (raw === null) return null
  return safeId(raw)
}

/**
 * Resolves the safe avatar filename to read for a Bot from an expression `state` or explicit
 * `file`, strictly allowlisting explicit filenames against the Bot's own avatar descriptor.
 */
export function resolveBotAvatarFile(
  avatar: BotAvatar | undefined,
  options: { file?: string; state?: BotAvatarExpressionState },
): string | undefined {
  if (!avatar || (avatar.kind !== 'pack' && avatar.kind !== 'image')) {
    if (options.file !== undefined) throw new PreviewError('not_found')
    return undefined
  }

  if (options.file !== undefined) {
    const allowed = new Set<string>()
    if (SAFE_AVATAR_FILE_RE.test(avatar.file)) allowed.add(avatar.file)
    if (avatar.kind === 'pack') {
      if (avatar.stateFiles) {
        for (const f of Object.values(avatar.stateFiles)) {
          if (typeof f === 'string' && SAFE_AVATAR_FILE_RE.test(f)) allowed.add(f)
        }
      }
      if (avatar.rigFile && SAFE_AVATAR_FILE_RE.test(avatar.rigFile)) allowed.add(avatar.rigFile)
      if (avatar.rigAssets) {
        for (const f of avatar.rigAssets) {
          if (typeof f === 'string' && SAFE_AVATAR_FILE_RE.test(f)) allowed.add(f)
        }
      }
    }
    if (!allowed.has(options.file)) {
      throw new PreviewError('invalid_request')
    }
    return options.file
  }

  if (options.state !== undefined && avatar.kind === 'pack') {
    const stateFile = avatar.stateFiles?.[options.state]
    if (typeof stateFile === 'string' && SAFE_AVATAR_FILE_RE.test(stateFile)) {
      return stateFile
    }
    return SAFE_AVATAR_FILE_RE.test(avatar.file) ? avatar.file : undefined
  }

  return SAFE_AVATAR_FILE_RE.test(avatar.file) ? avatar.file : undefined
}

/** Projects a `BotAvatar` into a wire-safe descriptor preserving 5-state metadata & crop. */
export function projectBotAvatar(
  avatar: BotAvatar | undefined,
  fallbackName: string,
): WireBotAvatar {
  if (avatar?.kind === 'preset') {
    const palette: BotAvatarPalette = PALETTE_SET.has(avatar.palette) ? avatar.palette : 'fox'
    const preset: BotAvatarPreset = botAvatarPreset(avatar.preset) ?? 'fox'
    return { kind: 'preset', preset, palette }
  }
  if (avatar?.kind === 'monogram') {
    const palette: BotAvatarPalette = PALETTE_SET.has(avatar.palette) ? avatar.palette : 'fox'
    const text = cleanSingleLine(avatar.text, 4) || fallbackName.slice(0, 1).toUpperCase() || 'B'
    return { kind: 'monogram', text, palette }
  }
  // Never expose local filesystem avatar file names or paths on the wire.
  if (avatar?.kind === 'pack') {
    const palette: BotAvatarPalette =
      avatar.palette && PALETTE_SET.has(avatar.palette) ? avatar.palette : 'fox'
    const states: BotAvatarExpressionState[] = ['idle']
    if (avatar.stateFiles) {
      for (const st of BOT_AVATAR_STATES) {
        const candidate = avatar.stateFiles[st]
        if (typeof candidate === 'string' && SAFE_AVATAR_FILE_RE.test(candidate)) {
          if (!states.includes(st)) states.push(st)
        }
      }
    }
    return {
      kind: 'pack',
      palette,
      mode: avatar.mode === 'tinted' ? 'tinted' : 'fullBleed',
      ...(isValidAvatarPackId(avatar.packId) ? { packId: avatar.packId } : {}),
      ...(isValidAvatarPackAvatarId(avatar.avatarId) ? { avatarId: avatar.avatarId } : {}),
      states,
      isImage: true,
    }
  }
  if (avatar?.kind === 'image') {
    let crop: WireBotAvatarCrop | undefined
    if (avatar.crop) {
      try {
        crop = parseAvatarCrop(avatar.crop)
      } catch {
        crop = undefined
      }
    }
    return {
      kind: 'image',
      palette: 'fox',
      ...(crop ? { crop } : {}),
      isImage: true,
    }
  }
  const initial = cleanSingleLine(fallbackName, 2).slice(0, 1).toUpperCase() || 'B'
  return { kind: 'monogram', text: initial, palette: 'fox' }
}

/** Projects merged local + remote avatar packs, keeping sanitized SVG & raster previews. */
export function projectAvatarPickerPacks(
  entries: readonly AvatarPickerPackEntry[],
  locale: string,
): WireAvatarPack[] {
  const out: WireAvatarPack[] = []
  for (const { pack, sourceHostId } of entries.slice(0, MAX_AVATAR_PACKS)) {
    if (!pack || !isValidAvatarPackId(pack.id)) continue
    const loc = resolveAvatarPackLocaleText(pack, locale)
    const name = cleanSingleLine(loc.name, 80) || pack.id
    const avatars: WireAvatarPackItem[] = []
    for (const av of (Array.isArray(pack.avatars) ? pack.avatars : []).slice(0, MAX_PACK_AVATARS)) {
      if (!av || !isValidAvatarPackAvatarId(av.id)) continue
      const avName =
        cleanSingleLine(resolveAvatarLocalizedName(av.name, av.locales, locale), 60) || av.id
      const states: AvatarPackState[] = []
      for (const st of AVATAR_PACK_STATES) {
        if (typeof av.states?.[st] === 'string' && av.states[st]) states.push(st)
      }
      if (!states.includes('idle')) states.unshift('idle')
      avatars.push({
        id: av.id,
        name: avName,
        mode: av.mode === 'tinted' ? 'tinted' : 'fullBleed',
        defaultPalette:
          av.defaultPalette && PALETTE_SET.has(av.defaultPalette) ? av.defaultPalette : null,
        states,
        previewDataUrl: sanitizeAvatarDataUrl(pack.previews?.[av.id]),
      })
    }
    if (avatars.length > 0) {
      out.push({ id: pack.id, name, sourceHostId, avatars })
    }
  }
  return out
}

export function parseBotAvatarRequest(data: unknown): ParsedBotAvatarRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const { action } = data
  if (!isBotAvatarAction(action)) throw new PreviewError('invalid_request')

  switch (action) {
    case 'uploadAvatar': {
      assertAllowedKeys(data, UPLOAD_KEYS)
      const botId = safeId(data.botId)
      if (typeof data.mimeType !== 'string' || !MIME_SET.has(data.mimeType)) {
        throw new PreviewError('invalid_request')
      }
      if (
        typeof data.dataBase64 !== 'string' ||
        data.dataBase64.length === 0 ||
        data.dataBase64.length > MAX_UPLOAD_BASE64_CHARS ||
        !BASE64_RE.test(data.dataBase64)
      ) {
        throw new PreviewError('invalid_request')
      }
      const crop = parseAvatarCrop(data.crop)
      return {
        action,
        botId,
        mimeType: data.mimeType as BotAvatarMimeType,
        dataBase64: data.dataBase64,
        ...(crop ? { crop } : {}),
      }
    }
    case 'readAvatar': {
      assertAllowedKeys(data, READ_KEYS)
      const botId = safeId(data.botId)
      const file = parseAvatarFileName(data.file)
      const state = parseAvatarExpressionState(data.state)
      return {
        action,
        botId,
        ...(file !== undefined ? { file } : {}),
        ...(state !== undefined ? { state } : {}),
      }
    }
    case 'listAvatarPacks': {
      assertAllowedKeys(data, LIST_PACKS_KEYS)
      return { action }
    }
    case 'applyPackAvatar': {
      assertAllowedKeys(data, APPLY_PACK_KEYS)
      const botId = safeId(data.botId)
      if (!isValidAvatarPackId(data.packId) || !isValidAvatarPackAvatarId(data.avatarId)) {
        throw new PreviewError('invalid_request')
      }
      let palette: BotAvatarPalette | undefined
      if (data.palette !== undefined && data.palette !== null) {
        if (typeof data.palette !== 'string' || !PALETTE_SET.has(data.palette)) {
          throw new PreviewError('invalid_request')
        }
        palette = data.palette as BotAvatarPalette
      }
      const sourceHostId = parseOptionalSourceHostId(data.sourceHostId)
      let bundle: PackAvatarBundle | undefined
      if (data.bundle !== undefined && data.bundle !== null) {
        const checked = validatePackAvatarBundle(data.bundle)
        if (!checked.ok) throw new PreviewError('invalid_request')
        bundle = checked.bundle
      }
      return {
        action,
        botId,
        packId: data.packId,
        avatarId: data.avatarId,
        ...(palette !== undefined ? { palette } : {}),
        ...(sourceHostId !== undefined ? { sourceHostId } : {}),
        ...(bundle !== undefined ? { bundle } : {}),
      }
    }
    case 'readAvatarBundle': {
      assertAllowedKeys(data, READ_BUNDLE_KEYS)
      if (!isValidAvatarPackId(data.packId) || !isValidAvatarPackAvatarId(data.avatarId)) {
        throw new PreviewError('invalid_request')
      }
      const sourceHostId = parseOptionalSourceHostId(data.sourceHostId)
      return {
        action,
        packId: data.packId,
        avatarId: data.avatarId,
        ...(sourceHostId !== undefined ? { sourceHostId } : {}),
      }
    }
  }
}

function classifyAvatarError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (
    error instanceof PortRequestError ||
    (error instanceof Error && error.name === 'PortRequestError' && 'code' in error)
  ) {
    const code = (error as { code?: unknown }).code
    if (code === 'not_found') return 'not_found'
    if (code === 'conflict') return 'conflict'
    if (code === 'forbidden' || code === 'restricted') return 'operation_restricted'
    if (code === 'invalid_params') return 'invalid_request'
  }
  return toSafeErrorCode(error, fallback)
}

export class LiveBotAvatarService<TWireBot> {
  private readonly targetHostId: string | null

  constructor(private readonly deps: LiveBotAvatarDeps<TWireBot>) {
    this.targetHostId = deps.targetHostId ?? null
  }

  private portForHost(hostId: string | null): BotAvatarPort {
    if (hostId === this.targetHostId) return this.deps.port
    if (hostId === null && this.deps.localPort) return this.deps.localPort
    return this.deps.port
  }

  private async readBundleWithFallback(
    hostId: string | null,
    packId: string,
    avatarId: string,
  ): Promise<PackAvatarBundle | null> {
    const port = this.portForHost(hostId)
    try {
      const res = await port.request('avatarPacks.readAvatar', { packId, avatarId })
      if (!res?.bundle) return null
      const checked = validatePackAvatarBundle(res.bundle)
      return checked.ok ? checked.bundle : null
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      const isUnknown =
        (error instanceof PortRequestError && error.code === 'unknown_method') ||
        /unknown method|method not found|not implemented|no handler/i.test(msg)
      if (!isUnknown) throw error
    }

    // Legacy host fallback: reconstruct bundle from `avatarPacks.list` + `avatarPacks.asset`.
    const listed = await port.request('avatarPacks.list', undefined)
    const pack = (listed?.packs ?? []).find((p) => p.id === packId)
    const avatar = pack?.avatars.find((a) => a.id === avatarId)
    if (!pack || !avatar) return null

    const loadAsset = async (assetPath: string): Promise<PackAvatarAssetPayload | null> => {
      const res = await port.request('avatarPacks.asset', { packId, path: assetPath })
      return res?.dataUrl ? parsePackAvatarDataUrl(res.dataUrl) : null
    }

    const idle = await loadAsset(avatar.states.idle)
    if (!idle) return null
    const files: PackAvatarBundle['files'] = { idle }
    for (const st of AVATAR_PACK_STATES) {
      if (st === 'idle') continue
      const rel = avatar.states[st]
      if (!rel) continue
      const asset = await loadAsset(rel)
      if (!asset) return null
      files[st] = asset
    }

    let rigAssetFiles: Record<string, PackAvatarAssetPayload> | undefined
    if (avatar.rig) {
      const refs = collectAvatarRigAssets(avatar.rig)
      if (refs.length > 0) {
        rigAssetFiles = {}
        for (const rel of refs) {
          const asset = await loadAsset(rel)
          if (!asset) return null
          rigAssetFiles[rel] = asset
        }
      }
    }

    const candidate: PackAvatarBundle = {
      mode: avatar.mode,
      ...(avatar.defaultPalette ? { defaultPalette: avatar.defaultPalette } : {}),
      files,
      ...(avatar.rig ? { rig: avatar.rig } : {}),
      ...(rigAssetFiles ? { rigAssetFiles } : {}),
    }
    const checked = validatePackAvatarBundle(candidate)
    return checked.ok ? checked.bundle : null
  }

  async handle(data: unknown): Promise<unknown> {
    const req = parseBotAvatarRequest(data)
    switch (req.action) {
      case 'uploadAvatar': {
        await this.deps.ensureBot(req.botId)
        let updated: BotView
        try {
          updated = await this.deps.port.request('bots.uploadAvatar', {
            botId: req.botId,
            mimeType: req.mimeType,
            dataBase64: req.dataBase64,
            ...(req.crop ? { crop: req.crop } : {}),
          })
        } catch (error) {
          throw new PreviewError(classifyAvatarError(error, 'request_failed'))
        }
        const bot = this.deps.trackBot(updated)
        if (!bot) throw new PreviewError('request_failed')
        return { action: 'uploadAvatar' as const, bot }
      }

      case 'readAvatar': {
        const rawBot = await this.deps.ensureBot(req.botId)
        const resolvedFile = resolveBotAvatarFile(rawBot?.avatar, {
          file: req.file,
          state: req.state,
        })
        try {
          const res = await this.deps.port.request('bots.readAvatar', {
            botId: req.botId,
            ...(resolvedFile !== undefined ? { file: resolvedFile } : {}),
          })
          return {
            action: 'readAvatar' as const,
            botId: req.botId,
            ...(req.state !== undefined ? { state: req.state } : {}),
            dataUrl: sanitizeAvatarDataUrl(res?.dataUrl),
          }
        } catch (error) {
          throw new PreviewError(classifyAvatarError(error, 'request_failed'))
        }
      }

      case 'listAvatarPacks': {
        try {
          const targetRes = await this.deps.port.request('avatarPacks.list', undefined)
          const targetPacks: InstalledAvatarPack[] = Array.isArray(targetRes?.packs)
            ? targetRes.packs
            : []
          let localPacks: InstalledAvatarPack[] = []
          if (this.targetHostId !== null && this.deps.localPort) {
            try {
              const localRes = await this.deps.localPort.request('avatarPacks.list', undefined)
              if (Array.isArray(localRes?.packs)) localPacks = localRes.packs
            } catch {
              // Local pack discovery is best-effort when browsing a remote host.
            }
          }
          const merged = mergeAvatarPickerPacks(this.targetHostId, targetPacks, localPacks)
          return {
            action: 'listAvatarPacks' as const,
            packs: projectAvatarPickerPacks(merged, this.deps.locale()),
          }
        } catch (error) {
          throw new PreviewError(classifyAvatarError(error, 'request_failed'))
        }
      }

      case 'applyPackAvatar': {
        await this.deps.ensureBot(req.botId)
        let updated: BotView
        try {
          if (req.bundle !== undefined) {
            updated = await this.deps.port.request('bots.applyPackAvatar', {
              botId: req.botId,
              packId: req.packId,
              avatarId: req.avatarId,
              ...(req.palette !== undefined ? { palette: req.palette } : {}),
              bundle: req.bundle,
            })
          } else {
            updated = await applyPackAvatarAcrossHosts(
              {
                botId: req.botId,
                targetHostId: this.targetHostId,
                packId: req.packId,
                avatarId: req.avatarId,
                palette: req.palette,
                sourceHostId: req.sourceHostId,
              },
              {
                applyOnHost: (_hostId, params) =>
                  this.deps.port.request('bots.applyPackAvatar', params),
                readBundleFromHost: async (hostId, packId, avatarId) => {
                  const res = await this.portForHost(hostId).request('avatarPacks.readAvatar', {
                    packId,
                    avatarId,
                  })
                  if (!res?.bundle) return null
                  const checked = validatePackAvatarBundle(res.bundle)
                  return checked.ok ? checked.bundle : null
                },
                listPacksOnHost: async (hostId) => {
                  const res = await this.portForHost(hostId).request('avatarPacks.list', undefined)
                  return Array.isArray(res?.packs) ? res.packs : []
                },
                readAssetDataUrlOnHost: async (hostId, packId, assetPath) => {
                  const res = await this.portForHost(hostId).request('avatarPacks.asset', {
                    packId,
                    path: assetPath,
                  })
                  return res?.dataUrl ?? null
                },
              },
            )
          }
        } catch (error) {
          throw new PreviewError(classifyAvatarError(error, 'request_failed'))
        }
        const bot = this.deps.trackBot(updated)
        if (!bot) throw new PreviewError('request_failed')
        return { action: 'applyPackAvatar' as const, bot }
      }

      case 'readAvatarBundle': {
        try {
          const bundle = await this.readBundleWithFallback(
            req.sourceHostId ?? null,
            req.packId,
            req.avatarId,
          )
          return {
            action: 'readAvatarBundle' as const,
            packId: req.packId,
            avatarId: req.avatarId,
            bundle,
          }
        } catch (error) {
          throw new PreviewError(classifyAvatarError(error, 'request_failed'))
        }
      }
    }
  }
}
