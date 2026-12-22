// What an Office file of a project holds, counted before it is opened as an artifact: read by the
// same conversion the opening runs, so the counts say what will come in, be converted or be left
// out. The parts the conversion skips are counted from the file's own archive.

import path from 'node:path'
import type { OfficeSummary } from '@shared/artifact-office-file'
import { csvWorkbook, type Workbook } from '@shared/artifact-sheet'
import type { PptxImport } from '@shared/pptx-deck'
import { readZipEntry } from '../native-zip'
import { withOfficeZip } from './office-zip'

const OFFICE_SUMMARY_MAX_READ_BYTES = 64 * 1024 * 1024

/** Headings and tables in a document's Markdown, outside code blocks. */
export function markdownCounts(markdown: string): { headings: number; tables: number } {
  let headings = 0
  let tables = 0
  let fenced = false
  for (const line of markdown.split('\n')) {
    if (/^\s*(```|~~~)/.test(line)) fenced = !fenced
    if (fenced) continue
    if (/^#{1,6} /.test(line)) headings++
    else if (/^\|(?:\s*:?-{3,}:?\s*\|)+\s*$/.test(line)) tables++
  }
  return { headings, tables }
}

/** Sheets, formulas, merged ranges and charts a workbook holds. */
export function workbookCounts(book: Workbook): {
  sheets: number
  formulas: number
  merges: number
  charts: number
} {
  let formulas = 0
  let merges = 0
  let charts = 0
  for (const sheet of book.sheets) {
    merges += sheet.merges?.length ?? 0
    charts += sheet.charts?.length ?? 0
    for (const cell of Object.values(sheet.cells)) {
      const formula =
        typeof cell === 'string'
          ? cell.startsWith('=')
          : typeof cell === 'object' && cell !== null && typeof cell.f === 'string'
      if (formula) formulas++
    }
  }
  return { sheets: book.sheets.length, formulas, merges, charts }
}

/** What a deck read from a PowerPoint file holds, and what of the file it changed or left out. */
export function deckSummary(read: PptxImport): Extract<OfficeSummary, { format: 'pptx' }> {
  const pictures = new Set<string>()
  let notes = 0
  for (const slide of read.deck.slides) {
    if (slide.notes) notes++
    if ('image' in slide && typeof slide.image === 'string') pictures.add(slide.image)
    for (const element of slide.elements ?? []) {
      if (element.type === 'image') pictures.add(element.image)
    }
  }
  return {
    format: 'pptx',
    slides: read.deck.slides.length,
    pictures: pictures.size,
    notes,
    asPictures: read.report.pictures,
    asTables: read.report.tables,
    dropped: read.report.dropped,
  }
}

/** What of a Word file a document has no place for. */
export async function docxLeftOut(
  bytes: Uint8Array,
): Promise<{ headers: boolean; comments: number; changes: boolean }> {
  return withOfficeZip(bytes, async (reader, parts) => {
    const headers = Array.from(parts.values()).some(
      (entry) => entry.kind === 'file' && /^word\/(header|footer)\d*\.xml$/.test(entry.path),
    )
    const documentEntry = parts.get('word/document.xml')
    const commentsEntry = parts.get('word/comments.xml')
    let remaining = OFFICE_SUMMARY_MAX_READ_BYTES
    let changes = false
    if (documentEntry?.kind === 'file') {
      const body = await readZipEntry(reader, documentEntry, remaining)
      remaining -= body.byteLength
      changes = /<w:(ins|del)\b/.test(body.toString('utf8'))
    }

    let comments = 0
    if (commentsEntry?.kind === 'file') {
      const xml = await readZipEntry(reader, commentsEntry, remaining)
      comments = xml.toString('utf8').match(/<w:comment\b/g)?.length ?? 0
    }

    return { headers, comments, changes }
  })
}

/** Charts and pictures an Excel file draws over its sheets. */
export async function xlsxDrawings(
  bytes: Uint8Array,
): Promise<{ charts: number; pictures: number }> {
  return withOfficeZip(bytes, async (reader, parts) => {
    let remaining = OFFICE_SUMMARY_MAX_READ_BYTES
    let charts = 0
    let pictures = 0
    for (const entry of parts.values()) {
      if (entry.kind !== 'file' || !/^xl\/drawings\/drawing\d+\.xml$/.test(entry.path)) continue
      const buf = await readZipEntry(reader, entry, remaining)
      remaining -= buf.byteLength
      const xml = buf.toString('utf8')
      charts += xml.match(/<c:chart\b/g)?.length ?? 0
      pictures += xml.match(/<xdr:pic\b/g)?.length ?? 0
    }

    return { charts, pictures }
  })
}

/** The summary of the file `file` names, from its bytes; throws when it does not read. */
export async function officeSummary(file: string, bytes: Uint8Array): Promise<OfficeSummary> {
  const extension = path.posix.extname(file).toLowerCase()
  if (extension === '.docx') {
    const { docxDocument } = await import('./types/docx-import')
    const read = await docxDocument(bytes)
    return {
      format: 'docx',
      ...markdownCounts(read.markdown),
      pictures: read.images.length,
      droppedPictures: read.report.pictures,
      ...(await docxLeftOut(bytes)),
    }
  }
  if (extension === '.pptx') {
    const { pptxDeck } = await import('./types/pptx-import')
    return deckSummary(await pptxDeck(bytes))
  }
  if (extension === '.xlsx') {
    const { xlsxWorkbook } = await import('./types/xlsx')
    const counts = workbookCounts(await xlsxWorkbook(bytes))
    const drawn = await xlsxDrawings(bytes)
    return {
      format: 'xlsx',
      ...counts,
      droppedCharts: Math.max(0, drawn.charts - counts.charts),
      droppedPictures: drawn.pictures,
    }
  }
  if (extension === '.csv') {
    const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
    const sheet = csvWorkbook(text, path.posix.basename(file, extension)).sheets[0]
    let rows = 0
    let columns = 0
    for (const address of Object.keys(sheet?.cells ?? {})) {
      const match = /^([A-Z]+)(\d+)$/.exec(address)
      if (!match) continue
      rows = Math.max(rows, Number(match[2]))
      columns = Math.max(columns, columnNumber(match[1]!))
    }
    return { format: 'csv', rows, columns }
  }
  throw new Error(`${file} is no Word, PowerPoint, Excel or CSV file`)
}

function columnNumber(letters: string): number {
  let n = 0
  for (const letter of letters) n = n * 26 + letter.charCodeAt(0) - 64
  return n
}
