// Pure internal projection & validation helpers for DecisionEntry (`request_decision`) cards.
// Keeps visual media/unrenderable preview notices explicit and never leaks blob hashes,
// artifact IDs, or raw entry payloads to the UI.
import { ARTIFACT_ID } from '@shared/artifacts'
import { DECISION_LIMITS, type DecisionOption, type DecisionSnapshot } from '@shared/decision'
import type { DecisionEntry } from '@shared/thread'
import type {
  ProjectedReviewEntry,
  WireReview,
  WireReviewAction,
  WireReviewRow,
  WireReviewStatus,
  WireReviewUnsupported,
} from './review-entries'

export interface WireReviewOption {
  id: string
  letter: string
  label: string
  summary: string
  then: string
  recommended?: boolean
  current?: boolean
  previewNote: string
  previewKind?: 'image' | 'html' | 'artifact'
  previewDims?: string
  canOpenArtifact?: boolean
  canLoadMedia?: boolean
  canOpenHtml?: boolean
}

export interface WireDecisionVersion {
  version: number
  title: string
  status: WireReviewStatus
  summary: string
  options: WireReviewOption[]
}

export interface DecisionProjectHelpers {
  sanitizeLine(value: unknown, maxChars: number): string
  sanitizeMultiline(value: unknown, maxChars: number): { text: string; truncated: boolean }
  computeDigest(payload: unknown): string
  buildBody(review: WireReview): string
  pushRow(
    rows: WireReviewRow[],
    label: string,
    value: string,
    extra?: { before?: string; warning?: string; mono?: boolean },
  ): void
}

const LETTERS = ['A', 'B', 'C', 'D'] as const
const MAX_TITLE_CHARS = 160
const MAX_SUMMARY_CHARS = 240
const MAX_PREVIEW_CHARS = 2_400

// Allow tabs and newlines in notes; reject NUL, other control chars, and lone surrogates.
// eslint-disable-next-line no-control-regex
const FORBIDDEN_NOTE_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u
const FORBIDDEN_ID_RE = /[\p{Cc}\ud800-\udfff]/u

export function parseDecisionOptionId(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined
  const trimmed = value.trim()
  if (
    !trimmed ||
    trimmed.length > DECISION_LIMITS.maxOptionIdChars ||
    FORBIDDEN_ID_RE.test(trimmed)
  ) {
    return undefined
  }
  return trimmed
}

export function parseDecisionNote(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined
  if (value.length > DECISION_LIMITS.maxNoteChars || FORBIDDEN_NOTE_RE.test(value)) {
    return undefined
  }
  return value.trim()
}

function formatPreviewDims(option: DecisionOption): string | undefined {
  const preview = option.preview
  if (
    typeof preview.width === 'number' &&
    typeof preview.height === 'number' &&
    preview.width > 0 &&
    preview.height > 0
  ) {
    return `${preview.width}×${preview.height}`
  }
  return undefined
}

const HEX_64_RE = /^[a-f0-9]{64}$/

function hasBlobHash(value: unknown): boolean {
  return typeof value === 'string' && HEX_64_RE.test(value)
}

function describeOptionPreview(option: DecisionOption): string {
  const preview = option.preview
  const dimsText = formatPreviewDims(option)
  const dims = dimsText ? ` (${dimsText})` : ''
  switch (preview.kind) {
    case 'image':
      return hasBlobHash(preview.blob) || hasBlobHash(preview.pngBlob)
        ? `Image preview${dims}`
        : `Image preview${dims} — preview image unavailable`
    case 'html': {
      const hasHtml = hasBlobHash(preview.htmlBlob)
      const hasPng = hasBlobHash(preview.pngBlob)
      if (hasHtml && hasPng) {
        return `HTML preview${dims}`
      }
      if (hasHtml) {
        return `HTML preview${dims} — open in isolated offline window`
      }
      if (hasPng) {
        return `HTML snapshot${dims}`
      }
      return `Interactive HTML preview${dims} — visual preview unavailable`
    }
    case 'artifact': {
      const ver =
        typeof preview.artifactVersion === 'number' && preview.artifactVersion > 0
          ? ` v${preview.artifactVersion}`
          : ''
      return `Artifact canvas preview${ver}${dims} — open in artifact viewer`
    }
    default:
      return 'Visual preview — not rendered inline'
  }
}

function mapDecisionStatus(status: DecisionEntry['status']): WireReviewStatus {
  switch (status) {
    case 'waiting':
      return 'pending'
    case 'answered':
      return 'applied'
    case 'withdrawn':
      return 'ended'
    case 'expired':
      return 'expired'
  }
}

function projectDecisionOptions(
  rawOptions: readonly DecisionOption[],
  sanitizeLine: DecisionProjectHelpers['sanitizeLine'],
): { options: WireReviewOption[]; malformed: boolean; hasVisualPreview: boolean } {
  const options: WireReviewOption[] = []
  const seenIds = new Set<string>()
  let malformed =
    rawOptions.length < DECISION_LIMITS.minOptions || rawOptions.length > DECISION_LIMITS.maxOptions
  let hasVisualPreview = false

  for (let i = 0; i < Math.min(rawOptions.length, DECISION_LIMITS.maxOptions); i++) {
    const opt = rawOptions[i]!
    const id = parseDecisionOptionId(opt?.id)
    const label = sanitizeLine(opt?.label, DECISION_LIMITS.maxLabelChars)
    const summary = sanitizeLine(opt?.summary, DECISION_LIMITS.maxSummaryChars)
    const then = sanitizeLine(opt?.then, DECISION_LIMITS.maxThenChars)
    if (!id || seenIds.has(id) || !label || !summary) {
      malformed = true
      continue
    }
    seenIds.add(id)
    const previewNote = describeOptionPreview(opt)
    const previewDims = formatPreviewDims(opt)
    const previewKind =
      opt.preview?.kind === 'image' ||
      opt.preview?.kind === 'html' ||
      opt.preview?.kind === 'artifact'
        ? opt.preview.kind
        : undefined
    const canOpenArtifact =
      previewKind === 'artifact' &&
      typeof opt.preview.artifactId === 'string' &&
      ARTIFACT_ID.test(opt.preview.artifactId)
    const canLoadMedia =
      (previewKind === 'image' &&
        (hasBlobHash(opt.preview.blob) || hasBlobHash(opt.preview.pngBlob))) ||
      (previewKind === 'html' && hasBlobHash(opt.preview.pngBlob))
    const canOpenHtml = previewKind === 'html' && hasBlobHash(opt.preview.htmlBlob)
    hasVisualPreview = true
    options.push({
      id,
      letter: LETTERS[i] ?? String(i + 1),
      label,
      summary,
      then,
      ...(opt.recommended ? { recommended: true } : {}),
      ...(opt.role === 'current' ? { current: true } : {}),
      previewNote,
      ...(previewKind ? { previewKind } : {}),
      ...(previewDims ? { previewDims } : {}),
      ...(canOpenArtifact ? { canOpenArtifact: true } : {}),
      ...(canLoadMedia ? { canLoadMedia: true } : {}),
      ...(canOpenHtml ? { canOpenHtml: true } : {}),
    })
  }
  return { options, malformed, hasVisualPreview }
}

function summarizeDecisionSnapshot(
  snap: Pick<DecisionSnapshot, 'version' | 'status' | 'answer' | 'options'>,
  options: readonly WireReviewOption[],
  sanitizeLine: DecisionProjectHelpers['sanitizeLine'],
): string {
  if (snap.status === 'answered' && snap.answer) {
    if (snap.answer.kind === 'pick') {
      const label = sanitizeLine(
        snap.answer.optionLabel ??
          options.find((o) => o.id === snap.answer?.optionId)?.label ??
          snap.answer.optionId ??
          '',
        80,
      )
      return `Picked: ${label}`
    }
    return snap.answer.kind === 'revise' ? 'Revision requested' : 'None of these'
  }
  return `v${snap.version} · ${options.length} options · ${snap.status}`
}

export function projectDecisionEntry(
  entry: DecisionEntry,
  helpers: DecisionProjectHelpers,
): ProjectedReviewEntry {
  const { sanitizeLine, sanitizeMultiline, computeDigest, buildBody, pushRow } = helpers
  const rawOptions = Array.isArray(entry.options) ? entry.options : []
  const version =
    typeof entry.version === 'number' && Number.isSafeInteger(entry.version) && entry.version > 0
      ? entry.version
      : 1

  const {
    options,
    malformed: malformedOptions,
    hasVisualPreview,
  } = projectDecisionOptions(rawOptions, sanitizeLine)

  const rawHistory = Array.isArray(entry.history) ? entry.history.slice(-8) : []
  const decisionVersions: WireDecisionVersion[] = []
  for (const snap of rawHistory) {
    if (!snap || typeof snap.version !== 'number' || snap.version <= 0) continue
    const projectedSnap = projectDecisionOptions(
      Array.isArray(snap.options) ? snap.options : [],
      sanitizeLine,
    )
    decisionVersions.push({
      version: snap.version,
      title: sanitizeLine(snap.title, MAX_TITLE_CHARS) || `v${snap.version}`,
      status: mapDecisionStatus(snap.status),
      summary: sanitizeLine(
        summarizeDecisionSnapshot(snap, projectedSnap.options, sanitizeLine),
        MAX_SUMMARY_CHARS,
      ),
      options: projectedSnap.options,
    })
  }

  const contextPreview = sanitizeMultiline(entry.context, MAX_PREVIEW_CHARS)

  const rows: WireReviewRow[] = []
  pushRow(rows, 'Version', `v${version}`)
  pushRow(rows, 'Compare', entry.compare)
  if ((entry.history?.length ?? 0) > 0) {
    pushRow(rows, 'Revisions', `${entry.history!.length + 1} versions`)
  }
  if (entry.answer) {
    const ans = entry.answer
    if (ans.kind === 'pick') {
      const pickedLabel = sanitizeLine(
        ans.optionLabel ?? options.find((o) => o.id === ans.optionId)?.label ?? ans.optionId ?? '',
        MAX_SUMMARY_CHARS,
      )
      pushRow(rows, 'Chosen', pickedLabel || 'Selected option')
    } else if (ans.kind === 'revise') {
      pushRow(rows, 'Decision', 'Requested revision')
    } else {
      pushRow(rows, 'Decision', 'None selected')
    }
    if (ans.note) {
      pushRow(rows, 'Note', sanitizeLine(ans.note, MAX_SUMMARY_CHARS))
    }
  }

  const status = mapDecisionStatus(entry.status)

  const actions: WireReviewAction[] = []
  let unsupported: WireReviewUnsupported | undefined
  if (entry.status === 'waiting') {
    if (malformedOptions) {
      unsupported = 'incomplete_scope'
    } else {
      actions.push({ id: 'pick', style: 'primary' })
    }
    actions.push({ id: 'revise', style: 'secondary' })
    actions.push({ id: 'none', style: 'secondary' })
  } else if (entry.status === 'answered') {
    actions.push({ id: 'undo', style: 'secondary' })
  }

  const warnings: string[] = []
  const hasUnrenderableMedia = options.some(
    (opt) =>
      (opt.previewKind === 'image' && !opt.canLoadMedia) ||
      (opt.previewKind === 'html' && !opt.canLoadMedia && !opt.canOpenHtml),
  )
  if (hasVisualPreview && hasUnrenderableMedia && entry.status === 'waiting') {
    warnings.push(
      'Some options have visual previews unavailable here. Review option differences carefully before choosing.',
    )
  }
  if (contextPreview.truncated && entry.status === 'waiting') {
    warnings.push('Context exceeds inline preview cap and is truncated.')
  }

  const summary =
    entry.status === 'waiting'
      ? `v${version} · ${options.length} options${entry.blocking ? ' · waiting for answer' : ''}`
      : entry.status === 'answered' && entry.answer
        ? entry.answer.kind === 'pick'
          ? `Picked: ${sanitizeLine(entry.answer.optionLabel ?? entry.answer.optionId ?? '', 80)}`
          : entry.answer.kind === 'revise'
            ? 'Revision requested'
            : 'None of these'
        : `Decision ${entry.status}`

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    version,
    status: entry.status,
    blocking: entry.blocking,
    title: entry.title,
    context: entry.context,
    compare: entry.compare,
    options: rawOptions.map((opt) => ({
      id: opt.id,
      label: opt.label,
      summary: opt.summary,
      then: opt.then,
      recommended: opt.recommended === true,
      role: opt.role ?? null,
      previewKind: opt.preview?.kind ?? null,
      hasArtifact:
        opt.preview?.kind === 'artifact' &&
        typeof opt.preview.artifactId === 'string' &&
        ARTIFACT_ID.test(opt.preview.artifactId),
      hasImageBlob: hasBlobHash(opt.preview?.blob),
      hasHtmlBlob: hasBlobHash(opt.preview?.htmlBlob),
      hasPngBlob: hasBlobHash(opt.preview?.pngBlob),
      artifactVersion: opt.preview?.artifactVersion ?? null,
      width: opt.preview?.width ?? null,
      height: opt.preview?.height ?? null,
    })),
    historyCount: rawHistory.length,
    answer: entry.answer
      ? {
          kind: entry.answer.kind,
          optionId: entry.answer.optionId ?? null,
          note: entry.answer.note ?? null,
          answeredAt: entry.answer.answeredAt,
          pendingDispatch: entry.answer.pendingDispatch === true,
        }
      : null,
  })

  const review: WireReview = {
    kind: 'decision',
    status,
    digest,
    risk: entry.status === 'waiting' ? 'caution' : 'info',
    op: entry.compare,
    version,
    summary: sanitizeLine(summary, MAX_SUMMARY_CHARS),
    rows,
    ...(options.length > 0 ? { options } : {}),
    ...(decisionVersions.length > 0 ? { decisionVersions } : {}),
    ...(contextPreview.text ? { preview: contextPreview.text } : {}),
    ...(warnings.length > 0 ? { warning: warnings.join(' ') } : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
  }

  const cleanTitle = sanitizeLine(entry.title, MAX_TITLE_CHARS) || 'Decision'
  const title = version > 1 ? `Decision v${version} · ${cleanTitle}` : `Decision · ${cleanTitle}`
  return { title: sanitizeLine(title, MAX_TITLE_CHARS), body: buildBody(review), review }
}
