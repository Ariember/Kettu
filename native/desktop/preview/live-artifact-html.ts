// Safe static HTML inspection, parameter parsing and direct element-edit validation
// for live-artifacts.ts. Never executes untrusted HTML or scripts.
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
import { decodeText, eachStartTag, textContentRange } from '@shared/artifact-source'
import { PreviewError } from './protocol'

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
