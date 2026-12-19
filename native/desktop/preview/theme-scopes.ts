// Match standalone TextMate selectors the same way as the upstream Files
// editor. GPUI currently distinguishes these six token classes in Markdown.
import type { SanitizedCodeRule } from '../../../src/shared/code-contrast'

export const SCOPES = [
  ['keyword', 'storage.type', 'storage.modifier'],
  ['string.quoted', 'string.template'],
  ['constant.numeric', 'constant.language'],
  ['entity.name.function', 'support.function'],
  ['entity.name.type', 'support.type', 'entity.name.class'],
  ['comment'],
] as const
export const SYNTAX_KEYS = ['keyword', 'string', 'number', 'function', 'type', 'comment'] as const

export function syntaxRoles(input: readonly SanitizedCodeRule[]) {
  type Style = SanitizedCodeRule['settings']
  const rules = new Map<string, Style>()
  for (const { scope, settings } of input) {
    const selectors = typeof scope === 'string' ? scope.split(',') : (scope ?? [])
    for (const selector of selectors) {
      const key = selector.trim()
      if (!key || key.includes(' ')) continue
      const style = rules.get(key) ?? {}
      if (settings.foreground !== undefined) style.foreground = settings.foreground
      if (settings.fontStyle !== undefined) style.fontStyle = settings.fontStyle
      rules.set(key, style)
    }
  }
  return SCOPES.map((names) => {
    for (const name of names) {
      const style: Style = {}
      for (let end: number = name.length; end > 0; end = name.lastIndexOf('.', end - 1)) {
        const parent = rules.get(name.slice(0, end))
        style.foreground ??= parent?.foreground
        style.fontStyle ??= parent?.fontStyle
      }
      if (style.foreground !== undefined || style.fontStyle !== undefined) return style
    }
    return {}
  })
}
