// Bounded, host-verified native preview extractors for Office (DOCX/XLSX/PPTX),
// PDF, audio, and video files served to the GPUI Files pane.

import { Buffer } from 'node:buffer'
import { inflateSync } from 'node:zlib'
import { MEDIA_EMBED_BYTES } from '@shared/attachments'
import { redactLogText } from '@shared/log/process-log'
import { DOCX_TYPE, OFFICE_PREVIEW_LIMIT, PPTX_TYPE, XLSX_TYPE } from '@shared/media'
import { PreviewError } from './protocol'

export const AUDIO_PREVIEW_LIMIT = MEDIA_EMBED_BYTES // 10 MB
export const PDF_PREVIEW_LIMIT = OFFICE_PREVIEW_LIMIT // 25 MB
export const VIDEO_PROBE_CHUNK_BYTES = 512 * 1024

const MAX_OFFICE_TEXT_BYTES = 160 * 1024
const MAX_DOCX_BLOCKS = 400
const MAX_DOCX_TABLES = 32
const MAX_DOCX_TABLE_ROWS = 40
const MAX_DOCX_TABLE_COLS = 16
const MAX_XLSX_SHEETS = 12
const MAX_XLSX_ROWS = 120
const MAX_XLSX_COLS = 24
const MAX_PPTX_SLIDES = 60
const MAX_PPTX_BLOCKS_PER_SLIDE = 40
const MAX_PDF_PAGES = 40
const MAX_PDF_TEXT_BYTES = 200 * 1024
const MAX_PDF_INFLATE_BYTES = 2 * 1024 * 1024
const MAX_XML_ENTRY_BYTES = 4 * 1024 * 1024

export const PLAYABLE_AUDIO_TYPES = new Set([
  'audio/mpeg',
  'audio/wav',
  'audio/mp4',
  'audio/aac',
  'audio/ogg',
  'audio/flac',
])

export interface DocxBlockWire {
  heading: number
  text: string
}

export interface OfficeDocxPreviewWire {
  kind: 'office'
  format: 'docx'
  mimeType: string
  size: number
  blocks: DocxBlockWire[]
  tables: string[][][]
  headings: number
  tableCount: number
  truncated: boolean
}

export interface SheetPreviewWire {
  name: string
  rows: string[][]
  totalRows: number
  totalCols: number
  truncated: boolean
}

export interface OfficeXlsxPreviewWire {
  kind: 'office'
  format: 'xlsx'
  mimeType: string
  size: number
  sheets: SheetPreviewWire[]
  truncated: boolean
}

export interface SlidePreviewWire {
  index: number
  title: string | null
  blocks: string[]
  notes: string | null
}

export interface OfficePptxPreviewWire {
  kind: 'office'
  format: 'pptx'
  mimeType: string
  size: number
  slides: SlidePreviewWire[]
  totalSlides: number
  truncated: boolean
}

export type OfficePreviewWire =
  OfficeDocxPreviewWire | OfficeXlsxPreviewWire | OfficePptxPreviewWire

export interface PdfPageWire {
  number: number
  text: string
}

export interface PdfPreviewWire {
  kind: 'pdf'
  mimeType: 'application/pdf'
  size: number
  version: string | null
  title: string | null
  author: string | null
  pageCount: number
  pages: PdfPageWire[]
  encrypted: boolean
  truncated: boolean
}

export interface AudioPreviewWire {
  kind: 'audio'
  mimeType: string
  size: number
  data: string
}

export interface VideoPreviewWire {
  kind: 'video'
  mimeType: string
  size: number
  width?: number
  height?: number
  durationMs?: number
  videoCodec?: string
  audioCodec?: string
  container: string
}

function cleanText(raw: string, maxChars = 4000): string {
  const cleaned = raw
    .replace(/\r\n?/g, '\n')
    .replace(/(?!\n|\t)\p{Cc}/gu, ' ')
    .replace(/[\u202a-\u202e\u2066-\u2069]/gu, '')
    .replace(/\p{Cs}/gu, '\uFFFD')
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim()
  const redacted = redactLogText(cleaned)
  if (redacted.length <= maxChars) return redacted
  return `${Array.from(redacted).slice(0, maxChars).join('')}…`
}

function decodeXmlEntities(xml: string): string {
  return xml
    .replace(/&#x([0-9a-fA-F]+);/g, (_, hex: string) => {
      const cp = Number.parseInt(hex, 16)
      return Number.isFinite(cp) && cp > 0 && cp <= 0x10ffff ? String.fromCodePoint(cp) : ''
    })
    .replace(/&#(\d+);/g, (_, dec: string) => {
      const cp = Number.parseInt(dec, 10)
      return Number.isFinite(cp) && cp > 0 && cp <= 0x10ffff ? String.fromCodePoint(cp) : ''
    })
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&')
}

async function readBoundedZipXml(
  zip: {
    file(path: string): { async(type: 'uint8array'): Promise<Uint8Array> } | null
  },
  entryPath: string,
): Promise<string | null> {
  const entry = zip.file(entryPath)
  if (!entry) return null
  const raw = await entry.async('uint8array')
  if (raw.byteLength > MAX_XML_ENTRY_BYTES) {
    return Buffer.from(raw.subarray(0, MAX_XML_ENTRY_BYTES)).toString('utf8')
  }
  return Buffer.from(raw).toString('utf8')
}

function extractWordRuns(fragment: string): string {
  const parts: string[] = []
  const tokenRe = /<w:t(?:\s[^>]*)?>([\s\S]*?)<\/w:t>|<w:(?:tab|br|cr)\b[^>]*\/>/g
  let match: RegExpExecArray | null
  while ((match = tokenRe.exec(fragment)) !== null) {
    if (match[1] !== undefined) {
      parts.push(decodeXmlEntities(match[1]))
    } else if (match[0].startsWith('<w:tab')) {
      parts.push('\t')
    } else {
      parts.push('\n')
    }
  }
  return parts.join('')
}

function headingLevelOfStyle(pXml: string): number {
  const m = /<w:pStyle\b[^>]*w:val="([^"]+)"/i.exec(pXml)
  if (!m) return 0
  const val = m[1]!.trim()
  if (/^title$/i.test(val)) return 1
  if (/^subtitle$/i.test(val)) return 2
  const hm = /^(?:heading|标题)\s*([1-6])$/i.exec(val)
  if (hm) return Number(hm[1])
  return 0
}

function readerUnavailable(): never {
  throw new PreviewError('request_failed')
}

export async function extractDocxPreview(bytes: Buffer): Promise<OfficeDocxPreviewWire | null> {
  if (bytes.length < 4 || bytes[0] !== 0x50 || bytes[1] !== 0x4b) return null
  const { default: JSZip } = await import('jszip').catch(readerUnavailable)
  const zip = await JSZip.loadAsync(bytes)
  const docXml = await readBoundedZipXml(zip, 'word/document.xml')
  const blocks: DocxBlockWire[] = []
  const tables: string[][][] = []
  let headings = 0
  let tableCount = 0
  let remainingBytes = MAX_OFFICE_TEXT_BYTES
  let truncated = false

  if (docXml) {
    const bodyMatch = /<w:body\b[^>]*>([\s\S]*)<\/w:body>/.exec(docXml)
    const body = bodyMatch ? bodyMatch[1]! : docXml
    // Extract top-level tables and paragraphs without double-counting paragraphs inside tables.
    const withoutTables = body.replace(/<w:tbl\b[\s\S]*?<\/w:tbl>/g, (tblXml) => {
      tableCount += 1
      if (tables.length < MAX_DOCX_TABLES && remainingBytes > 0) {
        const rows: string[][] = []
        const trRe = /<w:tr\b[\s\S]*?<\/w:tr>/g
        let tr: RegExpExecArray | null
        while ((tr = trRe.exec(tblXml)) !== null) {
          if (rows.length >= MAX_DOCX_TABLE_ROWS) {
            truncated = true
            break
          }
          const cells: string[] = []
          const tcRe = /<w:tc\b[\s\S]*?<\/w:tc>/g
          let tc: RegExpExecArray | null
          while ((tc = tcRe.exec(tr[0])) !== null) {
            if (cells.length >= MAX_DOCX_TABLE_COLS) {
              truncated = true
              break
            }
            const cellText = cleanText(extractWordRuns(tc[0]), 400)
            remainingBytes -= Buffer.byteLength(cellText, 'utf8') + 4
            cells.push(cellText)
            if (remainingBytes <= 0) {
              truncated = true
              break
            }
          }
          if (cells.length > 0) rows.push(cells)
          if (remainingBytes <= 0) break
        }
        if (rows.length > 0) tables.push(rows)
      } else {
        truncated = true
      }
      return ''
    })

    const pRe = /<w:p\b[\s\S]*?<\/w:p>/g
    let pm: RegExpExecArray | null
    while ((pm = pRe.exec(withoutTables)) !== null) {
      const text = cleanText(extractWordRuns(pm[0]), 4000)
      if (!text) continue
      const cost = Buffer.byteLength(text, 'utf8') + 16
      if (blocks.length >= MAX_DOCX_BLOCKS || cost > remainingBytes) {
        truncated = true
        break
      }
      remainingBytes -= cost
      const heading = headingLevelOfStyle(pm[0])
      if (heading > 0) headings += 1
      blocks.push({ heading, text })
    }
  }

  if (blocks.length === 0 && tables.length === 0) {
    const { default: mammoth } = await import('mammoth').catch(readerUnavailable)
    const extracted = await mammoth.extractRawText({ buffer: bytes })
    for (const line of extracted.value.split(/\r?\n/)) {
      const text = cleanText(line, 4000)
      if (!text) continue
      const cost = Buffer.byteLength(text, 'utf8') + 16
      if (blocks.length >= MAX_DOCX_BLOCKS || cost > remainingBytes) {
        truncated = true
        break
      }
      remainingBytes -= cost
      blocks.push({ heading: 0, text })
    }
  }

  return {
    kind: 'office',
    format: 'docx',
    mimeType: DOCX_TYPE,
    size: bytes.length,
    blocks,
    tables,
    headings,
    tableCount,
    truncated,
  }
}

function formatExcelCell(value: unknown): string {
  if (value === null || value === undefined) return ''
  if (typeof value === 'string') return cleanText(value, 300)
  if (typeof value === 'number' || typeof value === 'boolean') return String(value)
  if (value instanceof Date) {
    return Number.isNaN(value.getTime()) ? '' : value.toISOString().slice(0, 19).replace('T', ' ')
  }
  if (typeof value === 'object') {
    const rec = value as Record<string, unknown>
    if (Array.isArray(rec.richText)) {
      const text = rec.richText
        .map((part) =>
          part && typeof part === 'object' && typeof (part as { text?: unknown }).text === 'string'
            ? (part as { text: string }).text
            : '',
        )
        .join('')
      return cleanText(text, 300)
    }
    if ('result' in rec && rec.result !== undefined && rec.result !== null) {
      return formatExcelCell(rec.result)
    }
    if (typeof rec.text === 'string') return cleanText(rec.text, 300)
    if (typeof rec.formula === 'string') return cleanText(`=${rec.formula}`, 300)
    if (typeof rec.error === 'string') return cleanText(rec.error, 64)
  }
  return ''
}

export async function extractXlsxPreview(bytes: Buffer): Promise<OfficeXlsxPreviewWire | null> {
  if (bytes.length < 4 || bytes[0] !== 0x50 || bytes[1] !== 0x4b) return null
  const { default: ExcelJS } = await import('exceljs').catch(readerUnavailable)
  const workbook = new ExcelJS.Workbook()
  await workbook.xlsx.load(
    bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer,
  )
  const sheets: SheetPreviewWire[] = []
  let remainingBytes = MAX_OFFICE_TEXT_BYTES
  let truncated = workbook.worksheets.length > MAX_XLSX_SHEETS

  for (const ws of workbook.worksheets.slice(0, MAX_XLSX_SHEETS)) {
    const totalRows = Math.max(0, ws.rowCount)
    const totalCols = Math.max(0, ws.columnCount)
    const maxR = Math.min(totalRows, MAX_XLSX_ROWS)
    const maxC = Math.min(totalCols, MAX_XLSX_COLS)
    let sheetTruncated = totalRows > MAX_XLSX_ROWS || totalCols > MAX_XLSX_COLS
    const rows: string[][] = []
    for (let r = 1; r <= maxR; r += 1) {
      const row = ws.getRow(r)
      const cells: string[] = []
      let hasValue = false
      for (let c = 1; c <= maxC; c += 1) {
        const text = formatExcelCell(row.getCell(c).value)
        if (text.length > 0) hasValue = true
        remainingBytes -= Buffer.byteLength(text, 'utf8') + 2
        cells.push(text)
      }
      if (hasValue || rows.length > 0) {
        rows.push(cells)
      }
      if (remainingBytes <= 0) {
        sheetTruncated = true
        truncated = true
        break
      }
    }
    // Trim trailing completely empty rows.
    while (rows.length > 0 && rows[rows.length - 1]!.every((cell) => cell === '')) {
      rows.pop()
    }
    sheets.push({
      name: cleanText(ws.name, 120) || `Sheet ${sheets.length + 1}`,
      rows,
      totalRows,
      totalCols,
      truncated: sheetTruncated,
    })
    if (remainingBytes <= 0) break
  }

  return {
    kind: 'office',
    format: 'xlsx',
    mimeType: XLSX_TYPE,
    size: bytes.length,
    sheets,
    truncated,
  }
}

function extractDrawingTextBlocks(xml: string): { title: string | null; blocks: string[] } {
  let title: string | null = null
  const blocks: string[] = []
  const spRe = /<p:sp\b[\s\S]*?<\/p:sp>/g
  let sp: RegExpExecArray | null
  while ((sp = spRe.exec(xml)) !== null) {
    const shape = sp[0]
    const isTitle = /<p:ph\b[^>]*type="(?:title|ctrTitle)"/i.test(shape)
    const paragraphs: string[] = []
    const pRe = /<a:p\b[\s\S]*?<\/a:p>/g
    let pm: RegExpExecArray | null
    while ((pm = pRe.exec(shape)) !== null) {
      const runs: string[] = []
      const tRe = /<a:t(?:\s[^>]*)?>([\s\S]*?)<\/a:t>/g
      let tm: RegExpExecArray | null
      while ((tm = tRe.exec(pm[0])) !== null) {
        runs.push(decodeXmlEntities(tm[1]!))
      }
      const line = cleanText(runs.join(''), 2000)
      if (line) paragraphs.push(line)
    }
    if (paragraphs.length === 0) continue
    if (isTitle && title === null) {
      title = paragraphs.join(' ')
    } else {
      for (const p of paragraphs) {
        if (blocks.length >= MAX_PPTX_BLOCKS_PER_SLIDE) break
        blocks.push(p)
      }
    }
  }
  // Fallback: extract any <a:t> runs outside <p:sp> (e.g. tables or grouped shapes).
  if (title === null && blocks.length === 0) {
    const runs: string[] = []
    const tRe = /<a:t(?:\s[^>]*)?>([\s\S]*?)<\/a:t>/g
    let tm: RegExpExecArray | null
    while ((tm = tRe.exec(xml)) !== null) {
      const t = cleanText(decodeXmlEntities(tm[1]!), 1000)
      if (t) runs.push(t)
      if (runs.length >= MAX_PPTX_BLOCKS_PER_SLIDE) break
    }
    if (runs.length > 0) blocks.push(...runs)
  }
  return { title, blocks }
}

export async function extractPptxPreview(bytes: Buffer): Promise<OfficePptxPreviewWire | null> {
  if (bytes.length < 4 || bytes[0] !== 0x50 || bytes[1] !== 0x4b) return null
  const { default: JSZip } = await import('jszip').catch(readerUnavailable)
  const zip = await JSZip.loadAsync(bytes)
  const slideEntries: Array<{ num: number; path: string }> = []
  zip.forEach((relPath, entry) => {
    if (entry.dir) return
    const m = /^ppt\/slides\/slide(\d+)\.xml$/i.exec(relPath)
    if (m) slideEntries.push({ num: Number(m[1]), path: relPath })
  })
  slideEntries.sort((a, b) => a.num - b.num)
  const totalSlides = slideEntries.length
  const slides: SlidePreviewWire[] = []
  let remainingBytes = MAX_OFFICE_TEXT_BYTES
  let truncated = totalSlides > MAX_PPTX_SLIDES

  for (const item of slideEntries.slice(0, MAX_PPTX_SLIDES)) {
    const xml = await readBoundedZipXml(zip, item.path)
    if (!xml) continue
    const { title, blocks } = extractDrawingTextBlocks(xml)
    let notes: string | null = null
    const relsPath = `ppt/slides/_rels/slide${item.num}.xml.rels`
    const relsXml = await readBoundedZipXml(zip, relsPath)
    if (relsXml) {
      const noteRel = /Target="\.\.\/notesSlides\/(notesSlide\d+\.xml)"/i.exec(relsXml)
      if (noteRel) {
        const noteXml = await readBoundedZipXml(zip, `ppt/notesSlides/${noteRel[1]}`)
        if (noteXml) {
          const parsedNotes = extractDrawingTextBlocks(noteXml)
          const noteLines = [
            ...(parsedNotes.title ? [parsedNotes.title] : []),
            ...parsedNotes.blocks,
          ].filter((line) => line !== String(item.num))
          const joined = cleanText(noteLines.join('\n'), 2000)
          if (joined) notes = joined
        }
      }
    }
    const cost =
      Buffer.byteLength(title ?? '', 'utf8') +
      blocks.reduce((sum, b) => sum + Buffer.byteLength(b, 'utf8') + 8, 0) +
      Buffer.byteLength(notes ?? '', 'utf8')
    if (cost > remainingBytes && slides.length > 0) {
      truncated = true
      break
    }
    remainingBytes -= cost
    slides.push({
      index: slides.length + 1,
      title,
      blocks,
      notes,
    })
  }

  return {
    kind: 'office',
    format: 'pptx',
    mimeType: PPTX_TYPE,
    size: bytes.length,
    slides,
    totalSlides,
    truncated,
  }
}

function decodePdfLiteralString(raw: string): string {
  let out = ''
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!
    if (ch !== '\\') {
      out += ch
      continue
    }
    i += 1
    if (i >= raw.length) break
    const next = raw[i]!
    switch (next) {
      case 'n':
        out += '\n'
        break
      case 'r':
        out += '\r'
        break
      case 't':
        out += '\t'
        break
      case 'b':
        out += '\b'
        break
      case 'f':
        out += '\f'
        break
      case '(':
      case ')':
      case '\\':
        out += next
        break
      case '\r':
        if (raw[i + 1] === '\n') i += 1
        break
      case '\n':
        break
      default:
        if (next >= '0' && next <= '7') {
          let oct = next
          for (let k = 0; k < 2 && i + 1 < raw.length; k += 1) {
            const d = raw[i + 1]!
            if (d < '0' || d > '7') break
            oct += d
            i += 1
          }
          out += String.fromCharCode(Number.parseInt(oct, 8) & 0xff)
        } else {
          out += next
        }
        break
    }
  }
  return out
}

function decodePdfHexString(hex: string): string {
  const cleaned = hex.replace(/\s+/g, '')
  if (cleaned.length === 0) return ''
  const padded = cleaned.length % 2 === 1 ? `${cleaned}0` : cleaned
  const bytes = Buffer.from(padded, 'hex')
  if (bytes.length >= 2 && bytes[0] === 0xfe && bytes[1] === 0xff) {
    let out = ''
    for (let i = 2; i + 1 < bytes.length; i += 2) {
      out += String.fromCharCode(bytes.readUInt16BE(i))
    }
    return out
  }
  return bytes.toString('latin1')
}

function extractPdfInfoField(latin1: string, key: 'Title' | 'Author'): string | null {
  const litRe = new RegExp(`/${key}\\s*\\(((?:\\\\.|[^\\\\()])*)\\)`)
  const lit = litRe.exec(latin1)
  if (lit && lit[1] !== undefined) {
    const val = cleanText(decodePdfLiteralString(lit[1]), 256)
    if (val) return val
  }
  const hexRe = new RegExp(`/${key}\\s*<([0-9a-fA-F\\s]+)>`)
  const hex = hexRe.exec(latin1)
  if (hex && hex[1] !== undefined) {
    const val = cleanText(decodePdfHexString(hex[1]), 256)
    if (val) return val
  }
  return null
}

function extractTextFromPdfStream(content: string): string {
  const lines: string[] = []
  const btRe = /\bBT\b([\s\S]*?)\bET\b/g
  let bt: RegExpExecArray | null
  while ((bt = btRe.exec(content)) !== null) {
    const block = bt[1]!
    const chunks: string[] = []
    let i = 0
    while (i < block.length) {
      const ch = block[i]!
      if (ch === '(') {
        let depth = 1
        let j = i + 1
        while (j < block.length && depth > 0) {
          if (block[j] === '\\') {
            j += 2
            continue
          }
          if (block[j] === '(') depth += 1
          else if (block[j] === ')') depth -= 1
          j += 1
        }
        const literal = block.slice(i + 1, Math.max(i + 1, j - 1))
        const tail = block.slice(j, j + 16)
        if (/^\s*(?:Tj|'|")/.test(tail)) {
          chunks.push(decodePdfLiteralString(literal))
        }
        i = j
        continue
      }
      if (ch === '[') {
        let j = i + 1
        const arrParts: string[] = []
        while (j < block.length && block[j] !== ']') {
          if (block[j] === '(') {
            let depth = 1
            let k = j + 1
            while (k < block.length && depth > 0) {
              if (block[k] === '\\') {
                k += 2
                continue
              }
              if (block[k] === '(') depth += 1
              else if (block[k] === ')') depth -= 1
              k += 1
            }
            arrParts.push(decodePdfLiteralString(block.slice(j + 1, Math.max(j + 1, k - 1))))
            j = k
            continue
          }
          if (block[j] === '<' && block[j + 1] !== '<') {
            const end = block.indexOf('>', j + 1)
            if (end < 0) break
            arrParts.push(decodePdfHexString(block.slice(j + 1, end)))
            j = end + 1
            continue
          }
          const numMatch = /^-?\d+(?:\.\d+)?/.exec(block.slice(j, j + 16))
          if (numMatch) {
            const kerning = Number(numMatch[0])
            if (kerning <= -180 && arrParts.length > 0) arrParts.push(' ')
            j += numMatch[0].length
            continue
          }
          j += 1
        }
        if (j < block.length && block[j] === ']') {
          const tail = block.slice(j + 1, j + 16)
          if (/^\s*TJ\b/.test(tail) && arrParts.length > 0) {
            chunks.push(arrParts.join(''))
          }
          i = j + 1
          continue
        }
      }
      if (ch === '<' && block[i + 1] !== '<') {
        const end = block.indexOf('>', i + 1)
        if (end > i) {
          const tail = block.slice(end + 1, end + 16)
          if (/^\s*(?:Tj|'|")/.test(tail)) {
            chunks.push(decodePdfHexString(block.slice(i + 1, end)))
          }
          i = end + 1
          continue
        }
      }
      i += 1
    }
    const line = cleanText(chunks.join(' '), 4000)
    if (line) lines.push(line)
  }
  return cleanText(lines.join('\n'), 12_000)
}

export function extractPdfPreview(bytes: Buffer): PdfPreviewWire | null {
  if (bytes.length < 8) return null
  const head = bytes.subarray(0, Math.min(bytes.length, 32)).toString('latin1')
  const verMatch = /^%PDF-(\d+\.\d+)/.exec(head)
  if (!verMatch) return null
  const version = verMatch[1]!
  const latin1 = bytes.toString('latin1')
  const encrypted = /\/Encrypt\b/.test(latin1)
  const title = encrypted ? null : extractPdfInfoField(latin1, 'Title')
  const author = encrypted ? null : extractPdfInfoField(latin1, 'Author')

  let pageCount = 0
  const countRe = /\/Type\s*\/Pages\b[\s\S]{0,400}?\/Count\s+(\d+)/g
  let cm: RegExpExecArray | null
  while ((cm = countRe.exec(latin1)) !== null) {
    const n = Number(cm[1])
    if (Number.isSafeInteger(n) && n > pageCount && n <= 100_000) {
      pageCount = n
    }
  }
  if (pageCount === 0) {
    const pageMatches = latin1.match(/\/Type\s*\/Page\b(?!s)/g)
    pageCount = pageMatches ? pageMatches.length : 0
  }

  const pages: PdfPageWire[] = []
  let truncated = false
  if (!encrypted) {
    let remainingBytes = MAX_PDF_TEXT_BYTES
    const streamRe = /(<<[\s\S]{0,1200}?>>)\s*stream\r?\n/g
    let sm: RegExpExecArray | null
    while ((sm = streamRe.exec(latin1)) !== null) {
      if (pages.length >= MAX_PDF_PAGES || remainingBytes <= 0) {
        truncated = true
        break
      }
      const dict = sm[1]!
      const start = sm.index + sm[0].length
      const end = latin1.indexOf('endstream', start)
      if (end < 0 || end <= start) continue
      let streamEnd = end
      if (streamEnd > start && bytes[streamEnd - 1] === 0x0a) streamEnd -= 1
      if (streamEnd > start && bytes[streamEnd - 1] === 0x0d) streamEnd -= 1
      const rawSlice = bytes.subarray(start, streamEnd)
      if (rawSlice.length === 0 || rawSlice.length > MAX_PDF_INFLATE_BYTES) continue
      // Skip image XObject streams and font streams.
      if (/\/Subtype\s*\/Image\b/.test(dict) || /\/Subtype\s*\/Type1C\b/.test(dict)) continue
      let decodedStr: string | null = null
      if (/\/Filter\s*(?:\[\s*)?\/FlateDecode\b/.test(dict)) {
        try {
          const inflated = inflateSync(rawSlice, { maxOutputLength: MAX_PDF_INFLATE_BYTES })
          decodedStr = inflated.toString('latin1')
        } catch {
          decodedStr = null
        }
      } else if (!/\/Filter\b/.test(dict)) {
        decodedStr = rawSlice.toString('latin1')
      }
      if (!decodedStr || !decodedStr.includes('BT')) continue
      const text = extractTextFromPdfStream(decodedStr)
      if (!text) continue
      const cost = Buffer.byteLength(text, 'utf8') + 16
      if (cost > remainingBytes && pages.length > 0) {
        truncated = true
        break
      }
      remainingBytes -= cost
      pages.push({ number: pages.length + 1, text })
    }
  }

  return {
    kind: 'pdf',
    mimeType: 'application/pdf',
    size: bytes.length,
    version,
    title,
    author,
    pageCount: Math.max(pageCount, pages.length),
    pages,
    encrypted,
    truncated: truncated || pageCount > MAX_PDF_PAGES,
  }
}

export function isSupportedAudioBytes(mimeType: string, bytes: Buffer): boolean {
  if (!PLAYABLE_AUDIO_TYPES.has(mimeType) || bytes.length < 12) return false
  const head4 = bytes.subarray(0, 4).toString('latin1')
  if (head4 === 'RIFF' && bytes.subarray(8, 12).toString('latin1') === 'WAVE') return true
  if (head4 === 'fLaC' || head4 === 'OggS') return true
  if (bytes.subarray(0, 3).toString('latin1') === 'ID3') return true
  if (bytes[0] === 0xff && (bytes[1]! & 0xe0) === 0xe0) return true
  if (bytes.subarray(4, 8).toString('latin1') === 'ftyp') return true
  return false
}

export function buildAudioPreview(mimeType: string, bytes: Buffer): AudioPreviewWire | null {
  if (bytes.length > AUDIO_PREVIEW_LIMIT || !isSupportedAudioBytes(mimeType, bytes)) {
    return null
  }
  return {
    kind: 'audio',
    mimeType,
    size: bytes.length,
    data: bytes.toString('base64'),
  }
}

function friendlyCodecName(fourcc: string): string {
  switch (fourcc) {
    case 'avc1':
    case 'avc3':
      return 'H.264'
    case 'hvc1':
    case 'hev1':
      return 'HEVC'
    case 'vp09':
    case 'V_VP9':
      return 'VP9'
    case 'vp08':
    case 'V_VP8':
      return 'VP8'
    case 'av01':
    case 'V_AV1':
      return 'AV1'
    case 'mp4v':
      return 'MPEG-4'
    case 'mp4a':
    case 'A_AAC':
      return 'AAC'
    case 'Opus':
    case 'A_OPUS':
      return 'Opus'
    case 'A_VORBIS':
      return 'Vorbis'
    case 'ac-3':
    case 'A_AC3':
      return 'AC-3'
    case 'ec-3':
      return 'E-AC-3'
    case 'fLaC':
    case 'A_FLAC':
      return 'FLAC'
    case 'V_MPEG4/ISO/AVC':
      return 'H.264'
    case 'V_MPEGH/ISO/HEVC':
      return 'HEVC'
    default:
      return fourcc
  }
}

interface Mp4Meta {
  width?: number
  height?: number
  durationMs?: number
  videoCodec?: string
  audioCodec?: string
}

function scanMp4Boxes(buf: Buffer, start: number, end: number, out: Mp4Meta, depth = 0): void {
  if (depth > 8) return
  let pos = start
  let guard = 0
  while (pos + 8 <= end && guard < 256) {
    guard += 1
    let size = buf.readUInt32BE(pos)
    const type = buf.subarray(pos + 4, pos + 8).toString('latin1')
    let headerSize = 8
    if (size === 1) {
      if (pos + 16 > end) break
      const big = Number(buf.readBigUInt64BE(pos + 8))
      if (!Number.isSafeInteger(big) || big < 16) break
      size = big
      headerSize = 16
    } else if (size === 0) {
      size = end - pos
    }
    if (size < headerSize || pos + size > end) break
    const bodyStart = pos + headerSize
    const boxEnd = pos + size

    if (type === 'mvhd') {
      const version = buf[bodyStart]
      if (version === 0 && bodyStart + 20 <= boxEnd) {
        const timescale = buf.readUInt32BE(bodyStart + 12)
        const duration = buf.readUInt32BE(bodyStart + 16)
        if (timescale > 0 && duration > 0) {
          out.durationMs = Math.round((duration / timescale) * 1000)
        }
      } else if (version === 1 && bodyStart + 32 <= boxEnd) {
        const timescale = buf.readUInt32BE(bodyStart + 20)
        const duration = Number(buf.readBigUInt64BE(bodyStart + 24))
        if (timescale > 0 && Number.isSafeInteger(duration) && duration > 0) {
          out.durationMs = Math.round((duration / timescale) * 1000)
        }
      }
    } else if (type === 'tkhd') {
      const version = buf[bodyStart]
      const offset = version === 1 ? bodyStart + 88 : bodyStart + 76
      if (offset + 8 <= boxEnd) {
        const w = buf.readUInt32BE(offset) >> 16
        const h = buf.readUInt32BE(offset + 4) >> 16
        if (w > 0 && h > 0 && (!out.width || w * h > (out.width ?? 0) * (out.height ?? 0))) {
          out.width = w
          out.height = h
        }
      }
    } else if (type === 'stsd') {
      if (bodyStart + 16 <= boxEnd) {
        const entryType = buf.subarray(bodyStart + 12, bodyStart + 16).toString('latin1')
        if (['avc1', 'avc3', 'hvc1', 'hev1', 'vp09', 'vp08', 'av01', 'mp4v'].includes(entryType)) {
          out.videoCodec ??= friendlyCodecName(entryType)
        } else if (['mp4a', 'Opus', 'ac-3', 'ec-3', 'fLaC'].includes(entryType)) {
          out.audioCodec ??= friendlyCodecName(entryType)
        }
      }
    } else if (['moov', 'trak', 'mdia', 'minf', 'stbl'].includes(type)) {
      scanMp4Boxes(buf, bodyStart, boxEnd, out, depth + 1)
    }

    pos = boxEnd
  }
}

function inspectMp4Like(head: Buffer, tail: Buffer): Mp4Meta {
  const out: Mp4Meta = {}
  scanMp4Boxes(head, 0, head.length, out)
  if (out.durationMs === undefined || out.width === undefined) {
    // Many MP4 files place `moov` at the end of the file; scan tail from the `moov` atom.
    const idx = tail.indexOf(Buffer.from('moov', 'latin1'))
    if (idx >= 4) {
      scanMp4Boxes(tail, idx - 4, tail.length, out)
    }
  }
  return out
}

function inspectWebmLike(head: Buffer): Mp4Meta {
  const out: Mp4Meta = {}
  const ascii = head.toString('latin1')
  for (const codec of ['V_VP9', 'V_VP8', 'V_AV1', 'V_MPEG4/ISO/AVC', 'V_MPEGH/ISO/HEVC']) {
    if (ascii.includes(codec)) {
      out.videoCodec = friendlyCodecName(codec)
      break
    }
  }
  for (const codec of ['A_OPUS', 'A_VORBIS', 'A_AAC', 'A_FLAC', 'A_AC3']) {
    if (ascii.includes(codec)) {
      out.audioCodec = friendlyCodecName(codec)
      break
    }
  }
  // PixelWidth (0xB0) and PixelHeight (0xBA) inside EBML Video track element (0xE0).
  for (let i = 0; i + 4 < head.length; i += 1) {
    if (head[i] === 0xb0 && (head[i + 1] === 0x82 || head[i + 1] === 0x81)) {
      const len = head[i + 1]! & 0x7f
      if (i + 2 + len <= head.length) {
        const val = len === 2 ? head.readUInt16BE(i + 2) : head[i + 2]!
        if (val >= 16 && val <= 16384 && out.width === undefined) out.width = val
      }
    } else if (head[i] === 0xba && (head[i + 1] === 0x82 || head[i + 1] === 0x81)) {
      const len = head[i + 1]! & 0x7f
      if (i + 2 + len <= head.length) {
        const val = len === 2 ? head.readUInt16BE(i + 2) : head[i + 2]!
        if (val >= 16 && val <= 16384 && out.height === undefined) out.height = val
      }
    }
  }
  return out
}

export function inspectVideoMetadata(
  mimeType: string,
  size: number,
  head: Buffer,
  tail: Buffer,
  grantDims?: { width?: number; height?: number },
): VideoPreviewWire {
  const container =
    mimeType === 'video/quicktime'
      ? 'MOV'
      : mimeType === 'video/webm'
        ? 'WebM'
        : mimeType === 'video/x-matroska'
          ? 'MKV'
          : 'MP4'
  const meta =
    mimeType === 'video/webm' || mimeType === 'video/x-matroska'
      ? inspectWebmLike(head)
      : inspectMp4Like(head, tail)
  const width = meta.width ?? grantDims?.width
  const height = meta.height ?? grantDims?.height
  return {
    kind: 'video',
    mimeType,
    size,
    ...(width !== undefined && height !== undefined ? { width, height } : {}),
    ...(meta.durationMs !== undefined ? { durationMs: meta.durationMs } : {}),
    ...(meta.videoCodec !== undefined ? { videoCodec: meta.videoCodec } : {}),
    ...(meta.audioCodec !== undefined ? { audioCodec: meta.audioCodec } : {}),
    container,
  }
}

export async function extractOfficePreview(
  mimeType: string,
  bytes: Buffer,
): Promise<OfficePreviewWire | null> {
  if (bytes.length > OFFICE_PREVIEW_LIMIT) return null
  try {
    switch (mimeType) {
      case DOCX_TYPE:
        return await extractDocxPreview(bytes)
      case XLSX_TYPE:
        return await extractXlsxPreview(bytes)
      case PPTX_TYPE:
        return await extractPptxPreview(bytes)
      default:
        return null
    }
  } catch (error) {
    if (error instanceof PreviewError) throw error
    // Malformed Office archives fall back to the document card.
    return null
  }
}
