// Office file link and summary validation/sanitization for live-artifacts.ts
// (openOfficeFile, officeSummary, saveBack).
import {
  OFFICE_FORMATS,
  officeFileProblem,
  type ArtifactOfficeFile,
  type OfficeFormat,
  type OfficeSummary,
} from '@shared/artifact-office-file'
import { normalizeProjectFile } from '@shared/artifact-project-file'
import { PreviewError } from './protocol'

export type WireOfficeFile = ArtifactOfficeFile
export type WireOfficeSummary = OfficeSummary

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function isOfficeFormat(value: unknown): value is OfficeFormat {
  return typeof value === 'string' && (OFFICE_FORMATS as readonly string[]).includes(value)
}

export function parseOfficeFilePath(value: unknown): string {
  if (typeof value !== 'string' || hasControlChars(value)) {
    throw new PreviewError('invalid_path')
  }
  const trimmed = value.trim()
  if (!trimmed || officeFileProblem(trimmed) !== null) {
    throw new PreviewError('invalid_path')
  }
  return normalizeProjectFile(trimmed)
}

export function sanitizeOfficeFile(raw: unknown): WireOfficeFile | null {
  if (!isRecord(raw)) return null
  if (
    typeof raw.path !== 'string' ||
    hasControlChars(raw.path) ||
    officeFileProblem(raw.path) !== null ||
    !isOfficeFormat(raw.format)
  ) {
    return null
  }
  const out: WireOfficeFile = {
    path: normalizeProjectFile(raw.path),
    format: raw.format,
    sync: raw.sync === true,
    ask: raw.ask !== false,
  }
  if (raw.stopped === 'changed') {
    out.stopped = 'changed'
  }
  return out
}

export function sanitizeOfficeSummary(raw: unknown): WireOfficeSummary | null {
  if (!isRecord(raw) || !isOfficeFormat(raw.format)) return null
  switch (raw.format) {
    case 'docx':
      return {
        format: 'docx',
        headings: nonNegInt(raw.headings),
        tables: nonNegInt(raw.tables),
        pictures: nonNegInt(raw.pictures),
        droppedPictures: nonNegInt(raw.droppedPictures),
        headers: raw.headers === true,
        comments: nonNegInt(raw.comments),
        changes: raw.changes === true,
      }
    case 'pptx':
      return {
        format: 'pptx',
        slides: nonNegInt(raw.slides),
        pictures: nonNegInt(raw.pictures),
        notes: nonNegInt(raw.notes),
        asPictures: nonNegInt(raw.asPictures),
        asTables: nonNegInt(raw.asTables),
        dropped: nonNegInt(raw.dropped),
      }
    case 'xlsx':
      return {
        format: 'xlsx',
        sheets: nonNegInt(raw.sheets),
        formulas: nonNegInt(raw.formulas),
        merges: nonNegInt(raw.merges),
        charts: nonNegInt(raw.charts),
        droppedCharts: nonNegInt(raw.droppedCharts),
        droppedPictures: nonNegInt(raw.droppedPictures),
      }
    case 'csv':
      return {
        format: 'csv',
        rows: nonNegInt(raw.rows),
        columns: nonNegInt(raw.columns),
      }
  }
}
