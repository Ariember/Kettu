// Keep the renderer's theme-colors.ts semantics for the native settings
// service. Only the bundled token sheet is parsed here, never a user stylesheet.
import {
  contrastIssues,
  parseColor,
  resolveThemeBackgrounds,
  resolveThemeWindow,
  THEME_FORMAT,
  THEME_MODES,
  THEME_TOKENS,
  themeFallbacks,
  themeVariant,
  type ContrastIssue,
  type Theme,
  type ThemeMode,
  type ThemeToken,
} from '@shared/themes'
import { computeDarkenOverlayFixes } from '@shared/theme-tweaks'
import tokensCss from '../assets/tokens.css?raw'
import { frameTokens, type FrameKind } from './frame-theme'
import { CODE_PRESETS } from './theme-presets'

const isCodeTheme = (id: string) => Object.hasOwn(CODE_PRESETS, id)
const isPackageCodeThemeAsset = (value: string) =>
  value.startsWith('assets/') && value.toLowerCase().endsWith('.json')

// The built-in theme as values, read from tokens.css, for what a page cannot get from the cascade:
// previews of themes that are not chosen, exported files and the contrast check.

type Colors = Record<ThemeToken, string>

/** The custom properties each rule sets, by its selector, under an at-rule's prelude if any. */
function cssRules(css: string): Map<string, Map<string, string>> {
  const rules = new Map<string, Map<string, string>>()
  const visit = (text: string, within: string) => {
    let at = 0
    for (;;) {
      const open = text.indexOf('{', at)
      if (open < 0) return
      let depth = 1
      let close = open + 1
      for (; close < text.length && depth > 0; close++) {
        if (text[close] === '{') depth++
        else if (text[close] === '}') depth--
      }
      const prelude = text.slice(at, open).replace(/\s+/g, ' ').trim()
      const body = text.slice(open + 1, close - 1)
      if (prelude.startsWith('@')) {
        visit(body, `${prelude} `)
      } else {
        const declarations = new Map<string, string>()
        for (const [, name, value] of body.matchAll(/--([\w-]+)\s*:\s*([^;]+);/g)) {
          declarations.set(name!, value!.replace(/\s+/g, ' ').trim())
        }
        rules.set(within + prelude, declarations)
      }
      at = close
    }
  }
  visit(css.replace(/\/\*[\s\S]*?\*\//g, ''), '')
  return rules
}

/** Every token a theme may set, in each mode, as tokens.css gives it; the roles' references followed. */
export function builtinColors(css: string): Record<ThemeMode, Colors> {
  const rules = cssRules(css)
  const rule = (selector: string) => {
    const found = rules.get(selector)
    if (!found) throw new Error(`tokens.css has no ${selector} rule`)
    return found
  }
  const light = rule(":root, [data-theme='light']")
  const roles = rule(':root, [data-theme]')
  const modes = { light, dark: new Map([...light, ...rule("[data-theme='dark']")]) }
  const resolveToken = (mode: ThemeMode, candidate: string | undefined): string | null => {
    if (!candidate) return null
    const reference = /^var\(--([\w-]+)\)$/.exec(candidate)?.[1]
    if (reference) return value(mode, reference)
    return parseColor(candidate) ? candidate : null
  }
  const value = (mode: ThemeMode, token: string): string => {
    const resolved = resolveToken(mode, modes[mode].get(token) ?? roles.get(token))
    if (!resolved) throw new Error(`tokens.css gives --${token} no color`)
    return resolved
  }
  const colors = (mode: ThemeMode) =>
    Object.fromEntries(THEME_TOKENS.map((token) => [token, value(mode, token)])) as Colors
  return { light: colors('light'), dark: colors('dark') }
}

declare const __KETTU_BUILTIN_COLORS__: Record<ThemeMode, Colors>

// Standalone checks load the stylesheet directly. Live bundles only need its resolved colors.
export const BUILTIN_COLORS =
  typeof __KETTU_BUILTIN_COLORS__ === 'undefined'
    ? builtinColors(tokensCss)
    : __KETTU_BUILTIN_COLORS__

export function framePalettes(kind: FrameKind) {
  return {
    light: frameTokens(kind, (key) => BUILTIN_COLORS.light[key]),
    dark: frameTokens(kind, (key) => BUILTIN_COLORS.dark[key]),
  }
}

/**
 * A theme's colors in a mode: for each token it leaves out, the one of its own that the token
 * takes, or else the built-in value.
 */
export function themeColors(theme: Theme | null, mode: ThemeMode): Colors {
  const own = (theme ? themeVariant(theme, mode)?.colors : undefined) ?? {}
  const colors = { ...BUILTIN_COLORS[mode], ...own }
  for (const [token, from] of themeFallbacks(own)) colors[token] = colors[from]
  return colors
}

// A variant that names a bundled or package code theme never draws code in the syntax tokens.
function ownCode(theme: Theme | null, mode: ThemeMode) {
  const code = theme ? themeVariant(theme, mode)?.code : undefined
  return code !== undefined && (isCodeTheme(code) || isPackageCodeThemeAsset(code))
}

export function darkenFixes(theme: Theme | null, mode: ThemeMode) {
  return computeDarkenOverlayFixes(
    { light: themeColors(theme, 'light'), dark: themeColors(theme, 'dark') },
    mode,
    resolveThemeBackgrounds(theme, mode),
    resolveThemeWindow(theme, mode),
    undefined,
    { ignoreSyntax: ownCode(theme, mode) },
  )
}

export function themeContrast(theme: Theme | null): ContrastIssue[] {
  const activeModes = new Set(
    theme ? THEME_MODES.filter((mode) => theme[mode] !== undefined) : THEME_MODES,
  )
  return contrastIssues(
    {
      light: themeColors(theme, 'light'),
      dark: themeColors(theme, 'dark'),
    },
    theme
      ? {
          backgrounds: {
            light: resolveThemeBackgrounds(theme, 'light'),
            dark: resolveThemeBackgrounds(theme, 'dark'),
          },
          window: {
            light: resolveThemeWindow(theme, 'light'),
            dark: resolveThemeWindow(theme, 'dark'),
          },
        }
      : undefined,
  ).filter(
    (issue) =>
      activeModes.has(issue.mode) &&
      !(issue.fg.startsWith('syntax-') && ownCode(theme, issue.mode)),
  )
}

/**
 * A theme file with every token set. The built-in theme's is "My Theme", a start to rename, since
 * its own id is taken.
 */
export function themeFile(theme: Theme | null): string {
  const variant = (mode: ThemeMode) => {
    const code = theme?.[mode]?.code
    return { ...(code ? { code } : {}), colors: themeColors(theme, mode) }
  }
  const modes = theme ? THEME_MODES.filter((mode) => theme[mode] !== undefined) : THEME_MODES
  const file = {
    kettuTheme: THEME_FORMAT,
    name: theme?.name ?? 'My Theme',
    ...(theme?.author ? { author: theme.author } : {}),
    ...(theme?.version ? { version: theme.version } : {}),
    ...(theme?.fonts ? { fonts: theme.fonts } : {}),
    ...Object.fromEntries(modes.map((mode) => [mode, variant(mode)])),
  }
  return `${JSON.stringify(file, null, 2)}\n`
}
