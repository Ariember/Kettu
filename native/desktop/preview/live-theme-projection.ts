// Project only declarative, validated values used by native controls. Source
// paths, CSS, arbitrary attributes and scripts never travel to the renderer.
import type { ThemeStore } from '../../../src/host-services/themes'
import { NOTIFICATION_SOUND_SCENARIOS } from '@shared/notification-sounds'
import { communityName } from '@shared/market-community'
import type { MarketListing, MarketThemePart } from '@shared/market-publish'
import type { SettingsFile } from '@shared/settings'
import { resolveThemeFileIcon, resolveThemeUiIcon } from '@shared/theme-icons'
import { readThemeMix, resolveMixOwner, type ThemeMixSlot } from '@shared/theme-mix'
import { resolvePreviewStageColors } from '@shared/theme-style'
import {
  BUILTIN_THEME_ID,
  PREVIEW_TOKENS,
  THEME_BACKGROUND_REGIONS,
  THEME_MIX_PARTS,
  THEME_MODES,
  gradientFallbackColor,
  isThemeBackgroundToken,
  isThemeToken,
  parseColor,
  parseGradient,
  resolveThemeBackgrounds,
  resolveThemeIcons,
  resolveThemeLocalizedText,
  resolveThemeWindow,
  themeFallbacks,
  themeHasMixPart,
  themePinnedMode,
  themePreviewAsset,
  themeVariant,
  type Theme,
  type ThemeColors,
  type ThemeMode,
  type InstalledTheme,
  type Rgba,
} from '@shared/themes'
import { codeChoices, themeEditor } from './live-theme-edit'
import { BUILTIN_COLORS, darkenFixes, themeColors, themeContrast } from './live-theme-colors'
import { ThemeAssets } from './live-theme-assets'
import { cssTokens } from './live-theme-css-tokens'
import {
  DEFAULT_CODE_BLOCK_BG,
  liftColorContrast,
  sanitizePackageCodeTheme,
} from '@shared/code-contrast'
import { validateThemeAssetBytes, type CheckedThemePackage } from '@shared/theme-package'
import { CODE_PRESETS } from './theme-presets'
import { SYNTAX_KEYS, syntaxRoles } from './theme-scopes'

// Badge order and categories match installed-themes.tsx and theme-hooks.tsx.
const SHAPE_TOKEN = /^(?:radius(?:$|[-])|hairline$|border-width|elevation-|blur-)/
const TYPE_TOKEN = /^(?:type-|line-height-|letter-spacing-|weight-)/
const DENSITY_TOKEN =
  /^(?:spacing-scale$|row-height$|sidebar-row-height$|control-height|button-height$|card-header$|top-bar$|sheet-gap$|composer-min$)/

/** Derives theme part badges from an installed theme manifest. */
function themePartsOf(theme: Theme, hasCss?: boolean): MarketThemePart[] {
  const parts: MarketThemePart[] = []
  const hasColors =
    Boolean(theme.light?.colors && Object.keys(theme.light.colors).length > 0) ||
    Boolean(theme.dark?.colors && Object.keys(theme.dark.colors).length > 0)
  if (hasColors) parts.push('colors')
  if (
    theme.fonts &&
    Boolean(
      theme.fonts.ui ||
      theme.fonts.prose ||
      theme.fonts.code ||
      theme.fonts.heading ||
      (theme.fonts.faces && theme.fonts.faces.length > 0),
    )
  ) {
    parts.push('fonts')
  }
  const tokenKeys = Object.keys(theme.tokens ?? {})
  if (theme.window || tokenKeys.some((k) => SHAPE_TOKEN.test(k))) {
    parts.push('shape')
  }
  if (tokenKeys.some((k) => TYPE_TOKEN.test(k))) {
    parts.push('type')
  }
  if (tokenKeys.some((k) => DENSITY_TOKEN.test(k))) {
    parts.push('density')
  }
  if (
    tokenKeys.some((k) => !SHAPE_TOKEN.test(k) && !TYPE_TOKEN.test(k) && !DENSITY_TOKEN.test(k))
  ) {
    parts.push('components')
  }
  if (themeHasMixPart(theme, 'backgrounds')) parts.push('background')
  if (themeHasMixPart(theme, 'fileIcons')) parts.push('icons')
  if (themeHasMixPart(theme, 'sounds')) parts.push('sounds')
  if (themeHasMixPart(theme, 'code')) parts.push('code')
  if (hasCss) parts.push('css')
  return parts
}

// Numeric theme.css declarations consumed by the native desktop. A theme
// setting a base radius inherits the same dependent corners in each mode.
// Individual slots, including those set to zero, take precedence.
const previewDimensions = [
  'spacing-scale',
  'message-agent-radius',
  'message-agent-padding-x',
  'message-agent-padding-y',
  'message-agent-border-width',
  'composer-border-width',
  'code-block-border-width',
  'code-block-header-height',
  'status-dot-radius',
  'status-dot-size',
  'subagent-radius',
  'tab-height',
  'tab-radius',
  'radius-sm',
  'radius-md',
  'line-height-prose',
  'line-height-prose-user',
  'line-height-code',
  'border-width',
  'hairline',
] as const
const geometry = new Set([
  'radius',
  'radius-card',
  'radius-modal',
  'radius-segments',
  'radius-segment',
  'switch-width',
  'switch-height',
  'switch-radius',
  'switch-thumb-radius',
  'button-radius',
  'button-radius-sm',
  'radius-xl',
  'code-block-radius',
  'composer-radius',
  'sidebar-item-radius',
  'message-user-radius',
  'message-user-padding-x',
  'message-user-padding-y',
  'message-user-border-width',
])
function nativeGeometry(tokens: Record<string, unknown>, assets: ThemeAssets) {
  const values: Record<string, number> = {}
  for (const [key, value] of Object.entries(tokens)) {
    if (key === 'motion-none') continue
    if (geometry.has(key) && typeof value === 'number' && Number.isFinite(value)) {
      values[key] = value
    } else {
      assets.unsupported.add('styleTokens')
    }
  }
  const base = values.radius
  if (base !== undefined) {
    values['radius-card'] ??= base * 2
    values['radius-modal'] ??= base * 2
    values['radius-segments'] ??= (base * 4) / 3
    values['radius-segment'] ??= base
    values['switch-radius'] ??= base
    values['code-block-radius'] ??= base * 1.6
    values['composer-radius'] ??= (base * 8) / 3
    values['sidebar-item-radius'] ??= (base * 4) / 3
    values['button-radius'] ??= values['radius-xl'] ?? base * 1.6
    values['button-radius-sm'] ??= (base * 7) / 6
  }
  if (values['radius-xl'] !== undefined) values['button-radius'] ??= values['radius-xl']
  if (values['radius-card'] !== undefined) values['message-user-radius'] ??= values['radius-card']
  const track = values['switch-radius']
  if (track !== undefined) values['switch-thumb-radius'] ??= Math.max(0, track - 1.5)
  const spacing = tokens['spacing-scale']
  if (typeof spacing === 'number') {
    // Other density tokens are not applied globally, keep the compatibility notice.
    values['message-user-padding-x'] ??= 14 * spacing
    values['message-user-padding-y'] ??= 8 * spacing
  }
  return values
}

const images = ['image', 'svg'] as const
const packed = (value: Rgba) =>
  [value.r, value.g, value.b, value.a].reduce(
    (n, v) => n * 256 + Math.round(255 * Math.min(1, Math.max(0, v))),
    0,
  )

function colors(
  theme: Theme | null,
  mode: ThemeMode,
  assets?: ThemeAssets,
  preview = false,
  overrides: ThemeColors = {},
) {
  const palette: Record<string, number> = Object.create(null)
  const valid: ThemeColors = {}
  const values = {
    ...(preview ? themeColors(theme, mode) : themeVariant(theme, mode)?.colors),
    ...overrides,
  }
  for (const [token, value] of Object.entries(values)) {
    if (!isThemeToken(token) || typeof value !== 'string') continue
    const plain = parseColor(value)
    const gradient = !plain && isThemeBackgroundToken(token) ? parseGradient(value) : null
    const resolved = plain ?? (gradient && gradientFallbackColor(gradient))
    if (!resolved) continue
    if (gradient) assets?.unsupported.add('gradient')
    palette[token] = packed(resolved)
    valid[token] = value
  }
  for (const [token, from] of themeFallbacks(valid)) {
    if (palette[from] !== undefined) palette[token] = palette[from]!
  }
  return palette
}

// The renderer receives only concrete colors and known text styles. A
// TextMate registration can never take ownership of the editor background.
async function syntaxColors(
  store: ThemeStore,
  owner: string,
  code: string | undefined,
  mode: ThemeMode,
  surface: number | undefined,
  assets: ThemeAssets,
) {
  const output: Record<string, { color?: number; bold: boolean; italic: boolean }> =
    Object.create(null)
  if (!code) return output
  const bg =
    surface === undefined
      ? DEFAULT_CODE_BLOCK_BG[mode]
      : {
          r: (surface >>> 24) / 255,
          g: ((surface >>> 16) & 255) / 255,
          b: ((surface >>> 8) & 255) / 255,
          a: 1,
        }
  function add(key: string, foreground?: string, fontStyle?: string) {
    const color = foreground ? parseColor(foreground) : null
    const words = fontStyle?.split(' ') ?? []
    if (!color && !words.length) return
    output[key] = {
      ...(color ? { color: packed(liftColorContrast(color, bg)) } : {}),
      bold: words.includes('bold'),
      italic: words.includes('italic'),
    }
  }
  if (code.startsWith('assets/')) {
    const file = await store.readPackageAssetBytes(owner, code)
    if (!file || !validateThemeAssetBytes(code, file.bytes, ['code']).ok) {
      assets.unsupported.add('code')
      return output
    }
    const theme = sanitizePackageCodeTheme(JSON.parse(file.bytes.toString('utf8')), 'package', mode)
    if (!theme) {
      assets.unsupported.add('code')
      return output
    }
    add('editor', theme.fg)
    add('gutter', theme.colors['editorLineNumber.foreground'])
    const roles = syntaxRoles(theme.settings)
    SYNTAX_KEYS.forEach((name, i) => add(name, roles[i]?.foreground, roles[i]?.fontStyle))
  } else if (Object.hasOwn(CODE_PRESETS, code)) {
    const preset = CODE_PRESETS[code]!
    add('editor', preset[1])
    add('gutter', preset[2])
    SYNTAX_KEYS.forEach((name, i) => {
      const spec = preset[i + 3]?.split(' ') ?? []
      const fg = spec[0]?.startsWith('#') ? spec.shift() : undefined
      add(name, fg, spec.join(' ') || undefined)
    })
  } else {
    assets.unsupported.add('code')
  }
  return output
}

export async function projectNativeThemes(
  store: ThemeStore,
  appearance: SettingsFile['appearance'],
  locale: string,
  iconNames: readonly string[],
  generation: number,
  previewId?: string,
) {
  const state = store.state()
  const assets = new ThemeAssets()
  const installed = store.installedIds()
  // Theme Home renders the edited package on its own, without applying the
  // user's mix overrides, enabling icons, or changing the persisted choice.
  const preview = previewId !== undefined
  const chosen = previewId ?? state.chosen
  const safeMode = state.safeMode?.active ? state.safeMode.reason : undefined
  const fallback =
    !preview &&
    !safeMode &&
    (!!state.failed || (chosen !== BUILTIN_THEME_ID && !installed.has(chosen)))
  const owner = fallback || safeMode ? BUILTIN_THEME_ID : chosen
  const base = store.themeById(owner)
  const theme =
    fallback || safeMode ? null : preview ? store.effectiveTheme(owner) : store.chosenTheme()
  const hasCss = !safeMode && !fallback && (base?.hasCss || state.tweaks?.[owner]?.hasCss)
  const stylesheet = hasCss ? await store.readPackageCss(owner) : null
  if (hasCss && !stylesheet) assets.unsupported.add('css')
  if (!safeMode && !fallback && (base?.components?.length ?? 0) > 0) {
    assets.unsupported.add('htmlComponents')
  }
  const mix = readThemeMix(preview ? undefined : appearance)
  const part = (slot: ThemeMixSlot) => {
    const { id, useTweaks } = resolveMixOwner(chosen, mix[slot], installed)
    return {
      id,
      theme: state.safeMode?.active ? null : store.effectiveTheme(id, { includeTweaks: useTweaks }),
    }
  }
  const backgrounds = part('backgrounds')
  const sounds = part('sounds')
  const files = part('fileIcons')
  const code = part('code')
  const soundIds: Record<string, number | null> = {}
  for (const scenario of preview ? [] : NOTIFICATION_SOUND_SCENARIOS) {
    soundIds[scenario] = assets.add(sounds.id, sounds.theme?.sounds?.[scenario], ['audio'])
  }
  const fontFaces = (theme?.fonts?.faces ?? []).map((face) => ({
    family: face.family,
    id: assets.add(owner, face.src, ['font']),
  }))
  const fonts = {
    ui: theme?.fonts?.ui,
    prose: theme?.fonts?.prose,
    code: theme?.fonts?.code,
    heading: theme?.fonts?.heading,
    faces: fontFaces,
  }

  const icons = (id: string, values: Record<string, string> | undefined) => {
    const result: Record<string, number> = Object.create(null)
    for (const [name, path] of Object.entries(values ?? {})) {
      const index = assets.add(id, path, images)
      if (index !== null) result[name.trim().toLowerCase()] = index
    }
    return result
  }
  const previewIssues = preview ? themeContrast(theme).sort((a, b) => a.ratio - b.ratio) : []
  const diagnostics = (mode: ThemeMode) => {
    const issues = previewIssues.filter((item) => item.mode === mode)
    return {
      contrast: issues.slice(0, 6),
      contrastCount: issues.length,
      darken: issues.length ? darkenFixes(theme, mode).map((fix) => fix.region) : [],
    }
  }
  const variant = async (mode: ThemeMode) => {
    const own = resolveThemeIcons(theme, mode)
    const withFiles = resolveThemeIcons(files.theme, mode)
    const ui: Record<string, number> = Object.create(null)
    if (own?.ui)
      for (const name of iconNames) {
        const path = resolveThemeUiIcon(own, name)
        if (path) {
          const id = assets.add(owner, path, images)
          if (id !== null) ui[name] = id
        }
      }
    const layers = resolveThemeBackgrounds(backgrounds.theme, mode)
    const pictures: Record<string, unknown> = {}
    for (const region of THEME_BACKGROUND_REGIONS) {
      const layer = layers?.[region]
      if (!layer) continue
      const id = assets.add(backgrounds.id, layer.src, images)
      if (id === null) continue
      const overlay = layer.overlay ? parseColor(layer.overlay) : null
      pictures[region] = {
        id,
        fit: layer.fit ?? 'cover',
        position: layer.position ?? 'center',
        overlay: overlay ? packed(overlay) : null,
        overlayOpacity: layer.overlayOpacity ?? 0.5,
        opacity: layer.opacity ?? 1,
        blur: layer.blur ?? 0,
      }
    }
    const frame = resolveThemeWindow(theme, mode)
    if (frame?.material && frame.material !== 'none') assets.unsupported.add('material')
    const syntax = themeVariant(code.theme, mode)?.code
    const syntaxFile = syntax?.startsWith('assets/') ? syntax : null
    const style = cssTokens(stylesheet ?? '', theme, mode)
    if (style.partial) assets.unsupported.add('css')
    const palette = colors(theme, mode, assets, preview, style.colors)
    const tokens = { ...theme?.tokens, ...themeVariant(theme, mode)?.tokens, ...style.tokens }
    const values = { ...nativeGeometry(tokens, assets), ...style.sizes }
    if (preview) {
      for (const token of previewDimensions) {
        const n = tokens[token]
        if (typeof n === 'number' && Number.isFinite(n)) values[token] = n
      }
    }
    const previewIcon = (key: string, folder: boolean) => {
      const path = resolveThemeFileIcon(withFiles, key, folder ? 'folder' : 'file', folder)
      return path ? icons(files.id, { [key]: path }) : {}
    }
    return {
      colors: palette,
      values,
      ...(preview && { cursor: tokens['terminal-cursor-style'], ...diagnostics(mode) }),
      cover: preview
        ? assets.add(owner, themePreviewAsset(theme, mode) ?? undefined, images)
        : null,
      reduceMotion: tokens['motion-none'] === 'on',
      backgrounds: pictures,
      app: mix.appIcon ? assets.add(owner, own?.app, images) : null,
      tray: mix.trayIcon ? assets.add(owner, own?.tray, images) : null,
      ui,
      files: preview ? previewIcon('theme.json', false) : icons(files.id, withFiles?.files),
      folders: preview ? previewIcon('src', true) : icons(files.id, withFiles?.folders),
      code: syntaxFile ? null : syntax,
      syntax: preview
        ? {}
        : await syntaxColors(store, code.id, syntax, mode, palette['bg-code-block'], assets),
    }
  }
  const entry = (item?: InstalledTheme) => {
    const id = item?.id ?? BUILTIN_THEME_ID
    const value = store.effectiveTheme(id)
    const issues = value ? themeContrast(value).sort((a, b) => a.ratio - b.ratio) : []
    const preview = (mode: ThemeMode) => {
      const palette = colors(value, mode)
      return Object.fromEntries(
        [...PREVIEW_TOKENS, 'control-on']
          .filter((key) => key in palette)
          .map((key) => [key, palette[key]]),
      )
    }
    return {
      id,
      name: item?.theme.name ?? 'Kettu',
      author: item?.theme.author,
      license: item?.theme.license,
      version: item?.theme.version,
      description: item?.theme.description,
      plugin: item?.plugin?.title,
      pluginId: item?.plugin?.id,
      repo: item?.github?.repo,
      badges: item && value ? themePartsOf(value, item.hasCss).slice(0, 4) : [],
      source: item?.plugin
        ? 'plugin'
        : item?.marketplace
          ? 'marketplace'
          : item?.github
            ? 'github'
            : item
              ? 'file'
              : 'builtin',
      listingId: item?.marketplace?.listingId,
      listingVersion: item?.marketplace?.version,
      parts: value ? THEME_MIX_PARTS.filter((key) => themeHasMixPart(value, key)) : [],
      icons: !!(
        value &&
        (resolveThemeIcons(value, 'dark')?.app ||
          resolveThemeIcons(value, 'dark')?.tray ||
          resolveThemeIcons(value, 'light')?.app ||
          resolveThemeIcons(value, 'light')?.tray)
      ),
      tweaked: !!state.tweaks?.[id],
      hasCss: !!state.tweaks?.[id]?.hasCss,
      packageCss: !!item?.hasCss,
      hasComponents: (item?.components?.length ?? 0) > 0,
      componentsCount: item?.components?.length ?? 0,
      componentProblemsCount: item?.componentProblems?.length ?? 0,
      contrast: issues.slice(0, 10),
      contrastCount: issues.length,
      editor: themeEditor(value, state.tweaks?.[id]?.tweak),
      light: preview('light'),
      dark: preview('dark'),
      pinned: themePinnedMode(value),
      options: (item?.theme.options ?? []).map((option) => ({
        id: option.id,
        type: option.type,
        label: resolveThemeLocalizedText(option.label, locale),
        description: resolveThemeLocalizedText(option.description, locale),
        value: state.tweaks?.[id]?.tweak.options?.[option.id] ?? option.default,
        default: option.default,
        ...(option.type === 'range'
          ? { min: option.min, max: option.max, step: option.step ?? 1, unit: option.unit }
          : {}),
        ...(option.type === 'choice'
          ? {
              choices: option.choices.map((c) => ({
                value: c.value,
                label: resolveThemeLocalizedText(c.label, locale),
              })),
            }
          : {}),
      })),
    }
  }
  const light = await variant('light')
  const dark = await variant('dark')
  const manifest = {
    generation,
    chosen,
    mix,
    fallback,
    safeMode,
    pinned: themePinnedMode(theme),
    name: theme?.name ?? 'Kettu',
    installed:
      safeMode || preview
        ? [{ id: BUILTIN_THEME_ID, name: 'Kettu', source: 'builtin' }]
        : [entry(), ...state.installed.map(entry)],
    codeChoices: preview ? [] : codeChoices,
    failedCount: store.failedThemeIds().length + (state.failedPlugins?.length ?? 0),
    fonts,
    sounds: soundIds,
    light,
    dark,
    assetCount: assets.length,
    unsupported: [...assets.unsupported],
  }
  return { manifest, assets }
}

export interface MarketplaceListingPreviewMeta {
  id: string
  version: string
  handle?: string
  official: boolean
  previewSource: 'installed' | 'package' | 'summary'
  modes: ThemeMode[]
  parts: MarketThemePart[]
  hasCss: boolean
  hasComponents: boolean
  contrastLight: number
  contrastDark: number
}

function listingModes(listing: MarketListing, theme: Theme | null): ThemeMode[] {
  const fromSummary = listing.theme?.modes
  if (fromSummary && fromSummary.length > 0) return [...fromSummary]
  if (theme) {
    const modes = THEME_MODES.filter((mode) => theme[mode] !== undefined)
    if (modes.length > 0) return modes
  }
  return ['light', 'dark']
}

function pinnedFromModes(modes: readonly ThemeMode[]): ThemeMode | null {
  return modes.length === 1 ? modes[0]! : null
}

/**
 * Projects a published Marketplace theme listing for live preview inside GPUI
 * without installing or writing any files to disk. When a verified package was
 * downloaded, renders its real colors, CSS token overrides, backgrounds, fonts,
 * cover image, file icons, and contrast diagnostics; otherwise falls back to
 * the listing's declared `MarketThemeSummary`.
 */
export function projectMarketplaceThemePreview(
  listing: MarketListing,
  pkg: CheckedThemePackage | null,
  locale: string,
  generation: number,
) {
  const assets = new ThemeAssets()
  const name = communityName(listing, locale) || pkg?.theme.name || listing.name || listing.id
  const summary = listing.theme

  if (pkg) {
    const theme = pkg.theme
    const filesByPath = new Map(pkg.files.map((item) => [item.path, item.data]))
    const hasCss = pkg.cssText !== null && pkg.cssText.trim().length > 0
    const hasComponents = pkg.components.length > 0
    if (hasComponents) assets.unsupported.add('htmlComponents')
    const previewIssues = themeContrast(theme).sort((a, b) => a.ratio - b.ratio)
    const modes = listingModes(listing, theme)
    const parts = summary?.parts?.length ? [...summary.parts] : themePartsOf(theme, hasCss)

    const fontFaces = (theme.fonts?.faces ?? []).map((face) => ({
      family: face.family,
      id: assets.addMemory(face.src, filesByPath.get(face.src), ['font']),
    }))
    const fonts = {
      ui: theme.fonts?.ui,
      prose: theme.fonts?.prose,
      code: theme.fonts?.code,
      heading: theme.fonts?.heading,
      faces: fontFaces,
    }

    const icons = (values: Record<string, string> | undefined) => {
      const result: Record<string, number> = Object.create(null)
      for (const [key, path] of Object.entries(values ?? {})) {
        const index = assets.addMemory(path, filesByPath.get(path), images)
        if (index !== null) result[key.trim().toLowerCase()] = index
      }
      return result
    }

    const variant = (mode: ThemeMode) => {
      const own = resolveThemeIcons(theme, mode)
      const layers = resolveThemeBackgrounds(theme, mode)
      const pictures: Record<string, unknown> = {}
      for (const region of THEME_BACKGROUND_REGIONS) {
        const layer = layers?.[region]
        if (!layer) continue
        const id = assets.addMemory(layer.src, filesByPath.get(layer.src), images)
        if (id === null) continue
        const overlay = layer.overlay ? parseColor(layer.overlay) : null
        pictures[region] = {
          id,
          fit: layer.fit ?? 'cover',
          position: layer.position ?? 'center',
          overlay: overlay ? packed(overlay) : null,
          overlayOpacity: layer.overlayOpacity ?? 0.5,
          opacity: layer.opacity ?? 1,
          blur: layer.blur ?? 0,
        }
      }
      const frame = resolveThemeWindow(theme, mode)
      if (frame?.material && frame.material !== 'none') assets.unsupported.add('material')
      const style = cssTokens(pkg.cssText ?? '', theme, mode)
      if (style.partial) assets.unsupported.add('css')
      const palette = colors(theme, mode, assets, true, style.colors)
      const tokens = { ...theme.tokens, ...themeVariant(theme, mode)?.tokens, ...style.tokens }
      const values = { ...nativeGeometry(tokens, assets), ...style.sizes }
      for (const token of previewDimensions) {
        const n = tokens[token]
        if (typeof n === 'number' && Number.isFinite(n)) values[token] = n
      }
      const previewIcon = (key: string, folder: boolean) => {
        const path = resolveThemeFileIcon(own, key, folder ? 'folder' : 'file', folder)
        return path ? icons({ [key]: path }) : {}
      }
      const coverPath = themePreviewAsset(theme, mode) ?? undefined
      const cover = assets.addMemory(
        coverPath,
        coverPath ? filesByPath.get(coverPath) : undefined,
        images,
      )
      const issues = previewIssues.filter((item) => item.mode === mode)
      const syntax = themeVariant(theme, mode)?.code
      const syntaxFile = syntax?.startsWith('assets/') ? syntax : null
      return {
        colors: palette,
        values,
        cursor: tokens['terminal-cursor-style'],
        contrast: issues.slice(0, 6),
        contrastCount: issues.length,
        darken: [],
        cover,
        reduceMotion: tokens['motion-none'] === 'on',
        backgrounds: pictures,
        app: null,
        tray: null,
        ui: {},
        files: previewIcon('theme.json', false),
        folders: previewIcon('src', true),
        code: syntaxFile ? null : syntax,
        syntax: {},
      }
    }

    const light = variant('light')
    const dark = variant('dark')
    const listingMeta: MarketplaceListingPreviewMeta = {
      id: listing.id,
      version: listing.version,
      ...(listing.handle ? { handle: listing.handle } : {}),
      official: listing.official === true,
      previewSource: 'package',
      modes,
      parts,
      hasCss,
      hasComponents,
      contrastLight: light.contrastCount,
      contrastDark: dark.contrastCount,
    }
    return {
      manifest: {
        generation,
        chosen: listing.id,
        mix: readThemeMix(undefined),
        fallback: false,
        pinned: themePinnedMode(theme) ?? pinnedFromModes(modes),
        name,
        installed: [{ id: BUILTIN_THEME_ID, name: 'Kettu', source: 'builtin' }],
        codeChoices: [],
        failedCount: 0,
        fonts,
        sounds: {},
        light,
        dark,
        assetCount: assets.length,
        unsupported: [...assets.unsupported],
        listing: listingMeta,
      },
      assets,
    }
  }

  // Summary-only preview derived from MarketListing.theme when package files
  // were unavailable (e.g. restricted listing or lightweight catalog record).
  const modes = listingModes(listing, null)
  const parts = summary?.parts?.length ? [...summary.parts] : (['colors'] as MarketThemePart[])
  const hasCss = summary?.css === true
  const summaryVariant = (mode: ThemeMode) => {
    const resolved = resolvePreviewStageColors(
      summary?.preview[mode] as ThemeColors | undefined,
      BUILTIN_COLORS[mode],
    )
    const palette: Record<string, number> = Object.create(null)
    for (const [token, value] of Object.entries(resolved)) {
      if (!isThemeToken(token) || typeof value !== 'string') continue
      const parsed = parseColor(value)
      if (parsed) palette[token] = packed(parsed)
    }
    const contrastCount = summary?.contrast?.[mode] ?? 0
    return {
      colors: palette,
      values: {},
      contrast: [],
      contrastCount,
      darken: [],
      cover: null,
      reduceMotion: false,
      backgrounds: {},
      app: null,
      tray: null,
      ui: {},
      files: {},
      folders: {},
      code: null,
      syntax: {},
    }
  }
  const light = summaryVariant('light')
  const dark = summaryVariant('dark')
  const listingMeta: MarketplaceListingPreviewMeta = {
    id: listing.id,
    version: listing.version,
    ...(listing.handle ? { handle: listing.handle } : {}),
    official: listing.official === true,
    previewSource: 'summary',
    modes,
    parts,
    hasCss,
    hasComponents: false,
    contrastLight: light.contrastCount,
    contrastDark: dark.contrastCount,
  }
  return {
    manifest: {
      generation,
      chosen: listing.id,
      mix: readThemeMix(undefined),
      fallback: false,
      pinned: pinnedFromModes(modes),
      name,
      installed: [{ id: BUILTIN_THEME_ID, name: 'Kettu', source: 'builtin' }],
      codeChoices: [],
      failedCount: 0,
      fonts: { faces: [] },
      sounds: {},
      light,
      dark,
      assetCount: 0,
      unsupported: [],
      listing: listingMeta,
    },
    assets,
  }
}

export interface ThemeCompatibilitySummary {
  modes: ThemeMode[]
  parts: MarketThemePart[]
  hasCss: boolean
  hasComponents: boolean
  componentsCount: number
  componentProblemsCount: number
  contrastLight: number
  contrastDark: number
  unsupported: string[]
}

/** Computes GPUI compatibility, contrast, and feature metadata for a validated theme before install. */
export function buildThemeCompatibilitySummary(
  theme: Theme,
  options: {
    hasCss?: boolean
    cssText?: string | null
    components?: readonly string[]
    componentProblemsCount?: number
  } = {},
): ThemeCompatibilitySummary {
  const unsupported = new Set<string>()
  const hasCss = options.hasCss === true || Boolean(options.cssText && options.cssText.trim())
  const componentsCount = options.components?.length ?? 0
  const hasComponents = componentsCount > 0
  if (hasComponents) unsupported.add('htmlComponents')

  const modes = THEME_MODES.filter((mode) => theme[mode] !== undefined)
  const resolvedModes: ThemeMode[] = modes.length > 0 ? modes : ['light', 'dark']
  const parts = themePartsOf(theme, hasCss)
  const issues = themeContrast(theme)
  const contrastLight = issues.filter((item) => item.mode === 'light').length
  const contrastDark = issues.filter((item) => item.mode === 'dark').length

  for (const mode of resolvedModes) {
    const frame = resolveThemeWindow(theme, mode)
    if (frame?.material && frame.material !== 'none') unsupported.add('material')
    const layers = resolveThemeBackgrounds(theme, mode)
    for (const region of THEME_BACKGROUND_REGIONS) {
      const src = layers?.[region]?.src
      if (!src) continue
      const lower = src.toLowerCase()
      if (lower.endsWith('.mp4') || lower.endsWith('.webm')) unsupported.add('video')
      else if (lower.endsWith('.avif')) unsupported.add('avif')
    }
    const modeColors = themeVariant(theme, mode)?.colors ?? {}
    for (const [token, value] of Object.entries(modeColors)) {
      if (
        typeof value === 'string' &&
        isThemeBackgroundToken(token) &&
        !parseColor(value) &&
        parseGradient(value)
      ) {
        unsupported.add('gradient')
      }
    }
    if (options.cssText) {
      const style = cssTokens(options.cssText, theme, mode)
      if (style.partial) unsupported.add('css')
    }
    const tokens = { ...theme.tokens, ...themeVariant(theme, mode)?.tokens }
    for (const key of Object.keys(tokens)) {
      if (key !== 'motion-none' && !geometry.has(key)) unsupported.add('styleTokens')
    }
  }

  return {
    modes: resolvedModes,
    parts,
    hasCss,
    hasComponents,
    componentsCount,
    componentProblemsCount: options.componentProblemsCount ?? 0,
    contrastLight,
    contrastDark,
    unsupported: [...unsupported],
  }
}
