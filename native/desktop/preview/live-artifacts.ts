// Live artifacts service for GPUI --live mode. Reads, edits and manages real host artifacts
// with strict parameter validation, ownership checks, bounded payloads and no untrusted HTML execution.
import { Buffer } from 'node:buffer'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import {
  ARTIFACT_ID,
  ARTIFACT_TITLE_CHARS,
  longer,
  NO_SESSION,
  type ArtifactContent,
  type ArtifactFileInfo,
  type ArtifactImportFailure,
  type ArtifactImportResult,
  type ArtifactSummary,
  type VersionSummary,
} from '@shared/artifacts'
import {
  isConsentCapability,
  isRuntimeAnswer,
  parseRuntimeMessage,
  RUNTIME_VERSION,
  type ArtifactConsentAsk,
  type ArtifactConsentRow,
  type RuntimeAnswer,
} from '@shared/artifact-capabilities'
import {
  COMMENT_CHARS,
  OWNER,
  THREAD_ID,
  type ArtifactComment,
  type CommentAnchor,
  type CommentThread,
  type SentCommentRef,
  type SentThreadScope,
} from '@shared/artifact-comments'
import { imagePathOf, isImagePath, markdownImages } from '@shared/artifact-document'
import {
  anchorBlocks,
  blockTag,
  blockWords,
  DOCUMENT_ENTRY,
} from '@shared/artifact-document-anchors'
import { ARTIFACT_ENTRY, artifactFileType, artifactPathProblem } from '@shared/artifact-files'
import { type ParamValue } from '@shared/artifact-params'
import { parseArtifactPosition, type ArtifactPosition } from '@shared/artifact-positions'
import {
  documentFileName,
  normalizeProjectFile,
  projectFileProblem,
} from '@shared/artifact-project-file'
import { CONTENT_CAPABILITY } from '@shared/artifact-runtime/content'
import { snippet, SNIPPET_CHARS, type PreviewStyle } from '@shared/artifact-runtime/page-messages'
import {
  diagramRefKey,
  type DiagramRef,
  type ResolvedEmbeddedDiagrams,
} from '@shared/diagram-embed'
import { parseDiagram } from '@shared/diagram/format'
import { diagramCover, diagramPreview } from './live-artifact-diagram'
import { CONTENT_ENTRIES, isArtifactTypeName } from '@shared/artifact-types'
import { CANVAS_FILE, CanvasError, parseCanvasOps, type CanvasOp } from '@shared/canvas-doc'
import type { Deck, Slide } from '@shared/artifact-slides'
import type { Cell, CellInput, Workbook, WorkbookSheet } from '@shared/artifact-sheet'
import { createRedactor } from '@shared/log/redact'
import { PortRequestError } from '@shared/port-rpc'
import {
  ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES,
  buildArtifactCaptureDocument,
  buildArtifactFrameWindow,
  encodeFileDataUrl,
  type ArtifactFrameFileOption,
  type ArtifactFrameKind,
  type ArtifactFrameLocale,
  type ArtifactFramePin,
  type ArtifactFrameThemeMode,
  type BuiltArtifactFrameWindow,
} from './live-artifact-frame'
import {
  extractWebOverview,
  projectCanvasDoc,
  readCanvasOverview,
  readVersionChanges,
  type WireCanvasNote,
  type WireCanvasOverview,
  type WireCanvasPage,
  type WireCanvasSheet,
  type WireChangeTarget,
  type WireVersionChanges,
  type WireWebOverview,
} from './live-artifact-canvas'
import {
  inspectHtmlSource,
  MAX_HTML_INSPECT_CHARS,
  parseEditElementChange,
  parseSafeHtmlPath,
  parseSetParamsValues,
  type WireHtmlElement,
  type WireHtmlInspection,
  type WirePageParam,
} from './live-artifact-html'
import {
  parseOfficeFilePath,
  sanitizeOfficeFile,
  sanitizeOfficeSummary,
  type WireOfficeFile,
  type WireOfficeSummary,
} from './live-artifact-office'
import {
  exportSingleArtifact,
  parseExportSheet,
  parseHostExportFormat,
  type HostExportFormat,
  type WireExportResult,
} from './live-artifacts-export'
import { inspectImageBytes } from './live-files'
import { artifactDocument } from './live-protocol'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export type {
  HostExportFormat,
  WireCanvasNote,
  WireCanvasOverview,
  WireCanvasPage,
  WireCanvasSheet,
  WireChangeTarget,
  WireExportResult,
  WireHtmlElement,
  WireHtmlInspection,
  WireOfficeFile,
  WireOfficeSummary,
  WirePageParam,
  WireVersionChanges,
  WireWebOverview,
}

export interface ArtifactsServiceOptions {
  /** Optional local desktop runtime bridge (mirrors main -> AgentHost.artifactRuntime). */
  runtimeRequest?: (
    artifactId: string,
    message: unknown,
    emit?: (answer: RuntimeAnswer) => void,
    options?: { signal?: AbortSignal },
  ) => Promise<RuntimeAnswer>
  /**
   * Optional local host import callback wired to `AgentHost.artifactImport(requestId, file, project)`.
   * When absent (or on remote workspaces), `import` fails closed with `unavailable` / `operation_restricted`.
   */
  importPath?: (
    filePath: string,
    project: string | null,
    options?: { signal?: AbortSignal },
  ) => Promise<NonNullable<ArtifactImportResult>>
}

export interface HostArtifactImportTarget {
  artifactImport(requestId: number, file: string, project: string | null): Promise<void>
}

export interface HostArtifactImportBroker {
  importPath: (
    filePath: string,
    project: string | null,
    options?: { signal?: AbortSignal },
  ) => Promise<NonNullable<ArtifactImportResult>>
  handleHostMessage: (message: unknown) => boolean
  close: () => void
}

const ARTIFACT_IMPORT_TIMEOUT_MS = 30_000
const IMPORT_FAILURE_SET = new Set<ArtifactImportFailure>([
  'no_index',
  'too_large',
  'too_many',
  'bad_name',
  'not_utf8',
  'bad_canvas',
  'unreadable',
  'unavailable',
])

/**
 * Bridges `ArtifactsServiceOptions.importPath` to `AgentHost.artifactImport` and its
 * `host:artifact-import` reply message so `live-services.ts` can wire real imports in 2 lines.
 */
export function createHostArtifactImporter(
  host: HostArtifactImportTarget,
  timeoutMs = ARTIFACT_IMPORT_TIMEOUT_MS,
): HostArtifactImportBroker {
  let nextId = 1
  let closed = false
  const pending = new Map<
    number,
    {
      resolve: (result: NonNullable<ArtifactImportResult>) => void
      timer: ReturnType<typeof setTimeout>
      cleanup?: () => void
    }
  >()

  const settle = (requestId: number, result: NonNullable<ArtifactImportResult>) => {
    const slot = pending.get(requestId)
    if (!slot) return
    pending.delete(requestId)
    clearTimeout(slot.timer)
    slot.cleanup?.()
    slot.resolve(result)
  }

  return {
    importPath(filePath: string, project: string | null, options?: { signal?: AbortSignal }) {
      if (closed || options?.signal?.aborted) {
        return Promise.resolve({ failed: 'unavailable' })
      }
      const requestId = nextId++
      return new Promise<NonNullable<ArtifactImportResult>>((resolve) => {
        const timer = setTimeout(() => settle(requestId, { failed: 'unavailable' }), timeoutMs)
        let cleanup: (() => void) | undefined
        const signal = options?.signal
        if (signal) {
          const onAbort = () => settle(requestId, { failed: 'unavailable' })
          signal.addEventListener('abort', onAbort, { once: true })
          cleanup = () => signal.removeEventListener('abort', onAbort)
        }
        pending.set(requestId, { resolve, timer, cleanup })
        Promise.resolve()
          .then(() => host.artifactImport(requestId, filePath, project))
          .catch(() => {
            settle(requestId, { failed: 'unavailable' })
          })
      })
    },
    handleHostMessage(message: unknown): boolean {
      if (
        !isRecord(message) ||
        message.type !== 'host:artifact-import' ||
        typeof message.requestId !== 'number' ||
        !Number.isSafeInteger(message.requestId)
      ) {
        return false
      }
      if (closed) return true
      const raw = message.result
      if (isRecord(raw) && typeof raw.id === 'string' && ARTIFACT_ID.test(raw.id)) {
        settle(message.requestId, { id: raw.id })
      } else if (
        isRecord(raw) &&
        typeof raw.failed === 'string' &&
        IMPORT_FAILURE_SET.has(raw.failed as ArtifactImportFailure)
      ) {
        settle(message.requestId, { failed: raw.failed as ArtifactImportFailure })
      } else {
        settle(message.requestId, { failed: 'unavailable' })
      }
      return true
    },
    close() {
      closed = true
      for (const [requestId] of [...pending]) {
        settle(requestId, { failed: 'unavailable' })
      }
    },
  }
}

// The completed HTML is executable. Redact host metadata before embedding it.
const redactFrameText = createRedactor()

const MAX_ARTIFACTS = 1_000
const MAX_VERSIONS = 200
const MAX_FILES = 64
const MAX_THREADS = 200
const MAX_COMMENTS_PER_THREAD = 50
const MAX_DOCUMENT_BYTES = 256 * 1024
const MAX_STRUCTURED_BYTES = 512 * 1024
const MAX_IMAGE_BYTES = 4 * 1024 * 1024
const MAX_PREVIEW_CHARS = 64_000
const MAX_DOC_ANCHORS = 80
const MAX_DOC_IMAGES = 24
const MAX_SLIDES = 100
const MAX_SLIDE_IMAGES = 8
const MAX_SLIDE_BULLETS = 20
const MAX_SLIDE_STATS = 8
const MAX_SLIDE_TABLE_ROWS = 20
const MAX_SLIDE_TABLE_COLS = 8
const MAX_SHEETS = 16
const MAX_SHEET_ROWS = 60
const MAX_SHEET_COLS = 16
const MAX_CELL_CHARS = 200
const MAX_PROJECT_CHARS = 32_768
const MAX_VERSION = 1_000_000
const MAX_OFFSET = 64 * 1024 * 1024
const MAX_PAGE_NAME_CHARS = 200
const MAX_SENT_THREADS = 50
const MAX_HIDDEN_IDS = 1_000
const MAX_CONSENTS = 500
const MAX_ID_CHARS = 128
const MAX_WRITE_TEXT_CHARS = 512 * 1024
const ELEMENT_TAG = /^[a-z][a-z0-9-]{0,31}$/
const CANVAS_PAGE_ID = /^[A-Za-z0-9_-]{1,64}$/

const LIST_KEYS = new Set(['action'])
const HIDDEN_KEYS = new Set(['action'])
const READ_KEYS = new Set(['action', 'id', 'version', 'markSeen'])
const RENAME_KEYS = new Set(['action', 'id', 'title'])
const TRASH_KEYS = new Set(['action', 'id', 'confirm'])
const ERASE_KEYS = new Set(['action', 'id', 'confirm'])
const RESTORE_KEYS = new Set(['action', 'id'])
const RESTORE_VERSION_KEYS = new Set(['action', 'id', 'version', 'baseVersion', 'confirm'])
const WATCH_KEYS = new Set(['action', 'id'])
const UNWATCH_KEYS = new Set(['action', 'id'])
const VIEW_KEYS = new Set(['action', 'id', 'page'])
const POSITION_KEYS = new Set(['action', 'id'])
const KEEP_POSITION_KEYS = new Set(['action', 'id', 'position'])
const COMMENTS_KEYS = new Set(['action', 'id'])
const COMMENT_KEYS = new Set(['action', 'id', 'body', 'anchor'])
const ANCHOR_KEYS = new Set(['offset', 'tag', 'text', 'pageNumber', 'pageName', 'pageFile'])
const REPLY_KEYS = new Set(['action', 'id', 'threadId', 'body'])
const RESOLVE_KEYS = new Set(['action', 'id', 'threadId', 'resolved'])
const DELETE_COMMENT_KEYS = new Set(['action', 'id', 'threadId'])
const DELETE_COMMENT_MESSAGE_KEYS = new Set(['action', 'id', 'threadId', 'commentN'])
const REPIN_KEYS = new Set(['action', 'id', 'threadId', 'anchor'])
const MARK_SENT_KEYS = new Set(['action', 'id', 'threadIds', 'sessionId', 'sentComments'])
const IMAGE_KEYS = new Set(['action', 'id', 'version', 'path'])
const OPEN_FRAME_KEYS = new Set([
  'action',
  'id',
  'inline',
  'version',
  'path',
  'theme',
  'locale',
  'legacyPage',
])
const READ_FILE_KEYS = new Set(['action', 'id', 'version', 'path'])
const SAVE_TO_PROJECT_KEYS = new Set([
  'action',
  'id',
  'version',
  'path',
  'sync',
  'replace',
  'confirmReplace',
])
const STOP_SYNC_KEYS = new Set(['action', 'id', 'version', 'projectFile', 'confirm'])
const OFFICE_SUMMARY_KEYS = new Set(['action', 'projectPath', 'path'])
const OPEN_OFFICE_KEYS = new Set(['action', 'projectPath', 'path', 'sync'])
const SAVE_BACK_KEYS = new Set(['action', 'id', 'version', 'sync', 'ask', 'replace'])
const INSPECT_HTML_KEYS = new Set(['action', 'id', 'version', 'path'])
const SET_PARAMS_KEYS = new Set(['action', 'id', 'baseVersion', 'path', 'values'])
const EDIT_ELEMENT_KEYS = new Set([
  'action',
  'id',
  'baseVersion',
  'path',
  'offset',
  'style',
  'text',
])
const CANVAS_OPS_KEYS = new Set(['action', 'id', 'ops', 'client', 'clientSeq'])
const CANVAS_CONVERT_KEYS = new Set(['action', 'id'])
const RUNTIME_KEYS = new Set(['action', 'artifactId', 'message', 'stream'])
const WRITE_CONTENT_KEYS = new Set(['action', 'id', 'baseVersion', 'text'])
const CONSENT_KEYS = new Set(['action', 'requestId', 'allow'])
const CONSENTS_KEYS = new Set(['action'])
const REVOKE_CONSENT_KEYS = new Set(['action', 'id'])
const EXPORT_KEYS = new Set(['action', 'id', 'version', 'format', 'sheet'])
const IMPORT_KEYS = new Set(['action', 'path', 'project'])
const PREPARE_CAPTURE_KEYS = new Set([
  'action',
  'id',
  'thread',
  'version',
  'path',
  'theme',
  'locale',
  'width',
  'height',
  'legacyPage',
])

const CAPTURE_MIN_DIM = 120
const CAPTURE_MAX_WIDTH = 1_600
const CAPTURE_MAX_HEIGHT = 2_400
const DEFAULT_CAPTURE_WIDTH = 1_280
const DEFAULT_CAPTURE_HEIGHT = 860

export type WireArtifactKind = 'diagram' | 'document' | 'slides' | 'sheet' | 'canvas' | 'web'

export interface WireArtifactSummary {
  id: string
  title: string
  kind: WireArtifactKind
  project: string | null
  projectName: string | null
  projectFile: string | null
  officeFile: WireOfficeFile | null
  scratch: boolean
  sessionId: string | null
  sessionTitle: string | null
  agentId: string | null
  version: number
  pages: number
  canvas: boolean
  files: number
  size: number
  createdAt: number
  updatedAt: number
  deletedAt: number | null
  unseen: boolean
  seen: number | null
  editing: boolean
  supported: boolean
}

export interface WireArtifactFile {
  path: string
  size: number
  type: string
}

export interface WireVersionSummary {
  version: number
  createdAt: number
  byAgent: boolean
  note: string | null
  size: number
}

export interface WireDocumentAnchor {
  offset: number
  tag: string
  text: string
}

export interface WireSlideStat {
  value: string
  label: string | null
}

export interface WireSlideImage {
  path: string
  alt: string | null
}

export interface WireSlideColumn {
  heading: string | null
  text: string | null
  bullets: string[]
}

export interface WireSlide {
  index: number
  layout: string
  title: string | null
  subtitle: string | null
  bullets: string[]
  quote: string | null
  attribution: string | null
  stats: WireSlideStat[]
  columns: string[]
  rows: string[][]
  image: string | null
  imageAlt: string | null
  images: WireSlideImage[]
  leftColumn: WireSlideColumn | null
  rightColumn: WireSlideColumn | null
  notes: string | null
}

export type WireImageResult =
  | {
      action: 'image'
      status: 'ready'
      id: string
      version: number
      path: string
      mimeType: 'image/png' | 'image/jpeg' | 'image/gif'
      size: number
      width: number
      height: number
      base64: string
    }
  | {
      action: 'image'
      status: 'too_large'
      id: string
      version: number
      path: string
      size: number
      maxBytes: number
      width?: number
      height?: number
    }
  | {
      action: 'image'
      status: 'animated'
      id: string
      version: number
      path: string
      size: number
      width?: number
      height?: number
    }
  | {
      action: 'image'
      status: 'unsupported'
      id: string
      version: number
      path: string
      size: number
    }

export interface WireSheet {
  name: string
  headers: string[]
  rows: string[][]
  totalRows: number
  totalCols: number
  truncated: boolean
}

export type WireArtifactContent =
  | {
      kind: 'diagram'
      pages: { name: string; light: string; dark: string; width: number; height: number }[]
      rawJson?: string
    }
  | {
      kind: 'document'
      markdown: string
      truncated: boolean
      imageCount: number
      images: string[]
      anchors: WireDocumentAnchor[]
      suggestedSavePath: string | null
    }
  | {
      kind: 'slides'
      deckTitle: string | null
      aspect: string | null
      totalSlides: number
      truncated: boolean
      slides: WireSlide[]
      rawJson?: string | null
    }
  | {
      kind: 'sheet'
      workbookTitle: string | null
      totalSheets: number
      truncated: boolean
      sheets: WireSheet[]
      rawJson?: string | null
    }
  | WireCanvasOverview
  | WireWebOverview
  | {
      kind: 'tooLarge'
      size: number
      maxBytes: number
    }
  | {
      kind: 'empty'
      reason: 'missing_entry' | 'invalid_content'
    }
  | {
      kind: 'unsupported'
      artifactKind: 'unknown'
      reason: 'unsupported_type'
    }

export interface WireCommentMessage {
  n: number
  byAgent: boolean
  byOwner: boolean
  createdAt: number
  sentAt: number | null
  body: string
}

export interface WireCommentThread {
  id: string
  resolved: boolean
  resolvedAt: number | null
  sentAt: number | null
  sentTo: string | null
  anchorText: string
  anchorPath: string
  anchorVersion: number
  anchorOffset: number | null
  anchorTag: string | null
  anchorPage: string | null
  anchorPageNumber: number | null
  anchorPageName: string | null
  anchorMissing: boolean
  comments: WireCommentMessage[]
}

export interface WireConsentRow {
  artifactId: string
  title: string
  project: string | null
  projectName: string | null
  capabilities: ('files' | 'sample')[]
  agent: string | null
}

export interface WireConsentAsk {
  requestId: string
  artifactId: string
  title: string
  project: string
  projectName: string
  capability: 'files' | 'sample'
  agent: string | null
}

export interface WireArtifactDetail {
  summary: WireArtifactSummary
  version: number
  latestVersion: number
  title: string
  files: WireArtifactFile[]
  filesTruncated: boolean
  content: WireArtifactContent
  versions: WireVersionSummary[]
  versionsTruncated: boolean
  changes: WireVersionChanges | null
  changesError: SafeErrorCode | null
  comments: WireCommentThread[] | null
  commentsTruncated: boolean
  commentsError: SafeErrorCode | null
  position: ArtifactPosition | null
}

interface ParsedCommentAnchorInput {
  offset: number | null
  tag: string | null
  text: string
  pageNumber: number | null
  pageName: string | null
  pageFile: string | null
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'hidden' }
  | { action: 'read'; id: string; version?: number; markSeen: boolean }
  | { action: 'rename'; id: string; title: string }
  | { action: 'trash'; id: string }
  | { action: 'erase'; id: string; confirm: true }
  | { action: 'restore'; id: string }
  | {
      action: 'restoreVersion'
      id: string
      version: number
      baseVersion: number
    }
  | { action: 'watch'; id: string }
  | { action: 'unwatch'; id: string }
  | { action: 'view'; id: string; page: string | null }
  | { action: 'position'; id: string }
  | { action: 'keepPosition'; id: string; position: ArtifactPosition }
  | { action: 'comments'; id: string }
  | { action: 'comment'; id: string; body: string; anchor: ParsedCommentAnchorInput | null }
  | { action: 'reply'; id: string; threadId: string; body: string }
  | { action: 'resolve'; id: string; threadId: string; resolved: boolean }
  | { action: 'deleteComment'; id: string; threadId: string }
  | { action: 'deleteCommentMessage'; id: string; threadId: string; commentN: number }
  | { action: 'repin'; id: string; threadId: string; anchor: ParsedCommentAnchorInput }
  | {
      action: 'markSent'
      id: string
      threadIds: string[]
      sessionId: string
      sentComments?: SentThreadScope[]
    }
  | {
      action: 'saveToProject'
      id: string
      version: number
      path: string
      sync: boolean
      replace: boolean
    }
  | {
      action: 'stopSync'
      id: string
      version?: number
      projectFile?: string
    }
  | { action: 'officeSummary'; projectPath: string; path: string }
  | { action: 'openOfficeFile'; projectPath: string; path: string; sync: boolean }
  | {
      action: 'saveBack'
      id: string
      version: number
      sync?: boolean
      ask?: boolean
      replace?: boolean
    }
  | { action: 'inspectHtml'; id: string; version: number; path: string }
  | {
      action: 'setParams'
      id: string
      baseVersion: number
      path: string
      values: Record<string, ParamValue>
    }
  | {
      action: 'editElement'
      id: string
      baseVersion: number
      path: string
      offset: number
      style: PreviewStyle | null
      text: string | null
    }
  | { action: 'canvasOps'; id: string; ops: CanvasOp[]; client: string; clientSeq: number }
  | { action: 'canvasConvert'; id: string }
  | { action: 'runtime'; artifactId: string; message: unknown; stream?: string }
  | { action: 'writeContent'; id: string; baseVersion: number; text: string }
  | { action: 'consent'; requestId: string; allow: boolean }
  | { action: 'consents' }
  | { action: 'revokeConsent'; id: string }
  | {
      action: 'export'
      id: string
      version: number
      format: HostExportFormat
      sheet?: number
    }
  | {
      action: 'image'
      id: string
      version: number
      path: string
    }
  | {
      action: 'openFrame'
      id: string
      inline?: boolean
      version?: number
      path?: string
      theme: ArtifactFrameThemeMode
      locale: ArtifactFrameLocale
      legacyPage?: { group: number; index: number } | null
    }
  | {
      action: 'readFile'
      id: string
      version: number
      path: string
    }
  | {
      action: 'import'
      path: string
      project: string | null
    }
  | {
      action: 'prepareCapture'
      id: string
      thread: boolean
      version?: number
      path?: string
      theme: ArtifactFrameThemeMode
      locale: ArtifactFrameLocale
      width?: number
      height?: number
      legacyPage?: { group: number; index: number } | null
    }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function checkAllowedKeys(raw: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function ownField(raw: Record<string, unknown>, key: string): unknown {
  return Object.hasOwn(raw, key) ? raw[key] : undefined
}

function hasControlChars(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasDisallowedMultilineChars(value: string): boolean {
  // Allow tab, LF, CR in multiline bodies; reject other control chars and lone surrogates.
  return /(?![\t\n\r])\p{Cc}|[\ud800-\udfff]/u.test(value)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function posInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 1 ? value : 1
}

function optTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function sanitizeLine(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const cleaned = value.replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ').trim()
  if (cleaned.length <= maxChars) return cleaned
  return cleaned.slice(0, maxChars).trimEnd()
}

function sanitizeMultiline(value: unknown, maxChars: number): { text: string; truncated: boolean } {
  if (typeof value !== 'string') return { text: '', truncated: false }
  const cleaned = value.replace(/\r\n?/g, '\n').replace(/(?![\t\n])\p{Cc}|[\ud800-\udfff]/gu, '')
  if (cleaned.length <= maxChars) return { text: cleaned, truncated: false }
  return { text: cleaned.slice(0, maxChars), truncated: true }
}

function folderBasename(projectPath: string): string {
  const trimmed = projectPath.replace(/[\\/]+$/, '')
  if (!trimmed) return projectPath
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  return sep >= 0 ? trimmed.slice(sep + 1) || trimmed : trimmed
}

function classifyKind(
  summary: Pick<ArtifactSummary, 'type' | 'pages' | 'canvas'>,
): WireArtifactKind {
  if (isArtifactTypeName(summary.type)) return summary.type
  return summary.canvas || nonNegInt(summary.pages) >= 2 ? 'canvas' : 'web'
}

function isSupportedKind(kind: WireArtifactKind): boolean {
  return (
    kind === 'document' ||
    kind === 'slides' ||
    kind === 'diagram' ||
    kind === 'sheet' ||
    kind === 'canvas' ||
    kind === 'web'
  )
}

function parseArtifactId(value: unknown): string {
  if (typeof value !== 'string' || !ARTIFACT_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseThreadId(value: unknown): string {
  if (typeof value !== 'string' || !THREAD_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseVersionParam(value: unknown): number {
  if (
    typeof value !== 'number' ||
    !Number.isSafeInteger(value) ||
    value < 1 ||
    value > MAX_VERSION
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseCommentAnchorInput(value: unknown): ParsedCommentAnchorInput | null {
  if (value === undefined || value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  checkAllowedKeys(value, ANCHOR_KEYS)

  let offset: number | null = null
  const rawOffset = ownField(value, 'offset')
  if (rawOffset !== undefined && rawOffset !== null) {
    if (
      typeof rawOffset !== 'number' ||
      !Number.isSafeInteger(rawOffset) ||
      rawOffset < 0 ||
      rawOffset > MAX_OFFSET
    ) {
      throw new PreviewError('invalid_request')
    }
    offset = rawOffset
  }

  let tag: string | null = null
  const rawTag = ownField(value, 'tag')
  if (rawTag !== undefined && rawTag !== null) {
    if (typeof rawTag !== 'string' || !ELEMENT_TAG.test(rawTag)) {
      throw new PreviewError('invalid_request')
    }
    tag = rawTag
  }

  let text = ''
  const rawText = ownField(value, 'text')
  if (rawText !== undefined && rawText !== null) {
    if (typeof rawText !== 'string' || hasControlChars(rawText) || longer(rawText, SNIPPET_CHARS)) {
      throw new PreviewError('invalid_request')
    }
    text = snippet(rawText, SNIPPET_CHARS)
  }

  let pageNumber: number | null = null
  const rawPageNumber = ownField(value, 'pageNumber')
  if (rawPageNumber !== undefined && rawPageNumber !== null) {
    if (
      typeof rawPageNumber !== 'number' ||
      !Number.isSafeInteger(rawPageNumber) ||
      rawPageNumber < 1 ||
      rawPageNumber > 9_999
    ) {
      throw new PreviewError('invalid_request')
    }
    pageNumber = rawPageNumber
  }

  let pageName: string | null = null
  const rawPageName = ownField(value, 'pageName')
  if (rawPageName !== undefined && rawPageName !== null) {
    if (
      typeof rawPageName !== 'string' ||
      hasControlChars(rawPageName) ||
      longer(rawPageName, MAX_PAGE_NAME_CHARS)
    ) {
      throw new PreviewError('invalid_request')
    }
    const trimmed = rawPageName.trim()
    pageName = trimmed.length > 0 ? trimmed : null
  }
  if (pageNumber === null && pageName !== null) {
    throw new PreviewError('invalid_request')
  }

  let pageFile: string | null = null
  const rawPageFile = ownField(value, 'pageFile')
  if (rawPageFile !== undefined && rawPageFile !== null) {
    if (
      typeof rawPageFile !== 'string' ||
      hasControlChars(rawPageFile) ||
      rawPageFile.length === 0 ||
      rawPageFile.length > 200 ||
      rawPageFile.startsWith('/') ||
      rawPageFile.includes('\\') ||
      rawPageFile.split('/').some((seg) => seg === '' || seg === '.' || seg === '..') ||
      !/\.html?$/i.test(rawPageFile)
    ) {
      throw new PreviewError('invalid_path')
    }
    pageFile = rawPageFile
  }

  return { offset, tag, text, pageNumber, pageName, pageFile }
}

function parseSafeImagePath(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > 260 ||
    hasControlChars(value) ||
    value.includes('\\') ||
    value.startsWith('/') ||
    value.split('/').some((seg) => seg === '' || seg === '.' || seg === '..') ||
    !isImagePath(value)
  ) {
    throw new PreviewError('invalid_path')
  }
  return value
}

function toUint8Array(value: unknown): Uint8Array | null {
  if (value instanceof ArrayBuffer) return new Uint8Array(value)
  if (ArrayBuffer.isView(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
  }
  return null
}

function detectSafeImageMime(bytes: Uint8Array): 'image/png' | 'image/jpeg' | 'image/gif' | null {
  if (
    bytes.byteLength >= 8 &&
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47 &&
    bytes[4] === 0x0d &&
    bytes[5] === 0x0a &&
    bytes[6] === 0x1a &&
    bytes[7] === 0x0a
  ) {
    return 'image/png'
  }
  if (bytes.byteLength >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return 'image/jpeg'
  }
  if (
    bytes.byteLength >= 6 &&
    bytes[0] === 0x47 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x38 &&
    (bytes[4] === 0x37 || bytes[4] === 0x39) &&
    bytes[5] === 0x61
  ) {
    return 'image/gif'
  }
  return null
}

function classifyHostError(
  error: unknown,
  fallback: SafeErrorCode = 'request_failed',
): PreviewError {
  if (error instanceof PreviewError) return error
  if (
    (error instanceof PortRequestError ||
      (error instanceof Error && error.name === 'PortRequestError')) &&
    (error as { code?: unknown }).code === 'conflict'
  ) {
    return new PreviewError('conflict')
  }
  return new PreviewError(toSafeErrorCode(error, fallback))
}

function safeAgentId(value: unknown): string | null {
  if (typeof value !== 'string' || !isAgentId(value) || harnessOf(value) === 'fake-agent') {
    return null
  }
  return value
}

function sanitizeFileInfo(file: ArtifactFileInfo): WireArtifactFile | null {
  const path = sanitizeLine(file.path, 260)
  if (!path) return null
  return {
    path,
    size: nonNegInt(file.size),
    type: sanitizeLine(file.type, 120) || 'application/octet-stream',
  }
}

function sanitizeVersionSummary(entry: VersionSummary): WireVersionSummary {
  const note = entry.note ? sanitizeLine(entry.note, 300) : null
  return {
    version: posInt(entry.version),
    createdAt: nonNegInt(entry.createdAt),
    byAgent: typeof entry.author === 'string' && entry.author.trim().length > 0,
    note: note && note.length > 0 ? note : null,
    size: nonNegInt(entry.size),
  }
}

function sanitizeComment(comment: ArtifactComment): WireCommentMessage {
  const { text } = sanitizeMultiline(comment.body, COMMENT_CHARS)
  return {
    n: nonNegInt(comment.n),
    byAgent:
      typeof comment.author?.session === 'string' && comment.author.session.trim().length > 0,
    byOwner: comment.author?.person === OWNER && !comment.author?.session,
    createdAt: nonNegInt(comment.createdAt),
    sentAt: optTimestamp(comment.sentAt),
    body: text.trim(),
  }
}

function sanitizeConsentRow(row: unknown): WireConsentRow | null {
  if (!isRecord(row) || typeof row.artifactId !== 'string' || !ARTIFACT_ID.test(row.artifactId)) {
    return null
  }
  const capabilities = (Array.isArray(row.capabilities) ? row.capabilities : []).filter(
    (c): c is 'files' | 'sample' => isConsentCapability(c),
  )
  const project =
    typeof row.project === 'string' &&
    row.project.length > 0 &&
    row.project.length <= MAX_PROJECT_CHARS &&
    !hasControlChars(row.project)
      ? row.project
      : null
  return {
    artifactId: row.artifactId,
    title: sanitizeLine(row.title, ARTIFACT_TITLE_CHARS) || 'Untitled artifact',
    project,
    projectName: project ? folderBasename(project) : null,
    capabilities,
    agent: typeof row.agent === 'string' ? sanitizeLine(row.agent, 80) || null : null,
  }
}

function sanitizeConsentAsk(raw: unknown): WireConsentAsk | null {
  if (!isRecord(raw)) return null
  if (
    typeof raw.requestId !== 'string' ||
    raw.requestId.length === 0 ||
    raw.requestId.length > MAX_ID_CHARS ||
    hasControlChars(raw.requestId)
  ) {
    return null
  }
  if (typeof raw.artifactId !== 'string' || !ARTIFACT_ID.test(raw.artifactId)) return null
  if (!isConsentCapability(raw.capability)) return null
  const project =
    typeof raw.project === 'string' &&
    raw.project.length <= MAX_PROJECT_CHARS &&
    !hasControlChars(raw.project)
      ? raw.project
      : ''
  return {
    requestId: raw.requestId,
    artifactId: raw.artifactId,
    title: sanitizeLine(raw.title, ARTIFACT_TITLE_CHARS) || 'Untitled artifact',
    project,
    projectName: project ? folderBasename(project) : '',
    capability: raw.capability,
    agent: typeof raw.agent === 'string' ? sanitizeLine(raw.agent, 80) || null : null,
  }
}

function parseSentCommentsInput(
  raw: unknown,
  allowedThreadIds: ReadonlySet<string>,
): SentThreadScope[] | undefined {
  if (raw === undefined) return undefined
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_SENT_THREADS) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: SentThreadScope[] = []
  for (const entry of raw) {
    if (!isRecord(entry)) throw new PreviewError('invalid_request')
    const tid = parseThreadId(ownField(entry, 'threadId'))
    if (!allowedThreadIds.has(tid) || seen.has(tid)) {
      throw new PreviewError('invalid_request')
    }
    seen.add(tid)
    const rawComments = ownField(entry, 'comments')
    if (!Array.isArray(rawComments) || rawComments.length > MAX_COMMENTS_PER_THREAD) {
      throw new PreviewError('invalid_request')
    }
    const comments: SentCommentRef[] = []
    for (const item of rawComments) {
      if (!isRecord(item)) throw new PreviewError('invalid_request')
      const n = ownField(item, 'n')
      if (typeof n !== 'number' || !Number.isSafeInteger(n) || n < 0 || n > 100_000) {
        throw new PreviewError('invalid_request')
      }
      const rawCreated = ownField(item, 'createdAt')
      if (
        rawCreated !== undefined &&
        (typeof rawCreated !== 'number' || !Number.isSafeInteger(rawCreated) || rawCreated < 0)
      ) {
        throw new PreviewError('invalid_request')
      }
      comments.push(rawCreated !== undefined ? { n, createdAt: rawCreated } : { n })
    }
    out.push({ threadId: tid, comments })
  }
  return out
}

function sanitizeThread(thread: CommentThread): WireCommentThread | null {
  if (typeof thread.id !== 'string' || !THREAD_ID.test(thread.id)) return null
  const page = thread.anchor?.page
  const anchorPageNumber =
    page && typeof page.number === 'number' && Number.isSafeInteger(page.number) && page.number >= 1
      ? page.number
      : null
  const anchorPageName =
    anchorPageNumber !== null && typeof page?.name === 'string'
      ? sanitizeLine(page.name, 80) || null
      : null
  const anchorPage =
    anchorPageNumber !== null
      ? anchorPageName
        ? `${anchorPageNumber}. ${anchorPageName}`
        : `#${anchorPageNumber}`
      : null
  const anchorOffset =
    typeof thread.anchor?.offset === 'number' &&
    Number.isSafeInteger(thread.anchor.offset) &&
    thread.anchor.offset >= 0 &&
    thread.anchor.offset <= MAX_OFFSET
      ? thread.anchor.offset
      : null
  const anchorTag =
    typeof thread.anchor?.tag === 'string' && ELEMENT_TAG.test(thread.anchor.tag)
      ? thread.anchor.tag
      : null
  const sentTo =
    typeof thread.sentTo === 'string' &&
    thread.sentTo.length > 0 &&
    thread.sentTo.length <= 256 &&
    !hasControlChars(thread.sentTo)
      ? thread.sentTo
      : null
  const comments = (Array.isArray(thread.comments) ? thread.comments : [])
    .slice(0, MAX_COMMENTS_PER_THREAD)
    .map(sanitizeComment)
  return {
    id: thread.id,
    resolved: thread.resolvedAt !== null && thread.resolvedAt !== undefined,
    resolvedAt: optTimestamp(thread.resolvedAt),
    sentAt: optTimestamp(thread.sentAt),
    sentTo,
    anchorText: sanitizeLine(thread.anchor?.text, 240),
    anchorPath: sanitizeLine(thread.anchor?.path, 200),
    anchorVersion: posInt(thread.anchor?.version),
    anchorOffset,
    anchorTag,
    anchorPage,
    anchorPageNumber,
    anchorPageName,
    anchorMissing: thread.anchor?.missing === true,
    comments,
  }
}

function extractDocumentImages(markdown: string, files: readonly ArtifactFileInfo[]): string[] {
  const available = new Set<string>()
  for (const file of files) {
    if (typeof file?.path === 'string' && isImagePath(file.path)) {
      available.add(file.path)
    }
  }
  if (available.size === 0) return []
  const ordered: string[] = []
  const seen = new Set<string>()
  try {
    for (const ref of markdownImages(markdown)) {
      if (ordered.length >= MAX_DOC_IMAGES) break
      const resolved = imagePathOf(ref.target)
      if (resolved && available.has(resolved) && !seen.has(resolved)) {
        seen.add(resolved)
        ordered.push(resolved)
      }
    }
  } catch {
    // Fall back to file order if markdown image extraction fails.
  }
  for (const path of available) {
    if (ordered.length >= MAX_DOC_IMAGES) break
    if (!seen.has(path)) {
      seen.add(path)
      ordered.push(path)
    }
  }
  return ordered
}

function extractDocumentAnchors(markdown: string): WireDocumentAnchor[] {
  const out: WireDocumentAnchor[] = []
  try {
    for (const block of anchorBlocks(markdown)) {
      if (out.length >= MAX_DOC_ANCHORS) break
      const tag = blockTag(block.kind)
      if (!ELEMENT_TAG.test(tag)) continue
      const words = blockWords(markdown.slice(block.from, block.to))
      const text = sanitizeLine(words, SNIPPET_CHARS)
      if (!text) continue
      out.push({ offset: block.from, tag, text })
    }
  } catch {
    return []
  }
  return out
}

function flattenBullets(raw: unknown, into: string[]): void {
  if (!Array.isArray(raw)) return
  for (const item of raw) {
    if (into.length >= MAX_SLIDE_BULLETS) return
    if (typeof item === 'string') {
      const line = sanitizeLine(item, 400)
      if (line) into.push(line)
    } else if (isRecord(item)) {
      const text = sanitizeLine(item.text, 400)
      if (text) into.push(text)
      if (Array.isArray(item.bullets)) {
        for (const sub of item.bullets) {
          if (into.length >= MAX_SLIDE_BULLETS) return
          const subLine = sanitizeLine(sub, 360)
          if (subLine) into.push(`  • ${subLine}`)
        }
      }
    }
  }
}

function extractSlideColumn(raw: unknown): WireSlideColumn | null {
  if (!isRecord(raw)) return null
  const heading = sanitizeLine(raw.heading, 160) || null
  const text = sanitizeLine(raw.text, 400) || null
  const bullets: string[] = []
  flattenBullets(raw.bullets, bullets)
  if (!heading && !text && bullets.length === 0) return null
  return { heading, text, bullets }
}

function extractSlidesContent(
  text: string,
  files: readonly ArtifactFileInfo[] = [],
): WireArtifactContent {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  if (!isRecord(parsed) || !Array.isArray(parsed.slides)) {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  const availableImages = new Set<string>()
  for (const f of files) {
    if (typeof f?.path === 'string' && isImagePath(f.path)) {
      availableImages.add(f.path)
    }
  }
  const deck = parsed as unknown as Deck
  const rawSlides = deck.slides
  const slides: WireSlide[] = []
  for (let i = 0; i < Math.min(rawSlides.length, MAX_SLIDES); i++) {
    const s = rawSlides[i] as Slide | undefined
    if (!isRecord(s)) continue
    const layout = sanitizeLine(s.layout, 32) || 'blank'
    let title: string | null = null
    let subtitle: string | null = null
    const bullets: string[] = []
    let quote: string | null = null
    let attribution: string | null = null
    const stats: WireSlideStat[] = []
    const columns: string[] = []
    const rows: string[][] = []
    let image: string | null = null
    let imageAlt: string | null = null
    const images: WireSlideImage[] = []
    const seenImages = new Set<string>()
    let leftColumn: WireSlideColumn | null = null
    let rightColumn: WireSlideColumn | null = null

    const pushImage = (rawPath: unknown, rawAlt: unknown): void => {
      if (typeof rawPath !== 'string' || !isImagePath(rawPath) || !availableImages.has(rawPath)) {
        return
      }
      const alt = sanitizeLine(rawAlt, 240) || null
      if (image === null) {
        image = rawPath
        imageAlt = alt
      }
      if (!seenImages.has(rawPath) && images.length < MAX_SLIDE_IMAGES) {
        seenImages.add(rawPath)
        images.push({ path: rawPath, alt })
      }
    }

    if ('title' in s && typeof s.title === 'string') {
      title = sanitizeLine(s.title, 200) || null
    }
    if ('subtitle' in s && typeof s.subtitle === 'string') {
      subtitle = sanitizeLine(s.subtitle, 300) || null
    }
    if (s.layout === 'bullets') {
      flattenBullets(s.bullets, bullets)
      pushImage(s.image, s.alt)
    } else if (s.layout === 'two-column') {
      leftColumn = extractSlideColumn(s.left)
      rightColumn = extractSlideColumn(s.right)
      for (const col of [s.left, s.right]) {
        if (!isRecord(col)) continue
        const heading = sanitizeLine(col.heading, 160)
        if (heading && bullets.length < MAX_SLIDE_BULLETS) bullets.push(`[${heading}]`)
        const body = sanitizeLine(col.text, 400)
        if (body && bullets.length < MAX_SLIDE_BULLETS) bullets.push(body)
        flattenBullets(col.bullets, bullets)
      }
    } else if (s.layout === 'image') {
      const cap = sanitizeLine(s.caption ?? s.alt, 300)
      if (cap) subtitle = cap
      pushImage(s.image, s.alt ?? s.caption)
    } else if (s.layout === 'quote') {
      quote = sanitizeLine(s.quote, 800) || null
      attribution = sanitizeLine(s.attribution, 200) || null
    } else if (s.layout === 'stats' && Array.isArray(s.stats)) {
      for (const st of s.stats.slice(0, MAX_SLIDE_STATS)) {
        if (!isRecord(st)) continue
        const val = sanitizeLine(st.value, 80)
        if (!val) continue
        stats.push({ value: val, label: sanitizeLine(st.label, 120) || null })
      }
    } else if (s.layout === 'table') {
      if (Array.isArray(s.columns)) {
        for (const c of s.columns.slice(0, MAX_SLIDE_TABLE_COLS)) {
          columns.push(sanitizeLine(c, 120))
        }
      }
      if (Array.isArray(s.rows)) {
        for (const r of s.rows.slice(0, MAX_SLIDE_TABLE_ROWS)) {
          if (!Array.isArray(r)) continue
          rows.push(r.slice(0, MAX_SLIDE_TABLE_COLS).map((cell) => sanitizeLine(cell, 160)))
        }
      }
    }

    if (Array.isArray(s.elements)) {
      for (const el of s.elements.slice(0, 20)) {
        if (!isRecord(el)) continue
        if ((el.type === 'text' || el.type === 'shape') && typeof el.text === 'string') {
          const line = sanitizeLine(el.text, 400)
          if (!line) continue
          if (el.type === 'text' && el.role === 'title' && !title) {
            title = line
          } else if (bullets.length < MAX_SLIDE_BULLETS) {
            bullets.push(line)
          }
        } else if (el.type === 'image') {
          pushImage(el.image, el.alt)
        }
      }
    }

    const notes = typeof s.notes === 'string' ? sanitizeMultiline(s.notes, 1500).text.trim() : ''
    slides.push({
      index: i + 1,
      layout,
      title,
      subtitle,
      bullets,
      quote,
      attribution,
      stats,
      columns,
      rows,
      image,
      imageAlt,
      images,
      leftColumn,
      rightColumn,
      notes: notes || null,
    })
  }
  return {
    kind: 'slides',
    deckTitle: sanitizeLine(deck.title, 200) || null,
    aspect: deck.aspect === '16:9' || deck.aspect === '4:3' ? deck.aspect : null,
    totalSlides: rawSlides.length,
    truncated: rawSlides.length > MAX_SLIDES,
    slides,
    ...(text.length <= MAX_PREVIEW_CHARS ? { rawJson: text } : {}),
  }
}

function parseCellRef(address: string): { col: number; row: number } | null {
  const match = /^([A-Z]{1,3})([1-9]\d{0,4})$/.exec(address)
  if (!match) return null
  const letters = match[1]!
  let col = 0
  for (let i = 0; i < letters.length; i++) {
    col = col * 26 + (letters.charCodeAt(i) - 64)
  }
  const row = Number(match[2]!)
  if (!Number.isSafeInteger(row) || col < 1 || col > 256 || row > 10_000) return null
  return { col: col - 1, row: row - 1 }
}

function colIndexToLetters(index: number): string {
  let n = index + 1
  let out = ''
  while (n > 0) {
    const rem = (n - 1) % 26
    out = String.fromCharCode(65 + rem) + out
    n = Math.floor((n - 1) / 26)
  }
  return out
}

function formatCellInput(input: CellInput): string {
  if (input === null || input === undefined) return ''
  if (typeof input === 'string') return sanitizeLine(input, MAX_CELL_CHARS)
  if (typeof input === 'number') return Number.isFinite(input) ? String(input) : ''
  if (typeof input === 'boolean') return input ? 'TRUE' : 'FALSE'
  if (isRecord(input)) {
    const cell = input as Cell
    if (cell.v !== undefined && cell.v !== null) {
      return formatCellInput(cell.v)
    }
    if (typeof cell.f === 'string' && cell.f.trim()) {
      return sanitizeLine(cell.f, MAX_CELL_CHARS)
    }
  }
  return ''
}

function extractSheetContent(text: string): WireArtifactContent {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  if (!isRecord(parsed) || !Array.isArray(parsed.sheets)) {
    return { kind: 'empty', reason: 'invalid_content' }
  }
  const workbook = parsed as unknown as Workbook
  const rawSheets = workbook.sheets
  const sheets: WireSheet[] = []

  for (const sheet of rawSheets.slice(0, MAX_SHEETS) as WorkbookSheet[]) {
    if (!isRecord(sheet)) continue
    const name = sanitizeLine(sheet.name, 64) || 'Sheet'
    const cells = isRecord(sheet.cells) ? sheet.cells : {}
    let maxRow = -1
    let maxCol = -1
    const grid = new Map<string, string>()

    for (const [address, rawVal] of Object.entries(cells)) {
      const ref = parseCellRef(address)
      if (!ref) continue
      if (ref.row > maxRow) maxRow = ref.row
      if (ref.col > maxCol) maxCol = ref.col
      if (ref.row < MAX_SHEET_ROWS && ref.col < MAX_SHEET_COLS) {
        const formatted = formatCellInput(rawVal as CellInput)
        if (formatted) grid.set(`${ref.row}:${ref.col}`, formatted)
      }
    }

    const totalRows = maxRow + 1
    const totalCols = maxCol + 1
    const shownRows = Math.min(totalRows, MAX_SHEET_ROWS)
    const shownCols = Math.min(totalCols, MAX_SHEET_COLS)
    const headers: string[] = []
    for (let c = 0; c < shownCols; c++) headers.push(colIndexToLetters(c))
    const rows: string[][] = []
    for (let r = 0; r < shownRows; r++) {
      const rowCells: string[] = []
      for (let c = 0; c < shownCols; c++) {
        rowCells.push(grid.get(`${r}:${c}`) ?? '')
      }
      rows.push(rowCells)
    }
    sheets.push({
      name,
      headers,
      rows,
      totalRows,
      totalCols,
      truncated: totalRows > MAX_SHEET_ROWS || totalCols > MAX_SHEET_COLS,
    })
  }

  return {
    kind: 'sheet',
    workbookTitle: sanitizeLine(workbook.title, 200) || null,
    totalSheets: rawSheets.length,
    truncated: rawSheets.length > MAX_SHEETS,
    sheets,
    ...(text.length <= MAX_PREVIEW_CHARS ? { rawJson: text } : {}),
  }
}

function decodeUtf8(bytes: ArrayBuffer): string {
  return new TextDecoder('utf-8', { fatal: false }).decode(new Uint8Array(bytes))
}

export class ArtifactsService {
  private readonly knownActive = new Map<string, WireArtifactSummary>()
  private readonly knownDeleted = new Map<string, WireArtifactSummary>()
  private readonly watchedIds = new Set<string>()
  private readonly runtimeControllers = new Set<AbortController>()
  private readonly importControllers = new Set<AbortController>()
  private listed = false
  private closing = false
  private runtimeSeq = 1

  constructor(
    private readonly ctx: ServiceContext,
    private readonly options?: ArtifactsServiceOptions,
  ) {}

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    const action = ownField(data, 'action')
    if (typeof action !== 'string') throw new PreviewError('invalid_request')

    switch (action) {
      case 'list':
        checkAllowedKeys(data, LIST_KEYS)
        return { action: 'list' }
      case 'hidden':
        checkAllowedKeys(data, HIDDEN_KEYS)
        return { action: 'hidden' }
      case 'read': {
        checkAllowedKeys(data, READ_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawVersion = ownField(data, 'version')
        const version = rawVersion === undefined ? undefined : parseVersionParam(rawVersion)
        const rawMarkSeen = ownField(data, 'markSeen')
        if (rawMarkSeen !== undefined && typeof rawMarkSeen !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return { action: 'read', id, version, markSeen: rawMarkSeen === true }
      }
      case 'rename': {
        checkAllowedKeys(data, RENAME_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawTitle = ownField(data, 'title')
        if (typeof rawTitle !== 'string' || hasControlChars(rawTitle)) {
          throw new PreviewError('invalid_request')
        }
        const title = rawTitle.trim()
        if (title.length === 0 || longer(title, ARTIFACT_TITLE_CHARS)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'rename', id, title }
      }
      case 'trash': {
        checkAllowedKeys(data, TRASH_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawConfirm = ownField(data, 'confirm')
        if (rawConfirm !== undefined && typeof rawConfirm !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawConfirm === false) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'trash', id }
      }
      case 'erase': {
        checkAllowedKeys(data, ERASE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        if (ownField(data, 'confirm') !== true) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'erase', id, confirm: true }
      }
      case 'restore': {
        checkAllowedKeys(data, RESTORE_KEYS)
        return { action: 'restore', id: parseArtifactId(ownField(data, 'id')) }
      }
      case 'restoreVersion': {
        checkAllowedKeys(data, RESTORE_VERSION_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const baseVersion = parseVersionParam(ownField(data, 'baseVersion'))
        const rawConfirm = ownField(data, 'confirm')
        if (rawConfirm !== undefined && typeof rawConfirm !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawConfirm === false || version >= baseVersion) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'restoreVersion', id, version, baseVersion }
      }
      case 'watch':
        checkAllowedKeys(data, WATCH_KEYS)
        return { action: 'watch', id: parseArtifactId(ownField(data, 'id')) }
      case 'unwatch':
        checkAllowedKeys(data, UNWATCH_KEYS)
        return { action: 'unwatch', id: parseArtifactId(ownField(data, 'id')) }
      case 'view': {
        checkAllowedKeys(data, VIEW_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawPage = ownField(data, 'page')
        if (rawPage !== null && (typeof rawPage !== 'string' || !CANVAS_PAGE_ID.test(rawPage))) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'view', id, page: rawPage }
      }
      case 'position':
        checkAllowedKeys(data, POSITION_KEYS)
        return { action: 'position', id: parseArtifactId(ownField(data, 'id')) }
      case 'keepPosition': {
        checkAllowedKeys(data, KEEP_POSITION_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const position = parseArtifactPosition(ownField(data, 'position'))
        if (!position) throw new PreviewError('invalid_request')
        return { action: 'keepPosition', id, position }
      }
      case 'comments': {
        checkAllowedKeys(data, COMMENTS_KEYS)
        return { action: 'comments', id: parseArtifactId(ownField(data, 'id')) }
      }
      case 'comment': {
        checkAllowedKeys(data, COMMENT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawBody = ownField(data, 'body')
        if (typeof rawBody !== 'string' || hasDisallowedMultilineChars(rawBody)) {
          throw new PreviewError('invalid_request')
        }
        const body = rawBody.trim()
        if (body.length === 0 || longer(body, COMMENT_CHARS)) {
          throw new PreviewError('invalid_request')
        }
        const anchor = parseCommentAnchorInput(ownField(data, 'anchor'))
        return { action: 'comment', id, body, anchor }
      }
      case 'reply': {
        checkAllowedKeys(data, REPLY_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const threadId = parseThreadId(ownField(data, 'threadId'))
        const rawBody = ownField(data, 'body')
        if (typeof rawBody !== 'string' || hasDisallowedMultilineChars(rawBody)) {
          throw new PreviewError('invalid_request')
        }
        const body = rawBody.trim()
        if (body.length === 0 || longer(body, COMMENT_CHARS)) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'reply', id, threadId, body }
      }
      case 'resolve': {
        checkAllowedKeys(data, RESOLVE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const threadId = parseThreadId(ownField(data, 'threadId'))
        const resolved = ownField(data, 'resolved')
        if (typeof resolved !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'resolve', id, threadId, resolved }
      }
      case 'deleteComment': {
        checkAllowedKeys(data, DELETE_COMMENT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const threadId = parseThreadId(ownField(data, 'threadId'))
        return { action: 'deleteComment', id, threadId }
      }
      case 'deleteCommentMessage': {
        checkAllowedKeys(data, DELETE_COMMENT_MESSAGE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const threadId = parseThreadId(ownField(data, 'threadId'))
        const rawN = ownField(data, 'commentN')
        if (typeof rawN !== 'number' || !Number.isSafeInteger(rawN) || rawN < 0 || rawN > 100_000) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'deleteCommentMessage', id, threadId, commentN: rawN }
      }
      case 'repin': {
        checkAllowedKeys(data, REPIN_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const threadId = parseThreadId(ownField(data, 'threadId'))
        const anchor = parseCommentAnchorInput(ownField(data, 'anchor'))
        if (!anchor) throw new PreviewError('invalid_request')
        return { action: 'repin', id, threadId, anchor }
      }
      case 'markSent': {
        checkAllowedKeys(data, MARK_SENT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawIds = ownField(data, 'threadIds')
        if (!Array.isArray(rawIds) || rawIds.length === 0 || rawIds.length > MAX_SENT_THREADS) {
          throw new PreviewError('invalid_request')
        }
        const threadIds = rawIds.map((entry) => parseThreadId(entry))
        const rawSessionId = ownField(data, 'sessionId')
        if (
          typeof rawSessionId !== 'string' ||
          rawSessionId.trim().length === 0 ||
          rawSessionId.length > 256 ||
          hasControlChars(rawSessionId)
        ) {
          throw new PreviewError('invalid_request')
        }
        const sentComments = parseSentCommentsInput(
          ownField(data, 'sentComments'),
          new Set(threadIds),
        )
        return {
          action: 'markSent',
          id,
          threadIds,
          sessionId: rawSessionId.trim(),
          ...(sentComments ? { sentComments } : {}),
        }
      }
      case 'saveToProject': {
        checkAllowedKeys(data, SAVE_TO_PROJECT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const rawPath = ownField(data, 'path')
        if (typeof rawPath !== 'string' || hasControlChars(rawPath)) {
          throw new PreviewError('invalid_path')
        }
        const trimmedPath = rawPath.trim()
        if (projectFileProblem(trimmedPath) !== null) {
          throw new PreviewError('invalid_path')
        }
        const rawSync = ownField(data, 'sync')
        if (rawSync !== undefined && typeof rawSync !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const rawReplace = ownField(data, 'replace')
        const rawConfirmReplace = ownField(data, 'confirmReplace')
        if (rawReplace !== undefined && typeof rawReplace !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawConfirmReplace !== undefined && typeof rawConfirmReplace !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawConfirmReplace === false && rawReplace === true) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'saveToProject',
          id,
          version,
          path: normalizeProjectFile(trimmedPath),
          sync: rawSync === true,
          replace: rawReplace === true,
        }
      }
      case 'stopSync': {
        checkAllowedKeys(data, STOP_SYNC_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const rawVersion = ownField(data, 'version')
        const version = rawVersion === undefined ? undefined : parseVersionParam(rawVersion)
        const rawProjectFile = ownField(data, 'projectFile')
        let projectFile: string | undefined
        if (rawProjectFile !== undefined) {
          if (typeof rawProjectFile !== 'string' || hasControlChars(rawProjectFile)) {
            throw new PreviewError('invalid_path')
          }
          const trimmed = rawProjectFile.trim()
          if (projectFileProblem(trimmed) !== null) {
            throw new PreviewError('invalid_path')
          }
          projectFile = normalizeProjectFile(trimmed)
        }
        const rawConfirm = ownField(data, 'confirm')
        if (rawConfirm !== undefined && typeof rawConfirm !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawConfirm === false) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'stopSync',
          id,
          ...(version !== undefined ? { version } : {}),
          ...(projectFile !== undefined ? { projectFile } : {}),
        }
      }
      case 'officeSummary': {
        checkAllowedKeys(data, OFFICE_SUMMARY_KEYS)
        const rawProject = ownField(data, 'projectPath')
        if (
          typeof rawProject !== 'string' ||
          rawProject.length === 0 ||
          rawProject.length > MAX_PROJECT_CHARS ||
          hasControlChars(rawProject)
        ) {
          throw new PreviewError('invalid_path')
        }
        const path = parseOfficeFilePath(ownField(data, 'path'))
        return { action: 'officeSummary', projectPath: rawProject, path }
      }
      case 'openOfficeFile': {
        checkAllowedKeys(data, OPEN_OFFICE_KEYS)
        const rawProject = ownField(data, 'projectPath')
        if (
          typeof rawProject !== 'string' ||
          rawProject.length === 0 ||
          rawProject.length > MAX_PROJECT_CHARS ||
          hasControlChars(rawProject)
        ) {
          throw new PreviewError('invalid_path')
        }
        const path = parseOfficeFilePath(ownField(data, 'path'))
        const sync = ownField(data, 'sync')
        if (typeof sync !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'openOfficeFile', projectPath: rawProject, path, sync }
      }
      case 'saveBack': {
        checkAllowedKeys(data, SAVE_BACK_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const rawSync = ownField(data, 'sync')
        const rawAsk = ownField(data, 'ask')
        const rawReplace = ownField(data, 'replace')
        if (rawSync !== undefined && typeof rawSync !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawAsk !== undefined && typeof rawAsk !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (rawReplace !== undefined && typeof rawReplace !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'saveBack',
          id,
          version,
          ...(rawSync !== undefined ? { sync: rawSync } : {}),
          ...(rawAsk !== undefined ? { ask: rawAsk } : {}),
          ...(rawReplace !== undefined ? { replace: rawReplace } : {}),
        }
      }
      case 'inspectHtml': {
        checkAllowedKeys(data, INSPECT_HTML_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const path = parseSafeHtmlPath(ownField(data, 'path'))
        return { action: 'inspectHtml', id, version, path }
      }
      case 'setParams': {
        checkAllowedKeys(data, SET_PARAMS_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const baseVersion = parseVersionParam(ownField(data, 'baseVersion'))
        const path = parseSafeHtmlPath(ownField(data, 'path'))
        const values = parseSetParamsValues(ownField(data, 'values'))
        return { action: 'setParams', id, baseVersion, path, values }
      }
      case 'editElement': {
        checkAllowedKeys(data, EDIT_ELEMENT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const baseVersion = parseVersionParam(ownField(data, 'baseVersion'))
        const path = parseSafeHtmlPath(ownField(data, 'path'))
        const rawOffset = ownField(data, 'offset')
        if (
          typeof rawOffset !== 'number' ||
          !Number.isSafeInteger(rawOffset) ||
          rawOffset < 0 ||
          rawOffset > MAX_OFFSET
        ) {
          throw new PreviewError('invalid_request')
        }
        const { style, text } = parseEditElementChange(
          ownField(data, 'style'),
          ownField(data, 'text'),
        )
        return { action: 'editElement', id, baseVersion, path, offset: rawOffset, style, text }
      }
      case 'canvasOps': {
        checkAllowedKeys(data, CANVAS_OPS_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        let ops: CanvasOp[]
        try {
          ops = parseCanvasOps(ownField(data, 'ops'))
        } catch (error) {
          if (error instanceof CanvasError) {
            throw new PreviewError(error.code === 'too_large' ? 'text_too_long' : 'invalid_request')
          }
          throw new PreviewError('invalid_request')
        }
        if (ops.length === 0) throw new PreviewError('invalid_request')
        const rawClient = ownField(data, 'client')
        if (
          typeof rawClient !== 'string' ||
          rawClient.length === 0 ||
          rawClient.length > MAX_ID_CHARS ||
          hasControlChars(rawClient)
        ) {
          throw new PreviewError('invalid_request')
        }
        const rawClientSeq = ownField(data, 'clientSeq')
        if (
          typeof rawClientSeq !== 'number' ||
          !Number.isSafeInteger(rawClientSeq) ||
          rawClientSeq < 0
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'canvasOps', id, ops, client: rawClient, clientSeq: rawClientSeq }
      }
      case 'canvasConvert':
        checkAllowedKeys(data, CANVAS_CONVERT_KEYS)
        return { action: 'canvasConvert', id: parseArtifactId(ownField(data, 'id')) }
      case 'runtime': {
        checkAllowedKeys(data, RUNTIME_KEYS)
        const artifactId = parseArtifactId(ownField(data, 'artifactId'))
        const message = ownField(data, 'message')
        if (!parseRuntimeMessage(message)) {
          throw new PreviewError('invalid_request')
        }
        const rawStream = ownField(data, 'stream')
        if (
          rawStream !== undefined &&
          (typeof rawStream !== 'string' ||
            rawStream.length === 0 ||
            rawStream.length > MAX_ID_CHARS ||
            hasControlChars(rawStream))
        ) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'runtime',
          artifactId,
          message,
          ...(rawStream !== undefined ? { stream: rawStream } : {}),
        }
      }
      case 'writeContent': {
        checkAllowedKeys(data, WRITE_CONTENT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const baseVersion = parseVersionParam(ownField(data, 'baseVersion'))
        const rawText = ownField(data, 'text')
        if (
          typeof rawText !== 'string' ||
          rawText.length > MAX_WRITE_TEXT_CHARS ||
          hasDisallowedMultilineChars(rawText)
        ) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'writeContent', id, baseVersion, text: rawText }
      }
      case 'consent': {
        checkAllowedKeys(data, CONSENT_KEYS)
        const rawReqId = ownField(data, 'requestId')
        if (
          typeof rawReqId !== 'string' ||
          rawReqId.length === 0 ||
          rawReqId.length > MAX_ID_CHARS ||
          hasControlChars(rawReqId)
        ) {
          throw new PreviewError('invalid_request')
        }
        const allow = ownField(data, 'allow')
        if (typeof allow !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'consent', requestId: rawReqId, allow }
      }
      case 'consents':
        checkAllowedKeys(data, CONSENTS_KEYS)
        return { action: 'consents' }
      case 'revokeConsent':
        checkAllowedKeys(data, REVOKE_CONSENT_KEYS)
        return { action: 'revokeConsent', id: parseArtifactId(ownField(data, 'id')) }
      case 'export': {
        checkAllowedKeys(data, EXPORT_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const format = parseHostExportFormat(ownField(data, 'format'))
        const sheet = parseExportSheet(ownField(data, 'sheet'), format)
        return { action: 'export', id, version, format, sheet }
      }
      case 'image': {
        checkAllowedKeys(data, IMAGE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const path = parseSafeImagePath(ownField(data, 'path'))
        return { action: 'image', id, version, path }
      }
      case 'openFrame': {
        checkAllowedKeys(data, OPEN_FRAME_KEYS)
        const inline = ownField(data, 'inline')
        if (inline !== undefined && typeof inline !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const id = parseArtifactId(ownField(data, 'id'))
        const rawVersion = ownField(data, 'version')
        const version = rawVersion === undefined ? undefined : parseVersionParam(rawVersion)
        const rawPath = ownField(data, 'path')
        let path: string | undefined
        if (rawPath !== undefined && rawPath !== null) {
          if (typeof rawPath !== 'string' || artifactPathProblem(rawPath) !== null) {
            throw new PreviewError('invalid_path')
          }
          path = rawPath
        }
        const rawTheme = ownField(data, 'theme')
        if (rawTheme !== 'light' && rawTheme !== 'dark') {
          throw new PreviewError('invalid_request')
        }
        const rawLocale = ownField(data, 'locale')
        if (rawLocale !== 'zh' && rawLocale !== 'en') {
          throw new PreviewError('invalid_request')
        }
        const rawLegacy = ownField(data, 'legacyPage')
        let legacyPage: { group: number; index: number } | null | undefined
        if (rawLegacy !== undefined && rawLegacy !== null) {
          if (
            !isRecord(rawLegacy) ||
            typeof rawLegacy.group !== 'number' ||
            typeof rawLegacy.index !== 'number' ||
            !Number.isInteger(rawLegacy.group) ||
            !Number.isInteger(rawLegacy.index) ||
            rawLegacy.group < 0 ||
            rawLegacy.index < 1
          ) {
            throw new PreviewError('invalid_request')
          }
          legacyPage = { group: rawLegacy.group, index: rawLegacy.index }
        }
        return {
          action: 'openFrame',
          id,
          ...(inline !== undefined ? { inline } : {}),
          version,
          path,
          theme: rawTheme,
          locale: rawLocale,
          legacyPage,
        }
      }
      case 'readFile': {
        checkAllowedKeys(data, READ_FILE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const version = parseVersionParam(ownField(data, 'version'))
        const rawPath = ownField(data, 'path')
        if (typeof rawPath !== 'string' || artifactPathProblem(rawPath) !== null) {
          throw new PreviewError('invalid_path')
        }
        return { action: 'readFile', id, version, path: rawPath }
      }
      case 'import': {
        checkAllowedKeys(data, IMPORT_KEYS)
        const rawPath = ownField(data, 'path')
        if (
          typeof rawPath !== 'string' ||
          !rawPath.trim() ||
          rawPath.length > 4_096 ||
          hasControlChars(rawPath)
        ) {
          throw new PreviewError('invalid_path')
        }
        const trimmedPath = rawPath.trim()
        const isAbs =
          trimmedPath.startsWith('/') ||
          /^[a-zA-Z]:[\\/]/.test(trimmedPath) ||
          trimmedPath.startsWith('\\\\')
        if (!isAbs || trimmedPath.split(/[\\/]/).some((seg) => seg === '..')) {
          throw new PreviewError('invalid_path')
        }
        const rawProject = ownField(data, 'project')
        let project: string | null = null
        if (rawProject !== undefined && rawProject !== null) {
          if (
            typeof rawProject !== 'string' ||
            !rawProject.trim() ||
            rawProject.length > MAX_PROJECT_CHARS ||
            hasControlChars(rawProject)
          ) {
            throw new PreviewError('invalid_request')
          }
          project = this.ctx.project(rawProject)
        }
        return { action: 'import', path: trimmedPath, project }
      }
      case 'prepareCapture': {
        checkAllowedKeys(data, PREPARE_CAPTURE_KEYS)
        const id = parseArtifactId(ownField(data, 'id'))
        const thread = ownField(data, 'thread')
        if (thread !== undefined && typeof thread !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const rawVersion = ownField(data, 'version')
        const version = rawVersion === undefined ? undefined : parseVersionParam(rawVersion)
        const rawPath = ownField(data, 'path')
        let path: string | undefined
        if (rawPath !== undefined && rawPath !== null) {
          if (typeof rawPath !== 'string' || artifactPathProblem(rawPath) !== null) {
            throw new PreviewError('invalid_path')
          }
          path = rawPath
        }
        const rawTheme = ownField(data, 'theme')
        if (rawTheme !== 'light' && rawTheme !== 'dark') {
          throw new PreviewError('invalid_request')
        }
        const rawLocale = ownField(data, 'locale')
        if (rawLocale !== 'zh' && rawLocale !== 'en') {
          throw new PreviewError('invalid_request')
        }
        const parseOptDim = (value: unknown, max: number): number | undefined => {
          if (value === undefined || value === null) return undefined
          if (typeof value !== 'number' || !Number.isFinite(value) || value < 1) {
            throw new PreviewError('invalid_request')
          }
          return Math.max(CAPTURE_MIN_DIM, Math.min(max, Math.round(value)))
        }
        const width = parseOptDim(ownField(data, 'width'), CAPTURE_MAX_WIDTH)
        const height = parseOptDim(ownField(data, 'height'), CAPTURE_MAX_HEIGHT)
        const rawLegacy = ownField(data, 'legacyPage')
        let legacyPage: { group: number; index: number } | null | undefined
        if (rawLegacy !== undefined && rawLegacy !== null) {
          if (
            !isRecord(rawLegacy) ||
            typeof rawLegacy.group !== 'number' ||
            typeof rawLegacy.index !== 'number' ||
            !Number.isInteger(rawLegacy.group) ||
            !Number.isInteger(rawLegacy.index) ||
            rawLegacy.group < 0 ||
            rawLegacy.index < 1
          ) {
            throw new PreviewError('invalid_request')
          }
          legacyPage = { group: rawLegacy.group, index: rawLegacy.index }
        }
        return {
          action: 'prepareCapture',
          id,
          thread: thread === true,
          version,
          path,
          theme: rawTheme,
          locale: rawLocale,
          width,
          height,
          legacyPage,
        }
      }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private projectSummary(raw: ArtifactSummary): WireArtifactSummary | null {
    if (!isRecord(raw) || typeof raw.id !== 'string' || !ARTIFACT_ID.test(raw.id)) {
      return null
    }
    const kind = classifyKind(raw)
    const scratch = raw.scratch === true
    let project: string | null = null
    let projectName: string | null = null
    if (
      !scratch &&
      typeof raw.project === 'string' &&
      raw.project.length > 0 &&
      raw.project.length <= MAX_PROJECT_CHARS &&
      !hasControlChars(raw.project)
    ) {
      project = raw.project
      projectName = folderBasename(raw.project)
    }
    const projectFile =
      !scratch &&
      typeof raw.projectFile === 'string' &&
      !hasControlChars(raw.projectFile) &&
      projectFileProblem(raw.projectFile) === null
        ? normalizeProjectFile(raw.projectFile)
        : null
    const officeFile = !scratch ? sanitizeOfficeFile(raw.officeFile) : null
    const rawSessionId =
      typeof raw.sessionId === 'string' &&
      raw.sessionId !== NO_SESSION &&
      raw.sessionId.length <= 256 &&
      !hasControlChars(raw.sessionId)
        ? raw.sessionId
        : null
    const sessionMeta = rawSessionId ? this.ctx.sessionDirectory?.get(rawSessionId) : undefined
    const sessionTitle = sessionMeta?.title ? sanitizeLine(sessionMeta.title, 160) || null : null
    const agentId = sessionMeta ? safeAgentId(sessionMeta.agentId) : null
    const version = posInt(raw.version)
    const deletedAt = optTimestamp(raw.deletedAt)
    const editing = Array.isArray(raw.editing) && raw.editing.length > 0
    const seen = raw.seen === undefined ? undefined : optTimestamp(raw.seen)
    const unseen =
      seen !== undefined && deletedAt === null && !editing && (seen === null || seen < version)

    return {
      id: raw.id,
      title: sanitizeLine(raw.title, ARTIFACT_TITLE_CHARS) || 'Untitled artifact',
      kind,
      project,
      projectName,
      projectFile,
      officeFile,
      scratch,
      sessionId: rawSessionId,
      sessionTitle,
      agentId,
      version,
      pages: nonNegInt(raw.pages),
      canvas: raw.canvas === true,
      files: nonNegInt(raw.files),
      size: nonNegInt(raw.size),
      createdAt: nonNegInt(raw.createdAt),
      updatedAt: nonNegInt(raw.updatedAt),
      deletedAt,
      unseen,
      seen: seen ?? null,
      editing,
      supported: isSupportedKind(kind),
    }
  }

  private async fetchHiddenIds(): Promise<string[]> {
    try {
      const raw: unknown = await this.ctx.port.request('artifacts.hidden', undefined)
      if (!Array.isArray(raw)) return []
      const out: string[] = []
      const seen = new Set<string>()
      for (const entry of raw.slice(0, MAX_HIDDEN_IDS)) {
        if (typeof entry !== 'string' || !ARTIFACT_ID.test(entry) || seen.has(entry)) continue
        seen.add(entry)
        out.push(entry)
      }
      return out
    } catch {
      return []
    }
  }

  private async fetchLists(): Promise<{
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    let rawActive: unknown
    let rawDeleted: unknown
    let hiddenIds: string[]
    try {
      ;[rawActive, rawDeleted, hiddenIds] = await Promise.all([
        this.ctx.port.request('artifacts.list', { deleted: false }),
        this.ctx.port.request('artifacts.list', { deleted: true }),
        this.fetchHiddenIds(),
      ])
    } catch (error) {
      throw classifyHostError(error)
    }

    if (!Array.isArray(rawActive) || !Array.isArray(rawDeleted)) {
      throw new PreviewError('request_failed')
    }

    const itemsTruncated = rawActive.length > MAX_ARTIFACTS
    const deletedTruncated = rawDeleted.length > MAX_ARTIFACTS
    const items: WireArtifactSummary[] = []
    const deleted: WireArtifactSummary[] = []
    const nextActive = new Map<string, WireArtifactSummary>()
    const nextDeleted = new Map<string, WireArtifactSummary>()

    for (const raw of rawActive.slice(0, MAX_ARTIFACTS)) {
      const projected = this.projectSummary(raw as ArtifactSummary)
      if (!projected || projected.deletedAt !== null || nextActive.has(projected.id)) continue
      nextActive.set(projected.id, projected)
      items.push(projected)
    }
    for (const raw of rawDeleted.slice(0, MAX_ARTIFACTS)) {
      const projected = this.projectSummary(raw as ArtifactSummary)
      if (!projected || projected.deletedAt === null || nextDeleted.has(projected.id)) continue
      nextDeleted.set(projected.id, projected)
      deleted.push(projected)
    }

    this.knownActive.clear()
    for (const [id, item] of nextActive) this.knownActive.set(id, item)
    this.knownDeleted.clear()
    for (const [id, item] of nextDeleted) this.knownDeleted.set(id, item)
    this.listed = true
    return {
      items,
      deleted,
      hiddenIds,
      hiddenCount: hiddenIds.length,
      itemsTruncated,
      deletedTruncated,
    }
  }

  private async resolveOwned(
    id: string,
    scope: 'any' | 'active' | 'deleted',
  ): Promise<WireArtifactSummary> {
    if (!this.listed) {
      await this.fetchLists()
    }
    const active = this.knownActive.get(id)
    const deleted = this.knownDeleted.get(id)
    if (scope === 'active') {
      if (active) return active
      if (deleted) throw new PreviewError('conflict')
      throw new PreviewError('not_found')
    }
    if (scope === 'deleted') {
      if (deleted) return deleted
      if (active) throw new PreviewError('conflict')
      throw new PreviewError('not_found')
    }
    const found = active ?? deleted
    if (!found) throw new PreviewError('not_found')
    return found
  }

  private isAuthorizedProject(projectPath: string | null): boolean {
    if (!projectPath) return false
    try {
      return this.ctx.project(projectPath) === projectPath
    } catch {
      return false
    }
  }

  private async readSafeContent(
    id: string,
    read: ArtifactContent,
    summary: WireArtifactSummary,
    isLatest: boolean,
  ): Promise<WireArtifactContent> {
    const files = Array.isArray(read.files) ? read.files : []
    const typeName = read.type?.name
    if (typeName !== undefined && !isArtifactTypeName(typeName)) {
      return {
        kind: 'unsupported',
        artifactKind: 'unknown',
        reason: 'unsupported_type',
      }
    }

    if (typeName === 'document') {
      const entryName = CONTENT_ENTRIES.document
      const entry = files.find((f) => f.path === entryName)
      const imageCount = files.filter((f) => isImagePath(f.path)).length
      if (!entry) return { kind: 'empty', reason: 'missing_entry' }
      if (nonNegInt(entry.size) > MAX_DOCUMENT_BYTES) {
        return { kind: 'tooLarge', size: nonNegInt(entry.size), maxBytes: MAX_DOCUMENT_BYTES }
      }
      const file = await this.ctx.port.request('artifacts.file', {
        id,
        version: read.version,
        path: entryName,
      })
      if (file.bytes.byteLength > MAX_DOCUMENT_BYTES) {
        return { kind: 'tooLarge', size: file.bytes.byteLength, maxBytes: MAX_DOCUMENT_BYTES }
      }
      const { text, truncated } = sanitizeMultiline(decodeUtf8(file.bytes), MAX_PREVIEW_CHARS)
      const anchors = extractDocumentAnchors(text)
      const images = extractDocumentImages(text, files)
      const canSave = !summary.scratch && this.isAuthorizedProject(summary.project)
      const suggestedSavePath = canSave
        ? (summary.projectFile ??
          documentFileName(sanitizeLine(read.title, ARTIFACT_TITLE_CHARS) || summary.title))
        : null
      return {
        kind: 'document',
        markdown: text,
        truncated,
        imageCount,
        images,
        anchors,
        suggestedSavePath,
      }
    }

    if (typeName === 'slides') {
      const entryName = CONTENT_ENTRIES.slides
      const entry = files.find((f) => f.path === entryName)
      if (!entry) return { kind: 'empty', reason: 'missing_entry' }
      if (nonNegInt(entry.size) > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: nonNegInt(entry.size), maxBytes: MAX_STRUCTURED_BYTES }
      }
      const file = await this.ctx.port.request('artifacts.file', {
        id,
        version: read.version,
        path: entryName,
      })
      if (file.bytes.byteLength > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: file.bytes.byteLength, maxBytes: MAX_STRUCTURED_BYTES }
      }
      return extractSlidesContent(decodeUtf8(file.bytes), files)
    }

    if (typeName === 'sheet' || typeName === 'diagram') {
      const entryName = CONTENT_ENTRIES[typeName]
      const entry = files.find((f) => f.path === entryName)
      if (!entry) return { kind: 'empty', reason: 'missing_entry' }
      if (nonNegInt(entry.size) > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: nonNegInt(entry.size), maxBytes: MAX_STRUCTURED_BYTES }
      }
      const file = await this.ctx.port.request('artifacts.file', {
        id,
        version: read.version,
        path: entryName,
      })
      if (file.bytes.byteLength > MAX_STRUCTURED_BYTES) {
        return { kind: 'tooLarge', size: file.bytes.byteLength, maxBytes: MAX_STRUCTURED_BYTES }
      }
      if (typeName === 'diagram') {
        return diagramPreview(decodeUtf8(file.bytes), MAX_STRUCTURED_BYTES, MAX_PREVIEW_CHARS)
      }
      return extractSheetContent(decodeUtf8(file.bytes))
    }

    // Never execute or transfer untrusted HTML/scripts for canvas or web artifacts.
    const canvasFile = files.find((f) => f.path === CANVAS_FILE)
    const isCanvas = summary.kind === 'canvas' || summary.canvas || canvasFile !== undefined
    if (isCanvas) {
      return readCanvasOverview(this.ctx.port, id, read, isLatest, MAX_STRUCTURED_BYTES)
    }

    return extractWebOverview(read)
  }

  private async readArtifact(
    id: string,
    version: number | undefined,
    markSeen: boolean,
  ): Promise<{ action: 'read'; detail: WireArtifactDetail }> {
    const summary = await this.resolveOwned(id, 'any')
    let read: ArtifactContent
    let rawVersions: unknown
    try {
      ;[read, rawVersions] = await Promise.all([
        this.ctx.port.request('artifacts.read', version === undefined ? { id } : { id, version }),
        this.ctx.port.request('artifacts.versions', { id }),
      ])
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!isRecord(read) || !Array.isArray(read.files) || !Array.isArray(rawVersions)) {
      throw new PreviewError('request_failed')
    }

    const shownVersion = posInt(read.version)
    const versionsTruncated = rawVersions.length > MAX_VERSIONS
    const versions = rawVersions
      .slice(0, MAX_VERSIONS)
      .map((entry) => sanitizeVersionSummary(entry as VersionSummary))
    const filesTruncated = read.files.length > MAX_FILES
    const files = read.files
      .slice(0, MAX_FILES)
      .map(sanitizeFileInfo)
      .filter((item): item is WireArtifactFile => item !== null)
    const latestVersion = Math.max(
      summary.version,
      shownVersion,
      versions[0]?.version ?? shownVersion,
    )
    const isLatest = version === undefined || shownVersion >= latestVersion

    const prevVersion = versions.find((v) => v.version < shownVersion)?.version ?? null
    const compareFrom = shownVersion < latestVersion ? shownVersion : prevVersion
    const compareTo = shownVersion < latestVersion ? latestVersion : shownVersion

    const changesPromise =
      compareFrom !== null && compareFrom < compareTo
        ? readVersionChanges(this.ctx.port, id, compareFrom, compareTo)
        : Promise.resolve({ changes: null, error: null })
    const positionPromise: Promise<ArtifactPosition | null> =
      summary.deletedAt === null
        ? this.ctx.port
            .request('artifacts.position', { id })
            .then((raw) => (raw ? parseArtifactPosition(raw) : null))
            .catch(() => null)
        : Promise.resolve(null)

    let content: WireArtifactContent
    try {
      content = await this.readSafeContent(id, read, summary, isLatest)
    } catch (error) {
      throw classifyHostError(error)
    }

    let comments: WireCommentThread[] | null = null
    let commentsTruncated = false
    let commentsError: SafeErrorCode | null = null
    try {
      const rawThreads: unknown = await this.ctx.port.request('artifacts.comments', { id })
      if (!Array.isArray(rawThreads)) {
        commentsError = 'request_failed'
      } else {
        commentsTruncated = rawThreads.length > MAX_THREADS
        comments = rawThreads
          .slice(0, MAX_THREADS)
          .map((item) => sanitizeThread(item as CommentThread))
          .filter((item): item is WireCommentThread => item !== null)
      }
    } catch (error) {
      commentsError = classifyHostError(error).code
    }

    const [changesResult, position] = await Promise.all([changesPromise, positionPromise])

    let updatedSummary = summary
    if (markSeen && summary.deletedAt === null && shownVersion >= summary.version) {
      try {
        const res = await this.ctx.port.request('artifacts.seen', { id, version: shownVersion })
        const seen = optTimestamp(res?.seen) ?? shownVersion
        updatedSummary = {
          ...summary,
          seen,
          unseen: seen < summary.version,
        }
        this.knownActive.set(id, updatedSummary)
      } catch {
        // Marking seen is non-fatal for reading.
      }
    }

    return {
      action: 'read',
      detail: {
        summary: { ...updatedSummary, version: latestVersion },
        version: shownVersion,
        latestVersion,
        title: sanitizeLine(read.title, ARTIFACT_TITLE_CHARS) || updatedSummary.title,
        files,
        filesTruncated,
        content,
        versions,
        versionsTruncated,
        changes: changesResult.changes,
        changesError: changesResult.error,
        comments,
        commentsTruncated,
        commentsError,
        position,
      },
    }
  }

  private async restoreHistoricalVersion(
    id: string,
    version: number,
    baseVersion: number,
  ): Promise<{
    action: 'restoreVersion'
    id: string
    version: number
    detail: WireArtifactDetail
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    // Always refresh before restoring so version drift or deletion is caught before writing.
    await this.fetchLists()
    const current = this.knownActive.get(id)
    if (!current) {
      throw new PreviewError(this.knownDeleted.has(id) ? 'conflict' : 'not_found')
    }
    if (current.version !== baseVersion || version >= current.version) {
      throw new PreviewError('conflict')
    }

    let rawVersions: unknown
    try {
      rawVersions = await this.ctx.port.request('artifacts.versions', { id })
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!Array.isArray(rawVersions)) {
      throw new PreviewError('request_failed')
    }
    const latestFromHost = rawVersions.reduce<number>(
      (max, entry) => Math.max(max, posInt((entry as VersionSummary)?.version)),
      0,
    )
    if (latestFromHost !== baseVersion) {
      throw new PreviewError('conflict')
    }
    const targetExists = rawVersions.some((entry) => (entry as VersionSummary)?.version === version)
    if (!targetExists) {
      throw new PreviewError('not_found')
    }

    let restored: { version: number }
    try {
      restored = await this.ctx.port.request('artifacts.restoreVersion', {
        id,
        version,
        baseVersion,
      })
    } catch (error) {
      throw classifyHostError(error)
    }
    const nextVersion = posInt(restored?.version)
    const lists = await this.fetchLists()
    const read = await this.readArtifact(id, nextVersion, true)
    return {
      action: 'restoreVersion',
      id,
      version: nextVersion,
      detail: read.detail,
      ...lists,
    }
  }

  private buildCommentAnchor(
    summary: WireArtifactSummary,
    input: ParsedCommentAnchorInput | null,
  ): CommentAnchor {
    const anchorPath =
      summary.kind === 'document'
        ? DOCUMENT_ENTRY
        : (summary.kind === 'canvas' || summary.kind === 'web') && input?.pageFile
          ? input.pageFile
          : ARTIFACT_ENTRY
    const supportsOffset =
      summary.kind === 'document' || summary.kind === 'web' || summary.kind === 'canvas'
    return {
      version: summary.version,
      path: anchorPath,
      page: input?.pageNumber != null ? { number: input.pageNumber, name: input.pageName } : null,
      offset: supportsOffset ? (input?.offset ?? null) : null,
      tag: supportsOffset ? (input?.tag ?? null) : null,
      text: input?.text ?? '',
      missing: false,
    }
  }

  private async createCommentThread(
    id: string,
    body: string,
    input: ParsedCommentAnchorInput | null,
  ): Promise<{ action: 'comment'; id: string; thread: WireCommentThread }> {
    const summary = await this.resolveOwned(id, 'active')
    const anchor = this.buildCommentAnchor(summary, input)
    try {
      const raw = await this.ctx.port.request('artifacts.comment', { id, anchor, body })
      const thread = sanitizeThread(raw)
      if (!thread) throw new PreviewError('request_failed')
      return { action: 'comment', id, thread }
    } catch (error) {
      throw classifyHostError(error)
    }
  }

  private async repinCommentThread(
    id: string,
    threadId: string,
    input: ParsedCommentAnchorInput,
  ): Promise<{ action: 'repin'; id: string; thread: WireCommentThread }> {
    const summary = await this.resolveOwned(id, 'active')
    const anchor = this.buildCommentAnchor(summary, input)
    try {
      const raw = await this.ctx.port.request('artifacts.repin', { id, threadId, anchor })
      const thread = sanitizeThread(raw)
      if (!thread) throw new PreviewError('request_failed')
      return { action: 'repin', id, thread }
    } catch (error) {
      throw classifyHostError(error)
    }
  }

  private async readSafeImage(
    id: string,
    version: number,
    filePath: string,
  ): Promise<WireImageResult> {
    await this.resolveOwned(id, 'any')
    let read: unknown
    try {
      read = await this.ctx.port.request('artifacts.read', { id, version })
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!isRecord(read) || read.version !== version || !Array.isArray(read.files)) {
      throw new PreviewError('conflict')
    }
    const entry = read.files.find((f) => isRecord(f) && f.path === filePath) as
      Record<string, unknown> | undefined
    if (!entry) {
      throw new PreviewError('not_found')
    }
    const declaredSize = nonNegInt(entry.size)
    if (declaredSize > MAX_IMAGE_BYTES) {
      return {
        action: 'image',
        status: 'too_large',
        id,
        version,
        path: filePath,
        size: declaredSize,
        maxBytes: MAX_IMAGE_BYTES,
      }
    }
    let rawFile: unknown
    try {
      rawFile = await this.ctx.port.request('artifacts.file', { id, version, path: filePath })
    } catch (error) {
      throw classifyHostError(error)
    }
    const bytes = isRecord(rawFile) ? toUint8Array(rawFile.bytes) : null
    if (!bytes) {
      throw new PreviewError('request_failed')
    }
    if (bytes.byteLength > MAX_IMAGE_BYTES) {
      return {
        action: 'image',
        status: 'too_large',
        id,
        version,
        path: filePath,
        size: bytes.byteLength,
        maxBytes: MAX_IMAGE_BYTES,
      }
    }
    const mimeType = detectSafeImageMime(bytes)
    if (!mimeType) {
      return {
        action: 'image',
        status: 'unsupported',
        id,
        version,
        path: filePath,
        size: bytes.byteLength,
      }
    }
    const buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    const inspected = inspectImageBytes(mimeType, buf)
    if (inspected.kind === 'too-large') {
      return {
        action: 'image',
        status: 'too_large',
        id,
        version,
        path: filePath,
        size: buf.length,
        maxBytes: MAX_IMAGE_BYTES,
        width: inspected.width,
        height: inspected.height,
      }
    }
    if (inspected.kind === 'animated') {
      return {
        action: 'image',
        status: 'animated',
        id,
        version,
        path: filePath,
        size: buf.length,
        ...(inspected.width !== undefined && inspected.height !== undefined
          ? { width: inspected.width, height: inspected.height }
          : {}),
      }
    }
    if (inspected.kind !== 'ok') {
      return {
        action: 'image',
        status: 'unsupported',
        id,
        version,
        path: filePath,
        size: buf.length,
      }
    }
    return {
      action: 'image',
      status: 'ready',
      id,
      version,
      path: filePath,
      mimeType,
      size: buf.length,
      width: inspected.width,
      height: inspected.height,
      base64: buf.toString('base64'),
    }
  }

  private async saveDocumentToProject(
    id: string,
    version: number,
    filePath: string,
    sync: boolean,
    replace: boolean,
  ): Promise<{
    action: 'saveToProject'
    id: string
    version: number
    path: string
    sync: boolean
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    const summary = await this.resolveOwned(id, 'active')
    if (summary.kind !== 'document' || summary.scratch || !summary.project) {
      throw new PreviewError('operation_restricted')
    }
    try {
      this.ctx.project(summary.project)
    } catch (error) {
      throw classifyHostError(error, 'project_unavailable')
    }
    try {
      const result: unknown = await this.ctx.port.request('artifacts.saveToProject', {
        id,
        version,
        path: filePath,
        sync,
        replace,
      })
      if (
        !isRecord(result) ||
        typeof result.path !== 'string' ||
        hasControlChars(result.path) ||
        projectFileProblem(result.path) !== null
      ) {
        throw new PreviewError('request_failed')
      }
      const savedPath = normalizeProjectFile(result.path)
      if (savedPath !== filePath) {
        throw new PreviewError('request_failed')
      }
      const lists = await this.fetchLists()
      return { action: 'saveToProject', id, version, path: savedPath, sync, ...lists }
    } catch (error) {
      throw classifyHostError(error)
    }
  }

  private async stopArtifactSync(
    id: string,
    expectedVersion?: number,
    expectedProjectFile?: string,
  ): Promise<{
    action: 'stopSync'
    id: string
    version: number
    stoppedPath: string
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    // Re-read fresh host state before mutating so stale version, editing, or changed binding aborts.
    await this.fetchLists()
    const fresh = await this.resolveOwned(id, 'active')
    if (fresh.scratch || !fresh.project) {
      throw new PreviewError('operation_restricted')
    }
    const isDocumentSync = fresh.kind === 'document' && fresh.projectFile !== null
    const isOfficeSync = fresh.officeFile !== null && fresh.officeFile.sync
    if (fresh.kind !== 'document' && fresh.kind !== 'slides' && fresh.kind !== 'sheet') {
      throw new PreviewError('operation_restricted')
    }
    if (expectedProjectFile !== undefined && fresh.kind !== 'document') {
      throw new PreviewError('operation_restricted')
    }
    try {
      this.ctx.project(fresh.project)
    } catch (error) {
      throw classifyHostError(error, 'project_unavailable')
    }
    if (fresh.editing) {
      throw new PreviewError('conflict')
    }
    if (expectedVersion !== undefined && fresh.version !== expectedVersion) {
      throw new PreviewError('conflict')
    }
    const stoppedPath = isDocumentSync
      ? fresh.projectFile!
      : isOfficeSync
        ? fresh.officeFile!.path
        : null
    if (stoppedPath === null) {
      throw new PreviewError('conflict')
    }
    if (expectedProjectFile !== undefined && fresh.projectFile !== expectedProjectFile) {
      throw new PreviewError('conflict')
    }
    try {
      await this.ctx.port.request('artifacts.stopSync', { id })
    } catch (error) {
      throw classifyHostError(error)
    }
    const lists = await this.fetchLists()
    const after = this.knownActive.get(id)
    if (
      !after ||
      (isDocumentSync && after.projectFile !== null) ||
      (isOfficeSync && after.officeFile?.sync === true)
    ) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'stopSync',
      id,
      version: after.version,
      stoppedPath,
      ...lists,
    }
  }

  private async readOfficeSummary(
    projectPath: string,
    filePath: string,
  ): Promise<{
    action: 'officeSummary'
    projectPath: string
    path: string
    summary: WireOfficeSummary
  }> {
    let authorized: string
    try {
      authorized = this.ctx.project(projectPath)
    } catch (error) {
      throw classifyHostError(error, 'project_unavailable')
    }
    try {
      const raw: unknown = await this.ctx.port.request('artifacts.officeSummary', {
        projectPath: authorized,
        path: filePath,
      })
      const summary = sanitizeOfficeSummary(raw)
      if (!summary) throw new PreviewError('request_failed')
      return { action: 'officeSummary', projectPath: authorized, path: filePath, summary }
    } catch (error) {
      throw classifyHostError(error)
    }
  }

  private async openProjectOfficeFile(
    projectPath: string,
    filePath: string,
    sync: boolean,
  ): Promise<{
    action: 'openOfficeFile'
    id: string
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    let authorized: string
    try {
      authorized = this.ctx.project(projectPath)
    } catch (error) {
      throw classifyHostError(error, 'project_unavailable')
    }
    let opened: unknown
    try {
      opened = await this.ctx.port.request('artifacts.openOfficeFile', {
        projectPath: authorized,
        path: filePath,
        sync,
      })
    } catch (error) {
      throw classifyHostError(error)
    }
    const id =
      isRecord(opened) && typeof opened.id === 'string' && ARTIFACT_ID.test(opened.id)
        ? opened.id
        : null
    if (!id) throw new PreviewError('request_failed')
    const lists = await this.fetchLists()
    return { action: 'openOfficeFile', id, ...lists }
  }

  private async saveArtifactBack(
    id: string,
    version: number,
    options: { sync?: boolean; ask?: boolean; replace?: boolean },
  ): Promise<{
    action: 'saveBack'
    id: string
    version: number
    path: string
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    const summary = await this.resolveOwned(id, 'active')
    if (summary.scratch || !summary.project || !summary.officeFile) {
      throw new PreviewError('operation_restricted')
    }
    try {
      this.ctx.project(summary.project)
    } catch (error) {
      throw classifyHostError(error, 'project_unavailable')
    }
    try {
      const result: unknown = await this.ctx.port.request('artifacts.saveBack', {
        id,
        version,
        ...(options.sync !== undefined ? { sync: options.sync } : {}),
        ...(options.ask !== undefined ? { ask: options.ask } : {}),
        ...(options.replace !== undefined ? { replace: options.replace } : {}),
      })
      if (!isRecord(result) || typeof result.path !== 'string' || hasControlChars(result.path)) {
        throw new PreviewError('request_failed')
      }
      const savedPath = parseOfficeFilePath(result.path)
      const lists = await this.fetchLists()
      return { action: 'saveBack', id, version, path: savedPath, ...lists }
    } catch (error) {
      throw classifyHostError(error)
    }
  }

  private async inspectHtmlFile(
    id: string,
    version: number,
    filePath: string,
  ): Promise<{ action: 'inspectHtml'; id: string; inspection: WireHtmlInspection }> {
    await this.resolveOwned(id, 'any')
    let rawFile: unknown
    try {
      rawFile = await this.ctx.port.request('artifacts.file', { id, version, path: filePath })
    } catch (error) {
      throw classifyHostError(error)
    }
    const bytes = isRecord(rawFile) ? toUint8Array(rawFile.bytes) : null
    if (!bytes) throw new PreviewError('request_failed')
    if (bytes.byteLength > MAX_HTML_INSPECT_CHARS) {
      throw new PreviewError('text_too_long')
    }
    const html = new TextDecoder('utf-8', { fatal: false, ignoreBOM: true }).decode(bytes)
    return {
      action: 'inspectHtml',
      id,
      inspection: inspectHtmlSource(filePath, version, html),
    }
  }

  private async setPageParams(
    id: string,
    baseVersion: number,
    filePath: string,
    values: Record<string, ParamValue>,
  ): Promise<{
    action: 'setParams'
    id: string
    version: number
    detail: WireArtifactDetail
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    const summary = await this.resolveOwned(id, 'active')
    if (summary.kind !== 'canvas' && summary.kind !== 'web') {
      throw new PreviewError('operation_restricted')
    }
    let saved: unknown
    try {
      saved = await this.ctx.port.request('artifacts.setParams', {
        id,
        baseVersion,
        path: filePath,
        values,
      })
    } catch (error) {
      throw classifyHostError(error)
    }
    const nextVersion = posInt(isRecord(saved) ? saved.version : 0)
    const lists = await this.fetchLists()
    const read = await this.readArtifact(id, nextVersion, true)
    return { action: 'setParams', id, version: nextVersion, detail: read.detail, ...lists }
  }

  private async editHtmlElement(
    id: string,
    baseVersion: number,
    filePath: string,
    offset: number,
    style: PreviewStyle | null,
    text: string | null,
  ): Promise<{
    action: 'editElement'
    id: string
    version: number
    detail: WireArtifactDetail
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    const summary = await this.resolveOwned(id, 'active')
    if (summary.kind !== 'canvas' && summary.kind !== 'web') {
      throw new PreviewError('operation_restricted')
    }
    let saved: unknown
    try {
      saved = await this.ctx.port.request('artifacts.editElement', {
        id,
        baseVersion,
        path: filePath,
        offset,
        style,
        text,
      })
    } catch (error) {
      throw classifyHostError(error)
    }
    const nextVersion = posInt(isRecord(saved) ? saved.version : 0)
    const lists = await this.fetchLists()
    const read = await this.readArtifact(id, nextVersion, true)
    return { action: 'editElement', id, version: nextVersion, detail: read.detail, ...lists }
  }

  private async applyCanvasOps(
    id: string,
    ops: CanvasOp[],
    client: string,
    clientSeq: number,
  ): Promise<{
    action: 'canvasOps'
    id: string
    seq: number
    overview: WireCanvasOverview | null
  }> {
    const summary = await this.resolveOwned(id, 'active')
    if (summary.kind !== 'canvas' && !summary.canvas) {
      throw new PreviewError('operation_restricted')
    }
    let res: unknown
    try {
      res = await this.ctx.port.request('artifacts.canvasOps', { id, ops, client, clientSeq })
    } catch (error) {
      throw classifyHostError(error)
    }
    const seq = isRecord(res) ? nonNegInt(res.seq) : 0
    let overview: WireCanvasOverview | null = null
    try {
      const state: unknown = await this.ctx.port.request('artifacts.canvas', { id })
      if (isRecord(state) && state.doc) {
        overview = projectCanvasDoc(state.doc, 'live', nonNegInt(state.seq))
      }
    } catch {
      // Returning seq even if snapshot refresh fails keeps optimistic client state moving.
    }
    return { action: 'canvasOps', id, seq, overview }
  }

  private async convertLegacyCanvas(id: string): Promise<{
    action: 'canvasConvert'
    id: string
    version: number
    from: number | null
    detail: WireArtifactDetail
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    const summary = await this.resolveOwned(id, 'active')
    if (summary.kind !== 'canvas' && !summary.canvas) {
      throw new PreviewError('operation_restricted')
    }
    let res: unknown
    try {
      res = await this.ctx.port.request('artifacts.canvasConvert', { id })
    } catch (error) {
      throw classifyHostError(error)
    }
    const nextVersion = posInt(isRecord(res) ? res.version : 0)
    const from = isRecord(res) && typeof res.from === 'number' ? posInt(res.from) : null
    const lists = await this.fetchLists()
    const read = await this.readArtifact(id, nextVersion, true)
    return {
      action: 'canvasConvert',
      id,
      version: nextVersion,
      from,
      detail: read.detail,
      ...lists,
    }
  }

  private async dispatchRuntime(
    artifactId: string,
    message: unknown,
    stream?: string,
  ): Promise<RuntimeAnswer> {
    let answer: unknown
    const controller = this.options?.runtimeRequest ? new AbortController() : null
    if (controller) this.runtimeControllers.add(controller)
    try {
      if (this.options?.runtimeRequest) {
        answer = await this.options.runtimeRequest(
          artifactId,
          message,
          (eventAnswer) => {
            if (!this.closing && stream !== undefined && isRuntimeAnswer(eventAnswer)) {
              this.ctx.emit(0, { event: 'runtime', stream, answer: eventAnswer })
            }
          },
          controller ? { signal: controller.signal } : undefined,
        )
      } else {
        answer = await this.ctx.port.request('artifacts.runtime', {
          artifactId,
          message,
          ...(stream !== undefined ? { stream } : {}),
        })
      }
    } catch (error) {
      throw classifyHostError(error)
    } finally {
      if (controller) this.runtimeControllers.delete(controller)
    }
    if (!isRuntimeAnswer(answer)) {
      throw new PreviewError('request_failed')
    }
    return answer
  }

  private async writeTypedContent(
    id: string,
    baseVersion: number,
    text: string,
  ): Promise<{
    action: 'writeContent'
    id: string
    version: number
    detail: WireArtifactDetail
    items: WireArtifactSummary[]
    deleted: WireArtifactSummary[]
    hiddenIds: string[]
    hiddenCount: number
    itemsTruncated: boolean
    deletedTruncated: boolean
  }> {
    const summary = await this.resolveOwned(id, 'active')
    if (!isArtifactTypeName(summary.kind)) {
      throw new PreviewError('operation_restricted')
    }
    if (summary.kind === 'diagram' && 'problems' in parseDiagram(text)) {
      throw new PreviewError('invalid_entry')
    }
    const reqId = `gpui-${this.runtimeSeq++}`
    const answer = await this.dispatchRuntime(id, {
      v: RUNTIME_VERSION,
      id: reqId,
      kind: 'call',
      cap: CONTENT_CAPABILITY,
      op: 'write',
      args: { baseVersion, text },
    })
    if (!('ok' in answer) || answer.id !== reqId) {
      throw new PreviewError('request_failed')
    }
    if (!answer.ok) {
      switch (answer.error.code) {
        case 'conflict':
          throw new PreviewError('conflict')
        case 'too_large':
          throw new PreviewError('text_too_long')
        case 'not_found':
          throw new PreviewError('not_found')
        case 'invalid':
          throw new PreviewError('invalid_request')
        case 'unsupported':
        case 'not_declared':
        case 'not_allowed':
          throw new PreviewError('operation_restricted')
        default:
          throw new PreviewError('request_failed')
      }
    }
    const nextVersion = isRecord(answer.value) ? answer.value.version : null
    if (
      typeof nextVersion !== 'number' ||
      !Number.isSafeInteger(nextVersion) ||
      nextVersion <= baseVersion
    ) {
      throw new PreviewError('request_failed')
    }
    const lists = await this.fetchLists()
    const read = await this.readArtifact(id, nextVersion, true)
    return { action: 'writeContent', id, version: nextVersion, detail: read.detail, ...lists }
  }

  private async fetchConsents(): Promise<WireConsentRow[]> {
    let raw: unknown
    try {
      raw = await this.ctx.port.request('artifacts.consents', undefined)
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!Array.isArray(raw)) throw new PreviewError('request_failed')
    return raw
      .slice(0, MAX_CONSENTS)
      .map((entry) => sanitizeConsentRow(entry as ArtifactConsentRow))
      .filter((item): item is WireConsentRow => item !== null)
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    switch (event.type) {
      case 'artifacts.changed':
        this.ctx.emit(0, { event: 'changed' })
        break
      case 'artifacts.version':
        if (
          ARTIFACT_ID.test(event.id) &&
          Number.isSafeInteger(event.version) &&
          event.version >= 1
        ) {
          this.ctx.emit(0, { event: 'version', id: event.id, version: event.version })
        }
        break
      case 'artifacts.seen':
        if (
          ARTIFACT_ID.test(event.id) &&
          Number.isSafeInteger(event.version) &&
          event.version >= 1
        ) {
          const active = this.knownActive.get(event.id)
          if (active) {
            this.knownActive.set(event.id, {
              ...active,
              seen: event.version,
              unseen: event.version < active.version,
            })
          }
          this.ctx.emit(0, { event: 'seen', id: event.id, version: event.version })
        }
        break
      case 'artifacts.comments':
        if (ARTIFACT_ID.test(event.id)) {
          this.ctx.emit(0, { event: 'comments', id: event.id })
        }
        break
      case 'artifacts.syncStopped':
        if (ARTIFACT_ID.test(event.id) && typeof event.path === 'string') {
          this.ctx.emit(0, {
            event: 'syncStopped',
            id: event.id,
            path: sanitizeLine(event.path, 260),
          })
        }
        break
      case 'artifacts.writing':
        if (ARTIFACT_ID.test(event.id)) {
          const w = event.writing
          const writing = w
            ? {
                placeKind: sanitizeLine(w.place.kind, 32),
                name: typeof w.name === 'string' ? sanitizeLine(w.name, 120) || null : null,
              }
            : null
          this.ctx.emit(0, { event: 'writing', id: event.id, writing })
        }
        break
      case 'artifacts.activity':
        if (ARTIFACT_ID.test(event.id)) {
          const sessions = (Array.isArray(event.sessions) ? event.sessions : [])
            .slice(0, 16)
            .map((s) => {
              const sid = sanitizeLine(s.sessionId, 256)
              const meta = sid ? this.ctx.sessionDirectory?.get(sid) : undefined
              return {
                sessionId: sid,
                agentId: meta ? safeAgentId(meta.agentId) : null,
                editing: s.editing === true,
                doing: typeof s.doing === 'string' ? sanitizeLine(s.doing, 32) || null : null,
                page:
                  typeof s.focus?.page === 'string' ? sanitizeLine(s.focus.page, 64) || null : null,
              }
            })
          const clients = (Array.isArray(event.clients) ? event.clients : [])
            .slice(0, 16)
            .map((c) => ({
              kind: c.kind === 'device' ? 'device' : 'host',
              label: c.kind === 'device' ? sanitizeLine(c.name, 80) || 'Device' : 'Host',
              page: typeof c.page === 'string' ? sanitizeLine(c.page, 64) || null : null,
            }))
          this.ctx.emit(0, {
            event: 'activity',
            id: event.id,
            viewers: nonNegInt(event.viewers),
            sessions,
            clients,
          })
        }
        break
      case 'artifacts.canvas':
        if (ARTIFACT_ID.test(event.id)) {
          const overview =
            'doc' in event && event.doc
              ? projectCanvasDoc(event.doc, 'live', nonNegInt(event.seq))
              : null
          this.ctx.emit(0, {
            event: 'canvas',
            id: event.id,
            seq: nonNegInt(event.seq),
            version: 'version' in event ? optTimestamp(event.version) : null,
            client: 'client' in event && typeof event.client === 'string' ? event.client : null,
            clientSeq: 'clientSeq' in event ? optTimestamp(event.clientSeq) : null,
            hasOps: 'ops' in event && Array.isArray(event.ops) && event.ops.length > 0,
            overview,
          })
        }
        break
      case 'artifacts.runtime':
        if (
          typeof event.stream === 'string' &&
          event.stream.length > 0 &&
          event.stream.length <= MAX_ID_CHARS &&
          isRuntimeAnswer(event.answer)
        ) {
          this.ctx.emit(0, { event: 'runtime', stream: event.stream, answer: event.answer })
        }
        break
      case 'artifacts.consentAsked': {
        const ask = sanitizeConsentAsk(event.ask as ArtifactConsentAsk)
        if (ask) {
          this.ctx.emit(0, { event: 'consentAsked', ask })
        }
        break
      }
      case 'artifacts.consentSettled':
        if (
          typeof event.requestId === 'string' &&
          event.requestId.length > 0 &&
          event.requestId.length <= MAX_ID_CHARS &&
          ARTIFACT_ID.test(event.artifactId)
        ) {
          this.ctx.emit(0, {
            event: 'consentSettled',
            requestId: event.requestId,
            artifactId: event.artifactId,
            reload: event.reload === true,
          })
        }
        break
      case 'artifacts.consentsChanged':
        this.ctx.emit(0, { event: 'consentsChanged' })
        break
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)

    switch (req.action) {
      case 'list': {
        const lists = await this.fetchLists()
        return { action: 'list', ...lists }
      }
      case 'hidden': {
        const ids = await this.fetchHiddenIds()
        return { action: 'hidden', ids, count: ids.length }
      }
      case 'read':
        return this.readArtifact(req.id, req.version, req.markSeen)
      case 'rename': {
        await this.resolveOwned(req.id, 'active')
        try {
          await this.ctx.port.request('artifacts.rename', { id: req.id, title: req.title })
        } catch (error) {
          throw classifyHostError(error)
        }
        const lists = await this.fetchLists()
        return { action: 'rename', id: req.id, title: req.title, ...lists }
      }
      case 'trash': {
        await this.resolveOwned(req.id, 'active')
        try {
          await this.ctx.port.request('artifacts.delete', { id: req.id })
        } catch (error) {
          throw classifyHostError(error)
        }
        const lists = await this.fetchLists()
        return { action: 'trash', id: req.id, ...lists }
      }
      case 'erase': {
        await this.resolveOwned(req.id, 'deleted')
        try {
          await this.ctx.port.request('artifacts.delete', { id: req.id, permanently: true })
        } catch (error) {
          throw classifyHostError(error)
        }
        const lists = await this.fetchLists()
        return { action: 'erase', id: req.id, ...lists }
      }
      case 'restore': {
        await this.resolveOwned(req.id, 'deleted')
        try {
          await this.ctx.port.request('artifacts.undelete', { id: req.id })
        } catch (error) {
          throw classifyHostError(error)
        }
        const lists = await this.fetchLists()
        return { action: 'restore', id: req.id, ...lists }
      }
      case 'restoreVersion':
        return this.restoreHistoricalVersion(req.id, req.version, req.baseVersion)
      case 'watch': {
        await this.resolveOwned(req.id, 'any')
        try {
          await this.ctx.port.request('artifacts.watch', { id: req.id })
          this.watchedIds.add(req.id)
        } catch (error) {
          throw classifyHostError(error)
        }
        return { action: 'watch', id: req.id }
      }
      case 'unwatch': {
        this.watchedIds.delete(req.id)
        try {
          await this.ctx.port.request('artifacts.unwatch', { id: req.id })
        } catch (error) {
          throw classifyHostError(error)
        }
        return { action: 'unwatch', id: req.id }
      }
      case 'view': {
        await this.resolveOwned(req.id, 'any')
        try {
          await this.ctx.port.request('artifacts.view', { id: req.id, page: req.page })
        } catch (error) {
          throw classifyHostError(error)
        }
        return { action: 'view', id: req.id, page: req.page }
      }
      case 'position': {
        await this.resolveOwned(req.id, 'any')
        try {
          const raw = await this.ctx.port.request('artifacts.position', { id: req.id })
          return {
            action: 'position',
            id: req.id,
            position: raw ? parseArtifactPosition(raw) : null,
          }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'keepPosition': {
        await this.resolveOwned(req.id, 'active')
        try {
          await this.ctx.port.request('artifacts.keepPosition', {
            id: req.id,
            position: req.position,
          })
        } catch (error) {
          throw classifyHostError(error)
        }
        return { action: 'keepPosition', id: req.id }
      }
      case 'comments': {
        await this.resolveOwned(req.id, 'any')
        try {
          const raw: unknown = await this.ctx.port.request('artifacts.comments', { id: req.id })
          if (!Array.isArray(raw)) throw new PreviewError('request_failed')
          const threads = raw
            .slice(0, MAX_THREADS)
            .map((item) => sanitizeThread(item as CommentThread))
            .filter((item): item is WireCommentThread => item !== null)
          return {
            action: 'comments',
            id: req.id,
            threads,
            truncated: raw.length > MAX_THREADS,
          }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'comment':
        return this.createCommentThread(req.id, req.body, req.anchor)
      case 'reply': {
        await this.resolveOwned(req.id, 'active')
        try {
          const raw = await this.ctx.port.request('artifacts.reply', {
            id: req.id,
            threadId: req.threadId,
            body: req.body,
          })
          const thread = sanitizeThread(raw)
          if (!thread) throw new PreviewError('request_failed')
          return { action: 'reply', id: req.id, thread }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'resolve': {
        await this.resolveOwned(req.id, 'active')
        try {
          const raw = await this.ctx.port.request('artifacts.resolve', {
            id: req.id,
            threadId: req.threadId,
            resolved: req.resolved,
          })
          const thread = sanitizeThread(raw)
          if (!thread) throw new PreviewError('request_failed')
          return { action: 'resolve', id: req.id, thread }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'deleteComment': {
        await this.resolveOwned(req.id, 'active')
        try {
          await this.ctx.port.request('artifacts.deleteComment', {
            id: req.id,
            threadId: req.threadId,
          })
          return { action: 'deleteComment', id: req.id, threadId: req.threadId }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'deleteCommentMessage': {
        await this.resolveOwned(req.id, 'active')
        try {
          const raw = await this.ctx.port.request('artifacts.deleteCommentMessage', {
            id: req.id,
            threadId: req.threadId,
            commentN: req.commentN,
          })
          const thread = raw === null ? null : sanitizeThread(raw)
          if (raw !== null && !thread) throw new PreviewError('request_failed')
          return {
            action: 'deleteCommentMessage',
            id: req.id,
            threadId: req.threadId,
            commentN: req.commentN,
            thread,
          }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'repin':
        return this.repinCommentThread(req.id, req.threadId, req.anchor)
      case 'markSent': {
        await this.resolveOwned(req.id, 'active')
        try {
          await this.ctx.port.request('artifacts.markSent', {
            id: req.id,
            threadIds: req.threadIds,
            sessionId: req.sessionId,
            ...(req.sentComments !== undefined ? { sentComments: req.sentComments } : {}),
          })
          return {
            action: 'markSent',
            id: req.id,
            threadIds: req.threadIds,
            sessionId: req.sessionId,
          }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'saveToProject':
        return this.saveDocumentToProject(req.id, req.version, req.path, req.sync, req.replace)
      case 'stopSync':
        return this.stopArtifactSync(req.id, req.version, req.projectFile)
      case 'officeSummary':
        return this.readOfficeSummary(req.projectPath, req.path)
      case 'openOfficeFile':
        return this.openProjectOfficeFile(req.projectPath, req.path, req.sync)
      case 'saveBack':
        return this.saveArtifactBack(req.id, req.version, {
          sync: req.sync,
          ask: req.ask,
          replace: req.replace,
        })
      case 'inspectHtml':
        return this.inspectHtmlFile(req.id, req.version, req.path)
      case 'setParams':
        return this.setPageParams(req.id, req.baseVersion, req.path, req.values)
      case 'editElement':
        return this.editHtmlElement(
          req.id,
          req.baseVersion,
          req.path,
          req.offset,
          req.style,
          req.text,
        )
      case 'canvasOps':
        return this.applyCanvasOps(req.id, req.ops, req.client, req.clientSeq)
      case 'canvasConvert':
        return this.convertLegacyCanvas(req.id)
      case 'runtime': {
        await this.resolveOwned(req.artifactId, 'any')
        const answer = await this.dispatchRuntime(req.artifactId, req.message, req.stream)
        return { action: 'runtime', artifactId: req.artifactId, answer }
      }
      case 'writeContent':
        return this.writeTypedContent(req.id, req.baseVersion, req.text)
      case 'consent': {
        try {
          await this.ctx.port.request('artifacts.consent', {
            requestId: req.requestId,
            allow: req.allow,
          })
          return { action: 'consent', requestId: req.requestId, allow: req.allow }
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'consents': {
        const rows = await this.fetchConsents()
        return { action: 'consents', rows }
      }
      case 'revokeConsent': {
        try {
          await this.ctx.port.request('artifacts.revokeConsent', { id: req.id })
        } catch (error) {
          throw classifyHostError(error)
        }
        const rows = await this.fetchConsents()
        return { action: 'revokeConsent', id: req.id, rows }
      }
      case 'export': {
        const summary = await this.resolveOwned(req.id, 'active')
        try {
          return await exportSingleArtifact(
            this.ctx.port,
            summary,
            req.version,
            req.format,
            req.sheet,
            MAX_STRUCTURED_BYTES,
          )
        } catch (error) {
          throw classifyHostError(error)
        }
      }
      case 'image':
        return this.readSafeImage(req.id, req.version, req.path)
      case 'openFrame':
        return this.openArtifactFrame(
          req.id,
          req.version,
          req.path,
          req.theme,
          req.locale,
          req.legacyPage ?? null,
          req.inline === true,
        )
      case 'readFile':
        return this.readArtifactFileBase64(req.id, req.version, req.path)
      case 'import':
        return this.importArtifactFromPath(req.path, req.project)
      case 'prepareCapture':
        return this.prepareArtifactCapture(req)
    }
  }

  private async importArtifactFromPath(
    filePath: string,
    project: string | null,
  ): Promise<
    | { action: 'import'; status: 'imported'; id: string }
    | { action: 'import'; status: 'failed'; reason: ArtifactImportFailure }
  > {
    if (this.ctx.remoteWorkspace) {
      throw new PreviewError('operation_restricted')
    }
    if (this.closing) {
      throw new PreviewError('request_failed')
    }
    const importer = this.options?.importPath
    if (!importer) {
      return { action: 'import', status: 'failed', reason: 'unavailable' }
    }
    const controller = new AbortController()
    this.importControllers.add(controller)
    let res: NonNullable<ArtifactImportResult>
    try {
      res = await importer(filePath, project, { signal: controller.signal })
    } catch {
      return { action: 'import', status: 'failed', reason: 'unavailable' }
    } finally {
      this.importControllers.delete(controller)
    }
    if (this.closing) {
      return { action: 'import', status: 'failed', reason: 'unavailable' }
    }
    if ('id' in res && typeof res.id === 'string' && ARTIFACT_ID.test(res.id)) {
      return { action: 'import', status: 'imported', id: res.id }
    }
    if ('failed' in res && IMPORT_FAILURE_SET.has(res.failed)) {
      return { action: 'import', status: 'failed', reason: res.failed }
    }
    return { action: 'import', status: 'failed', reason: 'unavailable' }
  }

  private async captureVersionInfo(
    id: string,
    version: number,
  ): Promise<{ versionInfo: WireVersionSummary } | { versionInfoError: SafeErrorCode }> {
    try {
      const versions = await this.ctx.port.request('artifacts.versions', { id })
      if (!Array.isArray(versions)) throw new PreviewError('request_failed')
      const entry = versions.find((item) => item?.version === version)
      if (!entry) throw new PreviewError('not_found')
      if (optTimestamp(entry.createdAt) === null) throw new PreviewError('request_failed')
      return { versionInfo: sanitizeVersionSummary(entry) }
    } catch (error) {
      return { versionInfoError: classifyHostError(error).code }
    }
  }

  private async prepareArtifactCapture({
    id,
    version: requestedVersion,
    path: requestedPath,
    theme,
    locale,
    width: requestedWidth,
    height: requestedHeight,
    legacyPage = null,
    thread,
  }: Extract<ParsedRequest, { action: 'prepareCapture' }>): Promise<{
    action: 'prepareCapture'
    id: string
    version: number
    versionInfo?: WireVersionSummary
    versionInfoError?: SafeErrorCode
    path: string
    title: string
    width: number
    height: number
    document: string
  }> {
    const summary = await this.resolveOwned(id, 'any')
    let rawContent: unknown
    try {
      rawContent = await this.ctx.port.request('artifacts.read', {
        id,
        ...(requestedVersion !== undefined ? { version: requestedVersion } : {}),
      })
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!isRecord(rawContent)) throw new PreviewError('request_failed')
    const content = rawContent as unknown as ArtifactContent
    // A historical card must never attach v1's metadata to an unversioned read.
    if (thread && nonNegInt(content.version) === 0) throw new PreviewError('request_failed')
    const actualVersion = posInt(content.version) || requestedVersion || summary.version
    const rawFiles = Array.isArray(content.files) ? content.files : []
    const fileMap = new Map<string, ArtifactFileInfo>()
    for (const f of rawFiles) {
      if (isRecord(f) && typeof f.path === 'string' && artifactPathProblem(f.path) === null) {
        fileMap.set(f.path, f as unknown as ArtifactFileInfo)
      }
    }
    const files = new Set(fileMap.keys())
    const byteCache = new Map<string, { type: string; bytes: Uint8Array } | null>()

    const fetchFile = async (
      filePath: string,
    ): Promise<{ type: string; bytes: Uint8Array } | null> => {
      if (byteCache.has(filePath)) return byteCache.get(filePath) ?? null
      if (!files.has(filePath)) return null
      try {
        const res = await this.ctx.port.request('artifacts.file', {
          id,
          version: actualVersion,
          path: filePath,
        })
        const bytes = isRecord(res) ? toUint8Array(res.bytes) : null
        if (!bytes) {
          byteCache.set(filePath, null)
          return null
        }
        const type =
          isRecord(res) && typeof res.type === 'string' ? res.type : artifactFileType(filePath)
        const entry = { type, bytes }
        byteCache.set(filePath, entry)
        return entry
      } catch {
        byteCache.set(filePath, null)
        return null
      }
    }

    const readText = async (filePath: string): Promise<string | null> => {
      if (filePath === ARTIFACT_ENTRY && typeof content.html === 'string' && content.html !== '') {
        return content.html
      }
      const found = await fetchFile(filePath)
      return found
        ? new TextDecoder('utf-8', { fatal: false, ignoreBOM: true }).decode(found.bytes)
        : null
    }

    const readDataUrl = async (filePath: string): Promise<string | null> => {
      const info = fileMap.get(filePath)
      if (!info || info.size > ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES) return null
      const found = await fetchFile(filePath)
      return found ? encodeFileDataUrl(found.bytes, found.type) : null
    }

    const kind: ArtifactFrameKind =
      summary.kind === 'document' ||
      summary.kind === 'slides' ||
      summary.kind === 'sheet' ||
      summary.kind === 'canvas'
        ? summary.kind
        : 'web'

    const isLatest = summary.deletedAt === null && actualVersion >= summary.version
    let targetPath = requestedPath
    let pageWidth = requestedWidth ?? DEFAULT_CAPTURE_WIDTH
    let pageHeight = requestedHeight ?? DEFAULT_CAPTURE_HEIGHT
    let diagramHtml: string | undefined
    const metadata = thread ? this.captureVersionInfo(id, actualVersion) : undefined

    if (kind === 'document') {
      targetPath = CONTENT_ENTRIES.document
    } else if (kind === 'slides') {
      targetPath = CONTENT_ENTRIES.slides
      pageWidth = requestedWidth ?? 1_280
      pageHeight = requestedHeight ?? 720
    } else if (kind === 'sheet') {
      targetPath = CONTENT_ENTRIES.sheet
    } else if (summary.kind === 'diagram' && !requestedPath) {
      targetPath = CONTENT_ENTRIES.diagram
      const entry = fileMap.get(targetPath)
      if (!entry) throw new PreviewError('not_found')
      if (entry.size > MAX_STRUCTURED_BYTES) throw new PreviewError('text_too_long')
      const file = await fetchFile(targetPath)
      if (!file) throw new PreviewError('not_found')
      if (file.bytes.byteLength > MAX_STRUCTURED_BYTES) throw new PreviewError('text_too_long')
      const page = await diagramCover(
        new TextDecoder().decode(file.bytes),
        theme,
        MAX_STRUCTURED_BYTES,
      )
      if (!page) throw new PreviewError('invalid_entry')
      // Use the same escaped drawing as the reader, isolated in an image.
      const svg = encodeFileDataUrl(Buffer.from(page), 'image/svg+xml')
      diagramHtml = [
        '<!doctype html><style>body{margin:0;color-scheme:',
        theme,
        ';background:Canvas}img{width:100vw;height:100vh;object-fit:contain}</style>',
        `<img src="${svg}">`,
      ].join('')
    } else if (kind === 'canvas') {
      const canvasOv = await readCanvasOverview(
        this.ctx.port,
        id,
        content,
        isLatest,
        MAX_STRUCTURED_BYTES,
      ).catch(() => null)
      if (canvasOv && canvasOv.kind === 'canvas' && canvasOv.pages.length > 0) {
        const picked =
          (targetPath
            ? canvasOv.pages.find(
                (p) => p.file === targetPath || p.id === targetPath || p.name === targetPath,
              )
            : undefined) ?? canvasOv.pages[0]
        if (picked?.file && files.has(picked.file)) {
          targetPath = picked.file
          if (requestedWidth === undefined && picked.width > 0) {
            pageWidth = Math.max(
              CAPTURE_MIN_DIM,
              Math.min(CAPTURE_MAX_WIDTH, Math.round(picked.width)),
            )
          }
          if (requestedHeight === undefined && picked.height > 0) {
            pageHeight = Math.max(
              CAPTURE_MIN_DIM,
              Math.min(CAPTURE_MAX_HEIGHT, Math.round(picked.height)),
            )
          }
        }
      }
      if (!targetPath || !files.has(targetPath)) {
        targetPath = ARTIFACT_ENTRY
      }
    } else if (!targetPath || !files.has(targetPath)) {
      const firstHtml = [...files].find((p) => /\.html?$/i.test(p))
      targetPath = files.has(ARTIFACT_ENTRY) ? ARTIFACT_ENTRY : (firstHtml ?? ARTIFACT_ENTRY)
    }

    const sourceText = diagramHtml ?? (await readText(targetPath))
    if (sourceText === null) throw new PreviewError('not_found')

    const document = await buildArtifactCaptureDocument({
      title: redactFrameText(summary.title),
      kind,
      path: targetPath,
      sourceText,
      legacyPage,
      files,
      readText,
      readDataUrl,
      readDiagram: this.diagramReader(id, actualVersion),
      theme,
      locale,
    })

    return artifactDocument({
      action: 'prepareCapture',
      id,
      version: actualVersion,
      ...(metadata && (await metadata)),
      path: targetPath,
      title: summary.title,
      width: pageWidth,
      height: pageHeight,
      document,
    })
  }

  // Resolve only references authorized by the host for this exact document version.
  private diagramReader(id: string, version: number) {
    let pending: Promise<ResolvedEmbeddedDiagrams> | undefined
    return async (ref: DiagramRef): Promise<string | null> => {
      pending ??= this.ctx.port.request('artifacts.embeddedDiagrams', { id, version })
      const resolved = await pending
      const key = diagramRefKey(ref)
      const item = resolved.svgs.find((svg) => svg.key === key && svg.id === ref.id)
      if (!item || typeof item.svg !== 'string') return null
      const bytes = Buffer.from(item.svg, 'utf8')
      if (bytes.length > ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES)
        throw new PreviewError('text_too_long')
      return 'data:image/svg+xml;base64,' + bytes.toString('base64')
    }
  }

  private async openArtifactFrame(
    id: string,
    requestedVersion: number | undefined,
    requestedPath: string | undefined,
    theme: ArtifactFrameThemeMode,
    locale: ArtifactFrameLocale,
    legacyPage: { group: number; index: number } | null,
    inline: boolean,
  ): Promise<BuiltArtifactFrameWindow & { action: 'openFrame'; title: string }> {
    const summary = await this.resolveOwned(id, 'any')
    let rawContent: unknown
    try {
      rawContent = await this.ctx.port.request('artifacts.read', {
        id,
        ...(requestedVersion !== undefined ? { version: requestedVersion } : {}),
      })
    } catch (error) {
      throw classifyHostError(error)
    }
    if (!isRecord(rawContent)) throw new PreviewError('request_failed')
    const content = rawContent as unknown as ArtifactContent
    const actualVersion = posInt(content.version) || requestedVersion || summary.version
    const rawFiles = Array.isArray(content.files) ? content.files : []
    const fileMap = new Map<string, ArtifactFileInfo>()
    for (const f of rawFiles) {
      if (isRecord(f) && typeof f.path === 'string' && artifactPathProblem(f.path) === null) {
        fileMap.set(f.path, f as unknown as ArtifactFileInfo)
      }
    }
    const files = new Set(fileMap.keys())
    const byteCache = new Map<string, { type: string; bytes: Uint8Array } | null>()

    const fetchFile = async (
      filePath: string,
    ): Promise<{ type: string; bytes: Uint8Array } | null> => {
      if (byteCache.has(filePath)) return byteCache.get(filePath) ?? null
      if (!files.has(filePath)) return null
      try {
        const res = await this.ctx.port.request('artifacts.file', {
          id,
          version: actualVersion,
          path: filePath,
        })
        const bytes = isRecord(res) ? toUint8Array(res.bytes) : null
        if (!bytes) {
          byteCache.set(filePath, null)
          return null
        }
        const type =
          isRecord(res) && typeof res.type === 'string' ? res.type : artifactFileType(filePath)
        const entry = { type, bytes }
        byteCache.set(filePath, entry)
        return entry
      } catch {
        byteCache.set(filePath, null)
        return null
      }
    }

    const readText = async (filePath: string): Promise<string | null> => {
      if (filePath === ARTIFACT_ENTRY && typeof content.html === 'string' && content.html !== '') {
        return content.html
      }
      const found = await fetchFile(filePath)
      return found
        ? new TextDecoder('utf-8', { fatal: false, ignoreBOM: true }).decode(found.bytes)
        : null
    }

    const readDataUrl = async (filePath: string): Promise<string | null> => {
      const info = fileMap.get(filePath)
      if (!info || info.size > ARTIFACT_FRAME_MAX_INLINE_ASSET_BYTES) return null
      const found = await fetchFile(filePath)
      return found ? encodeFileDataUrl(found.bytes, found.type) : null
    }

    const kind: ArtifactFrameKind =
      summary.kind === 'document' ||
      summary.kind === 'slides' ||
      summary.kind === 'sheet' ||
      summary.kind === 'canvas'
        ? summary.kind
        : 'web'

    const isLatest = summary.deletedAt === null && actualVersion >= summary.version
    const pages: ArtifactFrameFileOption[] = []
    let targetPath = requestedPath

    if (kind === 'document') {
      targetPath = CONTENT_ENTRIES.document
    } else if (kind === 'slides') {
      targetPath = CONTENT_ENTRIES.slides
    } else if (kind === 'sheet') {
      targetPath = CONTENT_ENTRIES.sheet
    } else if (kind === 'canvas') {
      const canvasOv = await readCanvasOverview(
        this.ctx.port,
        id,
        content,
        isLatest,
        MAX_STRUCTURED_BYTES,
      ).catch(() => null)
      if (canvasOv && canvasOv.kind === 'canvas' && canvasOv.pages.length > 0) {
        for (const p of canvasOv.pages) {
          if (p.file && files.has(p.file) && !pages.some((o) => o.path === p.file)) {
            pages.push({ path: p.file, label: redactFrameText(p.name || p.file) })
          }
        }
        if (!targetPath || !files.has(targetPath)) {
          targetPath = pages[0]?.path ?? ARTIFACT_ENTRY
        }
      } else if (!targetPath || !files.has(targetPath)) {
        targetPath = ARTIFACT_ENTRY
      }
    } else {
      for (const p of files) {
        if (/\.html?$/i.test(p)) {
          pages.push({ path: p, label: redactFrameText(p) })
        }
      }
      if (!targetPath || !files.has(targetPath)) {
        targetPath = files.has(ARTIFACT_ENTRY) ? ARTIFACT_ENTRY : (pages[0]?.path ?? ARTIFACT_ENTRY)
      }
    }

    const sourceText = await readText(targetPath)
    if (sourceText === null) throw new PreviewError('not_found')

    const frameThreads: ArtifactFramePin[] = []
    try {
      // GPUI already owns the inline inspector and sends the current pin positions on ready.
      const rawComments = inline ? null : await this.ctx.port.request('artifacts.comments', { id })
      if (Array.isArray(rawComments)) {
        let pinNum = 0
        for (const rawThread of rawComments as CommentThread[]) {
          const clean = sanitizeThread(rawThread)
          if (!clean) continue
          pinNum += 1
          frameThreads.push({
            n: pinNum,
            threadId: clean.id,
            src: clean.anchorOffset,
            anchorText: snippet(redactFrameText(clean.anchorText), SNIPPET_CHARS),
            anchorPath: clean.anchorPath || targetPath,
            resolved: clean.resolved,
            answered: clean.comments.some((m) => m.byAgent),
            messages: clean.comments.map((m) => ({
              n: m.n,
              byAgent: m.byAgent,
              byOwner: m.byOwner,
              body: redactFrameText(m.body),
              createdAt: m.createdAt,
              sentAt: m.sentAt,
            })),
          })
        }
      }
    } catch {
      frameThreads.length = 0
    }

    const built = await buildArtifactFrameWindow({
      artifactId: id,
      inline,
      title: redactFrameText(summary.title),
      kind,
      version: actualVersion,
      latestVersion: summary.version,
      path: targetPath,
      sourceText,
      legacyPage,
      files,
      readText,
      readDataUrl,
      readDiagram: this.diagramReader(id, actualVersion),
      strict: Boolean((content as { strict?: unknown }).strict),
      canEdit: isLatest && !summary.editing,
      canComment: summary.deletedAt === null,
      theme,
      locale,
      threads: frameThreads,
      pages,
    })
    return artifactDocument({ action: 'openFrame', ...built, title: summary.title })
  }

  private async readArtifactFileBase64(
    id: string,
    version: number,
    filePath: string,
  ): Promise<{
    action: 'readFile'
    id: string
    version: number
    path: string
    type: string
    base64: string
  }> {
    await this.resolveOwned(id, 'any')
    let res: unknown
    try {
      res = await this.ctx.port.request('artifacts.file', { id, version, path: filePath })
    } catch (error) {
      throw classifyHostError(error)
    }
    const bytes = isRecord(res) ? toUint8Array(res.bytes) : null
    if (!bytes) throw new PreviewError('not_found')
    if (bytes.byteLength > 4 * 1024 * 1024) throw new PreviewError('text_too_long')
    const type =
      isRecord(res) && typeof res.type === 'string' ? res.type : artifactFileType(filePath)
    return {
      action: 'readFile',
      id,
      version,
      path: filePath,
      type,
      base64: Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64'),
    }
  }

  async close(): Promise<void> {
    this.closing = true
    for (const controller of this.runtimeControllers) {
      controller.abort()
    }
    this.runtimeControllers.clear()
    for (const controller of this.importControllers) {
      controller.abort()
    }
    this.importControllers.clear()
    const ids = [...this.watchedIds]
    this.watchedIds.clear()
    await Promise.allSettled(
      ids.map((id) => this.ctx.port.request('artifacts.unwatch', { id }).catch(() => {})),
    )
    this.knownActive.clear()
    this.knownDeleted.clear()
  }
}
