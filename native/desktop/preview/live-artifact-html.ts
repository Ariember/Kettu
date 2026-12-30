// Safe static HTML inspection, parameter parsing and direct element-edit validation
// for live-artifacts.ts. Never executes untrusted HTML or scripts.
import { Buffer } from 'node:buffer'
import { isHtmlPath } from '@shared/artifact-files'
import {
  PARAMS_MAX,
  parseParams,
  paramsRange,
  type PageParam,
  type ParamValue,
} from '@shared/artifact-params'
import {
  checkedStyle,
  EDIT_TEXT_CHARS,
  EDITABLE_PROPERTIES,
  type EditableProperty,
  type PreviewStyle,
} from '@shared/artifact-runtime/page-messages'
import { decodeText, eachStartTag, textContentRange, type StartTag } from '@shared/artifact-source'
import { PreviewError } from './protocol'

const MAX_NATIVE_HTML_BYTES = 512 * 1024
export const MAX_HTML_INSPECT_CHARS = 512 * 1024
export const MAX_HTML_ELEMENTS = 160
export const MAX_HTML_TEXT_BLOCKS = 80
export const MAX_HTML_HEADINGS = 16

const PARAM_NAME = /^[a-z][a-z0-9-]{0,31}$/
const SKIP_TAGS = new Set([
  'html',
  'head',
  'meta',
  'link',
  'title',
  'script',
  'style',
  'noscript',
  'template',
  'base',
  'br',
  'wbr',
  'source',
  'track',
  'col',
  'colgroup',
])
const TEXT_BLOCK_TAGS = new Set([
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'p',
  'li',
  'blockquote',
  'pre',
  'figcaption',
  'dt',
  'dd',
  'td',
  'th',
  'button',
  'label',
  'summary',
])
const EDITABLE_PROP_SET: ReadonlySet<string> = new Set<string>(EDITABLE_PROPERTIES)

// A routing hint only. Script permission is granted by the native UI for one snapshot.
const STATIC_TAGS = new Set(
  `html head body title meta style main article header footer section aside nav div span
   h1 h2 h3 h4 h5 h6 p br wbr hr ul ol li dl dt dd blockquote pre code kbd samp var
   b i strong em small s u sub sup mark abbr time del ins q cite figure figcaption
   table caption colgroup col thead tbody tfoot tr th td img
   svg g path line circle ellipse rect polygon polyline text tspan desc`.split(/\s+/),
)
const CONTROL_TAGS = new Set('button input label select option optgroup textarea'.split(' '))
const INPUT_TYPES = /^(?:text|password|email|url|search|tel|number|checkbox|radio|hidden|button)$/i
const BROWSER_CSS =
  /\\|@(?:import|font-face|(?:-webkit-)?keyframes)\b|(?:url|image|image-set|src|paint)\s*\(|:(?:focus|target)\b|\b(?:animation|transition)\b/i
const POINTER_CSS = /:(?:hover|active)\b/i
const BROWSER_ATTRIBUTES = new Set(
  `src srcset href xlink:href background usemap ismap contenteditable tabindex draggable
   popover http-equiv`.split(/\s+/),
)
const STATIC_IMAGE = /^data:image\/(?:png|jpeg|webp);base64,[a-z0-9+/]+={0,2}$/i

// gpui-html-script-host provides a small DOM bridge alongside QuickJS. Keep browser
// calls on WebView even if the rest of the page is self-contained.
const BROWSER_APIS = new Set(
  `fetch XMLHttpRequest WebSocket EventSource WebTransport Worker SharedWorker import
   localStorage sessionStorage indexedDB caches navigator location history performance
   postMessage MessageChannel BroadcastChannel chrome parent opener frames self
   matchMedia getComputedStyle ResizeObserver MutationObserver IntersectionObserver
   alert prompt confirm console crypto URL URLSearchParams Blob Image Audio FileReader
   CustomEvent Event dispatchEvent attachShadow getContext toDataURL DOMParser
   innerHTML outerHTML innerText insertAdjacentHTML append prepend removeChild replaceChild
   scrollIntoView scrollTop scrollLeft clientWidth clientHeight offsetWidth offsetHeight
   React ReactDOM Vue angular jQuery eval Function`.split(/\s+/),
)
const JS_STRINGS_AND_COMMENTS =
  /\/\/[^\r\n]*|\/\*[\s\S]*?(?:\*\/|$)|"(?:[^"\\]|\\[\s\S])*"?|'(?:[^'\\]|\\[\s\S])*'?/g
const UNSUPPORTED_DOCUMENT_API =
  /\bdocument\b(?!\s*\??\.\s*(?:body|getElementById|querySelector(?:All)?|createElement|addEventListener|removeEventListener)\b)/
const UNSUPPORTED_WINDOW_API =
  /\b(?:window|globalThis)\b(?!\s*\??\.\s*(?:document|(?:set|clear)(?:Timeout|Interval)|(?:request|cancel)AnimationFrame)\b)/
const SUPPORTED_EVENT =
  /^\s*['"](?:click|input|change|keydown|keyup|focus|blur|focusin|focusout)['"]\s*,/
const SUPPORTED_ELEMENT =
  /^\s*['"](?:div|p|span|b|strong|em|i|code|pre|ul|ol|li|br|button|input|textarea|select|option|optgroup|label|section|article|h[123])['"]\s*\)/i

function supportsInlineScript(source: string): boolean {
  // Keep offsets for checking literal arguments without interpreting any script.
  const code = source.replace(JS_STRINGS_AND_COMMENTS, (part) => ' '.repeat(part.length))
  if (
    UNSUPPORTED_DOCUMENT_API.test(code) ||
    UNSUPPORTED_WINDOW_API.test(code) ||
    /\.\s*on[a-z]+\b|\bcapture\s*:\s*true\b/.test(code)
  ) {
    return false
  }
  for (const [name] of code.matchAll(/[$\w]+/g)) {
    if (BROWSER_APIS.has(name)) return false
  }
  for (const call of code.matchAll(/\b(addEventListener|createElement)\s*\(/g)) {
    const first = source.slice(call.index + call[0].length)
    const supported = call[1] === 'addEventListener' ? SUPPORTED_EVENT : SUPPORTED_ELEMENT
    if (!supported.test(first)) return false
  }
  return true
}

function supportsAttributes(tag: StartTag): boolean {
  for (const { name, value } of tag.attributes) {
    if (name === 'src' && tag.name === 'img' && value && STATIC_IMAGE.test(value)) continue
    if (name.startsWith('on') || name.startsWith('data-kettu-') || BROWSER_ATTRIBUTES.has(name)) {
      return false
    }
    if (tag.name === 'select' && name === 'multiple') return false
    if (tag.name === 'input' && name === 'type' && value && !INPUT_TYPES.test(value)) return false
    if (tag.name === 'script') {
      if (name === 'nomodule' || name === 'language') return false
      if (
        name === 'type' &&
        value?.trim() &&
        !/^(?:text|application)\/javascript$/i.test(value.trim())
      ) {
        return false
      }
    }
    // CSS escapes and character references can hide resource URLs in style attributes.
    if (value && (BROWSER_CSS.test(value) || (name === 'style' && value.includes('&')))) {
      return false
    }
  }
  return true
}

export function htmlPreviewMode(path: string, html: string): 'static' | 'interactive' | 'browser' {
  if (!isHtmlPath(path) || Buffer.byteLength(html) > MAX_NATIVE_HTML_BYTES) return 'browser'
  let supported = false
  let hasScript = false
  let needsInteraction = false
  let svgDepth = 0
  eachStartTag(
    html,
    (tag) => {
      if (tag.name === 'svg' && html[tag.end - 2] !== '/') svgDepth++
      supported = supportsAttributes(tag)
      if (!supported) return false
      if (tag.name === 'script') {
        const close = /<\/script[\s/>]/gi
        close.lastIndex = tag.end
        const end = close.exec(html)
        const source = end && html.slice(tag.end, end.index)
        supported = svgDepth === 0 && source !== null && supportsInlineScript(source)
        hasScript ||= !!source?.trim()
      } else if (tag.name === 'style') {
        const end = html.indexOf('<', tag.end)
        const css = html.slice(tag.end, end)
        supported =
          end >= 0 && html.slice(end, end + 7).toLowerCase() === '</style' && !BROWSER_CSS.test(css)
        needsInteraction ||= POINTER_CSS.test(css)
      } else if (CONTROL_TAGS.has(tag.name)) {
        needsInteraction = true
      } else {
        supported = STATIC_TAGS.has(tag.name)
      }
      needsInteraction ||= tag.attributes.some(
        ({ name, value }) => name === 'style' && value && POINTER_CSS.test(value),
      )
      return supported
    },
    (name) => {
      if (name === 'svg' && svgDepth) svgDepth--
    },
  )
  if (!supported || (needsInteraction && !hasScript)) return 'browser'
  return hasScript ? 'interactive' : 'static'
}

export type WirePageParam = PageParam

export interface WireHtmlElement {
  offset: number
  tag: string
  text: string
  textOnly: boolean
  style: Partial<Record<EditableProperty, string>>
}

export interface WireHtmlInspection {
  path: string
  version: number
  pageTitle: string | null
  headings: string[]
  textBlocks: string[]
  params: WirePageParam[]
  elements: WireHtmlElement[]
  elementsTruncated: boolean
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function sanitizeLine(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = value.replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ').trim()
  if (cleaned.length <= maxChars) return cleaned
  return cleaned.slice(0, maxChars).trimEnd()
}

function stripTagsToPlainText(fragment: string, maxChars: number): string {
  const withoutTags = fragment.replace(/<[^>]*>/g, ' ').replace(/[<>]/g, ' ')
  return sanitizeLine(decodeText(withoutTags).replace(/\s+/g, ' '), maxChars)
}

function parseInlineEditableStyle(
  rawStyle: string | null,
): Partial<Record<EditableProperty, string>> {
  if (!rawStyle) return {}
  const out: Partial<Record<EditableProperty, string>> = {}
  for (const decl of rawStyle.split(';')) {
    const colon = decl.indexOf(':')
    if (colon <= 0) continue
    const prop = decl.slice(0, colon).trim().toLowerCase()
    if (!EDITABLE_PROP_SET.has(prop)) continue
    const value = decl.slice(colon + 1).trim()
    if (!value || value.length > 80 || hasControlChars(value)) continue
    out[prop as EditableProperty] = value
  }
  return out
}

export function parseSafeHtmlPath(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > 260 ||
    hasControlChars(value) ||
    value.startsWith('/') ||
    value.includes('\\') ||
    value.split('/').some((seg) => seg === '' || seg === '.' || seg === '..') ||
    !isHtmlPath(value)
  ) {
    throw new PreviewError('invalid_path')
  }
  return value
}

export function parseSetParamsValues(value: unknown): Record<string, ParamValue> {
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length === 0 || entries.length > PARAMS_MAX) {
    throw new PreviewError('invalid_request')
  }
  const out: Record<string, ParamValue> = {}
  for (const [name, raw] of entries) {
    if (!PARAM_NAME.test(name)) throw new PreviewError('invalid_request')
    if (typeof raw === 'boolean') {
      out[name] = raw
    } else if (typeof raw === 'number' && Number.isFinite(raw)) {
      out[name] = raw
    } else if (typeof raw === 'string' && raw.length <= 200 && !hasControlChars(raw)) {
      out[name] = raw
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  return out
}

export function parseEditElementChange(
  rawStyle: unknown,
  rawText: unknown,
): { style: PreviewStyle | null; text: string | null } {
  const style = rawStyle === null || rawStyle === undefined ? null : checkedStyle(rawStyle)
  if (rawStyle !== null && rawStyle !== undefined && !style) {
    throw new PreviewError('invalid_request')
  }
  let text: string | null = null
  if (rawText !== null && rawText !== undefined) {
    if (typeof rawText !== 'string' || rawText.length > EDIT_TEXT_CHARS) {
      throw new PreviewError('invalid_request')
    }
    if (/(?![\t\n\r])\p{Cc}|[\ud800-\udfff]/u.test(rawText)) {
      throw new PreviewError('invalid_request')
    }
    text = rawText
  }
  if ((style === null || Object.keys(style).length === 0) && text === null) {
    throw new PreviewError('invalid_request')
  }
  return { style: style && Object.keys(style).length > 0 ? style : null, text }
}

export function inspectHtmlSource(path: string, version: number, html: string): WireHtmlInspection {
  let pageTitle: string | null = null
  const headings: string[] = []
  const textBlocks: string[] = []
  const elements: WireHtmlElement[] = []
  let elementsTruncated = false
  let params: WirePageParam[] = []

  if (html.length === 0 || html.length > MAX_HTML_INSPECT_CHARS) {
    return {
      path,
      version,
      pageTitle,
      headings,
      textBlocks,
      params,
      elements,
      elementsTruncated: html.length > MAX_HTML_INSPECT_CHARS,
    }
  }

  const pRange = paramsRange(html)
  if (pRange) {
    params = parseParams(html.slice(pRange.start, pRange.end))
  }

  const safeHtml = html
    .replace(/<!--[\s\S]*?-->/g, ' ')
    .replace(/<(script|style|noscript|template)\b[^>]*>[\s\S]*?<\/\1>/gi, ' ')
  const titleMatch = /<title\b[^>]*>([\s\S]*?)<\/title>/i.exec(safeHtml)
  if (titleMatch?.[1]) {
    const cleaned = stripTagsToPlainText(titleMatch[1], 120)
    if (cleaned) pageTitle = cleaned
  }
  const headingRegex = /<h[1-3]\b[^>]*>([\s\S]*?)<\/h[1-3]>/gi
  let hMatch: RegExpExecArray | null
  while ((hMatch = headingRegex.exec(safeHtml)) !== null && headings.length < MAX_HTML_HEADINGS) {
    const cleaned = stripTagsToPlainText(hMatch[1] ?? '', 140)
    if (cleaned && !headings.includes(cleaned)) headings.push(cleaned)
  }

  let hasBody = false
  let inBody = false
  eachStartTag(html, (tag) => {
    if (tag.name === 'body') {
      hasBody = true
      return false
    }
  })

  eachStartTag(html, (tag) => {
    if (tag.name === 'body') {
      inBody = true
      return
    }
    if (hasBody && !inBody) return
    if (SKIP_TAGS.has(tag.name)) return

    const range = textContentRange(html, tag)
    const textOnly = range !== null
    const rawText = range ? decodeText(html.slice(range.start, range.end)) : ''
    const cleanText = sanitizeLine(rawText.replace(/\s+/g, ' '), 240)
    const styleAttr = tag.attributes.find((a) => a.name === 'style')?.value ?? null
    const style = parseInlineEditableStyle(styleAttr)

    if (
      textOnly &&
      cleanText.length > 0 &&
      TEXT_BLOCK_TAGS.has(tag.name) &&
      textBlocks.length < MAX_HTML_TEXT_BLOCKS
    ) {
      const prefix = /^h[1-6]$/.test(tag.name) ? `${tag.name.toUpperCase()}: ` : ''
      textBlocks.push(`${prefix}${cleanText}`)
    }

    const interesting =
      textOnly ||
      Object.keys(style).length > 0 ||
      tag.name === 'section' ||
      tag.name === 'header' ||
      tag.name === 'footer' ||
      tag.name === 'nav' ||
      tag.name === 'main' ||
      tag.name === 'article' ||
      tag.name === 'aside' ||
      tag.name === 'button' ||
      tag.name === 'a' ||
      tag.name === 'img' ||
      tag.name === 'div'
    if (!interesting) return

    if (elements.length >= MAX_HTML_ELEMENTS) {
      elementsTruncated = true
      return false
    }
    elements.push({
      offset: tag.start,
      tag: tag.name,
      text: cleanText,
      textOnly,
      style,
    })
  })

  return {
    path,
    version,
    pageTitle,
    headings,
    textBlocks,
    params,
    elements,
    elementsTruncated,
  }
}
