// Built-in light and dark palette tokens read from assets/tokens.css for artifact and GenUI frames.
import tokensCss from '../assets/tokens.css?raw'
import { frameTokens, type FrameKind } from './frame-theme'

type Mode = 'light' | 'dark'
type Colors = Record<string, string>

const FRAME_TOKEN_NAMES = [
  'bg-app',
  'bg-surface',
  'bg-subtle',
  'bg-code-block',
  'bg-hover',
  'bg-raised',
  'bg-sidebar',
  'bg-selected',
  'control-on',
  'border-default',
  'border-subtle',
  'border-strong',
  'text-primary',
  'text-secondary',
  'text-tertiary',
  'primary-from',
  'primary-hover-from',
  'primary-foreground',
  'success',
  'success-tint',
  'warning',
  'warning-tint',
  'danger',
  'danger-tint',
  'danger-border',
  'focus',
  'attention',
  'attention-dot',
  'merged',
  'agent-teal',
] as const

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

export function builtinColors(css: string): Record<Mode, Colors> {
  const rules = cssRules(css)
  const rule = (selector: string) => {
    const found = rules.get(selector)
    if (!found) throw new Error(`tokens.css has no ${selector} rule`)
    return found
  }
  const light = rule(":root, [data-theme='light']")
  const roles = rule(':root, [data-theme]')
  const modes = { light, dark: new Map([...light, ...rule("[data-theme='dark']")]) }
  const value = (mode: Mode, token: string): string => {
    const candidate = modes[mode].get(token) ?? roles.get(token)
    if (!candidate) throw new Error(`tokens.css gives --${token} no color`)
    const reference = /^var\(--([\w-]+)\)$/.exec(candidate)?.[1]
    return reference ? value(mode, reference) : candidate
  }
  const colors = (mode: Mode) =>
    Object.fromEntries(FRAME_TOKEN_NAMES.map((token) => [token, value(mode, token)]))
  return { light: colors('light'), dark: colors('dark') }
}

declare const __KETTU_BUILTIN_COLORS__: Record<Mode, Colors>

// Standalone checks load the stylesheet directly. Live bundles only need its resolved colors.
export const BUILTIN_COLORS =
  typeof __KETTU_BUILTIN_COLORS__ === 'undefined'
    ? builtinColors(tokensCss)
    : __KETTU_BUILTIN_COLORS__

export function framePalettes(kind: FrameKind) {
  return {
    light: frameTokens(kind, (key) => BUILTIN_COLORS.light[key]!),
    dark: frameTokens(kind, (key) => BUILTIN_COLORS.dark[key]!),
  }
}
