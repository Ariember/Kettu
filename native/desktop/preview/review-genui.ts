// Pure internal projection & validation helpers for in-session GenUI (`GenUiEntry`) cards.
// Tier-1 declarative specs project to structured display rows and safe editable controls.
// Tier-2 HTML cards NEVER execute or expose raw HTML source: only sanitized fallback text + dismiss.
import {
  evalGenUiCondition,
  evalGenUiExpr,
  GENUI_KEY_PATTERN,
  GENUI_LIMITS,
  interpolateGenUiText,
  validateGenUiSpec,
  validateGenUiState,
  type GenUiButtonNode,
  type GenUiNode,
  type GenUiSpec,
  type GenUiState,
  type GenUiValue,
} from '@shared/genui'
import type { GenUiEntry } from '@shared/thread'
import type {
  ProjectedReviewEntry,
  WireReview,
  WireReviewAction,
  WireReviewRow,
  WireReviewStatus,
  WireReviewUnsupported,
} from './review-entries'

export type WireGenUiFieldKind =
  | 'switch'
  | 'select'
  | 'segmented'
  | 'radio_group'
  | 'checkbox_group'
  | 'text_input'
  | 'number_input'
  | 'slider'
  | 'date_picker'

export interface WireGenUiOption {
  value: string
  label: string
  description?: string
}

export interface WireGenUiField {
  key: string
  kind: WireGenUiFieldKind
  label: string
  description?: string
  placeholder?: string
  options?: WireGenUiOption[]
  min?: number
  max?: number
  step?: number
  unit?: string
  maxLength?: number
  value: GenUiValue
}

export interface WireGenUiSubmitAction {
  actionId: string
  label: string
  variant: 'primary' | 'subtle' | 'ghost' | 'danger'
  disabled?: boolean
}

export interface WireGenUi {
  mode: 'spec' | 'html'
  interaction: 'passive' | 'blocking'
  fields: WireGenUiField[]
  submitActions: WireGenUiSubmitAction[]
  canSave: boolean
  blockedReasons?: string[]
}

export interface GenUiProjectHelpers {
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

const MAX_TITLE_CHARS = 160
const MAX_SUMMARY_CHARS = 240
const MAX_PREVIEW_CHARS = 2_400
const MAX_DISPLAY_ROWS = 36
const MAX_EDITABLE_FIELDS = 24
const MAX_FIELD_OPTIONS = 30
const MAX_SUBMIT_ACTIONS = 6
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/

// Block password, secret, token, OTP, or financial credential collection in inline GenUI forms.
const SENSITIVE_FIELD_RE =
  /\b(?:pass(?:word|wd|phrase)?|secret|token|api[-_]?key|private[-_]?key|credential|otp|pin|ssn|cvv|credit[-_]?card|seed[-_]?phrase)\b|密码|口令|密钥|令牌|验证码|私钥/i

// Allow tabs/newlines in text inputs while blocking NUL, other control chars, and lone surrogates.
// eslint-disable-next-line no-control-regex
const FORBIDDEN_INPUT_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u

function isSensitiveField(key: string, label: string, placeholder?: string): boolean {
  return (
    SENSITIVE_FIELD_RE.test(key) ||
    SENSITIVE_FIELD_RE.test(label) ||
    (placeholder !== undefined && SENSITIVE_FIELD_RE.test(placeholder))
  )
}

function formatScalar(value: unknown, precision?: number): string {
  if (typeof value === 'number' && Number.isFinite(value)) {
    if (
      typeof precision === 'number' &&
      Number.isInteger(precision) &&
      precision >= 0 &&
      precision <= 6
    ) {
      return value.toFixed(precision)
    }
    return String(value)
  }
  if (typeof value === 'boolean') return value ? 'true' : 'false'
  if (Array.isArray(value)) return value.map((v) => String(v)).join(', ')
  if (value === null || value === undefined) return ''
  return String(value)
}

function sanitizeFieldValue(
  raw: GenUiValue | undefined,
  kind: WireGenUiFieldKind,
  fallbackNumber?: number,
): GenUiValue {
  switch (kind) {
    case 'switch':
      return raw === true
    case 'checkbox_group':
      return Array.isArray(raw) ? raw.filter((v): v is string => typeof v === 'string') : []
    case 'slider':
    case 'number_input':
      if (typeof raw === 'number' && Number.isFinite(raw)) return raw
      return fallbackNumber !== undefined && Number.isFinite(fallbackNumber) ? fallbackNumber : 0
    case 'select':
    case 'segmented':
    case 'radio_group':
    case 'text_input':
    case 'date_picker':
      return typeof raw === 'string' ? raw : ''
  }
}

function collectSpecNodes(
  spec: GenUiSpec,
  state: GenUiState,
  helpers: GenUiProjectHelpers,
): {
  rows: WireReviewRow[]
  fields: WireGenUiField[]
  submitActions: WireGenUiSubmitAction[]
  submitButtonMap: Map<string, GenUiButtonNode>
  blockedReasons: string[]
} {
  const { sanitizeLine, pushRow } = helpers
  const rows: WireReviewRow[] = []
  const fields: WireGenUiField[] = []
  const seenKeys = new Set<string>()
  const submitActions: WireGenUiSubmitAction[] = []
  const submitButtonMap = new Map<string, GenUiButtonNode>()
  const blockedSet = new Set<string>()

  const addBlocked = (reason: string) => {
    blockedSet.add(reason)
  }

  const pushDisplayRow = (
    label: string,
    value: string,
    extra?: { warning?: string; mono?: boolean },
  ) => {
    if (rows.length >= MAX_DISPLAY_ROWS) return
    pushRow(rows, label, value, extra)
  }

  const pushSubmitButton = (btn: GenUiButtonNode) => {
    if (btn.behavior && btn.behavior !== 'submit') return
    if (!GENUI_KEY_PATTERN.test(btn.actionId) || submitButtonMap.has(btn.actionId)) return
    if (submitActions.length >= MAX_SUBMIT_ACTIONS) {
      addBlocked('too_many_actions')
      return
    }
    const label = sanitizeLine(interpolateGenUiText(btn.label, state), 80)
    if (!label) return
    const disabled = btn.disabledWhen ? evalGenUiCondition(btn.disabledWhen, state) : false
    submitButtonMap.set(btn.actionId, btn)
    submitActions.push({
      actionId: btn.actionId,
      label,
      variant: btn.variant ?? 'primary',
      ...(disabled ? { disabled: true } : {}),
    })
  }

  const walk = (nodes: readonly GenUiNode[], depth: number, sectionPrefix?: string) => {
    if (depth > GENUI_LIMITS.maxDepth) {
      addBlocked('spec_too_deep')
      return
    }
    for (const node of nodes) {
      if (!node || typeof node !== 'object') {
        addBlocked('invalid_node')
        continue
      }
      if (!evalGenUiCondition(node.visibleWhen, state)) continue

      switch (node.type) {
        case 'stack':
        case 'grid':
          walk(node.children, depth + 1, sectionPrefix)
          break

        case 'section': {
          const secTitle = sanitizeLine(interpolateGenUiText(node.title, state), 80)
          if (node.subtitle) {
            pushDisplayRow(
              secTitle || 'Section',
              sanitizeLine(interpolateGenUiText(node.subtitle, state), 240),
            )
          }
          walk(node.children, depth + 1, secTitle || sectionPrefix)
          break
        }

        case 'tabs': {
          const active = node.tabs.find((tab) => tab.id === node.defaultTab) ?? node.tabs[0]
          for (const tab of node.tabs) {
            const tabLabel = sanitizeLine(interpolateGenUiText(tab.label, state), 60)
            walk(tab.children, depth + 1, tab === active ? tabLabel : `${tabLabel} (tab)`)
          }
          break
        }

        case 'divider':
          break

        case 'text': {
          const text = sanitizeLine(interpolateGenUiText(node.content, state), 300)
          if (text) {
            pushDisplayRow(sectionPrefix || 'Info', text, { mono: node.mono === true })
          }
          break
        }

        case 'badge': {
          const text = sanitizeLine(interpolateGenUiText(node.text, state), 80)
          if (text) pushDisplayRow(sectionPrefix || 'Badge', text)
          break
        }

        case 'callout': {
          const label = sanitizeLine(
            node.title ? interpolateGenUiText(node.title, state) : sectionPrefix || 'Notice',
            60,
          )
          const content = sanitizeLine(interpolateGenUiText(node.content, state), 300)
          if (content) {
            pushDisplayRow(label || 'Notice', content, {
              warning: node.tone === 'warn' || node.tone === 'danger' ? content : undefined,
            })
          }
          break
        }

        case 'metric': {
          const label = sanitizeLine(interpolateGenUiText(node.label, state), 60)
          const rawVal = node.expr ? evalGenUiExpr(node.expr, state) : node.value
          const formatted = formatScalar(rawVal, node.precision)
          const prefix = node.prefix ? sanitizeLine(node.prefix, 16) : ''
          const suffix = node.suffix ? sanitizeLine(node.suffix, 16) : ''
          const deltaRaw = node.deltaExpr ? evalGenUiExpr(node.deltaExpr, state) : node.delta
          const deltaText =
            deltaRaw !== undefined && deltaRaw !== null ? formatScalar(deltaRaw) : ''
          const full = `${prefix}${formatted}${suffix}${deltaText ? ` (${deltaText})` : ''}`.trim()
          if (label && full) pushDisplayRow(label, full)
          break
        }

        case 'progress': {
          const label = sanitizeLine(
            node.label ? interpolateGenUiText(node.label, state) : 'Progress',
            60,
          )
          const rawVal = node.expr ? evalGenUiExpr(node.expr, state) : node.value
          const num = typeof rawVal === 'number' && Number.isFinite(rawVal) ? rawVal : 0
          const max = typeof node.max === 'number' && node.max > 0 ? node.max : 100
          const pct = Math.max(0, Math.min(100, Math.round((num / max) * 100)))
          pushDisplayRow(label || 'Progress', `${num} / ${max} (${pct}%)`)
          break
        }

        case 'kv': {
          for (const item of node.items.slice(0, GENUI_LIMITS.maxKvItems)) {
            const label = sanitizeLine(interpolateGenUiText(item.label, state), 60)
            const rawVal = item.expr ? evalGenUiExpr(item.expr, state) : item.value
            const text = sanitizeLine(formatScalar(rawVal), 240)
            if (label && text) pushDisplayRow(label, text, { mono: item.mono === true })
          }
          break
        }

        case 'table': {
          if ((node.selectable && node.selectable !== 'none') || node.bindSelection !== undefined) {
            addBlocked('unsupported_interactive_table')
          }
          const colNames = node.columns
            .slice(0, 6)
            .map((c) => sanitizeLine(c.label, 30))
            .filter(Boolean)
            .join(', ')
          pushDisplayRow(
            sectionPrefix || 'Table',
            `${node.rows.length} row${node.rows.length === 1 ? '' : 's'}${colNames ? ` (${colNames})` : ''}`,
          )
          break
        }

        case 'chart': {
          if (node.bindSelected !== undefined) {
            addBlocked('unsupported_interactive_chart')
          }
          const unit = node.unit ? ` ${sanitizeLine(node.unit, 16)}` : ''
          const pts = node.data
            .slice(0, 4)
            .map((p) => `${sanitizeLine(p.label, 24)}: ${p.value}${unit}`)
            .join(' · ')
          pushDisplayRow(
            sectionPrefix || `Chart (${node.chartType})`,
            pts || `${node.data.length} data points`,
          )
          break
        }

        case 'switch':
        case 'segmented':
        case 'select':
        case 'radio_group':
        case 'checkbox_group':
        case 'slider':
        case 'number_input':
        case 'text_input':
        case 'date_picker': {
          if (!GENUI_KEY_PATTERN.test(node.bind)) {
            addBlocked('invalid_field_key')
            break
          }
          if (seenKeys.has(node.bind)) {
            addBlocked('duplicate_field_key')
            break
          }
          if (fields.length >= MAX_EDITABLE_FIELDS) {
            addBlocked('too_many_fields')
            break
          }
          const rawLabel =
            'label' in node && typeof node.label === 'string' && node.label.trim()
              ? interpolateGenUiText(node.label, state)
              : node.bind
          const label = sanitizeLine(rawLabel, 80) || node.bind
          const placeholder =
            'placeholder' in node && typeof node.placeholder === 'string'
              ? sanitizeLine(node.placeholder, 80)
              : undefined

          if (isSensitiveField(node.bind, label, placeholder)) {
            addBlocked('sensitive_field')
            break
          }

          let options: WireGenUiOption[] | undefined
          if ('options' in node) {
            if (!Array.isArray(node.options) || node.options.length === 0) {
              addBlocked('empty_options')
              break
            }
            if (node.options.length > MAX_FIELD_OPTIONS) {
              addBlocked('too_many_options')
              break
            }
            const seenOpt = new Set<string>()
            options = []
            for (const opt of node.options) {
              const optVal = typeof opt.value === 'string' ? opt.value : ''
              const optLabel = sanitizeLine(opt.label, 80)
              if (!optVal || !optLabel || seenOpt.has(optVal)) {
                addBlocked('invalid_option')
                continue
              }
              seenOpt.add(optVal)
              const desc = opt.description ? sanitizeLine(opt.description, 140) : undefined
              options.push({
                value: optVal,
                label: optLabel,
                ...(desc ? { description: desc } : {}),
              })
            }
          }

          const min = 'min' in node && typeof node.min === 'number' ? node.min : undefined
          const max = 'max' in node && typeof node.max === 'number' ? node.max : undefined
          const step = 'step' in node && typeof node.step === 'number' ? node.step : undefined
          const unit =
            'unit' in node && typeof node.unit === 'string'
              ? sanitizeLine(node.unit, 20)
              : undefined
          const description =
            'description' in node && typeof node.description === 'string'
              ? sanitizeLine(node.description, 160)
              : undefined
          const maxLength =
            node.type === 'text_input' && typeof node.maxLength === 'number'
              ? Math.min(Math.max(1, Math.trunc(node.maxLength)), GENUI_LIMITS.maxTextChars)
              : undefined

          seenKeys.add(node.bind)
          fields.push({
            key: node.bind,
            kind: node.type,
            label,
            ...(description ? { description } : {}),
            ...(placeholder ? { placeholder } : {}),
            ...(options ? { options } : {}),
            ...(min !== undefined ? { min } : {}),
            ...(max !== undefined ? { max } : {}),
            ...(step !== undefined ? { step } : {}),
            ...(unit ? { unit } : {}),
            ...(maxLength !== undefined ? { maxLength } : {}),
            value: sanitizeFieldValue(state[node.bind], node.type, min),
          })
          break
        }

        case 'button':
          pushSubmitButton(node)
          break

        default:
          addBlocked('unsupported_node')
          break
      }
    }
  }

  walk(spec.body, 0)
  if (spec.footer?.actions) {
    for (const btn of spec.footer.actions) {
      if (evalGenUiCondition(btn.visibleWhen, state)) {
        pushSubmitButton(btn)
      }
    }
  }

  return {
    rows,
    fields,
    submitActions,
    submitButtonMap,
    blockedReasons: Array.from(blockedSet),
  }
}

export function projectGenUiEntry(
  entry: GenUiEntry,
  helpers: GenUiProjectHelpers,
): ProjectedReviewEntry {
  const { sanitizeLine, sanitizeMultiline, computeDigest, buildBody, pushRow } = helpers
  const cleanTitle = sanitizeLine(entry.title, MAX_TITLE_CHARS) || 'Interactive card'
  const isWaiting = entry.status === 'waiting'
  const isActive = entry.status === 'active'
  const isInteractiveStatus = isWaiting || isActive
  const stateObj: GenUiState = entry.state && typeof entry.state === 'object' ? entry.state : {}

  let status: WireReviewStatus
  switch (entry.status) {
    case 'waiting':
      status = 'pending'
      break
    case 'active':
      status = 'info'
      break
    case 'submitted':
      status = 'applied'
      break
    case 'dismissed':
      status = 'declined'
      break
    case 'error':
      status = 'failed'
      break
  }

  const rows: WireReviewRow[] = []
  let previewText: string | undefined
  let warning: string | undefined
  let unsupported: WireReviewUnsupported | undefined
  const actions: WireReviewAction[] = []
  let genui: WireGenUi

  if (entry.mode === 'html') {
    // STRICT SECURITY: NEVER execute or expose raw entry.html source.
    pushRow(rows, 'Mode', 'HTML micro-app (not executed in GPUI)')
    pushRow(rows, 'Interaction', entry.interaction)
    if (entry.submission) {
      pushRow(rows, 'Submitted', entry.submission.summary ?? entry.submission.action)
    }
    const fallback = entry.fallbackMarkdown
      ? sanitizeMultiline(entry.fallbackMarkdown, MAX_PREVIEW_CHARS)
      : { text: '', truncated: false }
    if (fallback.text) previewText = fallback.text

    if (isInteractiveStatus) {
      unsupported = 'unsupported_kind'
      warning =
        'HTML micro-apps are not executed in GPUI for safety. Showing fallback text only; you may dismiss this card.'
      actions.push({ id: 'dismiss', style: 'secondary' })
    }
    genui = {
      mode: 'html',
      interaction: entry.interaction,
      fields: [],
      submitActions: [],
      canSave: false,
      ...(isInteractiveStatus ? { blockedReasons: ['html_mode_not_executed'] } : {}),
    }
  } else {
    const specCheck = entry.spec
      ? validateGenUiSpec(entry.spec)
      : { ok: false as const, error: 'missing_spec' }
    if (!specCheck.ok) {
      pushRow(rows, 'Mode', 'Declarative card (invalid spec)')
      if (isInteractiveStatus) {
        unsupported = 'incomplete_scope'
        warning = 'Card schema is invalid or incomplete; submission is disabled.'
        actions.push({ id: 'dismiss', style: 'secondary' })
      }
      genui = {
        mode: 'spec',
        interaction: entry.interaction,
        fields: [],
        submitActions: [],
        canSave: false,
        blockedReasons: ['invalid_spec'],
      }
    } else {
      const spec = specCheck.value
      if (spec.subtitle) {
        const sub = sanitizeLine(interpolateGenUiText(spec.subtitle, stateObj), MAX_SUMMARY_CHARS)
        if (sub) pushRow(rows, 'Overview', sub)
      }
      const collected = collectSpecNodes(spec, stateObj, helpers)
      for (const r of collected.rows) rows.push(r)

      if (entry.submission) {
        pushRow(
          rows,
          'Submitted',
          sanitizeLine(entry.submission.summary ?? entry.submission.action, MAX_SUMMARY_CHARS),
        )
      }

      const blocked = collected.blockedReasons.length > 0
      const hasEnabledSubmit = collected.submitActions.some((a) => !a.disabled)
      const canSave = isInteractiveStatus && !blocked && collected.fields.length > 0

      if (isInteractiveStatus) {
        if (blocked) {
          unsupported = 'incomplete_scope'
          warning = collected.blockedReasons.includes('sensitive_field')
            ? 'Sensitive or password-like fields are blocked from inline collection. Submission is disabled.'
            : 'Card includes unsupported interactive controls; submission is disabled to prevent sending partial data.'
        } else {
          if (canSave) {
            actions.push({ id: 'save', style: 'secondary' })
          }
          if (hasEnabledSubmit) {
            actions.push({ id: 'submit', style: 'primary', confirm: true })
          }
        }
        actions.push({ id: 'dismiss', style: 'secondary' })
      }

      genui = {
        mode: 'spec',
        interaction: entry.interaction,
        fields: collected.fields,
        submitActions: blocked ? [] : collected.submitActions,
        canSave,
        ...(blocked ? { blockedReasons: collected.blockedReasons } : {}),
      }
    }
  }

  const summary =
    entry.status === 'waiting'
      ? entry.mode === 'html'
        ? 'Waiting · HTML card (dismiss only)'
        : 'Waiting for your response'
      : entry.status === 'active'
        ? 'Interactive card'
        : entry.status === 'submitted'
          ? sanitizeLine(entry.submission?.summary ?? 'Submitted', MAX_SUMMARY_CHARS)
          : entry.status === 'dismissed'
            ? 'Dismissed'
            : 'Error / expired'

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    mode: entry.mode,
    interaction: entry.interaction,
    status: entry.status,
    title: entry.title,
    state: stateObj,
    submission: entry.submission ?? null,
    // Bind spec structure for spec cards; for HTML cards bind only metadata & fallback, never raw html size/script.
    spec: entry.mode === 'spec' ? (entry.spec ?? null) : null,
    fallbackMarkdown: entry.mode === 'html' ? (entry.fallbackMarkdown ?? null) : null,
  })

  const review: WireReview = {
    kind: 'genui',
    status,
    digest,
    risk: isWaiting ? 'caution' : 'info',
    op: entry.mode,
    summary,
    rows,
    ...(previewText ? { preview: previewText } : {}),
    ...(warning ? { warning } : {}),
    actions,
    ...(unsupported ? { unsupported } : {}),
    genui,
  }

  return {
    title: sanitizeLine(`GenUI · ${cleanTitle}`, MAX_TITLE_CHARS),
    body: buildBody(review),
    review,
  }
}

/**
 * Validates client-supplied GenUI field edits against the projected editable field schema,
 * merges them on top of authoritative `entry.state`, and checks the target submit button.
 */
export function validateAndMergeGenUiState(
  entry: GenUiEntry,
  projectedGenUi: WireGenUi,
  rawState: unknown,
  actionId: string | undefined,
  helpers: GenUiProjectHelpers,
):
  | {
      ok: true
      mergedState: GenUiState
      label?: string
      summary?: string
    }
  | { ok: false; code: 'invalid_request' | 'operation_restricted' | 'unexpected_field' } {
  if (entry.mode !== 'spec' || !entry.spec) {
    return { ok: false, code: 'operation_restricted' }
  }
  if ((projectedGenUi.blockedReasons?.length ?? 0) > 0) {
    return { ok: false, code: 'operation_restricted' }
  }
  if (typeof rawState !== 'object' || rawState === null || Array.isArray(rawState)) {
    return { ok: false, code: 'invalid_request' }
  }

  const fieldMap = new Map(projectedGenUi.fields.map((f) => [f.key, f]))
  const incoming = rawState as Record<string, unknown>
  const merged: GenUiState = {
    ...(entry.state && typeof entry.state === 'object' ? entry.state : {}),
  }

  for (const [key, val] of Object.entries(incoming)) {
    const field = fieldMap.get(key)
    if (!field) {
      return { ok: false, code: 'unexpected_field' }
    }
    switch (field.kind) {
      case 'switch':
        if (typeof val !== 'boolean') return { ok: false, code: 'invalid_request' }
        merged[key] = val
        break

      case 'select':
      case 'segmented':
      case 'radio_group': {
        if (typeof val !== 'string') return { ok: false, code: 'invalid_request' }
        if (!field.options?.some((o) => o.value === val)) {
          return { ok: false, code: 'invalid_request' }
        }
        merged[key] = val
        break
      }

      case 'checkbox_group': {
        if (!Array.isArray(val) || val.length > MAX_FIELD_OPTIONS) {
          return { ok: false, code: 'invalid_request' }
        }
        const allowed = new Set(field.options?.map((o) => o.value) ?? [])
        const deduped: string[] = []
        const seen = new Set<string>()
        for (const item of val) {
          if (typeof item !== 'string' || !allowed.has(item)) {
            return { ok: false, code: 'invalid_request' }
          }
          if (!seen.has(item)) {
            seen.add(item)
            deduped.push(item)
          }
        }
        merged[key] = deduped
        break
      }

      case 'slider':
      case 'number_input': {
        if (typeof val !== 'number' || !Number.isFinite(val)) {
          return { ok: false, code: 'invalid_request' }
        }
        if (field.min !== undefined && val < field.min) {
          return { ok: false, code: 'invalid_request' }
        }
        if (field.max !== undefined && val > field.max) {
          return { ok: false, code: 'invalid_request' }
        }
        merged[key] = val
        break
      }

      case 'text_input': {
        if (typeof val !== 'string') return { ok: false, code: 'invalid_request' }
        const maxLen = field.maxLength ?? GENUI_LIMITS.maxTextChars
        if (val.length > maxLen || FORBIDDEN_INPUT_RE.test(val)) {
          return { ok: false, code: 'invalid_request' }
        }
        merged[key] = val
        break
      }

      case 'date_picker': {
        if (typeof val !== 'string') return { ok: false, code: 'invalid_request' }
        if (val !== '' && !DATE_RE.test(val)) {
          return { ok: false, code: 'invalid_request' }
        }
        merged[key] = val
        break
      }
    }
  }

  const stateCheck = validateGenUiState(merged)
  if (!stateCheck.ok) {
    return { ok: false, code: 'invalid_request' }
  }

  if (actionId === undefined) {
    return { ok: true, mergedState: stateCheck.value }
  }

  if (!GENUI_KEY_PATTERN.test(actionId)) {
    return { ok: false, code: 'invalid_request' }
  }
  const specCheck = validateGenUiSpec(entry.spec)
  if (!specCheck.ok) {
    return { ok: false, code: 'operation_restricted' }
  }
  const collected = collectSpecNodes(specCheck.value, stateCheck.value, helpers)
  if (collected.blockedReasons.length > 0) {
    return { ok: false, code: 'operation_restricted' }
  }
  const button = collected.submitButtonMap.get(actionId)
  if (!button) {
    return { ok: false, code: 'operation_restricted' }
  }
  if (button.disabledWhen && evalGenUiCondition(button.disabledWhen, stateCheck.value)) {
    return { ok: false, code: 'operation_restricted' }
  }

  const label = helpers.sanitizeLine(interpolateGenUiText(button.label, stateCheck.value), 80)
  const summarySource = button.summaryTemplate ?? specCheck.value.footer?.summaryTemplate
  const summary = summarySource
    ? helpers.sanitizeLine(interpolateGenUiText(summarySource, stateCheck.value), MAX_SUMMARY_CHARS)
    : undefined

  return {
    ok: true,
    mergedState: stateCheck.value,
    ...(label ? { label } : {}),
    ...(summary ? { summary } : {}),
  }
}
