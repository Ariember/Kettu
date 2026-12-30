// Trusted parent-shell + sandboxed inner document builder for real interactive artifact
// rendering (HTML web apps, Canvas frames, Document, Slides, and Sheet) in an isolated
// WebView.
//
// Security boundaries:
// - Mirrors upstream `artifact-page.ts`, `sandbox-html.ts`, `live-market-views-frame.ts`,
//   and `review-genui-window.ts`.
// - Untrusted artifact HTML is marked with exact `data-kettu-src` UTF-16 offsets first,
//   then local stylesheets/scripts/ES modules/media are inlined via `@shared/inline-html`,
//   encoded via `safeInlineJson`, and assigned to `<iframe sandbox="allow-scripts">` via
//   `frame.srcdoc` at runtime (never interpolated raw into the trusted parent shell).
// - The parent shell authenticates every message to/from GPUI with an independent
//   64-lowercase-hex `bridgeToken` held inside a private closure, drives the child frame's
//   closed Shadow DOM select/comment/pin/edit/params overlay over a private `MessageChannel`,
//   and relays `kettu.use` runtime calls and VFS file reads to real host RPCs.

import { randomBytes } from 'node:crypto'
import { EDIT_TEXT_CHARS, SNIPPET_CHARS } from '@shared/artifact-runtime/page-messages'
import { paramsRange, parseParams, type PageParam } from '@shared/artifact-params'
import {
  DECK_PALETTES,
  ELEMENT_TABLE_SIZE,
  ELEMENT_TEXT_SIZE,
  parseDeck,
  slideSize,
  type Bullet,
  type Column,
  type SlideBox,
  type SlideElement,
} from '@shared/artifact-slides'
import { markSources, sourceMark } from '@shared/artifact-source'
import { diagramRefUrl, parseDiagramRef, type DiagramRef } from '@shared/diagram-embed'
import { dirOf, inlineHtml, toDataUrl } from '@shared/inline-html'
import { safeInlineJson } from '@shared/sandbox-html-inject'
import { framePalettes } from './live-theme-colors'
import { PreviewError } from './protocol'

export type ArtifactFrameThemeMode = 'light' | 'dark'
export type ArtifactFrameLocale = 'zh' | 'en'
export type ArtifactFrameKind = 'document' | 'slides' | 'sheet' | 'canvas' | 'web'

export interface ArtifactFramePin {
  n: number
  threadId: string
  src: number | null
  anchorText: string
  anchorPath: string
  resolved: boolean
  answered: boolean
  messages: Array<{
    n: number
    byAgent: boolean
    byOwner: boolean
    body: string
    createdAt: number
    sentAt: number | null
  }>
}

export interface ArtifactFrameFileOption {
  path: string
  label: string
}

export interface BuildArtifactFrameInput {
  /** The GPUI title bar owns mode and window controls when embedded. */
  inline?: boolean
  artifactId: string
  title: string
  kind: ArtifactFrameKind
  version: number
  latestVersion: number
  path: string
  /** Raw source HTML (for web/canvas) OR typed content text (Markdown / Slides JSON / Sheet JSON). */
  sourceText: string
  /** Optional legacy canvas single-page isolation selector (`?page=group.index`). */
  legacyPage?: { group: number; index: number } | null
  /** All file paths in this version for relative CSS/JS/image inlining & VFS lookup. */
  files: ReadonlySet<string>
  readText: (filePath: string) => Promise<string | null>
  readDataUrl: (filePath: string) => Promise<string | null>
  readDiagram?: (ref: DiagramRef) => Promise<string | null>
  /** True when the artifact declares capabilities that require strict offline CSP. */
  strict: boolean
  canEdit: boolean
  canComment: boolean
  theme: ArtifactFrameThemeMode
  locale: ArtifactFrameLocale
  threads: ArtifactFramePin[]
  /** Optional sibling HTML pages (multi-file Web or Canvas frames) for quick switching. */
  pages?: ArtifactFrameFileOption[]
}

export interface BuiltArtifactFrameWindow {
  frameId: string
  bridgeToken: string
  document: string
  artifactId: string
  version: number
  path: string
  kind: ArtifactFrameKind
  strict: boolean
  params: PageParam[]
}

export const ARTIFACT_FRAME_WINDOW_MAX_BYTES = 12 * 1024 * 1024
export const ARTIFACT_FRAME_MAX_SOURCE_BYTES = 4 * 1024 * 1024
export const ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES = 2 * 1024 * 1024

const UTF8_ENCODER = new TextEncoder()

export const ARTIFACT_FRAME_THEME_TOKENS = framePalettes('artifact')

const PARENT_SHELL_CSP = [
  "default-src 'none'",
  "script-src 'unsafe-inline'",
  "style-src 'unsafe-inline'",
  'img-src data: blob:',
  'font-src data:',
  'media-src data: blob:',
  "connect-src 'none'",
  "worker-src 'none'",
  "object-src 'none'",
  "manifest-src 'none'",
  "form-action 'none'",
  "base-uri 'none'",
].join('; ')

// Strict offline CSP for the sandboxed artifact frame (all local CSS/JS/modules/media are
// inlined or fetched over the authenticated VFS MessagePort; zero external network egress).
const INNER_FRAME_CSP = [
  "default-src 'none'",
  "script-src 'unsafe-inline' 'unsafe-eval' data: blob:",
  "style-src 'unsafe-inline' data: blob:",
  'font-src data: blob:',
  'img-src data: blob:',
  'media-src data: blob:',
  'connect-src data: blob:',
  'worker-src blob:',
  "object-src 'none'",
  "form-action 'none'",
  "base-uri 'none'",
].join('; ')

const IFRAME_ALLOW_DENY = [
  "accelerometer 'none'",
  "autoplay 'none'",
  "bluetooth 'none'",
  "camera 'none'",
  "clipboard-read 'none'",
  "clipboard-write 'none'",
  "display-capture 'none'",
  "encrypted-media 'none'",
  "fullscreen 'none'",
  "geolocation 'none'",
  "gyroscope 'none'",
  "hid 'none'",
  "magnetometer 'none'",
  "microphone 'none'",
  "midi 'none'",
  "payment 'none'",
  "picture-in-picture 'none'",
  "publickey-credentials-get 'none'",
  "screen-wake-lock 'none'",
  "serial 'none'",
  "usb 'none'",
  "xr-spatial-tracking 'none'",
].join('; ')

function escapeHtml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;')
}

function safeScriptJson(value: unknown): string {
  return safeInlineJson(value).replaceAll('&', '\\u0026')
}

function legacyPageCss(group: number, index: number): string {
  const g = Math.max(0, Math.min(9999, Math.trunc(group)))
  const idx = Math.max(1, Math.min(9999, Math.trunc(index)))
  const page = `:nth-child(${idx} of [data-page])`
  const reset = 'html,body{margin:0!important;padding:0!important}'
  if (g === 0) {
    return `${reset}body>:not(${page}){display:none!important}body>${page}{margin:0!important}`
  }
  const row = `:nth-child(${g} of [data-page-group])`
  return (
    `${reset}body>:not(${row}){display:none!important}body>${row}{display:contents!important}` +
    `body>${row}>:not(${page}){display:none!important}body>${row}>${page}{margin:0!important}`
  )
}

function injectBeforeHeadEnd(html: string, snippet: string): string {
  let at = html.search(/<\/head\s*>/i)
  if (at < 0) at = html.search(/<body[\s>]/i)
  if (at < 0) at = /^\s*<!doctype[^>]*>/i.exec(html)?.[0].length ?? 0
  return html.slice(0, at) + snippet + html.slice(at)
}

function injectAfterDoctype(html: string, snippet: string): string {
  const at = /^(?:\s|<!--[\s\S]*?-->)*<!doctype[^>]*>/i.exec(html)?.[0].length ?? 0
  return html.slice(0, at) + snippet + html.slice(at)
}

/** Extracts declared `<script data-kettu-params>` parameters from an HTML source string. */
export function extractHtmlParams(html: string): PageParam[] {
  const range = paramsRange(html)
  if (!range) return []
  return parseParams(html.slice(range.start, range.end))
}

/**
 * Renders a Markdown document into rich HTML with exact UTF-16 `data-kettu-src` offsets
 * on every block so clicking/commenting in the preview anchors to the real Markdown offset.
 */
async function renderDocumentHtml(
  markdown: string,
  title: string,
  theme: ArtifactFrameThemeMode,
  files: ReadonlySet<string>,
  readDataUrl: (filePath: string) => Promise<string | null>,
  readDiagram?: (ref: DiagramRef) => Promise<string | null>,
): Promise<string> {
  // Count both characters of CRLF. Host anchors use offsets into the untouched Markdown.
  const lines = markdown.replace(/\r(?!\n)/g, '\n').split('\n')
  const parts: string[] = []
  let imageChars = 0
  let offset = 0
  let i = 0

  const renderInline = async (raw: string): Promise<string> => {
    // Handle inline images `![alt](path)` referencing artifact files.
    let out = ''
    let cursor = 0
    const imgRe = /!\[([^\]]*)\]\(([^)\s]+)\)/g
    for (let m = imgRe.exec(raw); m; m = imgRe.exec(raw)) {
      out += formatInlineSpans(raw.slice(cursor, m.index))
      const alt = escapeHtml(m[1] ?? '')
      const rawPath = (m[2] ?? '').replace(/^\.\//, '').split(/[?#]/)[0] ?? ''
      const ref = parseDiagramRef(m[2] ?? '')
      const dataUrl = ref
        ? await readDiagram?.(ref)
        : files.has(rawPath)
          ? await readDataUrl(rawPath)
          : null
      imageChars += dataUrl?.length ?? 0
      if (imageChars > ARTIFACT_FRAME_WINDOW_MAX_BYTES) throw new PreviewError('text_too_long')
      if (dataUrl) {
        out += `<img class="kd-img" src="${escapeHtml(dataUrl)}" alt="${alt}" />`
      } else {
        out += `<span class="kd-img-missing">[${alt || escapeHtml(rawPath)}]</span>`
      }
      cursor = m.index + m[0].length
    }
    out += formatInlineSpans(raw.slice(cursor))
    return out
  }

  while (i < lines.length) {
    const line = lines[i]!
    const lineStart = offset
    offset += line.length + 1
    const trimmed = line.trim()
    if (!trimmed) {
      i++
      continue
    }
    // Fenced code block
    if (trimmed.startsWith('```')) {
      const lang = trimmed.slice(3).trim()
      const codeLines: string[] = []
      i++
      while (i < lines.length && !lines[i]!.trim().startsWith('```')) {
        codeLines.push(lines[i]!)
        offset += lines[i]!.length + 1
        i++
      }
      if (i < lines.length) {
        offset += lines[i]!.length + 1
        i++
      }
      parts.push(
        `<pre data-kettu-src="${lineStart}" data-lang="${escapeHtml(lang)}"><code>${escapeHtml(codeLines.join('\n'))}</code></pre>`,
      )
      continue
    }
    // Headings
    const heading = /^(#{1,6})\s+(.*)$/.exec(trimmed)
    if (heading) {
      const level = heading[1]!.length
      const html = await renderInline(heading[2]!.trim())
      parts.push(`<h${level} data-kettu-src="${lineStart}">${html}</h${level}>`)
      i++
      continue
    }
    // Horizontal rule
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
      parts.push(`<hr data-kettu-src="${lineStart}" />`)
      i++
      continue
    }
    // Pipe table
    if (trimmed.includes('|') && i + 1 < lines.length && /^\s*\|?[\s:-]+\|/.test(lines[i + 1]!)) {
      const parseRow = (r: string): string[] =>
        r
          .trim()
          .replace(/^\|/, '')
          .replace(/\|$/, '')
          .split('|')
          .map((c) => c.trim())
      const headerCells = parseRow(line)
      offset += lines[i + 1]!.length + 1
      i += 2
      const bodyRows: string[][] = []
      while (i < lines.length && lines[i]!.trim().includes('|')) {
        bodyRows.push(parseRow(lines[i]!))
        offset += lines[i]!.length + 1
        i++
      }
      const thead = headerCells.map((c) => `<th>${formatInlineSpans(c)}</th>`).join(' ')
      const tbody = bodyRows
        .map((r) => `<tr>${r.map((c) => `<td>${formatInlineSpans(c)}</td>`).join(' ')}</tr>`)
        .join(' ')
      parts.push(
        `<div class="kd-table-wrap"><table data-kettu-src="${lineStart}"><thead><tr>${thead}</tr></thead> <tbody>${tbody}</tbody></table></div>`,
      )
      continue
    }
    // Blockquote
    if (trimmed.startsWith('>')) {
      const quoteLines = [trimmed.replace(/^>\s?/, '')]
      i++
      while (i < lines.length && lines[i]!.trim().startsWith('>')) {
        quoteLines.push(lines[i]!.trim().replace(/^>\s?/, ''))
        offset += lines[i]!.length + 1
        i++
      }
      parts.push(
        `<blockquote data-kettu-src="${lineStart}">${await renderInline(quoteLines.join(' '))}</blockquote>`,
      )
      continue
    }
    // List item
    const bullet = /^([-*+]|\d+\.)\s+(.*)$/.exec(trimmed)
    if (bullet) {
      const isOrdered = /^\d+\./.test(bullet[1]!)
      const items = [`<li>${await renderInline(bullet[2]!)}</li>`]
      i++
      while (i < lines.length) {
        const nextLine = lines[i]!
        const nextMatch = /^([-*+]|\d+\.)\s+(.*)$/.exec(nextLine.trim())
        if (!nextMatch || /^\d+\./.test(nextMatch[1]!) !== isOrdered) break
        offset += nextLine.length + 1
        items.push(`<li>${await renderInline(nextMatch[2]!)}</li>`)
        i++
      }
      const tag = isOrdered ? 'ol' : 'ul'
      parts.push(`<${tag} data-kettu-src="${lineStart}">${items.join(' ')}</${tag}>`)
      continue
    }
    // Paragraph
    const paraLines = [trimmed]
    i++
    while (i < lines.length) {
      const next = lines[i]!.trim()
      if (
        !next ||
        next.startsWith('#') ||
        next.startsWith('```') ||
        next.startsWith('>') ||
        /^([-*+]|\d+\.)\s+/.test(next)
      ) {
        break
      }
      paraLines.push(next)
      offset += lines[i]!.length + 1
      i++
    }
    parts.push(`<p data-kettu-src="${lineStart}">${await renderInline(paraLines.join(' '))}</p>`)
  }

  const vars = ARTIFACT_FRAME_THEME_TOKENS[theme]
  const cssVars = Object.entries(vars)
    .map(([k, v]) => `${k}:${v}`)
    .join(';')
  return `<!doctype html><html data-theme="${theme}" style="color-scheme:${theme};${escapeHtml(cssVars)}"><head><meta charset="utf-8"><title>${escapeHtml(title)}</title><style>
*{box-sizing:border-box}
body{margin:0;padding:36px 24px 64px;background:var(--bg-app);color:var(--text-primary);font:15px/1.7 var(--font-sans)}
article{max-width:780px;margin:0 auto}
h1,h2,h3,h4{color:var(--text-primary);line-height:1.3;margin:1.5em 0 .5em;font-weight:650}
h1{font-size:2em;margin-top:0;border-bottom:1px solid var(--border-subtle);padding-bottom:.3em}
h2{font-size:1.45em}
h3{font-size:1.18em}
p{margin:.75em 0}
code{font-family:var(--font-mono);font-size:.88em;background:var(--bg-code-block);padding:2px 5px;border-radius:4px}
pre{background:var(--bg-code-block);border:1px solid var(--border-subtle);border-radius:10px;padding:14px 16px;overflow:auto;margin:1.1em 0}
pre code{background:transparent;padding:0;font-size:13px;line-height:1.55}
blockquote{margin:1em 0;padding:8px 16px;border-left:3px solid var(--control-on);background:var(--bg-subtle);border-radius:0 8px 8px 0;color:var(--text-secondary)}
ul,ol{padding-left:24px;margin:.75em 0}
li{margin:.3em 0}
hr{border:0;border-top:1px solid var(--border-default);margin:1.8em 0}
.kd-table-wrap{overflow:auto;margin:1.1em 0;border:1px solid var(--border-default);border-radius:8px}
table{width:100%;border-collapse:collapse;font-size:13.5px}
th,td{padding:8px 12px;border-bottom:1px solid var(--border-subtle);text-align:left}
th{background:var(--bg-subtle);font-weight:600}
tr:last-child td{border-bottom:0}
.kd-img{max-width:100%;height:auto;border-radius:8px;border:1px solid var(--border-subtle);margin:.8em 0;display:block}
.kd-img-missing{color:var(--text-tertiary);font-style:italic}
</style></head><body><article>${parts.join('\n')}</article></body></html>`
}

function formatInlineSpans(raw: string): string {
  const escaped = escapeHtml(raw)
  return escaped
    .replace(/`([^`]+)`/g, '<code>$1</code>')
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    .replace(/\*([^*]+)\*/g, '<em>$1</em>')
    .replace(/\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g, '<a href="$2" rel="noreferrer">$1</a>')
}

/** Render layout content and placed PowerPoint elements in the same slide coordinate system. */
async function renderSlidesHtml(
  rawJson: string,
  title: string,
  theme: ArtifactFrameThemeMode,
  locale: ArtifactFrameLocale,
  files: ReadonlySet<string>,
  readDataUrl: (filePath: string) => Promise<string | null>,
  readDiagram?: (ref: DiagramRef) => Promise<string | null>,
): Promise<string> {
  const parsed = parseDeck(rawJson)
  if ('problems' in parsed) throw new PreviewError('invalid_entry')
  const { deck } = parsed
  const { width, height } = slideSize(deck.aspect)
  const palette = deck.theme && DECK_PALETTES[deck.theme]
  const units = (n: number) => `${(n / width) * 100}cqw`
  // parseDeck validates every box, size, color and alignment before it enters a style.
  const boxStyle = (box: SlideBox) =>
    `left:${units(box.x)};top:${units(box.y)};width:${units(box.w)};height:${units(box.h)};`
  const imageUrls = new Map<string, string | null>()
  let imageChars = 0
  const image = async (path: string, alt: string) => {
    if (!imageUrls.has(path)) {
      const ref = parseDiagramRef(path)
      if (ref && readDiagram) imageUrls.set(path, await readDiagram(ref))
      else if (files.has(path)) imageUrls.set(path, await readDataUrl(path))
    }
    const url = imageUrls.get(path)
    // Repeated images are read once, but each placement consumes space in the final HTML.
    imageChars += url?.length ?? 0
    if (imageChars > ARTIFACT_FRAME_WINDOW_MAX_BYTES) throw new PreviewError('text_too_long')
    return url
      ? `<img class="ks-img" src="${escapeHtml(url)}" alt="${escapeHtml(alt)}">`
      : `<span class="ks-sub">${escapeHtml(alt || path)}</span>`
  }
  const bullets = (items: Bullet[]): string => {
    const rows = items.map((b) =>
      typeof b === 'string'
        ? `<li>${escapeHtml(b)}</li>`
        : `<li>${escapeHtml(b.text)}${bullets(b.bullets)}</li>`,
    )
    return `<ul>${rows.join(' ')}</ul>`
  }
  const column = (col: Column) =>
    `<div>${col.heading ? `<strong>${escapeHtml(col.heading)}</strong> ` : ''}` +
    `${col.text ? `<p>${escapeHtml(col.text)}</p>` : ''}${col.bullets ? bullets(col.bullets) : ''}</div>`
  const table = (rows: string[][], header = false) =>
    `<table>${rows
      .map((row, i) => {
        const tag = header && !i ? 'th' : 'td'
        return `<tr>${row.map((cell) => `<${tag}>${escapeHtml(cell)}</${tag}>`).join(' ')}</tr>`
      })
      .join(' ')}</table>`
  const renderElement = async (el: SlideElement) => {
    let style = boxStyle(el)
    let html: string
    if (el.type === 'image') {
      html = await image(el.image, el.alt ?? '')
    } else if (el.type === 'diagram') {
      html = await image(diagramRefUrl({ id: el.diagram, page: el.page }), el.alt ?? '')
    } else if (el.type === 'table') {
      style += `font-size:${units(el.size ?? ELEMENT_TABLE_SIZE)}`
      html = table(el.rows)
    } else {
      const shape = el.type === 'shape'
      const valign = el.valign ?? (shape ? 'middle' : 'top')
      style += `font-size:${units(el.size ?? ELEMENT_TEXT_SIZE)};text-align:${el.align ?? (shape ? 'center' : 'left')};`
      style += `justify-content:${{ top: 'start', middle: 'center', bottom: 'end' }[valign]};`
      if (el.bold) style += 'font-weight:700;'
      if (el.italic) style += 'font-style:italic;'
      if (el.color) style += `color:${el.color};`
      if (shape) {
        if (el.fill) style += `background:${el.fill};`
        if (el.shape === 'line') {
          style += `background:linear-gradient(to top right,transparent calc(50% - 0.5px),${el.line ?? 'currentColor'} calc(50% - 0.5px) calc(50% + 0.5px),transparent calc(50% + 0.5px));`
        } else if (el.line) style += `border:1px solid ${el.line};`
        if (el.shape === 'ellipse') style += 'border-radius:50%;'
        if (el.shape === 'round-rect') style += 'border-radius:1cqw;'
      }
      const text = el.text ?? ''
      html = el.bullets ? bullets(text.split('\n')) : `<span>${escapeHtml(text)}</span>`
    }
    return `<div class="ks-placed" style="${style}">${html}</div>`
  }
  const slideCards: string[] = []
  for (const [idx, s] of deck.slides.entries()) {
    const parts: string[] = []
    const part = (name: string, html: string) => {
      const box = s.boxes?.[name]
      return box ? `<div class="ks-placed" style="${boxStyle(box)}">${html}</div>` : html
    }
    if ('title' in s && s.title) parts.push(part('title', `<h2>${escapeHtml(s.title)}</h2>`))
    if ('subtitle' in s && s.subtitle)
      parts.push(part('subtitle', `<div class="ks-sub">${escapeHtml(s.subtitle)}</div>`))
    if (s.layout === 'two-column') {
      parts.push(
        `<div class="ks-columns">${part('left', column(s.left))} ${part('right', column(s.right))}</div>`,
      )
    }
    if (s.layout === 'bullets') parts.push(part('bullets', bullets(s.bullets)))
    if (s.layout === 'table') parts.push(part('table', table([s.columns, ...s.rows], true)))
    if (s.layout === 'quote') {
      parts.push(part('quote', `<blockquote>${escapeHtml(s.quote)}</blockquote>`))
      if (s.attribution)
        parts.push(part('attribution', `<div class="ks-sub">— ${escapeHtml(s.attribution)}</div>`))
    }
    if (s.layout === 'stats') {
      const cells = s.stats.map(
        (st) =>
          `<div class="ks-stat"><strong>${escapeHtml(st.value)}</strong> <div class="ks-sub">${escapeHtml(st.label ?? '')}</div></div>`,
      )
      parts.push(part('stats', `<div class="ks-columns">${cells.join(' ')}</div>`))
    }
    if ('image' in s && s.image) parts.push(part('image', await image(s.image, s.alt ?? '')))
    if ('diagram' in s && s.diagram) {
      parts.push(
        part('diagram', await image(diagramRefUrl({ id: s.diagram, page: s.page }), s.alt ?? '')),
      )
    }
    if ((s.layout === 'image' || s.layout === 'diagram') && s.caption)
      parts.push(part('caption', `<div class="ks-sub">${escapeHtml(s.caption)}</div>`))
    for (const el of s.elements ?? []) parts.push(await renderElement(el))
    slideCards.push(
      `<section class="ks-slide" data-kettu-src="${idx + 1}" data-slide="${idx + 1}">` +
        `<div class="ks-stage"><div class="ks-body">${parts.join(' ')}</div></div>` +
        `<div class="ks-num">${idx + 1} / ${deck.slides.length}</div>` +
        (s.notes
          ? `<div class="ks-notes"><strong>${locale === 'zh' ? '备注：' : 'Notes: '}</strong>${escapeHtml(s.notes)}</div>`
          : '') +
        `</section>`,
    )
  }

  const vars = ARTIFACT_FRAME_THEME_TOKENS[theme]
  const cssVars = Object.entries(vars)
    .map(([k, v]) => `${k}:${v}`)
    .join(';')
  const colors = palette
    ? `--bg-surface:${palette.background};--bg-subtle:${palette.surface};--text-primary:${palette.text};--text-secondary:${palette.muted};--control-on:${palette.accent};--border-subtle:${palette.line};`
    : ''
  return `<!doctype html><html data-theme="${theme}" style="color-scheme:${theme};${escapeHtml(cssVars)}"><head><meta charset="utf-8"><title>${escapeHtml(deck.title || title)}</title><style>
*{box-sizing:border-box}
body{margin:0;padding:24px;background:var(--bg-subtle);color:var(--text-primary);font:15px/1.5 var(--font-sans)}
.ks-deck{max-width:960px;margin:0 auto;display:flex;flex-direction:column;gap:24px}
.ks-slide{display:flex;flex-direction:column;gap:6px}
.ks-stage{${colors}container-type:inline-size;position:relative;width:100%;aspect-ratio:${width}/${height};color:var(--text-primary);background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:14px;overflow:hidden;box-shadow:0 4px 18px rgb(0 0 0 / 6%)}
.ks-body{position:absolute;inset:0;padding:4cqw 5cqw;display:flex;flex-direction:column;justify-content:safe center;gap:1.5cqw;font-size:2.1cqw;overflow:auto;overflow-wrap:anywhere}
.ks-body>*{flex-shrink:0}
.ks-num{align-self:end;font-size:12px;color:var(--text-tertiary);font-variant-numeric:tabular-nums}
.ks-body h2{margin:0;font-size:3.8cqw;line-height:1.2}
.ks-body p{margin:0.5em 0}
.ks-sub{font-size:1.8cqw;color:var(--text-secondary)}
.ks-body ul{margin:0;padding-left:1.25em}
.ks-body li{margin:0.2em 0}
.ks-body blockquote{margin:0;padding:1.5cqw 2cqw;border-left:0.4cqw solid var(--control-on);font-size:2.6cqw;font-style:italic;background:var(--bg-subtle)}
.ks-columns{display:grid;grid-auto-flow:column;grid-auto-columns:minmax(0,1fr);gap:2cqw}
.ks-stat{padding:1.5cqw;border-radius:1cqw;background:var(--bg-subtle);border:1px solid var(--border-subtle)}
.ks-stat strong{font-size:3cqw;color:var(--control-on)}
.ks-img{max-height:32cqw;max-width:100%;object-fit:contain}
.ks-placed{position:absolute;display:flex;flex-direction:column;line-height:1.2;overflow-wrap:anywhere}
.ks-placed>span{white-space:pre-wrap}
.ks-placed>.ks-img{width:100%;height:100%;max-height:none}
.ks-body table{border-collapse:collapse;table-layout:fixed;width:100%;font-size:1.7cqw}
.ks-placed>table{font-size:inherit;height:100%}
.ks-body td,.ks-body th{border:1px solid var(--border-subtle);padding:0.4em 0.6em;text-align:left}
.ks-body th{background:var(--bg-subtle)}
.ks-notes{padding:10px 14px;background:var(--bg-surface);border:1px solid var(--border-subtle);border-radius:8px;font-size:12.5px;color:var(--text-secondary)}
</style></head><body><main class="ks-deck">${slideCards.join('\n')}</main></body></html>`
}

/**
 * Renders a Sheet workbook JSON into a clean interactive tabbed spreadsheet HTML page
 * with formula tooltips and `data-kettu-src` row/cell anchors.
 */
function renderSheetHtml(
  rawJson: string,
  title: string,
  theme: ArtifactFrameThemeMode,
  locale: ArtifactFrameLocale,
): string {
  let wb: { sheets?: Array<{ name?: string; cells?: Record<string, unknown> }> } = {}
  try {
    wb = JSON.parse(rawJson) as typeof wb
  } catch {
    wb = {}
  }
  const sheets = Array.isArray(wb.sheets) ? wb.sheets : []
  const parseRef = (ref: string): { r: number; c: number } | null => {
    const m = /^([A-Z]+)(\d+)$/.exec(ref)
    if (!m) return null
    let c = 0
    for (const ch of m[1]!) c = c * 26 + (ch.charCodeAt(0) - 64)
    return { r: Number(m[2]) - 1, c: c - 1 }
  }
  const colName = (idx: number): string => {
    let n = idx + 1
    let out = ''
    while (n > 0) {
      const rem = (n - 1) % 26
      out = String.fromCharCode(65 + rem) + out
      n = Math.floor((n - 1) / 26)
    }
    return out
  }

  const tabsHtml = sheets
    .map(
      (sh, i) =>
        `<button type="button" class="ksh-tab${i === 0 ? ' active' : ''}" data-sheet="${i}">${escapeHtml(sh.name || `Sheet ${i + 1}`)}</button>`,
    )
    .join('')

  const tablesHtml = sheets
    .map((sh, sIdx) => {
      const cells = sh.cells && typeof sh.cells === 'object' ? sh.cells : {}
      let maxR = 12
      let maxC = 8
      for (const ref of Object.keys(cells)) {
        const pos = parseRef(ref)
        if (pos) {
          maxR = Math.min(200, Math.max(maxR, pos.r + 1))
          maxC = Math.min(40, Math.max(maxC, pos.c + 1))
        }
      }
      const head =
        '<tr><th class="ksh-rn"></th>' +
        Array.from({ length: maxC }, (_, c) => `<th>${colName(c)}</th>`).join('') +
        '</tr>'
      const rows: string[] = []
      for (let r = 0; r < maxR; r++) {
        const tds: string[] = [`<th class="ksh-rn">${r + 1}</th>`]
        for (let c = 0; c < maxC; c++) {
          const ref = `${colName(c)}${r + 1}`
          const cell = cells[ref]
          let display = ''
          let formula = ''
          if (cell !== undefined && cell !== null) {
            if (typeof cell === 'object' && !Array.isArray(cell)) {
              const rec = cell as Record<string, unknown>
              if (typeof rec.f === 'string') formula = rec.f
              display = rec.v !== undefined && rec.v !== null ? String(rec.v) : formula
            } else {
              display = String(cell)
            }
          }
          const srcCode = sIdx * 100_000 + r * 100 + c
          tds.push(
            `<td data-kettu-src="${srcCode}" data-cell="${ref}"${formula ? ` title="${escapeHtml(formula)}"` : ''}>${escapeHtml(display)}</td>`,
          )
        }
        rows.push(`<tr>${tds.join('')}</tr>`)
      }
      return `<div class="ksh-panel${sIdx === 0 ? ' active' : ''}" data-panel="${sIdx}"><table><thead>${head}</thead><tbody>${rows.join('')}</tbody></table></div>`
    })
    .join('')

  const vars = ARTIFACT_FRAME_THEME_TOKENS[theme]
  const cssVars = Object.entries(vars)
    .map(([k, v]) => `${k}:${v}`)
    .join(';')
  const emptyText = locale === 'zh' ? '工作簿暂无工作表' : 'No sheets in workbook'
  return `<!doctype html><html data-theme="${theme}" style="color-scheme:${theme};${escapeHtml(cssVars)}"><head><meta charset="utf-8"><title>${escapeHtml(title)}</title><style>
*{box-sizing:border-box}
body{margin:0;background:var(--bg-app);color:var(--text-primary);font:13px/1.4 var(--font-sans);display:flex;flex-direction:column;height:100vh}
.ksh-tabs{display:flex;gap:4px;padding:8px 12px;background:var(--bg-sidebar);border-bottom:1px solid var(--border-subtle);flex:none;overflow-x:auto}
.ksh-tab{padding:5px 12px;border-radius:6px;border:1px solid var(--border-default);background:var(--bg-surface);color:var(--text-secondary);cursor:pointer;font:inherit}
.ksh-tab.active{background:var(--primary-from);color:var(--primary-foreground);border-color:var(--control-on);font-weight:600}
.ksh-panel{display:none;flex:1;overflow:auto}
.ksh-panel.active{display:block}
table{border-collapse:collapse;font-variant-numeric:tabular-nums;min-width:100%}
th,td{border:1px solid var(--border-subtle);padding:5px 10px;min-width:86px;max-width:260px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;text-align:left}
thead th{position:sticky;top:0;background:var(--bg-subtle);color:var(--text-secondary);font-weight:600;z-index:2;text-align:center}
.ksh-rn{position:sticky;left:0;min-width:40px;width:40px;background:var(--bg-subtle);color:var(--text-tertiary);text-align:center;z-index:1}
thead .ksh-rn{z-index:3}
.ksh-empty{padding:32px;text-align:center;color:var(--text-tertiary)}
</style></head><body><div class="ksh-tabs">${tabsHtml}</div>${tablesHtml || `<div class="ksh-empty">${emptyText}</div>`}<script>
document.querySelectorAll('.ksh-tab').forEach(function(btn){
  btn.addEventListener('click',function(){
    var idx=btn.getAttribute('data-sheet');
    document.querySelectorAll('.ksh-tab').forEach(function(b){b.classList.toggle('active',b.getAttribute('data-sheet')===idx);});
    document.querySelectorAll('.ksh-panel').forEach(function(p){p.classList.toggle('active',p.getAttribute('data-panel')===idx);});
  });
});
</script></body></html>`
}

/**
 * Self-contained inner runtime script injected before artifact page scripts execute.
 * Provides:
 * - Frozen `window.kettu = { version: 1, use(cap) }` backed by authenticated host runtime RPCs
 * - Closed Shadow DOM overlay for hover/pick/marquee selection, comment pins, and live style/text preview
 * - Transparent relative VFS fetch shim over the same private `MessageChannel`
 * - Uncaught error & rejection diagnostics
 */
function buildInnerArtifactRuntimeScript(config: {
  kind: ArtifactFrameKind
  path: string
  version: number
  mark: string
  baseDir: string
  files: string[]
}): string {
  const cfg = safeScriptJson(config)
  return `(function(CFG){
'use strict';
var parentWin=window.parent;
var port=null,queued=[],counter=0,waiting=new Map();
function nextId(){return 'k'+(++counter);}
function send(msg){if(port)port.postMessage(msg);else if(queued.length<120)queued.push(msg);}
function callHost(msg){
  return new Promise(function(resolve){
    var id=msg.id||nextId();msg.id=id;
    waiting.set(id,function(ans){waiting.delete(id);resolve(ans);});
    send(msg);
  });
}

// Relative VFS fetch shim for non-inlined sibling files in the artifact version.
var fileSet=new Set(CFG.files||[]);
function resolveRel(raw){
  if(typeof raw!=='string'||!raw)return null;
  if(/^(?:https?:|data:|blob:|mailto:|tel:|javascript:|about:|#)/i.test(raw))return null;
  var clean=raw.split('#')[0].split('?')[0];
  try{clean=decodeURIComponent(clean);}catch(_){}
  var joined=clean.startsWith('/')?clean.slice(1):(CFG.baseDir+clean);
  var parts=[];
  joined.split('/').forEach(function(seg){
    if(!seg||seg==='.')return;
    if(seg==='..'){if(parts.length)parts.pop();}else parts.push(seg);
  });
  var out=parts.join('/');
  return fileSet.has(out)?out:null;
}
var nativeFetch=typeof window.fetch==='function'?window.fetch.bind(window):null;
window.fetch=function(input,init){
  var url=typeof input==='string'?input:(input&&typeof input.url==='string'?input.url:'');
  var rel=resolveRel(url);
  if(rel){
    return callHost({t:'vfs',path:rel}).then(function(ans){
      if(!ans||!ans.ok||typeof ans.base64!=='string')return new Response('Not found',{status:404});
      var bin=atob(ans.base64),bytes=new Uint8Array(bin.length);
      for(var i=0;i<bin.length;i++)bytes[i]=bin.charCodeAt(i);
      return new Response(bytes,{status:200,headers:{'Content-Type':ans.type||'application/octet-stream'}});
    });
  }
  return nativeFetch?nativeFetch(input,init):Promise.reject(new TypeError('Offline sandbox'));
};

// Frozen window.kettu capability runtime.
function makeNamespace(cap,ops){
  var ns={};
  ops.forEach(function(op){
    ns[op]=function(){
      var args=Array.prototype.slice.call(arguments);
      return callHost({t:'runtime',message:{v:1,id:nextId(),kind:'call',cap:cap,op:op,args:args}}).then(function(ans){
        if(ans&&ans.ok===true)return ans.value;
        var err=new Error((ans&&ans.error&&ans.error.message)||'Capability call failed');
        err.code=(ans&&ans.error&&ans.error.code)||'failed';
        throw err;
      });
    };
  });
  return Object.freeze(ns);
}
function kettuUse(cap){
  if(typeof cap!=='string')return Promise.resolve(null);
  return callHost({t:'runtime',message:{v:1,id:nextId(),kind:'use',cap:cap}}).then(function(ans){
    var ops=ans&&ans.ok===true&&ans.value&&Array.isArray(ans.value.ops)?ans.value.ops:null;
    if(!ops)return null;
    return makeNamespace(cap,ops);
  }).catch(function(){return null;});
}
try{
  Object.defineProperty(window,'kettu',{
    value:Object.freeze({version:1,use:kettuUse}),
    enumerable:false,configurable:false,writable:false
  });
}catch(_){}

// Closed Shadow DOM overlay for Select/Edit & Comment modes.
var mode=null,locked=false,accent='#0060e2',hovered=null,picked=null,pins=[],pinBoxes=[];
var hostEl=null,shadow=null,hoverBox=null,pickedBox=null,tagLbl=null,pinLayer=null;
var origStyle=null,origText=null;

function ensureOverlay(){
  if(hostEl&&hostEl.isConnected)return;
  if(!hostEl){
    hostEl=document.createElement('kettu-overlay');
    shadow=hostEl.attachShadow({mode:'closed'});
    var st=document.createElement('style');
    st.textContent=
      ':host{all:initial!important;position:fixed!important;inset:0!important;pointer-events:none!important;z-index:2147483647!important;display:block!important}'+
      '.box{position:fixed;box-sizing:border-box;border-radius:3px;display:none}'+
      '.hover{border:1.5px dashed var(--accent)}'+
      '.picked{border:2px solid var(--accent);box-shadow:0 0 0 1px rgb(255 255 255 / 60%)}'+
      '.lbl{position:fixed;display:none;padding:1px 6px;border-radius:4px;background:var(--accent);color:#fff;font:500 11px/16px system-ui,sans-serif;white-space:nowrap}'+
      '.pin{position:fixed;box-sizing:border-box;width:22px;height:22px;border-radius:50%;background:#1f1f1f;color:#fff;font:600 11px/22px system-ui,sans-serif;text-align:center;box-shadow:0 1px 4px rgb(0 0 0 / 35%);pointer-events:auto;cursor:pointer}'+
      '.pin.active{background:var(--accent);transform:scale(1.1)}'+
      '.pin.done{background:#2e7550}';
    hoverBox=document.createElement('div');hoverBox.className='box hover';
    pickedBox=document.createElement('div');pickedBox.className='box picked';
    tagLbl=document.createElement('div');tagLbl.className='lbl';
    pinLayer=document.createElement('div');
    shadow.append(st,pinLayer,hoverBox,pickedBox,tagLbl);
  }
  hostEl.style.setProperty('--accent',accent);
  document.documentElement.append(hostEl);
}

function srcOf(el){
  if(!el||!el.getAttribute)return null;
  var raw=el.getAttribute('data-kettu-src');
  if(!raw)return null;
  if(CFG.mark&&!raw.startsWith(CFG.mark))return null;
  if(CFG.mark)raw=raw.slice(CFG.mark.length);
  var n=Number(raw);
  return Number.isSafeInteger(n)&&n>=0?n:null;
}

function findBySrc(src){
  if(src===null||src===undefined)return null;
  var key=(CFG.mark||'')+String(src);
  return document.querySelector('[data-kettu-src="'+key+'"]');
}

function targetAt(ev){
  var el=document.elementFromPoint(ev.clientX,ev.clientY);
  if(!el||el===hostEl||el===document.documentElement||el===document.body)return null;
  if(CFG.kind==='document'||CFG.kind==='slides'||CFG.kind==='sheet'){
    return el.closest('[data-kettu-src]');
  }
  return el;
}

function rgbToHex(val){
  if(!val||val==='transparent'||val==='rgba(0, 0, 0, 0)')return null;
  var m=/rgba?\\(\\s*(\\d+)\\s*,\\s*(\\d+)\\s*,\\s*(\\d+)/.exec(val);
  if(!m)return null;
  return '#'+[m[1],m[2],m[3]].map(function(x){return Number(x).toString(16).padStart(2,'0');}).join('');
}

function describeEl(el){
  if(!el)return null;
  var cs=getComputedStyle(el);
  var rect=el.getBoundingClientRect();
  var text=el.textContent||'';
  var textOnly=el.childElementCount===0&&text.length<=${EDIT_TEXT_CHARS}&&!/^(img|input|br|hr|source|wbr|area|embed)$/i.test(el.tagName);
  var txt=Array.from(text.slice(0,256).replace(/[\\s\\x00-\\x1f\\x7f-\\x9f]+/g,' ').trim()).slice(0,${SNIPPET_CHARS}).join('');
  return {
    path:CFG.path,
    src:srcOf(el),
    tag:el.tagName.toLowerCase(),
    text:txt,
    content:textOnly?text:null,
    textOnly:textOnly,
    style:{
      color:rgbToHex(cs.color),
      background:rgbToHex(cs.backgroundColor),
      fontSize:parseFloat(cs.fontSize)||null,
      fontWeight:parseInt(cs.fontWeight,10)||null,
      textAlign:cs.textAlign||null,
      padding:[parseFloat(cs.paddingTop)||0,parseFloat(cs.paddingRight)||0,parseFloat(cs.paddingBottom)||0,parseFloat(cs.paddingLeft)||0],
      radius:parseFloat(cs.borderRadius)||0
    },
    box:{x:rect.left,y:rect.top,width:rect.width,height:rect.height}
  };
}

function placeBox(boxEl,el){
  if(!boxEl)return;
  if(!el||!el.isConnected){boxEl.style.display='none';return;}
  var r=el.getBoundingClientRect();
  boxEl.style.display='block';
  boxEl.style.left=r.left+'px';
  boxEl.style.top=r.top+'px';
  boxEl.style.width=Math.max(4,r.width)+'px';
  boxEl.style.height=Math.max(4,r.height)+'px';
}

function redrawOverlay(){
  ensureOverlay();
  placeBox(hoverBox,mode?hovered:null);
  placeBox(pickedBox,mode?picked:null);
  if(tagLbl){
    var target=picked||hovered;
    if(mode&&target&&target.isConnected){
      var r=target.getBoundingClientRect();
      tagLbl.style.display='block';
      tagLbl.textContent='<'+target.tagName.toLowerCase()+'>';
      tagLbl.style.left=Math.max(4,r.left)+'px';
      tagLbl.style.top=Math.max(4,r.top-20)+'px';
    }else{tagLbl.style.display='none';}
  }
  if(pinLayer){
    pinLayer.textContent='';
    pinBoxes=[];
    pins.forEach(function(p,idx){
      var el=p.src!==null?findBySrc(p.src):null;
      var x=14+idx*28,y=14;
      if(el&&el.isConnected){
        if(!el.getClientRects().length)return;
        var r=el.getBoundingClientRect();
        if(r.bottom<0||r.top>window.innerHeight||r.right<0||r.left>window.innerWidth)return;
        x=Math.max(6,Math.min(window.innerWidth-26,r.right-12));
        y=Math.max(6,Math.min(window.innerHeight-26,r.top-8));
      }
      var dot=document.createElement('div');
      dot.className='pin'+(p.active?' active':'')+(p.done?' done':'');
      dot.textContent=p.done?'✓':String(p.n);
      dot.style.left=x+'px';
      dot.style.top=y+'px';
      dot.addEventListener('click',function(ev){
        ev.preventDefault();ev.stopPropagation();
        if(locked)return;
        send({t:'pin',n:p.n,threadId:p.threadId});
      });
      pinLayer.appendChild(dot);
      pinBoxes.push({n:p.n,x:x,y:y});
    });
  }
}

function resetPreview(){
  if(picked&&origStyle!==null){picked.setAttribute('style',origStyle);origStyle=null;}
  if(picked&&origText!==null){picked.textContent=origText;origText=null;}
}

// Only a host restore arms tracking, and only for our own generated decks and workbooks.
var pages=null,pageIndex=-1,pageRevision=0,scrollYAtPage=0,sampling=false;
function restorePosition(msg){
  if(msg.kind!==CFG.kind||(CFG.kind!=='slides'&&CFG.kind!=='sheet'))return;
  if(!pages)pages=document.querySelectorAll(CFG.kind==='slides'?'.ks-slide':'.ksh-tab');
  var page=pages[msg.index];
  if(!page)return;
  pageIndex=msg.index;
  pageRevision=msg.revision;
  if(CFG.kind==='sheet'){
    if(!page.classList.contains('active'))page.click();
  }else{
    if(pageIndex===0)window.scrollTo(0,0);
    else page.scrollIntoView({block:'center'});
    scrollYAtPage=window.scrollY;
  }
}
function reportPosition(index){
  if(!pageRevision||!Number.isSafeInteger(index)||!pages[index]||index===pageIndex)return;
  pageIndex=index;
  send({t:'position',kind:CFG.kind,index:index,revision:pageRevision});
}
function sampleSlide(){
  sampling=false;
  if(scrollYAtPage===window.scrollY)return;
  scrollYAtPage=window.scrollY;
  if(scrollYAtPage<=0)return reportPosition(0);
  if(scrollYAtPage+window.innerHeight>=document.documentElement.scrollHeight-1)return reportPosition(pages.length-1);
  var lo=0,hi=pages.length-1;
  while(lo<hi){
    var mid=(lo+hi)>>1;
    if(pages[mid].getBoundingClientRect().bottom<window.innerHeight/2)lo=mid+1;
    else hi=mid;
  }
  reportPosition(lo);
}

document.addEventListener('mousemove',function(ev){
  if(!mode)return;
  var el=targetAt(ev);
  if(el===hovered)return;
  hovered=el;
  redrawOverlay();
},true);

document.addEventListener('click',function(ev){
  if(ev.target===hostEl)return;
  var tab=CFG.kind==='sheet'&&ev.target.closest('.ksh-tab');
  if(tab){
    reportPosition(Number(tab.dataset.sheet));
    if(mode)requestAnimationFrame(redrawOverlay);
    return;
  }
  if(pageRevision&&CFG.kind==='slides'){
    var slide=ev.target.closest('.ks-slide');
    if(slide)reportPosition(Number(slide.dataset.slide)-1);
  }
  if(!mode)return;
  ev.preventDefault();
  ev.stopPropagation();
  if(locked)return;
  var el=targetAt(ev);
  if(!el)return;
  resetPreview();
  picked=el;
  redrawOverlay();
  send({t:'select',selection:describeEl(el),mode:mode});
},true);

window.addEventListener('scroll',function(ev){
  if(pageRevision&&CFG.kind==='slides'&&ev.target===document&&!sampling){
    sampling=true;
    requestAnimationFrame(sampleSlide);
  }
  if(mode||pins.length)redrawOverlay();
},true);
window.addEventListener('resize',function(){if(mode||pins.length)redrawOverlay();});

window.addEventListener('error',function(ev){
  if(ev&&ev.message)send({t:'log',text:String(ev.message+(ev.lineno?' (line '+ev.lineno+')':'')).slice(0,500)});
});
window.addEventListener('unhandledrejection',function(ev){
  var r=ev&&ev.reason;
  send({t:'log',text:String((r&&r.message)?r.message:r).slice(0,500)});
});

function handleDrive(msg){
  if(!msg||typeof msg!=='object')return;
  if(msg.t==='position'){restorePosition(msg);return;}
  if(msg.t==='theme'&&msg.tokens){
    var page=document.documentElement;
    page.dataset.theme=msg.mode;
    page.style.colorScheme=msg.mode;
    Object.keys(msg.tokens).forEach(function(k){page.style.setProperty(k,msg.tokens[k]);});
    return;
  }
  if(msg.t==='answer'&&msg.id&&waiting.has(msg.id)){
    waiting.get(msg.id)(msg.answer);
    return;
  }
  if(msg.t==='lock'){locked=msg.locked;return;}
  if(msg.t==='mode'){
    if(mode!==msg.mode){resetPreview();hovered=null;picked=null;}
    mode=msg.mode||null;
    if(msg.accent)accent=msg.accent;
    redrawOverlay();
    return;
  }
  if(msg.t==='pins'){
    pins=Array.isArray(msg.pins)?msg.pins:[];
    redrawOverlay();
    return;
  }
  if(msg.t==='reveal'&&typeof msg.src==='number'){
    if(CFG.kind==='sheet'){
      var tab=document.querySelector('[data-sheet="'+Math.floor(msg.src/100000)+'"]');
      if(tab)tab.click();
    }
    var el=findBySrc(msg.src);
    if(el){el.scrollIntoView({block:'center'});picked=el;redrawOverlay();}
    return;
  }
  if(msg.t==='preview-style'&&picked&&msg.style&&typeof msg.style==='object'){
    if(origStyle===null)origStyle=picked.getAttribute('style')||'';
    else picked.setAttribute('style',origStyle);
    Object.keys(msg.style).forEach(function(k){picked.style.setProperty(k,String(msg.style[k]));});
    redrawOverlay();
    return;
  }
  if(msg.t==='preview-text'&&picked&&typeof msg.text==='string'){
    if(origText===null)origText=picked.textContent||'';
    picked.textContent=msg.text;
    redrawOverlay();
    return;
  }
  if(msg.t==='preview-reset'){resetPreview();redrawOverlay();return;}
  if(msg.t==='params'&&msg.values&&typeof msg.values==='object'){
    var root=document.documentElement;
    Object.keys(msg.values).forEach(function(k){root.style.setProperty('--'+k,String(msg.values[k]));});
    try{window.dispatchEvent(new CustomEvent('kettu:params',{detail:msg.values}));}catch(_){}
  }
}

window.addEventListener('message',function(ev){
  if(port||ev.source!==parentWin)return;
  var d=ev.data;
  if(!d||d.t!=='kettu-artifact-port')return;
  var p=ev.ports&&ev.ports[0];
  if(!p)return;
  port=p;
  port.onmessage=function(me){handleDrive(me.data);};
  var pending=queued.splice(0);
  for(var i=0;i<pending.length;i++)port.postMessage(pending[i]);
  redrawOverlay();
},true);

function ready(){parentWin.postMessage({t:'kettu-artifact-ready'},'*');}
if((CFG.kind==='slides'||CFG.kind==='sheet')&&document.readyState==='loading'){
  document.addEventListener('DOMContentLoaded',ready,{once:true});
}else ready();
})(${cfg});document.currentScript&&document.currentScript.remove();`
}

/**
 * Builds the complete trusted parent-shell + sandboxed inner HTML document for running an
 * interactive artifact in an isolated WebView.
 */
export async function buildArtifactFrameWindow(
  input: BuildArtifactFrameInput,
): Promise<BuiltArtifactFrameWindow> {
  if (!input.artifactId || !input.path || typeof input.sourceText !== 'string') {
    throw new PreviewError('invalid_request')
  }
  if (UTF8_ENCODER.encode(input.sourceText).length > ARTIFACT_FRAME_MAX_SOURCE_BYTES) {
    throw new PreviewError('text_too_long')
  }

  const frameId = randomBytes(16).toString('hex')
  const bridgeToken = randomBytes(32).toString('hex')
  const zh = input.locale === 'zh'

  let innerRawHtml: string
  let params: PageParam[] = []
  let mark = ''

  if (input.kind === 'web' || input.kind === 'canvas') {
    params = extractHtmlParams(input.sourceText)
    mark = sourceMark()
    // Mark exact UTF-16 start-tag offsets FIRST before any CSS/JS inlining or style injection.
    const marked = markSources(input.sourceText, mark)
    const styled = input.legacyPage
      ? injectBeforeHeadEnd(
          marked,
          `<style>${legacyPageCss(input.legacyPage.group, input.legacyPage.index)}</style>`,
        )
      : marked
    const inlined = await inlineHtml({
      html: styled,
      path: input.path,
      files: input.files,
      readText: input.readText,
      readDataUrl: input.readDataUrl,
    })
    innerRawHtml = inlined
  } else if (input.kind === 'document') {
    innerRawHtml = await renderDocumentHtml(
      input.sourceText,
      input.title,
      input.theme,
      input.files,
      input.readDataUrl,
      input.readDiagram,
    )
  } else if (input.kind === 'slides') {
    innerRawHtml = await renderSlidesHtml(
      input.sourceText,
      input.title,
      input.theme,
      input.locale,
      input.files,
      input.readDataUrl,
      input.readDiagram,
    )
  } else {
    innerRawHtml = renderSheetHtml(input.sourceText, input.title, input.theme, input.locale)
  }

  const noSrcdoc = innerRawHtml.replace(/srcdoc/gi, 'srcdoc_')
  const cspMeta = `<meta http-equiv="Content-Security-Policy" content="${INNER_FRAME_CSP}"><meta http-equiv="x-dns-prefetch-control" content="off">`
  const runtimeTag = `<script>${buildInnerArtifactRuntimeScript({
    kind: input.kind,
    path: input.path,
    version: input.version,
    // markSources writes "<nonce>:<offset>". Typed renderers use the bare offset.
    mark: mark ? `${mark}:` : '',
    baseDir: dirOf(input.path),
    files: [...input.files],
  })}</script>`
  const innerDoc = injectAfterDoctype(noSrcdoc, cspMeta + runtimeTag)

  const vars = ARTIFACT_FRAME_THEME_TOKENS[input.theme]
  const cssVars = Object.entries(vars)
    .map(([k, v]) => `${k}:${v}`)
    .join(';')

  const copy = zh
    ? {
        interact: '交互',
        select: '选中编辑',
        comment: '评论',
        tweaks: '参数',
        reload: '刷新',
        close: '关闭',
        panelSelectHint: '点击页面中的任意元素以选中、预览样式并保存为新版本。',
        panelCommentHint: '点击页面元素新增锚点评论，或点击页面上的编号图钉查看讨论。',
        saveEdit: '保存为新版本',
        resetEdit: '还原预览',
        textLabel: '文字',
        colorLabel: '颜色',
        bgLabel: '背景',
        sizeLabel: '字号 (px)',
        padLabel: '内边距',
        radLabel: '圆角 (px)',
        saveTweaks: '保存参数',
        newCommentPlaceholder: '输入针对此元素的评论…',
        postComment: '发表评论',
        replyPlaceholder: '回复此讨论…',
        replyBtn: '回复',
        resolveBtn: '解决',
        reopenBtn: '重开',
        deleteBtn: '删除',
        threadsTitle: '讨论与图钉',
        noThreads: '暂无评论',
        savedOk: '已保存到宿主',
        bridgeFailed: '无法连接 Oinas，请关闭预览后重试。',
        wholePage: '整个产物',
        discard: '放弃',
        finishDraft: '请先保存或放弃当前更改。',
        saving: '正在保存…',
        invalidStyle: '请检查颜色或像素值。',
        readonlyNote: '当前版本或类型仅支持浏览与评论',
      }
    : {
        interact: 'Interact',
        select: 'Select & Edit',
        comment: 'Comment',
        tweaks: 'Tweaks',
        reload: 'Reload',
        close: 'Close',
        panelSelectHint:
          'Click any element in the page to inspect, preview edits, and save as a new version.',
        panelCommentHint:
          'Click any element to add an anchored comment, or click a numbered pin to jump to its thread.',
        saveEdit: 'Save as new version',
        resetEdit: 'Reset preview',
        textLabel: 'Text',
        colorLabel: 'Color',
        bgLabel: 'Background',
        sizeLabel: 'Font size (px)',
        padLabel: 'Padding',
        radLabel: 'Radius (px)',
        saveTweaks: 'Save tweaks',
        newCommentPlaceholder: 'Add a comment on this element…',
        postComment: 'Post comment',
        replyPlaceholder: 'Write a reply…',
        replyBtn: 'Reply',
        resolveBtn: 'Resolve',
        reopenBtn: 'Reopen',
        deleteBtn: 'Delete',
        threadsTitle: 'Comments & Pins',
        noThreads: 'No comments yet',
        savedOk: 'Saved to host',
        bridgeFailed: 'Could not reach Oinas. Close the preview and try again.',
        wholePage: 'Entire artifact',
        discard: 'Discard',
        finishDraft: 'Save or discard your changes first.',
        saving: 'Saving…',
        invalidStyle: 'Check the color or pixel value.',
        readonlyNote: 'Viewing historical or non-HTML version',
      }

  const shellConfig = {
    inline: input.inline === true,
    bridgeToken,
    innerDoc,
    artifactId: input.artifactId,
    version: input.version,
    latestVersion: input.latestVersion,
    path: input.path,
    kind: input.kind,
    canEdit: input.canEdit && (input.kind === 'web' || input.kind === 'canvas'),
    canComment: input.canComment,
    params,
    threads: input.threads,
    pages: input.pages ?? [],
    copy,
    accent: vars['--control-on'],
  }

  const shellScript = `(function(){
'use strict';
var CFG=${safeScriptJson(shellConfig)};
var bridge=window.chrome&&window.chrome.webview;
var frame=document.getElementById('kaf-frame');
var statusEl=document.getElementById('kaf-status');
var sideEl=document.getElementById('kaf-side');
var pageSel=document.getElementById('kaf-page-sel');
var modeBtns=document.querySelectorAll('[data-mode]');
var btnTweaks=document.getElementById('kaf-tweaks-btn');
var btnReload=document.getElementById('kaf-reload');
var btnClose=document.getElementById('kaf-close');

var port=null,mode=null,sideView=null,picked=null,activeThreadId=null;
var pageTheme=null;
var pageRevision=0;
function validPosition(msg){
  return CFG.inline&&(CFG.kind==='slides'||CFG.kind==='sheet')&&msg.kind===CFG.kind&&
    Number.isSafeInteger(msg.index)&&msg.index>=0&&
    Number.isSafeInteger(msg.revision)&&msg.revision>0&&msg.revision<=4294967295;
}
var threads=CFG.threads.slice();
var paramDraft={};
var dirty=false,pending=false,threadsError='';

function sendHost(data){
  try{
    bridge.postMessage(JSON.stringify({token:CFG.bridgeToken,data:data}));
    return true;
  }catch(_){
    setStatus(CFG.copy.bridgeFailed,true);
    return false;
  }
}

function setStatus(text,isErr){
  if(!statusEl)return;
  statusEl.textContent=text||'';
  statusEl.className='kaf-status'+(isErr?' err':'');
}

function setDraft(next){
  if(dirty===next)return;
  dirty=next;
  if(port)port.postMessage({t:'lock',locked:dirty||pending});
  if(sendHost({t:'draft',dirty:dirty})&&!dirty)setStatus('',false);
}

function canLeave(){
  if(!pending&&!dirty)return true;
  setStatus(pending?CFG.copy.saving:CFG.copy.finishDraft,!pending);
  return false;
}

function mutate(data){
  if(pending)return;
  pending=true;
  sideEl.inert=true;
  if(port)port.postMessage({t:'lock',locked:true});
  setStatus(CFG.copy.saving,false);
  if(!sendHost(data)){
    pending=false;
    sideEl.inert=false;
    if(port)port.postMessage({t:'lock',locked:dirty});
  }
}

function watchComment(input,submit){
  input.maxLength=4000;
  submit.disabled=true;
  var discard=document.createElement('button');discard.type='button';discard.className='kaf-btn';
  discard.textContent=CFG.copy.discard;discard.hidden=true;
  discard.addEventListener('click',function(){setDraft(false);renderSide();});
  input.addEventListener('input',function(){
    var started=input.value.length>0;
    discard.hidden=!started;
    submit.disabled=!input.value.trim();
    sideEl.querySelectorAll('textarea,input,button').forEach(function(el){
      if(el!==input&&el!==submit&&el!==discard)el.disabled=started||el.hasAttribute('data-send');
    });
    setDraft(started);
  });
  submit.setAttribute('data-send','');
  return discard;
}

function pushPins(){
  if(!port)return;
  var pins=threads.filter(function(th){
    return mode==='comment'&&((CFG.kind!=='web'&&CFG.kind!=='canvas')||th.anchorPath===CFG.path);
  }).map(function(th){
    return {
      n:th.n,threadId:th.threadId,src:th.src,
      done:!!th.resolved,active:th.threadId===activeThreadId
    };
  });
  port.postMessage({t:'pins',pins:pins});
}

function setMode(next){
  if(!canLeave())return;
  if(mode!==next)picked=null;
  mode=next;
  modeBtns.forEach(function(b){
    var m=b.getAttribute('data-mode')||null;
    b.classList.toggle('active',m===mode);
  });
  if(mode==='select')sideView='edit';
  else if(mode==='comment')sideView='comments';
  else sideView=null;
  if(port)port.postMessage({t:'mode',mode:mode,accent:CFG.accent});
  pushPins();
  renderSide();
}

function renderSide(){
  if(!sideEl)return;
  if(!sideView||(CFG.inline&&sideView==='comments')){sideEl.hidden=true;return;}
  sideEl.hidden=false;
  sideEl.textContent='';
  if(CFG.inline&&CFG.params.length&&mode==='select'&&btnTweaks){
    btnTweaks.textContent=sideView==='tweaks'?CFG.copy.select:CFG.copy.tweaks;
    sideEl.appendChild(btnTweaks);
  }

  if(sideView==='tweaks'){
    var h=document.createElement('div');h.className='kaf-side-h';h.textContent=CFG.copy.tweaks;
    sideEl.appendChild(h);
    CFG.params.forEach(function(p){
      var row=document.createElement('label');row.className='kaf-field';
      var lbl=document.createElement('span');lbl.textContent=p.label||p.name;
      row.appendChild(lbl);
      var cur=p.name in paramDraft?paramDraft[p.name]:p.value;
      var inp;
      if(p.type==='boolean'){
        inp=document.createElement('input');inp.type='checkbox';inp.checked=!!cur;
        inp.addEventListener('change',function(){paramDraft[p.name]=inp.checked;if(port)port.postMessage({t:'params',values:paramDraft});});
      }else if(p.type==='choice'){
        inp=document.createElement('select');
        (p.options||[]).forEach(function(o){var op=document.createElement('option');op.value=o;op.textContent=o;if(o===cur)op.selected=true;inp.appendChild(op);});
        inp.addEventListener('change',function(){paramDraft[p.name]=inp.value;if(port)port.postMessage({t:'params',values:paramDraft});});
      }else if(p.type==='number'){
        inp=document.createElement('input');inp.type='number';inp.min=String(p.min);inp.max=String(p.max);inp.step=String(p.step||1);inp.value=String(cur);
        inp.addEventListener('input',function(){var v=Number(inp.value);if(Number.isFinite(v)){paramDraft[p.name]=v;if(port)port.postMessage({t:'params',values:paramDraft});}});
      }else{
        inp=document.createElement('input');inp.type=p.type==='color'?'color':'text';inp.value=String(cur||'');
        inp.addEventListener('input',function(){paramDraft[p.name]=inp.value;if(port)port.postMessage({t:'params',values:paramDraft});});
      }
      inp.disabled=!CFG.canEdit;
      inp.addEventListener('input',function(){setDraft(true);});
      row.appendChild(inp);
      sideEl.appendChild(row);
    });
    if(CFG.canEdit&&CFG.params.length){
      var save=document.createElement('button');save.type='button';save.className='kaf-btn primary';save.textContent=CFG.copy.saveTweaks;
      save.addEventListener('click',function(){
        if(!Object.keys(paramDraft).length)return;
        mutate({t:'setParams',path:CFG.path,values:paramDraft});
      });
      var undo=document.createElement('button');undo.type='button';undo.className='kaf-btn';undo.textContent=CFG.copy.resetEdit;
      undo.addEventListener('click',function(){
        var initial={};
        CFG.params.forEach(function(p){initial[p.name]=p.value;});
        if(port)port.postMessage({t:'params',values:initial});
        paramDraft={};setDraft(false);renderSide();
      });
      sideEl.appendChild(undo);
      sideEl.appendChild(save);
    }
    return;
  }

  if(sideView==='edit'){
    var eh=document.createElement('div');eh.className='kaf-side-h';eh.textContent=CFG.copy.select;
    sideEl.appendChild(eh);
    if(!picked){
      var hint=document.createElement('p');hint.className='kaf-muted';hint.textContent=CFG.copy.panelSelectHint;
      sideEl.appendChild(hint);
      return;
    }
    var badge=document.createElement('div');badge.className='kaf-pill';
    badge.textContent='<'+picked.tag+'>'+(picked.src!==null?' @'+picked.src:'');
    sideEl.appendChild(badge);
    if(!CFG.canEdit||picked.src===null){
      var note=document.createElement('p');note.className='kaf-muted';note.textContent=CFG.copy.readonlyNote;
      sideEl.appendChild(note);
      return;
    }
    var draftStyle={},draftText=null;
    function addInput(label,val,onChange,textarea){
      var wrap=document.createElement('label');wrap.className='kaf-field';
      var sp=document.createElement('span');sp.textContent=label;
      var inp=document.createElement(textarea?'textarea':'input');
      if(textarea){inp.className='kaf-ta';inp.rows=4;inp.maxLength=${EDIT_TEXT_CHARS};}
      else inp.type='text';
      inp.value=val||'';
      inp.addEventListener('input',function(){
        var invalid=onChange(inp.value)===false;
        inp.setCustomValidity(invalid?CFG.copy.invalidStyle:'');
        var changed=draftText!==null||Object.keys(draftStyle).length>0;
        var hasError=!!sideEl.querySelector(':invalid');
        btnSave.disabled=!changed||hasError;
        setDraft(changed||hasError);
        setStatus(hasError?CFG.copy.invalidStyle:'',hasError);
      });
      wrap.append(sp,inp);sideEl.appendChild(wrap);
      return inp;
    }
    if(picked.textOnly&&typeof picked.content==='string'){
      addInput(CFG.copy.textLabel,picked.content,function(v){
        draftText=v===picked.content?null:v;if(port)port.postMessage({t:'preview-text',text:v});
      },true);
    }
    function styleInput(label,prop,initial,color){
      addInput(label,initial,function(v){
        var next=v.trim().toLowerCase();
        if(next&&!color&&!next.endsWith('px'))next+='px';
        if(!next||next===initial)delete draftStyle[prop];
        else {
          if(color?!/^#[0-9a-f]{6}([0-9a-f]{2})?$/.test(next)
            : !/^(0|[1-9][0-9]{0,3})(\\.\\d{1,2})?px$/.test(next)||
              prop==='font-size'&&parseFloat(next)<1)return false;
          draftStyle[prop]=next;
        }
        if(port)port.postMessage({t:'preview-style',style:draftStyle});
      });
    }
    var style=picked.style||{};
    styleInput(CFG.copy.colorLabel,'color',style.color||'',true);
    styleInput(CFG.copy.bgLabel,'background-color',style.background||'',true);
    styleInput(CFG.copy.sizeLabel,'font-size',style.fontSize?style.fontSize+'px':'',false);
    styleInput(CFG.copy.radLabel,'border-radius',style.radius?style.radius+'px':'',false);
    var actRow=document.createElement('div');actRow.className='kaf-row';
    var btnReset=document.createElement('button');btnReset.type='button';btnReset.className='kaf-btn';btnReset.textContent=CFG.copy.resetEdit;
    btnReset.addEventListener('click',function(){
      if(port)port.postMessage({t:'preview-reset'});
      setDraft(false);renderSide();
    });
    var btnSave=document.createElement('button');btnSave.type='button';btnSave.className='kaf-btn primary';btnSave.textContent=CFG.copy.saveEdit;
    btnSave.disabled=true;
    btnSave.addEventListener('click',function(){
      var hasStyle=Object.keys(draftStyle).length>0;
      if(!hasStyle&&draftText===null)return;
      mutate({
        t:'editElement',
        path:CFG.path,
        offset:picked.src,
        style:hasStyle?draftStyle:null,
        text:draftText
      });
    });
    actRow.append(btnReset,btnSave);
    sideEl.appendChild(actRow);
    return;
  }

  if(sideView==='comments'){
    var ch=document.createElement('div');ch.className='kaf-side-h';ch.textContent=CFG.copy.threadsTitle;
    sideEl.appendChild(ch);
    if(!picked){
      var chint=document.createElement('p');chint.className='kaf-muted';chint.textContent=CFG.copy.panelCommentHint;
      sideEl.appendChild(chint);
    }
    if(CFG.canComment){
      var box=document.createElement('div');box.className='kaf-card';
      var anchor=document.createElement('div');anchor.className='kaf-pill';
      anchor.textContent=picked?'<'+picked.tag+'> '+(picked.text||'').slice(0,48):CFG.copy.wholePage;
      var ta=document.createElement('textarea');ta.className='kaf-ta';ta.rows=3;ta.placeholder=CFG.copy.newCommentPlaceholder;
      if(!picked)ta.placeholder=CFG.copy.comment;
      var postBtn=document.createElement('button');postBtn.type='button';postBtn.className='kaf-btn primary';postBtn.textContent=CFG.copy.postComment;
      var discardComment=watchComment(ta,postBtn);
      postBtn.addEventListener('click',function(){
        var body=ta.value.trim();
        if(!body)return;
        var anchorObj={text:picked?picked.text:''};
        if(CFG.kind==='web'||CFG.kind==='canvas'){
          if(picked&&typeof picked.src==='number')anchorObj.offset=picked.src;
          if(picked&&picked.tag)anchorObj.tag=picked.tag;
          if(/\\.html?$/i.test(CFG.path))anchorObj.pageFile=CFG.path;
        }else if(picked&&CFG.kind==='document'){
          if(typeof picked.src==='number')anchorObj.offset=picked.src;
          if(picked.tag)anchorObj.tag=picked.tag;
        }else if(picked&&CFG.kind==='slides'){
          if(typeof picked.src==='number'&&picked.src>=1)anchorObj.pageNumber=picked.src;
        }
        mutate({
          t:'comment',
          body:body,
          anchor:anchorObj
        });
      });
      box.append(anchor,ta,postBtn,discardComment);
      sideEl.appendChild(box);
    }
    if(threadsError){
      var failed=document.createElement('p');failed.className='kaf-status err';failed.textContent=threadsError;
      sideEl.appendChild(failed);
      return;
    }
    if(!threads.length){
      var empty=document.createElement('p');empty.className='kaf-muted';empty.textContent=CFG.copy.noThreads;
      sideEl.appendChild(empty);
      return;
    }
    threads.forEach(function(th){
      var card=document.createElement('div');
      card.className='kaf-card'+(th.threadId===activeThreadId?' active':'');
      var top=document.createElement('div');top.className='kaf-row';
      var pinLbl=document.createElement('button');pinLbl.type='button';pinLbl.className='kaf-pill';
      pinLbl.textContent='#'+th.n+' '+(th.anchorText||th.anchorPath).slice(0,36);
      pinLbl.addEventListener('click',function(){
        if(!canLeave())return;
        activeThreadId=th.threadId;
        if(port&&typeof th.src==='number')port.postMessage({t:'reveal',src:th.src});
        pushPins();renderSide();
      });
      top.appendChild(pinLbl);
      card.appendChild(top);
      (th.messages||[]).forEach(function(m){
        var p=document.createElement('div');p.className='kaf-msg';
        p.textContent=(m.byAgent?'[Agent] ':'')+m.body;
        card.appendChild(p);
      });
      if(CFG.canComment){
        var rRow=document.createElement('div');rRow.className='kaf-row';
        var rInp=document.createElement('input');rInp.type='text';rInp.className='kaf-inp';rInp.placeholder=CFG.copy.replyPlaceholder;
        var rBtn=document.createElement('button');rBtn.type='button';rBtn.className='kaf-btn';rBtn.textContent=CFG.copy.replyBtn;
        var discardReply=watchComment(rInp,rBtn);
        rBtn.addEventListener('click',function(){
          var v=rInp.value.trim();if(!v)return;
          mutate({t:'reply',threadId:th.threadId,body:v});
        });
        var resBtn=document.createElement('button');resBtn.type='button';resBtn.className='kaf-btn';
        resBtn.textContent=th.resolved?CFG.copy.reopenBtn:CFG.copy.resolveBtn;
        resBtn.addEventListener('click',function(){mutate({t:'resolve',threadId:th.threadId,resolved:!th.resolved});});
        rRow.append(rInp,rBtn,discardReply,resBtn);
        card.appendChild(rRow);
      }
      sideEl.appendChild(card);
    });
  }
}

function mountFrame(){
  if(port){try{port.onmessage=null;port.close();}catch(_){}port=null;}
  frame.srcdoc=CFG.innerDoc;
}

window.addEventListener('message',function(ev){
  if(!frame||!frame.contentWindow||ev.source!==frame.contentWindow||ev.origin!=='null')return;
  var d=ev.data;
  if(!d||d.t!=='kettu-artifact-ready'||port)return;
  var ch=new MessageChannel();
  port=ch.port1;
  port.onmessage=function(me){
    var msg=me.data;
    if(!msg||typeof msg!=='object')return;
    if(msg.t==='position'){
      if(validPosition(msg)&&msg.revision===pageRevision){
        sendHost({t:'position',kind:CFG.kind,index:msg.index,revision:pageRevision});
      }
      return;
    }
    if(msg.t==='select'){
      if(!mode||msg.mode!==mode||!canLeave())return;
      var sel=msg.selection;
      if(!sel||sel.path!==CFG.path||typeof sel.text!=='string'||
        typeof sel.tag!=='string'||!/^[a-z][a-z0-9-]{0,31}$/.test(sel.tag)||
        (sel.src!==null&&(!Number.isSafeInteger(sel.src)||sel.src<0)))return;
      picked=sel;
      sideView=mode==='select'?'edit':'comments';
      renderSide();
      sendHost({t:'select',selection:{tag:sel.tag,text:sel.text,src:sel.src}});
      return;
    }
    if(msg.t==='pin'){
      if(mode!=='comment'||!canLeave()||!threads.some(function(th){return th.threadId===msg.threadId;}))return;
      activeThreadId=msg.threadId||null;
      sideView='comments';
      pushPins();renderSide();
      sendHost({t:'pin',threadId:msg.threadId||''});
      return;
    }
    if(msg.t==='log'&&typeof msg.text==='string'){
      sendHost({t:'log',text:msg.text});
      return;
    }
    if(msg.t==='runtime'&&msg.id&&msg.message){
      sendHost({t:'runtime',id:String(msg.id),message:msg.message});
      return;
    }
    if(msg.t==='vfs'&&msg.id&&typeof msg.path==='string'){
      sendHost({t:'vfs',id:String(msg.id),path:msg.path});
      return;
    }
  };
  frame.contentWindow.postMessage({t:'kettu-artifact-port'},'*',[ch.port2]);
  if(pageTheme)port.postMessage(pageTheme);
  if(dirty||pending)port.postMessage({t:'lock',locked:true});
  if(mode)port.postMessage({t:'mode',mode:mode,accent:CFG.accent});
  pushPins();
  sendHost({t:'live'});
});

if(bridge&&typeof bridge.postMessage==='function'&&typeof bridge.addEventListener==='function'){
  bridge.addEventListener('message',function(ev){
    var env=ev.data;
    if(!env||typeof env!=='object'||Array.isArray(env)||env.token!==CFG.bridgeToken)return;
    var told=env.data;
    if(!told||typeof told!=='object'||Array.isArray(told))return;
    if(told.t==='position'&&port&&validPosition(told)){
      pageRevision=told.revision;
      port.postMessage(told);
      return;
    }
    if(told.t==='mode'&&CFG.inline&&(told.mode===null||told.mode==='comment'||told.mode==='select')){
      setMode(told.mode);
      return;
    }
    if(told.t==='reveal'&&port&&mode==='comment'){
      var target=threads.find(function(th){return th.threadId===told.threadId;});
      if(!target)return;
      activeThreadId=target.threadId;
      if(typeof target.src==='number')port.postMessage({t:'reveal',src:target.src});
      pushPins();
      return;
    }
    if(told.t==='theme'&&told.tokens){
      var root=document.documentElement;
      root.dataset.theme=told.mode==='dark'?'dark':'light';
      root.style.colorScheme=root.dataset.theme;
      Object.keys(told.tokens).forEach(function(k){root.style.setProperty(k,String(told.tokens[k]));});
      if(told.tokens['--control-on'])CFG.accent=String(told.tokens['--control-on']);
      // Only the built-in renderers use host colors. Web and canvas own their styles.
      if(CFG.kind==='document'||CFG.kind==='sheet'||CFG.kind==='slides'){
        pageTheme={t:'theme',mode:root.dataset.theme,tokens:told.tokens};
        if(port)port.postMessage(pageTheme);
      }
      return;
    }
    if(told.t==='threads'&&(Array.isArray(told.threads)||told.error)){
      threadsError=told.error||'';
      if(!threadsError)threads=told.threads;
      pushPins();
      if(sideView==='comments'&&!dirty&&!pending)renderSide();
      return;
    }
    if(told.t==='result'&&pending){
      pending=false;
      sideEl.inert=false;
      if(told.error)setStatus(told.error,true);
      else {
        setDraft(false);
        setStatus(CFG.inline?'':CFG.copy.savedOk,false);
        renderSide();
      }
      if(port)port.postMessage({t:'lock',locked:dirty});
      return;
    }
    if(told.t==='status'){
      setStatus(told.text||'',!!told.error);
      return;
    }
    if(told.t==='answer'&&told.id&&port){
      port.postMessage({t:'answer',id:told.id,answer:told.answer});
      return;
    }
    if(told.t==='reload'&&typeof told.innerDoc==='string'&&canLeave()){
      CFG.innerDoc=told.innerDoc;
      if(typeof told.version==='number')CFG.version=told.version;
      if(typeof told.path==='string')CFG.path=told.path;
      picked=null;paramDraft={};
      setStatus(CFG.copy.savedOk,false);
      mountFrame();
      renderSide();
    }
  });
}else{
  setStatus(CFG.copy.bridgeFailed,true);
  return;
}

modeBtns.forEach(function(btn){
  btn.addEventListener('click',function(){setMode(btn.getAttribute('data-mode')||null);});
});
if(btnTweaks){
  btnTweaks.hidden=!CFG.params.length;
  btnTweaks.addEventListener('click',function(){
    if(!canLeave())return;
    sideView=sideView==='tweaks'?(mode==='select'?'edit':null):'tweaks';
    renderSide();
  });
}
if(pageSel){
  pageSel.addEventListener('change',function(){
    var next=pageSel.value;
    pageSel.value=CFG.path;
    if(next&&next!==CFG.path&&canLeave())sendHost({t:'navigate',path:next});
  });
}
if(btnReload)btnReload.addEventListener('click',function(){if(canLeave()){picked=null;renderSide();mountFrame();}});
if(btnClose)btnClose.addEventListener('click',function(){if(canLeave())sendHost({t:'closed'});});

mountFrame();
})();`

  const pageOptionsHtml =
    input.pages && input.pages.length > 1
      ? `<select id="kaf-page-sel" class="kaf-sel">${input.pages
          .map(
            (p) =>
              `<option value="${escapeHtml(p.path)}"${p.path === input.path ? ' selected' : ''}>${escapeHtml(p.label)}</option>`,
          )
          .join('')}</select>`
      : ''

  const document = [
    '<!doctype html>',
    `<html lang="${zh ? 'zh-CN' : 'en'}" data-theme="${input.theme}" style="color-scheme:${input.theme};${escapeHtml(cssVars)}">`,
    '<head><meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${PARENT_SHELL_CSP}">`,
    '<meta http-equiv="x-dns-prefetch-control" content="off">',
    `<title>${escapeHtml(input.title)} · v${input.version}</title>`,
    '<style>',
    '[hidden]{display:none!important}',
    '.kaf-inline .kaf-bar{display:contents}.kaf-inline .kaf-meta,.kaf-inline .kaf-tools{display:contents}',
    '.kaf-inline .kaf-title,.kaf-inline .kaf-ver,.kaf-inline .kaf-seg,.kaf-inline .kaf-tools button{display:none}',
    '.kaf-inline .kaf-meta .kaf-status,.kaf-inline .kaf-sel{position:absolute;z-index:1;top:12px;max-width:40vw;border:1px solid var(--border-subtle);background:var(--bg-surface);border-radius:8px;box-shadow:0 2px 12px rgb(0 0 0 / 7%)}',
    '.kaf-inline .kaf-meta .kaf-status{right:12px;padding:6px 10px;white-space:normal;pointer-events:none}',
    '.kaf-inline .kaf-sel{left:12px}.kaf-status:empty{display:none}',
    '.kaf-side>*{flex-shrink:0}.kaf-msg,.kaf-pill{overflow-wrap:anywhere}.kaf-ta{resize:vertical}',
    '.kaf-root button:disabled{opacity:.5;cursor:default}.kaf-root button:enabled:hover{border-color:var(--control-on)}',
    '.kaf-root :focus-visible{outline:2px solid var(--control-on);outline-offset:1px}.kaf-root :invalid{border-color:var(--danger)}',
    '*{box-sizing:border-box}html,body{margin:0;height:100%;overflow:hidden;background:var(--bg-app);color:var(--text-primary);font:13px/1.4 var(--font-sans)}',
    '.kaf-root{display:flex;flex-direction:column;height:100%}',
    '.kaf-bar{display:flex;align-items:center;justify-content:space-between;gap:8px;min-height:42px;padding:6px 12px;border-bottom:1px solid var(--border-subtle);background:var(--bg-sidebar);flex-wrap:wrap}',
    '.kaf-meta{display:flex;align-items:center;gap:8px;min-width:0}',
    '.kaf-title{font-weight:600;max-width:260px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}',
    '.kaf-ver{font-size:11.5px;padding:2px 7px;border-radius:99px;background:var(--bg-subtle);color:var(--text-secondary)}',
    '.kaf-status{font-size:12px;color:var(--success);max-width:220px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}',
    '.kaf-status.err{color:var(--danger)}',
    '.kaf-tools{display:flex;align-items:center;gap:6px;flex-wrap:wrap}',
    '.kaf-seg{display:inline-flex;background:var(--bg-subtle);padding:2px;border-radius:7px;border:1px solid var(--border-subtle)}',
    '.kaf-seg button{border:0;background:transparent;color:var(--text-secondary);padding:4px 9px;border-radius:5px;font:12px/1 var(--font-sans);cursor:pointer}',
    '.kaf-seg button.active{background:var(--bg-surface);color:var(--text-primary);font-weight:600;box-shadow:0 1px 2px rgb(0 0 0 / 8%)}',
    '.kaf-btn{height:26px;padding:0 10px;border-radius:6px;border:1px solid var(--border-default);background:var(--bg-surface);color:var(--text-primary);font:12px/1 var(--font-sans);cursor:pointer}',
    '.kaf-btn:hover{background:var(--bg-hover)}',
    '.kaf-btn.primary{background:var(--primary-from);color:var(--primary-foreground);border-color:var(--control-on);font-weight:600}',
    '.kaf-sel{height:26px;padding:0 8px;border-radius:6px;border:1px solid var(--border-default);background:var(--bg-surface);color:var(--text-primary);font:12px/1 var(--font-sans)}',
    '.kaf-main{flex:1;min-height:0;display:flex}',
    '.kaf-frame{flex:1;min-width:0;width:100%;height:100%;border:0;background:var(--bg-surface)}',
    '.kaf-side{width:310px;max-width:44vw;border-left:1px solid var(--border-subtle);background:var(--bg-sidebar);padding:12px;overflow-y:auto;display:flex;flex-direction:column;gap:10px}',
    '.kaf-side-h{font-size:12.5px;font-weight:650;color:var(--text-primary)}',
    '.kaf-muted{margin:0;font-size:12px;color:var(--text-tertiary);line-height:1.5}',
    '.kaf-pill{display:inline-block;padding:2px 8px;border-radius:99px;background:var(--bg-subtle);border:1px solid var(--border-subtle);color:var(--text-secondary);font:11.5px/1.4 var(--font-mono);cursor:pointer;text-align:left}',
    '.kaf-field{display:flex;flex-direction:column;gap:4px;font-size:11.5px;color:var(--text-secondary)}',
    '.kaf-field input,.kaf-field select,.kaf-inp,.kaf-ta{width:100%;padding:5px 8px;border-radius:6px;border:1px solid var(--border-default);background:var(--bg-app);color:var(--text-primary);font:12px/1.4 var(--font-sans)}',
    '.kaf-card{display:flex;flex-direction:column;gap:6px;padding:10px;border-radius:8px;border:1px solid var(--border-subtle);background:var(--bg-surface)}',
    '.kaf-card.active{border-color:var(--control-on)}',
    '.kaf-msg{font-size:12px;line-height:1.45;color:var(--text-primary);padding-top:4px;border-top:1px solid var(--border-subtle)}',
    '.kaf-row{display:flex;align-items:center;gap:6px;flex-wrap:wrap}',
    '</style></head>',
    input.inline ? '<body><div class="kaf-root kaf-inline">' : '<body><div class="kaf-root">',
    '<header class="kaf-bar">',
    `<div class="kaf-meta"><span class="kaf-title">${escapeHtml(input.title)}</span><span class="kaf-ver">v${input.version}</span>${pageOptionsHtml}<span id="kaf-status" class="kaf-status"></span></div>`,
    '<div class="kaf-tools">',
    '<div class="kaf-seg">',
    `<button type="button" data-mode="" class="active">${escapeHtml(copy.interact)}</button>`,
    `<button type="button" data-mode="select">${escapeHtml(copy.select)}</button>`,
    `<button type="button" data-mode="comment">${escapeHtml(copy.comment)}</button>`,
    '</div>',
    `<button id="kaf-tweaks-btn" class="kaf-btn" type="button" hidden>${escapeHtml(copy.tweaks)}</button>`,
    `<button id="kaf-reload" class="kaf-btn" type="button">${escapeHtml(copy.reload)}</button>`,
    `<button id="kaf-close" class="kaf-btn" type="button">${escapeHtml(copy.close)}</button>`,
    '</div>',
    '</header>',
    '<div class="kaf-main">',
    `<iframe id="kaf-frame" class="kaf-frame" sandbox="allow-scripts" allow="${IFRAME_ALLOW_DENY}" referrerpolicy="no-referrer" title="${escapeHtml(input.title)}"></iframe>`,
    '<aside id="kaf-side" class="kaf-side" hidden></aside>',
    '</div>',
    '</div>',
    `<script>${shellScript}</script>`,
    '</body></html>',
  ].join('')

  if (UTF8_ENCODER.encode(document).length > ARTIFACT_FRAME_WINDOW_MAX_BYTES) {
    throw new PreviewError('text_too_long')
  }

  return {
    frameId,
    bridgeToken,
    document,
    artifactId: input.artifactId,
    version: input.version,
    path: input.path,
    kind: input.kind,
    strict: input.strict,
    params,
  }
}

export function encodeFileDataUrl(bytes: Uint8Array, mimeType: string): string {
  return toDataUrl(bytes, mimeType)
}

export interface BuildArtifactCaptureInput {
  title: string
  kind: ArtifactFrameKind
  path: string
  sourceText: string
  legacyPage?: { group: number; index: number } | null
  files: ReadonlySet<string>
  readText: (filePath: string) => Promise<string | null>
  readDataUrl: (filePath: string) => Promise<string | null>
  readDiagram?: (ref: DiagramRef) => Promise<string | null>
  theme: ArtifactFrameThemeMode
  locale: ArtifactFrameLocale
}

/**
 * Builds an offline document for capturing one artifact page or canvas frame to PNG.
 * This is untrusted content and must never receive the interactive host bridge.
 */
export async function buildArtifactCaptureDocument(
  input: BuildArtifactCaptureInput,
): Promise<string> {
  if (!input.path || typeof input.sourceText !== 'string') {
    throw new PreviewError('invalid_request')
  }
  if (UTF8_ENCODER.encode(input.sourceText).length > ARTIFACT_FRAME_MAX_SOURCE_BYTES) {
    throw new PreviewError('text_too_long')
  }

  let rawHtml: string
  if (input.kind === 'web' || input.kind === 'canvas') {
    const styled = input.legacyPage
      ? injectBeforeHeadEnd(
          input.sourceText,
          `<style>${legacyPageCss(input.legacyPage.group, input.legacyPage.index)}</style>`,
        )
      : input.sourceText
    rawHtml = await inlineHtml({
      html: styled,
      path: input.path,
      files: input.files,
      readText: input.readText,
      readDataUrl: input.readDataUrl,
    })
  } else if (input.kind === 'document') {
    rawHtml = await renderDocumentHtml(
      input.sourceText,
      input.title,
      input.theme,
      input.files,
      input.readDataUrl,
      input.readDiagram,
    )
  } else if (input.kind === 'slides') {
    rawHtml = await renderSlidesHtml(
      input.sourceText,
      input.title,
      input.theme,
      input.locale,
      input.files,
      input.readDataUrl,
      input.readDiagram,
    )
  } else {
    rawHtml = renderSheetHtml(input.sourceText, input.title, input.theme, input.locale)
  }

  const noSrcdoc = rawHtml.replace(/srcdoc/gi, 'srcdoc_')
  const captureHead =
    `<meta http-equiv="Content-Security-Policy" content="${INNER_FRAME_CSP}">` +
    '<meta http-equiv="x-dns-prefetch-control" content="off">' +
    '<style>html,body{scrollbar-width:none!important}::-webkit-scrollbar{display:none!important}</style>'
  const document = injectAfterDoctype(noSrcdoc, captureHead)
  if (UTF8_ENCODER.encode(document).length > ARTIFACT_FRAME_WINDOW_MAX_BYTES) {
    throw new PreviewError('text_too_long')
  }
  return document
}
