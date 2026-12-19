// This is a projection of validated theme CSS onto native slots, not a
// stylesheet engine. Never load a URL, execute code, or style a protected
// surface. Unsupported rules stay intact in the source for export.
import { generate, parse, type CssNode } from 'css-tree'
import { THEME_VALUE_TOKENS } from '@shared/theme-tokens'
import {
  isThemeToken,
  isThemeBackgroundToken,
  parseColor,
  parseGradient,
  themeVariant,
  type Theme,
  type ThemeColors,
  type ThemeMode,
  type ThemeValueTokens,
} from '@shared/themes'
import { themeColors } from './live-theme-colors'

type Slots = Readonly<Record<string, string>>
const root: Slots = { background: 'bg-app', color: 'text-primary', 'font-size': 'ui-size' }
const targets = new Map<string, Slots>([
  ['[data-kettu-region=main]', { background: 'bg-app', color: 'text-primary' }],
  ['[data-kettu-region=sheet]', { background: 'bg-app' }],
  ['[data-kettu-region=sidebar]', { background: 'bg-sidebar', color: 'sidebar-item-fg' }],
  [
    '[data-kettu-slot=sidebar-item]',
    { color: 'sidebar-item-fg', 'border-radius': 'sidebar-item-radius' },
  ],
  [
    '[data-kettu-slot=sidebar-item][aria-current=page]',
    { background: 'sidebar-item-active-bg', color: 'sidebar-item-active-fg' },
  ],
  [
    '[data-kettu-slot=composer]',
    {
      background: 'composer-bg',
      color: 'composer-fg',
      'border-radius': 'composer-radius',
      'border-color': 'composer-border',
    },
  ],
  ['[data-kettu-slot=button]', { 'border-radius': 'button-radius' }],
  [
    '[data-kettu-slot=button][data-variant=secondary]',
    { color: 'button-secondary-fg', background: 'button-secondary-bg' },
  ],
  [
    '[data-kettu-slot=switch]',
    { 'border-radius': 'switch-radius', width: 'switch-width', height: 'switch-height' },
  ],
  [
    '[data-kettu-slot=code-block]',
    {
      background: 'bg-code-block',
      'border-radius': 'code-block-radius',
      'border-color': 'code-block-border',
    },
  ],
  ['[data-streamdown=inline-code]', { background: 'bg-code-inline', color: 'code-inline' }],
  ['.ks-thread', { background: 'bg-app', 'font-size': 'thread-prose-size' }],
  ['code', { 'font-size': 'code-size' }],
  ['pre', { 'font-size': 'code-size' }],
])
const sizes = new Set(['ui-size', 'thread-prose-size', 'prose-size', 'text-code', 'code-size'])
interface Declaration {
  priority: number
  value: string
}
interface Projection {
  colors: ThemeColors
  tokens: ThemeValueTokens
  sizes: Record<string, number>
  partial: boolean
}

const rootSelector =
  /^(?:html|body|#root)?(?::root)?(?:\[(?:data-theme(?:=(?:light|dark))?|data-installed-theme)\])*$/

function parseLength(input: string) {
  if (input === '0') return 0
  const found = /^([+]?(?:\d+|\d*\.\d+))(px|rem)$/i.exec(input)
  if (!found) return NaN
  return Number(found[1]) * (found[2]!.toLowerCase() === 'rem' ? 16 : 1)
}

function collect(css: string, mode: ThemeMode, result: Projection) {
  const vars = new Map<string, Declaration>()
  const styles = new Map<string, Declaration>()
  // A custom variable may be consumed only in the other variant or in a
  // declaration that is overridden by a more specific selector here.
  const referenced = new Set<string>()
  function visit(node: CssNode) {
    if (node.type === 'Comment') return
    if (node.type === 'StyleSheet') {
      node.children.forEach(visit)
      return
    }
    if (node.type === 'Atrule' && node.name === 'media' && node.prelude && node.block) {
      const media = generate(node.prelude).replace(/\s+/g, '')
      if (/^\(prefers-color-scheme:(light|dark)\)$/.test(media)) {
        if (media === '(prefers-color-scheme:' + mode + ')') node.block.children.forEach(visit)
        return
      }
    }
    if (node.type !== 'Rule' || node.prelude.type !== 'SelectorList') {
      result.partial = true
      return
    }
    const selectors = new Map<Slots, number>()
    node.prelude.children.forEach((selector) => {
      const key = generate(selector).replace(/["']/g, '')
      const parts = key.split(' ')
      const tail = parts.pop() ?? ''
      const scope = parts.length === 0 ? '' : parts[0]!
      const target = rootSelector.test(tail) ? root : targets.get(tail)
      if (!target || parts.length > 1 || !rootSelector.test(scope)) {
        result.partial = true
        return
      }
      if (key.includes(mode === 'dark' ? '[data-theme=light]' : '[data-theme=dark]')) return
      const rank =
        (key.match(/[.:[]/g)?.length ?? 0) * 10 +
        (key.includes('#root') ? 1000 : /^[a-z]/.test(key) ? 1 : 0)
      selectors.set(target, Math.max(rank, selectors.get(target) ?? 0))
    })
    node.block.children.forEach((field) => {
      if (field.type !== 'Declaration') {
        if (field.type !== 'Comment') result.partial = true
        return
      }
      const value = generate(field.value).trim()
      for (const use of value.matchAll(/var\(\s*--([\w-]+)/g)) referenced.add(use[1]!)
      for (const [target, rank] of selectors) {
        const priority = rank + (field.important ? 100_000 : 0)
        const property = field.property === 'background-color' ? 'background' : field.property
        const variable = target === root && property.startsWith('--')
        const key = variable
          ? property.slice(2)
          : Object.hasOwn(target, property)
            ? target[property]
            : undefined
        if (!key || value.length > 1024) {
          result.partial = true
          continue
        }
        const group = variable ? vars : styles
        if ((group.get(key)?.priority ?? -1) <= priority) group.set(key, { priority, value })
      }
    })
  }
  try {
    visit(parse(css, { parseCustomProperty: true }))
  } catch {
    // The source has passed ThemeStore validation. A rule that the native
    // token parser cannot represent stays available for editing and export.
    result.partial = true
    vars.clear()
    styles.clear()
  }
  return { vars, styles, referenced }
}

export function cssTokens(css: string, theme: Theme | null, mode: ThemeMode): Projection {
  const result: Projection = { colors: {}, tokens: {}, sizes: {}, partial: false }
  if (!css.trim()) return result
  const { vars, styles, referenced } = collect(css, mode, result)
  const palette = themeColors(theme, mode)
  const variant = themeVariant(theme, mode)
  const tokens = { ...theme?.tokens, ...variant?.tokens }
  const lowerPriority = (key: string, priority: number) => {
    // The base package emits html:root[data-theme] (specificity 0,2,1).
    // A regular :root declaration cannot displace an explicit package token.
    return (
      priority < 21 && (Object.hasOwn(variant?.colors ?? {}, key) || Object.hasOwn(tokens, key))
    )
  }
  function resolve(value: string, depth = 0): string | undefined {
    // Bound token chains. Only single-value var() references are supported,
    // so cyclic definitions cannot expand or invoke any external resource.
    if (depth > 24) return undefined
    const match = /^var\(\s*--([\w-]+)\s*(?:,\s*(.+))?\)$/.exec(value)
    if (!match) return value
    const name = match[1]!
    referenced.add(name)
    const found = vars.get(name)
    if (found && !lowerPriority(name, found.priority)) return resolve(found.value, depth + 1)
    if (isThemeToken(name)) return palette[name]
    if (Object.hasOwn(THEME_VALUE_TOKENS, name)) {
      const spec = THEME_VALUE_TOKENS[name]!
      return String(tokens[name] ?? spec.default) + (spec.kind === 'length' ? 'px' : '')
    }
    return match[2] ? resolve(match[2], depth + 1) : undefined
  }
  function apply(key: string, value: string) {
    if (isThemeToken(key)) {
      if (!parseColor(value) && !(isThemeBackgroundToken(key) && parseGradient(value))) return false
      result.colors[key] = value
      return true
    }
    if (sizes.has(key)) {
      const px = parseLength(value)
      // Keep native controls operable at both ends of the supported zoom range.
      // Other values remain exportable to CSS-aware clients.
      if (!Number.isFinite(px) || px < 10 || px > 20) return false
      result.sizes[key] = px
      return true
    }
    if (!Object.hasOwn(THEME_VALUE_TOKENS, key)) return false
    const spec = THEME_VALUE_TOKENS[key]!
    if (spec.kind === 'enum' && spec.values.includes(value)) {
      result.tokens[key] = value
      return true
    }
    if (spec.kind !== 'length' && spec.kind !== 'number') return false
    const n =
      spec.kind === 'length'
        ? parseLength(value)
        : /^[+]?(?:\d+|\d*\.\d+)$/.test(value)
          ? Number(value)
          : NaN
    if (!Number.isFinite(n) || n < spec.min || n > spec.max) return false
    result.tokens[key] = n
    return true
  }
  const unknown = new Set<string>()
  for (const group of [vars, styles]) {
    for (const [key, decl] of group) {
      if (group === vars && lowerPriority(key, decl.priority)) continue
      const value = resolve(decl.value)
      if (value === undefined || !apply(key, value)) {
        if (
          group === styles ||
          isThemeToken(key) ||
          sizes.has(key) ||
          Object.hasOwn(THEME_VALUE_TOKENS, key)
        )
          result.partial = true
        else unknown.add(key)
      }
    }
  }
  for (const name of unknown) if (!referenced.has(name)) result.partial = true
  return result
}
