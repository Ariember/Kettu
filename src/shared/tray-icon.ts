import type { AppIcon } from './settings'

/** All selectable tray / menu bar icon styles, in picker order. */
export const TRAY_ICON_STYLES = ['auto', 'brand', 'app-icon', 'white', 'black', 'color'] as const
export type TrayIconStyle = (typeof TRAY_ICON_STYLES)[number]

/** Default custom tint color (Kettu fox orange). */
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

/** Flat-layered leaping origami fox glyph paths on the 0..100 tile geometry. */
export const TRAY_FOX_PATHS = {
  tailBack: 'M 26.2 49.0 L 37.5 56.8 L 30.6 55.5 Z',
  tailOrangeLeft: 'M 11.4 50.6 C 14.4 56.2 19.0 61.6 24.4 63.7 L 18.7 53.0 Z',
  tailOrangeRight:
    'M 18.7 53.0 L 24.4 63.7 C 25.5 64.2 27.6 64.0 34.4 62.6 L 37.5 56.8 L 30.6 55.5 Z',
  tailWhiteLeft:
    'M 11.4 50.6 C 12.6 45.2 14.8 40.6 18.2 38.6 C 22.0 36.5 26.6 36.4 30.5 36.6 C 25.1 38.4 20.9 42.8 17.7 52.8 Z',
  tailWhiteRight:
    'M 17.7 52.8 C 20.9 42.8 25.1 38.4 30.5 36.6 C 25.5 40.4 24.3 45.0 26.4 49.2 L 30.6 55.5 Z',
  frontLegTop:
    'M 69.5 48.2 L 78.0 42.6 L 83.2 45.0 L 88.6 47.1 L 83.0 46.2 L 78.4 46.8 L 73.2 50.6 Z',
  earFarOrange: 'M 68.9 14.5 L 65.5 23.8 L 67.8 25.6 L 69.8 24.6 Z',
  earFarWhite: 'M 68.9 14.5 L 74.2 25.4 L 69.8 24.6 Z',
  hindTip: 'M 24.6 80.5 L 28.0 72.1 L 34.1 70.4 Z',
  hindKnee: 'M 28.0 72.1 L 29.8 68.5 L 38.0 62.6 L 36.7 68.8 L 34.1 70.4 Z',
  hindThighBack: 'M 32.6 66.4 L 40.0 51.6 L 41.2 50.0 L 38.0 62.6 Z',
  frontLegBotArm: 'M 62.3 56.6 L 68.0 49.3 L 74.4 50.3 L 78.4 53.6 L 74.6 53.9 Z',
  frontLegBotPaw: 'M 74.4 50.3 L 80.7 52.3 Q 82.4 55.0 83.1 57.9 L 78.2 53.6 Z',
  torsoMain: 'M 50.7 55.0 L 59.6 42.1 L 63.6 37.6 L 67.8 36.8 L 68.0 49.3 Z',
  bellyLit: 'M 45.5 62.3 L 50.7 55.0 L 68.0 49.3 L 60.6 58.2 Z',
  haunchMain: 'M 41.2 50.0 L 59.6 42.1 L 45.5 62.3 L 36.7 68.8 Z',
  chestWhite: 'M 66.4 37.2 L 74.4 35.2 L 70.0 51.5 L 69.6 51.8 L 64.4 44.2 Z',
  earNearOrange: 'M 57.5 17.4 L 57.1 30.8 L 60.0 36.6 L 67.8 25.5 Z',
  earNearWhite: 'M 58.5 18.7 L 66.9 26.0 L 61.8 32.9 Z',
  headCrown: 'M 62.5 32.1 Q 67.2 25.0 70.2 24.4 L 77.8 26.8 L 83.5 26.5 L 72.6 29.7 Z',
  headCheekOrange: 'M 58.8 39.2 L 62.5 32.1 L 72.6 29.7 L 61.2 38.4 Z',
  cheekWhite: 'M 61.2 38.4 L 72.6 29.7 L 82.1 27.6 L 82.0 29.2 L 73.7 35.7 Z',
} as const

/** Luminance mask levels for the monochrome/tinted layered tray fox. */
export const TRAY_MONO_LAYERS: ReadonlyArray<readonly [string, string]> = [
  [TRAY_FOX_PATHS.tailBack, 'rgb(214,214,214)'],
  [TRAY_FOX_PATHS.tailOrangeLeft, 'rgb(219,219,219)'],
  [TRAY_FOX_PATHS.tailOrangeRight, 'rgb(255,255,255)'],
  [TRAY_FOX_PATHS.tailWhiteLeft, 'rgb(158,158,158)'],
  [TRAY_FOX_PATHS.tailWhiteRight, 'rgb(138,138,138)'],
  [TRAY_FOX_PATHS.frontLegTop, 'rgb(235,235,235)'],
  [TRAY_FOX_PATHS.earFarOrange, 'rgb(240,240,240)'],
  [TRAY_FOX_PATHS.earFarWhite, 'rgb(148,148,148)'],
  [TRAY_FOX_PATHS.hindTip, 'rgb(255,255,255)'],
  [TRAY_FOX_PATHS.hindKnee, 'rgb(230,230,230)'],
  [TRAY_FOX_PATHS.hindThighBack, 'rgb(235,235,235)'],
  [TRAY_FOX_PATHS.frontLegBotArm, 'rgb(245,245,245)'],
  [TRAY_FOX_PATHS.frontLegBotPaw, 'rgb(235,235,235)'],
  [TRAY_FOX_PATHS.torsoMain, 'rgb(255,255,255)'],
  [TRAY_FOX_PATHS.bellyLit, 'rgb(214,214,214)'],
  [TRAY_FOX_PATHS.haunchMain, 'rgb(245,245,245)'],
  [TRAY_FOX_PATHS.chestWhite, 'rgb(168,168,168)'],
  [TRAY_FOX_PATHS.earNearOrange, 'rgb(255,255,255)'],
  [TRAY_FOX_PATHS.earNearWhite, 'rgb(158,158,158)'],
  [TRAY_FOX_PATHS.headCrown, 'rgb(255,255,255)'],
  [TRAY_FOX_PATHS.headCheekOrange, 'rgb(240,240,240)'],
  [TRAY_FOX_PATHS.cheekWhite, 'rgb(173,173,173)'],
]

/** High-contrast flat multi-tone brand orange fox layers tuned for 16-48 px tray/menu bar clarity. */
export const TRAY_BRAND_LAYERS: ReadonlyArray<readonly [string, string]> = [
  [TRAY_FOX_PATHS.tailBack, '#FF8638'],
  [TRAY_FOX_PATHS.tailOrangeLeft, '#FF984B'],
  [TRAY_FOX_PATHS.tailOrangeRight, '#FA5615'],
  [TRAY_FOX_PATHS.tailWhiteLeft, '#FFF4EB'],
  [TRAY_FOX_PATHS.tailWhiteRight, '#FFE2CE'],
  [TRAY_FOX_PATHS.frontLegTop, '#E8470A'],
  [TRAY_FOX_PATHS.earFarOrange, '#F55B15'],
  [TRAY_FOX_PATHS.earFarWhite, '#FFE7D6'],
  [TRAY_FOX_PATHS.hindTip, '#EB4A0C'],
  [TRAY_FOX_PATHS.hindKnee, '#FF7D2E'],
  [TRAY_FOX_PATHS.hindThighBack, '#E8480A'],
  [TRAY_FOX_PATHS.frontLegBotArm, '#FA5815'],
  [TRAY_FOX_PATHS.frontLegBotPaw, '#FF7C2E'],
  [TRAY_FOX_PATHS.torsoMain, '#F24D0D'],
  [TRAY_FOX_PATHS.bellyLit, '#FF9A4D'],
  [TRAY_FOX_PATHS.haunchMain, '#FF7424'],
  [TRAY_FOX_PATHS.chestWhite, '#FFF4EB'],
  [TRAY_FOX_PATHS.earNearOrange, '#FA5615'],
  [TRAY_FOX_PATHS.earNearWhite, '#FFF3E8'],
  [TRAY_FOX_PATHS.headCrown, '#FF7828'],
  [TRAY_FOX_PATHS.headCheekOrange, '#EC490C'],
  [TRAY_FOX_PATHS.cheekWhite, '#FFF3E9'],
]

/** App icon tile luminance hints used to add a subtle 0.5 px adaptive outline on matching bars. */
export const DARK_TILE_APP_ICONS: ReadonlySet<AppIcon> = new Set<AppIcon>([
  'ink',
  'ink-sheets',
  'origami-ink',
  'origami-night',
  'origami-indigo',
  'curled-night',
  'curled-snow',
])

export const LIGHT_TILE_APP_ICONS: ReadonlySet<AppIcon> = new Set<AppIcon>([
  'kettu',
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
