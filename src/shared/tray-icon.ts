import type { AppIcon } from './settings'

/** All selectable tray / menu bar icon styles, in picker order. */
export const TRAY_ICON_STYLES = ['auto', 'brand', 'app-icon', 'white', 'black', 'color'] as const
export type TrayIconStyle = (typeof TRAY_ICON_STYLES)[number]

/** Default custom tint color (Oinas brand vermilion). */
export const DEFAULT_TRAY_ICON_COLOR = '#FA5615'

/** Curated custom tint presets shown in Settings > Appearance. */
export const TRAY_ICON_SWATCHES = [
  { id: 'fox', hex: '#FA5615' },
  { id: 'blue', hex: '#3C85E9' },
  { id: 'mint', hex: '#10B981' },
  { id: 'violet', hex: '#7C3AED' },
  { id: 'amber', hex: '#F59E0B' },
  { id: 'rose', hex: '#E11D48' },
] as const

export type TrayIconSwatchId = (typeof TRAY_ICON_SWATCHES)[number]['id']

/** Flat-layered symmetrical Oinas ram emblem paths on the 0..100 tile geometry. */
export const TRAY_RAM_PATHS = {
  base: 'M 50.0 38.6 C 48.2 38.6 46.8 34.4 43.8 29.8 C 39.6 24.4 34.4 22.0 28.0 22.0 C 14.6 22.0 7.2 32.8 7.2 46.0 C 7.2 58.2 14.2 65.4 23.0 65.4 C 27.6 65.4 30.8 62.6 31.6 58.8 C 29.6 60.0 27.8 60.5 26.4 60.4 C 19.8 60.0 15.6 55.2 15.6 48.6 C 15.6 41.8 20.6 37.6 26.6 37.6 C 32.2 37.6 36.2 41.8 37.2 49.0 L 36.4 52.2 L 47.4 78.8 C 48.2 81.0 49.0 81.8 50.0 81.8 C 51.0 81.8 51.8 81.0 52.6 78.8 L 63.6 52.2 L 62.8 49.0 C 63.8 41.8 67.8 37.6 73.4 37.6 C 79.4 37.6 84.4 41.8 84.4 48.6 C 84.4 55.2 80.2 60.0 73.6 60.4 C 72.2 60.5 70.4 60.0 68.4 58.8 C 69.2 62.6 72.4 65.4 77.0 65.4 C 85.8 65.4 92.8 58.2 92.8 46.0 C 92.8 32.8 85.4 22.0 72.0 22.0 C 65.6 22.0 60.4 24.4 56.2 29.8 C 53.2 34.4 51.8 38.6 50.0 38.6 Z',
  hornBevelL:
    'M 11.4 54.0 C 10.2 41.8 18.0 32.3 29.8 32.3 L 33.8 41.6 C 31.6 38.8 29.2 37.6 26.6 37.6 C 20.6 37.6 15.6 41.8 15.6 48.6 C 15.6 52.0 16.8 54.8 18.6 57.0 C 14.4 56.6 11.8 55.4 11.4 54.0 Z',
  hornBevelR:
    'M 88.6 54.0 C 89.8 41.8 82.0 32.3 70.2 32.3 L 66.2 41.6 C 68.4 38.8 70.8 37.6 73.4 37.6 C 79.4 37.6 84.4 41.8 84.4 48.6 C 84.4 52.0 83.2 54.8 81.4 57.0 C 85.6 56.6 88.2 55.4 88.6 54.0 Z',
  templeFoldL: 'M 29.8 32.3 L 42.4 45.2 L 37.2 49.0 C 36.6 45.8 35.4 43.4 33.8 41.6 Z',
  templeFoldR: 'M 70.2 32.3 L 57.6 45.2 L 62.8 49.0 C 63.4 45.8 64.6 43.4 66.2 41.6 Z',
  headShield:
    'M 50.0 38.6 L 42.4 45.2 L 37.2 49.0 L 42.8 55.6 L 48.4 80.2 C 49.0 81.4 49.5 81.8 50.0 81.8 C 50.5 81.8 51.0 81.4 51.6 80.2 L 57.2 55.6 L 62.8 49.0 L 57.6 45.2 Z',
  cheekBevelL: 'M 37.2 49.0 L 42.8 55.6 L 48.4 80.2 L 47.4 78.8 L 36.4 52.2 Z',
  cheekBevelR: 'M 62.8 49.0 L 57.2 55.6 L 51.6 80.2 L 52.6 78.8 L 63.6 52.2 Z',
  hornTipL:
    'M 25.4 53.6 C 27.0 55.8 27.2 58.2 26.4 60.4 C 28.0 60.5 29.8 60.0 31.6 58.8 C 30.8 56.2 28.4 54.4 25.4 53.6 Z',
  hornTipR:
    'M 74.6 53.6 C 73.0 55.8 72.8 58.2 73.6 60.4 C 72.0 60.5 70.2 60.0 68.4 58.8 C 69.2 56.2 71.6 54.4 74.6 53.6 Z',
} as const

/** Luminance mask levels for the monochrome/tinted layered tray ram. */
export const TRAY_MONO_LAYERS: ReadonlyArray<readonly [string, string]> = [
  [TRAY_RAM_PATHS.base, 'rgb(255,255,255)'],
  [TRAY_RAM_PATHS.hornBevelL, 'rgb(204,204,204)'],
  [TRAY_RAM_PATHS.hornBevelR, 'rgb(204,204,204)'],
  [TRAY_RAM_PATHS.templeFoldL, 'rgb(168,168,168)'],
  [TRAY_RAM_PATHS.templeFoldR, 'rgb(168,168,168)'],
  [TRAY_RAM_PATHS.cheekBevelL, 'rgb(194,194,194)'],
  [TRAY_RAM_PATHS.cheekBevelR, 'rgb(194,194,194)'],
  [TRAY_RAM_PATHS.hornTipL, 'rgb(232,232,232)'],
  [TRAY_RAM_PATHS.hornTipR, 'rgb(232,232,232)'],
]

/** High-contrast flat multi-tone brand ram layers tuned for 16-48 px tray/menu bar clarity. */
export const TRAY_BRAND_LAYERS: ReadonlyArray<readonly [string, string]> = [
  [TRAY_RAM_PATHS.base, '#FA5615'],
  [TRAY_RAM_PATHS.hornBevelL, '#E04106'],
  [TRAY_RAM_PATHS.hornBevelR, '#E04106'],
  [TRAY_RAM_PATHS.templeFoldL, '#BC2E02'],
  [TRAY_RAM_PATHS.templeFoldR, '#BC2E02'],
  [TRAY_RAM_PATHS.headShield, '#FFF5EE'],
  [TRAY_RAM_PATHS.cheekBevelL, '#FF7C2E'],
  [TRAY_RAM_PATHS.cheekBevelR, '#FF7C2E'],
  [TRAY_RAM_PATHS.hornTipL, '#FFA64D'],
  [TRAY_RAM_PATHS.hornTipR, '#FFA64D'],
]

/** App icon tile luminance hints used to add a subtle 0.5 px adaptive outline on matching bars. */
export const DARK_TILE_APP_ICONS: ReadonlySet<AppIcon> = new Set<AppIcon>([
  'kettu',
  'ink',
  'ink-sheets',
  'origami-ink',
  'origami-night',
  'origami-indigo',
  'curled-night',
  'curled-snow',
])

export const LIGHT_TILE_APP_ICONS: ReadonlySet<AppIcon> = new Set<AppIcon>([
  'paper',
  'paper-sheets',
  'origami-warm',
  'origami-paper',
  'curled-warm',
  'curled-ink',
])

/** Preview bar background luminance samples (matching the CSS preview tokens in tokens.css). */
export const TRAY_PREVIEW_BAR_HEX = {
  'win-navy': '#0C3272',
  'win-light': '#EEF3F9',
  'win-dark': '#1E1F22',
  'win-mica': '#26465C',
  'mac-light': '#E9EDF2',
  'mac-dark': '#22242A',
  'mac-color': '#184B5C',
  'mac-notch': '#080809',
  'lin-gnome': '#141416',
  'lin-kde': '#EFF0F1',
} as const

export type TrayPreviewSceneId = keyof typeof TRAY_PREVIEW_BAR_HEX

export const TRAY_MONOCHROME_HEX = {
  white: '#FFFFFF',
  black: '#000000',
  brandPeakLight: '#FFF0E2',
} as const

export function isTrayIconStyle(value: unknown): value is TrayIconStyle {
  return (TRAY_ICON_STYLES as readonly unknown[]).includes(value)
}

/** Accepts any known tray icon style; returns null otherwise. */
export function normalizeTrayIconStyle(value: unknown): TrayIconStyle | null {
  return isTrayIconStyle(value) ? value : null
}

/** Platform default tray style: brand fox on Windows, monochrome auto on macOS and Linux. */
export function defaultTrayIconStyle(platform: string): TrayIconStyle {
  return platform === 'win32' ? 'brand' : 'auto'
}

/** Resolves a stored tray icon style (or null for platform default) to an effective style. */
export function resolveTrayIconStyle(
  value: TrayIconStyle | null | undefined,
  platform: string,
): TrayIconStyle {
  return value && isTrayIconStyle(value) ? value : defaultTrayIconStyle(platform)
}

/** Normalizes a `#RGB` or `#RRGGBB` string to uppercase `#RRGGBB`, or returns null if invalid. */
export function normalizeTrayIconColor(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (/^#[0-9a-f]{3}$/i.test(trimmed)) {
    const [, r, g, b] = trimmed
    return `#${r}${r}${g}${g}${b}${b}`.toUpperCase()
  }
  if (/^#[0-9a-f]{6}$/i.test(trimmed)) {
    return trimmed.toUpperCase()
  }
  return null
}

/**
 * Parses a complete 6-digit hex color (with or without `#`) for live preview while typing.
 * Never expands 3-digit shorthand so users can type a 6-digit color character by character.
 */
export function parseLiveHexColor(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  const digits = trimmed.startsWith('#') ? trimmed.slice(1) : trimmed
  if (/^[0-9a-f]{6}$/i.test(digits)) {
    return `#${digits.toUpperCase()}`
  }
  return null
}

/**
 * Normalizes a hex color on commit (Enter or blur): adds a missing `#`, expands 3-digit
 * shorthand, and uppercases to `#RRGGBB`, or returns null when invalid.
 */
export function commitHexColorInput(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  const digits = trimmed.startsWith('#') ? trimmed.slice(1) : trimmed
  if (/^[0-9a-f]{3}$/i.test(digits)) {
    const [r, g, b] = digits
    return `#${r}${r}${g}${g}${b}${b}`.toUpperCase()
  }
  if (/^[0-9a-f]{6}$/i.test(digits)) {
    return `#${digits.toUpperCase()}`
  }
  return null
}

export function isTrayIconColor(value: unknown): value is string {
  return normalizeTrayIconColor(value) !== null
}

/** Parses `#RRGGBB` into `[r, g, b]` bytes (0–255). */
export function hexToRgb(hex: string): [number, number, number] {
  const normalized = normalizeTrayIconColor(hex) ?? DEFAULT_TRAY_ICON_COLOR
  return [
    Number.parseInt(normalized.slice(1, 3), 16),
    Number.parseInt(normalized.slice(3, 5), 16),
    Number.parseInt(normalized.slice(5, 7), 16),
  ]
}

/** WCAG 2.1 relative luminance for 8-bit sRGB channels. */
export function relativeLuminance(r: number, g: number, b: number): number {
  const channel = (v: number): number => {
    const c = v / 255
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

/** WCAG 2.1 contrast ratio between two `#RRGGBB` colors (1.0 – 21.0). */
export function contrastRatio(fgHex: string, bgHex: string): number {
  const l1 = relativeLuminance(...hexToRgb(fgHex))
  const l2 = relativeLuminance(...hexToRgb(bgHex))
  const hi = Math.max(l1, l2)
  const lo = Math.min(l1, l2)
  return (hi + 0.05) / (lo + 0.05)
}

/**
 * Evaluates contrast of a tray icon style against a preview bar background. Non-text UI graphics
 * use WCAG 1.4.11's 3.0:1 threshold.
 */
export function evaluateTrayContrast(
  style: TrayIconStyle,
  color: string,
  bgHex: string,
  bgDark: boolean,
): { ratio: number; low: boolean } {
  if (style === 'brand') {
    const ratio = Math.max(
      contrastRatio(DEFAULT_TRAY_ICON_COLOR, bgHex),
      contrastRatio(TRAY_MONOCHROME_HEX.brandPeakLight, bgHex),
    )
    return { ratio, low: false }
  }
  if (style === 'app-icon') {
    return { ratio: 6.2, low: false }
  }
  const fg: string =
    style === 'auto'
      ? bgDark
        ? TRAY_MONOCHROME_HEX.white
        : TRAY_MONOCHROME_HEX.black
      : style === 'white'
        ? TRAY_MONOCHROME_HEX.white
        : style === 'black'
          ? TRAY_MONOCHROME_HEX.black
          : (normalizeTrayIconColor(color) ?? DEFAULT_TRAY_ICON_COLOR)
  const ratio = contrastRatio(fg, bgHex)
  return { ratio, low: ratio < 3.0 }
}
