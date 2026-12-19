// A native theme editor changes one declarative field at a time. Keep existing
// tweaks (including CSS) on disk and let ThemeStore validate the complete edit.
import { Buffer } from 'node:buffer'
import { lstat, open } from 'node:fs/promises'
import { basename, isAbsolute } from 'node:path'
import { classifyThemeAsset } from '@shared/theme-package'
import {
  INLINE_CODE_PRESETS,
  colorToPickerHex,
  emptyThemeTweak,
  inlineCodeContrastRatio,
  matchInlineCodePreset,
  setInlineCodeColors,
  type ThemeTweak,
  type ThemeBackgroundPatch,
} from '@shared/theme-tweaks'
import {
  THEME_ASSET_MAX_BYTES,
  THEME_BACKGROUND_FITS,
  THEME_BACKGROUND_REGIONS,
  THEME_FONTS,
  parseColor,
  resolveThemeBackgrounds,
  themePinnedMode,
  themeVariant,
  type Theme,
  type ThemeMode,
} from '@shared/themes'
import type { ThemeStore } from '../../../src/host-services/themes'
import { PreviewError } from './protocol'
import { CODE_PRESETS } from './theme-presets'
import { BUILTIN_COLORS, darkenFixes } from './live-theme-colors'

function validate(ok: unknown): asserts ok {
  if (!ok) throw new PreviewError('invalid_request')
}

function effective(theme: Theme | null, mode: ThemeMode) {
  const colors = themeVariant(theme, mode)?.colors
  const fallback = BUILTIN_COLORS[mode]
  return {
    surface: colors?.['bg-app'] ?? fallback['bg-app'],
    fg: colors?.['code-inline'] ?? fallback['code-inline'],
    bg: colors?.['bg-code-inline'] ?? fallback['bg-code-inline'],
  }
}
const families = (theme: Theme | null) => [
  ...new Set((theme?.fonts?.faces ?? []).map((f) => f.family)),
]
export const codeChoices = Object.entries(CODE_PRESETS)
  .map(([value, preset]) => ({ value, label: preset[0]! }))
  .sort((a, b) => a.label.localeCompare(b.label, 'en'))

export function themeEditor(theme: Theme | null, tweak: ThemeTweak = emptyThemeTweak()) {
  const modeState = (mode: ThemeMode) => {
    const variant = tweak[mode]
    const code = variant?.code
    const { surface, fg, bg } = effective(theme, mode)
    const contrast = inlineCodeContrastRatio(fg, bg, surface)
    const inline = {
      preset: matchInlineCodePreset(tweak, mode),
      fg,
      bg,
      foreground: colorToPickerHex(fg, surface),
      background: colorToPickerHex(bg, surface),
      ratio: contrast?.ratio,
      meets: contrast?.meetsAA,
    }
    const layers = resolveThemeBackgrounds(theme, mode)
    const backgrounds = Object.fromEntries(
      THEME_BACKGROUND_REGIONS.flatMap((region) => {
        const layer = layers?.[region]
        if (!layer) return []
        return [
          [
            region,
            {
              fit: layer.fit ?? 'cover',
              blur: layer.blur ?? 0,
              overlayOpacity: layer.overlay ? (layer.overlayOpacity ?? 0.5) : 0,
              overridden: !!(
                variant?.backgrounds?.[region]?.src || tweak.backgrounds?.[region]?.src
              ),
            },
          ],
        ]
      }),
    )
    return {
      code: code && Object.hasOwn(CODE_PRESETS, code) ? code : undefined,
      inline,
      backgrounds,
    }
  }
  return {
    prose: tweak.fonts?.prose,
    faces: families(theme),
    light: modeState('light'),
    dark: modeState('dark'),
  }
}

async function selectedImage(path: unknown) {
  validate(
    typeof path === 'string' && isAbsolute(path) && path.length <= 32768 && !path.includes('\0'),
  )
  const asset = classifyThemeAsset(basename(path))
  validate(asset.ok && (asset.kind === 'image' || asset.kind === 'svg') && asset.ext !== '.avif')
  const file = await lstat(path)
  validate(file.isFile() && file.size > 0 && file.size <= THEME_ASSET_MAX_BYTES[asset.kind])
  const handle = await open(path, 'r')
  try {
    const opened = await handle.stat()
    validate(
      opened.isFile() &&
        opened.ino === file.ino &&
        opened.dev === file.dev &&
        opened.size === file.size,
    )
    const data = Buffer.alloc(file.size)
    let received = 0
    while (received < file.size) {
      const { bytesRead } = await handle.read(data, received, file.size - received, received)
      validate(bytesRead > 0)
      received += bytesRead
    }
    const end = await handle.stat()
    validate(end.size === file.size && end.mtimeMs === file.mtimeMs)
    return { name: basename(path), data }
  } finally {
    await handle.close()
  }
}

export async function editTheme(store: ThemeStore, id: string, data: Record<string, unknown>) {
  const base = store.themeById(id)?.theme ?? null
  const theme = store.effectiveTheme(id)
  const draft = structuredClone(store.state().tweaks?.[id]?.tweak ?? emptyThemeTweak())
  const { field, mode, value } = data
  const pinned = themePinnedMode(base)
  let added: string | undefined
  const save = async () => {
    const result = await store.setTweak(id, { tweak: draft })
    validate(result.ok)
  }
  if (field === 'prose') {
    validate(data.mode === undefined && data.region === undefined)
    if (value === null) {
      if (draft.fonts) delete draft.fonts.prose
    } else {
      validate(
        typeof value === 'string' && [...THEME_FONTS.prose, ...families(theme)].includes(value),
      )
      draft.fonts ??= {}
      draft.fonts.prose = value
    }
    return save()
  }
  validate((mode === 'light' || mode === 'dark') && (!pinned || pinned === mode))
  const variant = draft[mode] ?? (draft[mode] = {})
  if (field === 'code') {
    validate(data.region === undefined)
    if (value === null) delete variant.code
    else {
      validate(typeof value === 'string' && Object.hasOwn(CODE_PRESETS, value))
      variant.code = value
    }
  } else if (field === 'darken') {
    // Apply the measured fixes for this mode. Never accept an asset path,
    // color or opacity supplied by the renderer for a contrast correction.
    validate(value === null)
    const fixes = darkenFixes(theme, mode).filter(
      (fix) => data.region === undefined || data.region === fix.region,
    )
    validate(fixes.length > 0)
    variant.backgrounds ??= {}
    const pictures = resolveThemeBackgrounds(theme, mode)
    for (const { region, overlay, overlayOpacity } of fixes) {
      const current = pictures?.[region]
      validate(current?.src)
      const previous = variant.backgrounds[region]
      variant.backgrounds[region] = {
        ...previous,
        src: previous?.src ?? current.src,
        overlay,
        overlayOpacity,
      }
    }
  } else if (field === 'inline') {
    validate(data.region === undefined)
    const preset = INLINE_CODE_PRESETS.find((p) => p.id === value)
    validate(value === null || preset)
    setInlineCodeColors(draft, mode, preset?.[mode] ?? null)
  } else if (field === 'inlineColors') {
    validate(
      data.region === undefined && value && typeof value === 'object' && !Array.isArray(value),
    )
    const colors = value as Record<string, unknown>
    const { fg, bg } = colors
    validate(
      Object.keys(colors).length === 2 &&
        typeof fg === 'string' &&
        typeof bg === 'string' &&
        fg.length <= 100 &&
        bg.length <= 100 &&
        parseColor(fg) &&
        parseColor(bg),
    )
    setInlineCodeColors(draft, mode, { fg, bg })
  } else if (field === 'inlineFg' || field === 'inlineBg') {
    validate(
      data.region === undefined &&
        typeof value === 'string' &&
        value.length <= 100 &&
        parseColor(value),
    )
    setInlineCodeColors(draft, mode, field === 'inlineFg' ? { fg: value } : { bg: value })
  } else {
    const region = THEME_BACKGROUND_REGIONS.find((key) => key === data.region)
    validate(region)
    const current = resolveThemeBackgrounds(theme, mode)?.[region]
    if (field === 'resetPicture') {
      validate(value === null)
      if (variant.backgrounds) delete variant.backgrounds[region]
      if (draft.backgrounds) delete draft.backgrounds[region]
      return save()
    }
    const patch: ThemeBackgroundPatch = { ...variant.backgrounds?.[region] }
    patch.src ??= current?.src
    const surface = effective(theme, mode).surface
    const overlay =
      current?.overlay && parseColor(current.overlay)
        ? current.overlay
        : parseColor(surface)
          ? surface
          : colorToPickerHex(surface)
    if (field === 'picture') {
      validate(data.action === 'themePicture' && data.confirmed === true)
      const { name, data: bytes } = await selectedImage(data.path)
      const result = await store.addTweakAssetBytes(id, 'background', name, bytes)
      validate(result.status === 'added')
      added = result.asset
      patch.src = added
      patch.fit = current?.fit ?? 'cover'
      patch.position = current?.position ?? 'center'
      patch.overlay = overlay
      patch.overlayOpacity = current?.overlayOpacity ?? 0.72
    } else {
      validate(current && patch.src)
      if (field === 'fit') {
        const fit = THEME_BACKGROUND_FITS.find((key) => key === value)
        validate(fit)
        patch.fit = fit
      } else if (field === 'blur') {
        validate(typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 64)
        patch.blur = value
      } else if (field === 'overlayOpacity') {
        validate(typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 1)
        patch.overlay = overlay
        patch.overlayOpacity = value
      } else throw new PreviewError('invalid_request')
    }
    variant.backgrounds ??= {}
    variant.backgrounds[region] = patch
  }
  try {
    await save()
  } catch (error) {
    // The host minted this asset path in this operation. Do not remove or
    // overwrite any older assets when validation or the final write fails.
    if (added) await store.removeTweakAsset(id, added)
    throw error
  }
}
