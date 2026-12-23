// Pure internal projection & validation helpers for in-session GenUI (`GenUiEntry`) cards.
// Tier-1 declarative specs project to structured display rows and safe editable controls.
// Tier-2 HTML cards NEVER expose raw HTML source in thread projections: only sanitized fallback
// text + dismiss, while binding an irreversible digest of HTML and state for explicit local open.
import { ARTIFACT_ID } from '@shared/artifacts'
import {
  evalGenUiCondition,
  evalGenUiExpr,
  GENUI_KEY_PATTERN,
  GENUI_LIMITS,
  interpolateGenUiText,
  validateGenUiHtml,
  validateGenUiSpec,
  validateGenUiState,
  type GenUiButtonNode,
  type GenUiNode,
  type GenUiScalar,
  type GenUiSpec,
  type GenUiState,
  type GenUiTone,
  type GenUiValue,
  type GenUiVisibleWhen,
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

export interface WireGenUiTabScope {
  groupId: string
  tabId: string
}

export interface WireGenUiTabOption {
  id: string
  label: string
}

export interface WireGenUiTabGroup {
  id: string
  defaultTab: string
  tabs: WireGenUiTabOption[]
  tabScope?: WireGenUiTabScope[]
}

export interface WireGenUiInfoRow {
  label: string
  value: string
  warning?: string
  mono?: boolean
  tabScope?: WireGenUiTabScope[]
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
  tabScope?: WireGenUiTabScope[]
}

export interface WireGenUiCondition {
  key: string
  eq?: GenUiScalar
  neq?: GenUiScalar
  truthy?: boolean
  in?: GenUiScalar[]
}

export interface WireGenUiTableColumn {
  key: string
  label: string
  numeric?: boolean
  sortable?: boolean
  mono?: boolean
}

export interface WireGenUiTableFilter {
  label: string
  key: string
  value: GenUiScalar
}

export interface WireGenUiTableRow {
  id: string
  cells: Record<string, GenUiScalar>
}

export interface WireGenUiTableSort {
  key: string
  desc?: boolean
}

export interface WireGenUiTable {
  id: string
  title?: string
  columns: WireGenUiTableColumn[]
  rows: WireGenUiTableRow[]
  searchable?: boolean
  searchPlaceholder?: string
  filters?: WireGenUiTableFilter[]
  selectable: 'none' | 'single' | 'multi'
  bindSelection?: string
  defaultSort?: WireGenUiTableSort
  value?: string | string[]
  tabScope?: WireGenUiTabScope[]
}

export interface WireGenUiChartPoint {
  label: string
  value: number
  tone?: GenUiTone
  note?: string
}

export interface WireGenUiChart {
  id: string
  title?: string
  chartType: 'bar' | 'line' | 'donut'
  data: WireGenUiChartPoint[]
  unit?: string
  bindSelected?: string
  height?: number
  value?: string
  tabScope?: WireGenUiTabScope[]
}

export interface WireGenUiSubmitAction {
  actionId: string
  label: string
  variant: 'primary' | 'subtle' | 'ghost' | 'danger'
  disabled?: boolean
  disabledWhen?: WireGenUiCondition
  tabScope?: WireGenUiTabScope[]
}

export interface WireGenUi {
  mode: 'spec' | 'html'
  interaction: 'passive' | 'blocking'
  subtitle?: string
  tabGroups?: WireGenUiTabGroup[]
  infoRows?: WireGenUiInfoRow[]
  fields: WireGenUiField[]
  tables?: WireGenUiTable[]
  charts?: WireGenUiChart[]
  submitActions: WireGenUiSubmitAction[]
  canSave: boolean
  canPromote?: boolean
  hasArtifact?: boolean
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
const MAX_TABLES = 8
const MAX_CHARTS = 8
const MAX_TAB_GROUPS = 6
const MAX_SUBMIT_ACTIONS = 6
const MAX_MERGE_PASSES = 6
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/
const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype'])

function isSafeStateKey(key: string): boolean {
  return GENUI_KEY_PATTERN.test(key) && !FORBIDDEN_KEYS.has(key)
}

function sanitizeScalar(
  value: unknown,
  sanitizeLine: GenUiProjectHelpers['sanitizeLine'],
  maxChars = 240,
): GenUiScalar {
  if (typeof value === 'string') return sanitizeLine(value, maxChars)
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value === 'boolean') return value
  return null
}

function sanitizeCondition(
  cond: GenUiVisibleWhen | undefined,
  sanitizeLine: GenUiProjectHelpers['sanitizeLine'],
): WireGenUiCondition | undefined {
  if (!cond || !isSafeStateKey(cond.key)) return undefined
  const out: WireGenUiCondition = { key: cond.key }
  if (cond.eq !== undefined) out.eq = sanitizeScalar(cond.eq, sanitizeLine, 160)
  if (cond.neq !== undefined) out.neq = sanitizeScalar(cond.neq, sanitizeLine, 160)
  if (typeof cond.truthy === 'boolean') out.truthy = cond.truthy
  if (Array.isArray(cond.in)) {
    out.in = cond.in
      .slice(0, MAX_FIELD_OPTIONS)
      .map((item) => sanitizeScalar(item, sanitizeLine, 160))
  }
  return out
}

// Block password, secret, token, OTP, or financial credential collection in inline GenUI forms.
const SENSITIVE_FIELD_RE =
  /\b(?:pass(?:word|wd|phrase)?|secret|token|api[-_]?key|private[-_]?key|credential|otp|pin|ssn|cvv|credit[-_]?card|seed[-_]?phrase)\b|密码|口令|密钥|令牌|验证码|私钥/i

// Allow tabs/newlines in text inputs while blocking NUL, other control chars, and lone surrogates.
// eslint-disable-next-line no-control-regex
const FORBIDDEN_INPUT_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u

function matchesSensitive(value: string): boolean {
  return SENSITIVE_FIELD_RE.test(value) || SENSITIVE_FIELD_RE.test(value.replace(/[_.-]+/g, ' '))
}

function isSensitiveField(key: string, label: string, placeholder?: string): boolean {
  return (
    matchesSensitive(key) ||
    matchesSensitive(label) ||
    (placeholder !== undefined && matchesSensitive(placeholder))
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
  options?: readonly WireGenUiOption[],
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
      if (typeof raw === 'string' && raw !== '') return raw
      return options?.[0]?.value ?? ''
    case 'radio_group':
    case 'text_input':
    case 'date_picker':
      return typeof raw === 'string' ? raw : ''
  }
}

function specHasSubmitButton(spec: GenUiSpec): boolean {
  const checkNodes = (nodes: readonly GenUiNode[], depth: number): boolean => {
    if (depth > GENUI_LIMITS.maxDepth) return false
    for (const node of nodes) {
      if (!node || typeof node !== 'object') continue
      if (node.type === 'button' && (!node.behavior || node.behavior === 'submit')) return true
      if (node.type === 'stack' || node.type === 'grid' || node.type === 'section') {
        if (checkNodes(node.children, depth + 1)) return true
      } else if (node.type === 'tabs') {
        for (const tab of node.tabs) {
          if (checkNodes(tab.children, depth + 1)) return true
        }
      }
    }
    return false
  }
  if (checkNodes(spec.body, 0)) return true
  if (spec.footer?.actions) {
    return spec.footer.actions.some((btn) => !btn.behavior || btn.behavior === 'submit')
  }
  return false
}

function collectSpecNodes(
  spec: GenUiSpec,
  state: GenUiState,
  helpers: GenUiProjectHelpers,
): {
  tabGroups: WireGenUiTabGroup[]
  infoRows: WireGenUiInfoRow[]
  fields: WireGenUiField[]
  tables: WireGenUiTable[]
  charts: WireGenUiChart[]
  submitActions: WireGenUiSubmitAction[]
  submitButtonMap: Map<string, GenUiButtonNode>
  blockedReasons: string[]
} {
  const { sanitizeLine } = helpers
  const tabGroups: WireGenUiTabGroup[] = []
  const infoRows: WireGenUiInfoRow[] = []
  const fields: WireGenUiField[] = []
  const tables: WireGenUiTable[] = []
  const charts: WireGenUiChart[] = []
  const seenKeys = new Set<string>()
  const seenWidgetIds = new Set<string>()
  let editableCount = 0
  const submitActions: WireGenUiSubmitAction[] = []
  const submitButtonMap = new Map<string, GenUiButtonNode>()
  const blockedSet = new Set<string>()

  const addBlocked = (reason: string) => {
    blockedSet.add(reason)
  }

  const nextWidgetId = (rawId: string | undefined, prefix: string, index: number): string => {
    if (typeof rawId === 'string') {
      const cleaned = sanitizeLine(rawId, 64)
      if (cleaned && GENUI_KEY_PATTERN.test(cleaned) && !seenWidgetIds.has(cleaned)) {
        seenWidgetIds.add(cleaned)
        return cleaned
      }
    }
    let fallback = `${prefix}_${index}`
    while (seenWidgetIds.has(fallback)) {
      fallback = `${fallback}_x`
    }
    seenWidgetIds.add(fallback)
    return fallback
  }

  const cloneScope = (scope: readonly WireGenUiTabScope[]): WireGenUiTabScope[] | undefined =>
    scope.length > 0 ? scope.map((s) => ({ groupId: s.groupId, tabId: s.tabId })) : undefined

  const pushDisplayRow = (
    label: string,
    value: string,
    scope: readonly WireGenUiTabScope[],
    extra?: { warning?: string; mono?: boolean },
  ) => {
    if (infoRows.length >= MAX_DISPLAY_ROWS) return
    const cleanLabel = sanitizeLine(label, 80)
    const cleanValue = sanitizeLine(value, 320)
    if (!cleanLabel || !cleanValue) return
    const cleanWarning = extra?.warning ? sanitizeLine(extra.warning, 260) : undefined
    const tabScope = cloneScope(scope)
    infoRows.push({
      label: cleanLabel,
      value: cleanValue,
      ...(cleanWarning ? { warning: cleanWarning } : {}),
      ...(extra?.mono ? { mono: true } : {}),
      ...(tabScope ? { tabScope } : {}),
    })
  }

  const pushSubmitButton = (btn: GenUiButtonNode, scope: readonly WireGenUiTabScope[]) => {
    if (btn.behavior && btn.behavior !== 'submit') return
    if (!isSafeStateKey(btn.actionId) || submitButtonMap.has(btn.actionId)) return
    if (submitActions.length >= MAX_SUBMIT_ACTIONS) {
      addBlocked('too_many_actions')
      return
    }
    const label = sanitizeLine(interpolateGenUiText(btn.label, state), 80)
    if (!label) return
    const disabled = btn.disabledWhen ? evalGenUiCondition(btn.disabledWhen, state) : false
    const disabledWhen = sanitizeCondition(btn.disabledWhen, sanitizeLine)
    const tabScope = cloneScope(scope)
    submitButtonMap.set(btn.actionId, btn)
    submitActions.push({
      actionId: btn.actionId,
      label,
      variant: btn.variant ?? 'primary',
      ...(disabled ? { disabled: true } : {}),
      ...(disabledWhen ? { disabledWhen } : {}),
      ...(tabScope ? { tabScope } : {}),
    })
  }

  const walk = (
    nodes: readonly GenUiNode[],
    depth: number,
    sectionPrefix: string | undefined,
    tabScope: readonly WireGenUiTabScope[],
  ) => {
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
          walk(node.children, depth + 1, sectionPrefix, tabScope)
          break

        case 'section': {
          const secTitle = sanitizeLine(interpolateGenUiText(node.title, state), 80)
          if (node.subtitle) {
            pushDisplayRow(
              secTitle || 'Section',
              sanitizeLine(interpolateGenUiText(node.subtitle, state), 240),
              tabScope,
            )
          }
          walk(node.children, depth + 1, secTitle || sectionPrefix, tabScope)
          break
        }

        case 'tabs': {
          if (tabGroups.length >= MAX_TAB_GROUPS) {
            addBlocked('too_many_tabs')
            break
          }
          const groupId = nextWidgetId(node.id, 'tabs', tabGroups.length)
          const tabOptions: WireGenUiTabOption[] = []
          const seenTabIds = new Set<string>()
          const validTabs: { id: string; children: readonly GenUiNode[] }[] = []
          for (let tIdx = 0; tIdx < node.tabs.length && tIdx < GENUI_LIMITS.maxTabs; tIdx++) {
            const tab = node.tabs[tIdx]!
            const rawTabId = typeof tab.id === 'string' ? sanitizeLine(tab.id, 64) : ''
            const tabId = rawTabId && !seenTabIds.has(rawTabId) ? rawTabId : `tab_${tIdx}`
            const tabLabel =
              sanitizeLine(interpolateGenUiText(tab.label, state), 60) || `Tab ${tIdx + 1}`
            seenTabIds.add(tabId)
            tabOptions.push({ id: tabId, label: tabLabel })
            validTabs.push({ id: tabId, children: tab.children })
          }
          if (tabOptions.length === 0) break
          const defaultTab =
            tabOptions.find((t) => t.id === node.defaultTab)?.id ?? tabOptions[0]!.id
          const parentScope = cloneScope(tabScope)
          tabGroups.push({
            id: groupId,
            defaultTab,
            tabs: tabOptions,
            ...(parentScope ? { tabScope: parentScope } : {}),
          })
          for (const tab of validTabs) {
            walk(tab.children, depth + 1, sectionPrefix, [...tabScope, { groupId, tabId: tab.id }])
          }
          break
        }

        case 'divider':
          break

        case 'text': {
          const text = sanitizeLine(interpolateGenUiText(node.content, state), 300)
          if (text) {
            pushDisplayRow(sectionPrefix || 'Info', text, tabScope, { mono: node.mono === true })
          }
          break
        }

        case 'badge': {
          const text = sanitizeLine(interpolateGenUiText(node.text, state), 80)
          if (text) pushDisplayRow(sectionPrefix || 'Badge', text, tabScope)
          break
        }

        case 'callout': {
          const label = sanitizeLine(
            node.title ? interpolateGenUiText(node.title, state) : sectionPrefix || 'Notice',
            60,
          )
          const content = sanitizeLine(interpolateGenUiText(node.content, state), 300)
          if (content) {
            pushDisplayRow(label || 'Notice', content, tabScope, {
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
          const suffixClean = node.suffix ? sanitizeLine(node.suffix, 16) : ''
          const suffix = suffixClean
            ? /^\s/.test(node.suffix!)
              ? ` ${suffixClean}`
              : suffixClean
            : ''
          const deltaRaw = node.deltaExpr ? evalGenUiExpr(node.deltaExpr, state) : node.delta
          const deltaText =
            deltaRaw !== undefined && deltaRaw !== null ? formatScalar(deltaRaw) : ''
          const full = `${prefix}${formatted}${suffix}${deltaText ? ` (${deltaText})` : ''}`.trim()
          if (label && full) pushDisplayRow(label, full, tabScope)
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
          pushDisplayRow(label || 'Progress', `${num} / ${max} (${pct}%)`, tabScope)
          break
        }

        case 'kv': {
          for (const item of node.items.slice(0, GENUI_LIMITS.maxKvItems)) {
            const label = sanitizeLine(interpolateGenUiText(item.label, state), 60)
            const rawVal = item.expr
              ? evalGenUiExpr(item.expr, state)
              : typeof item.value === 'string'
                ? interpolateGenUiText(item.value, state)
                : item.value
            const text = sanitizeLine(formatScalar(rawVal), 240)
            if (label && text) pushDisplayRow(label, text, tabScope, { mono: item.mono === true })
          }
          break
        }

        case 'table': {
          if (tables.length >= MAX_TABLES) {
            addBlocked('too_many_tables')
            break
          }
          const selectable = node.selectable ?? 'none'
          const hasBindKey = node.bindSelection !== undefined
          if (hasBindKey && !isSafeStateKey(node.bindSelection!)) {
            addBlocked('invalid_field_key')
            break
          }
          const isBound = selectable !== 'none' && hasBindKey
          const title = sectionPrefix ? sanitizeLine(sectionPrefix, 80) : undefined
          const searchPlaceholder =
            typeof node.searchPlaceholder === 'string'
              ? sanitizeLine(node.searchPlaceholder, 80)
              : undefined

          if (isBound) {
            const bindKey = node.bindSelection!
            if (seenKeys.has(bindKey)) {
              addBlocked('duplicate_field_key')
              break
            }
            if (editableCount >= MAX_EDITABLE_FIELDS) {
              addBlocked('too_many_fields')
              break
            }
            if (isSensitiveField(bindKey, title ?? '', searchPlaceholder)) {
              addBlocked('sensitive_field')
              break
            }
          }

          const columns: WireGenUiTableColumn[] = []
          const seenColKeys = new Set<string>()
          for (const col of node.columns.slice(0, GENUI_LIMITS.maxTableColumns)) {
            const colKey = typeof col.key === 'string' ? col.key.trim() : ''
            const colLabel = sanitizeLine(col.label, 80)
            if (!colKey || FORBIDDEN_KEYS.has(colKey) || seenColKeys.has(colKey) || !colLabel) {
              continue
            }
            seenColKeys.add(colKey)
            columns.push({
              key: colKey,
              label: colLabel,
              ...(col.numeric ? { numeric: true } : {}),
              ...(col.sortable ? { sortable: true } : {}),
              ...(col.mono ? { mono: true } : {}),
            })
          }
          if (columns.length === 0) {
            addBlocked('invalid_node')
            break
          }

          const filters: WireGenUiTableFilter[] = []
          const cellKeys = new Set<string>(seenColKeys)
          if (Array.isArray(node.filters)) {
            for (const f of node.filters.slice(0, GENUI_LIMITS.maxTableFilters)) {
              const fKey = typeof f.key === 'string' ? f.key.trim() : ''
              const fLabel = sanitizeLine(f.label, 40)
              if (!fKey || FORBIDDEN_KEYS.has(fKey) || !fLabel) continue
              cellKeys.add(fKey)
              filters.push({
                label: fLabel,
                key: fKey,
                value: sanitizeScalar(f.value, sanitizeLine, 120),
              })
            }
          }

          const tableRows: WireGenUiTableRow[] = []
          const seenRowIds = new Set<string>()
          for (let rIdx = 0; rIdx < node.rows.length && rIdx < GENUI_LIMITS.maxTableRows; rIdx++) {
            const rawRow = node.rows[rIdx]!
            const rawId = typeof rawRow.id === 'string' ? rawRow.id : ''
            if (isBound) {
              if (
                !rawId ||
                FORBIDDEN_INPUT_RE.test(rawId) ||
                sanitizeLine(rawId, 128) !== rawId ||
                seenRowIds.has(rawId)
              ) {
                addBlocked('invalid_option')
                continue
              }
            }
            const rowId = isBound ? rawId : sanitizeLine(rawId, 128) || `row_${rIdx}`
            seenRowIds.add(rowId)
            const cells: Record<string, GenUiScalar> = {}
            for (const key of cellKeys) {
              if (Object.hasOwn(rawRow, key)) {
                cells[key] = sanitizeScalar(rawRow[key], sanitizeLine, 240)
              }
            }
            tableRows.push({ id: rowId, cells })
          }

          const defaultSort =
            node.defaultSort && seenColKeys.has(node.defaultSort.key)
              ? {
                  key: node.defaultSort.key,
                  ...(node.defaultSort.desc ? { desc: true } : {}),
                }
              : undefined

          let value: string | string[] | undefined
          if (isBound) {
            const bindKey = node.bindSelection!
            seenKeys.add(bindKey)
            editableCount += 1
            const rawVal = state[bindKey]
            value =
              selectable === 'multi'
                ? Array.isArray(rawVal)
                  ? rawVal.filter((v): v is string => typeof v === 'string')
                  : []
                : typeof rawVal === 'string'
                  ? rawVal
                  : ''
          }

          const tableTabScope = cloneScope(tabScope)
          tables.push({
            id: nextWidgetId(node.id, 'table', tables.length),
            ...(title ? { title } : {}),
            columns,
            rows: tableRows,
            ...(node.searchable ? { searchable: true } : {}),
            ...(searchPlaceholder ? { searchPlaceholder } : {}),
            ...(filters.length > 0 ? { filters } : {}),
            selectable,
            ...(isBound ? { bindSelection: node.bindSelection } : {}),
            ...(defaultSort ? { defaultSort } : {}),
            ...(value !== undefined ? { value } : {}),
            ...(tableTabScope ? { tabScope: tableTabScope } : {}),
          })
          break
        }

        case 'chart': {
          if (charts.length >= MAX_CHARTS) {
            addBlocked('too_many_charts')
            break
          }
          const isBound = node.bindSelected !== undefined
          const title = sectionPrefix ? sanitizeLine(sectionPrefix, 80) : undefined
          if (isBound) {
            const bindKey = node.bindSelected!
            if (!isSafeStateKey(bindKey)) {
              addBlocked('invalid_field_key')
              break
            }
            if (seenKeys.has(bindKey)) {
              addBlocked('duplicate_field_key')
              break
            }
            if (editableCount >= MAX_EDITABLE_FIELDS) {
              addBlocked('too_many_fields')
              break
            }
            if (isSensitiveField(bindKey, title ?? '')) {
              addBlocked('sensitive_field')
              break
            }
          }

          const unit = typeof node.unit === 'string' ? sanitizeLine(node.unit, 24) : undefined
          const points: WireGenUiChartPoint[] = []
          const seenLabels = new Set<string>()
          for (
            let pIdx = 0;
            pIdx < node.data.length && pIdx < GENUI_LIMITS.maxChartPoints;
            pIdx++
          ) {
            const pt = node.data[pIdx]!
            if (!Number.isFinite(pt.value)) {
              addBlocked('invalid_option')
              continue
            }
            const cleanLabel = sanitizeLine(pt.label, 48)
            if (isBound) {
              if (
                !pt.label ||
                FORBIDDEN_INPUT_RE.test(pt.label) ||
                cleanLabel !== pt.label ||
                seenLabels.has(pt.label)
              ) {
                addBlocked('invalid_option')
                continue
              }
            }
            const label = isBound ? pt.label : cleanLabel || `#${pIdx + 1}`
            seenLabels.add(label)
            const note = typeof pt.note === 'string' ? sanitizeLine(pt.note, 120) : undefined
            points.push({
              label,
              value: pt.value,
              ...(pt.tone ? { tone: pt.tone } : {}),
              ...(note ? { note } : {}),
            })
          }

          if (points.length === 0) {
            addBlocked('empty_options')
            break
          }

          let value: string | undefined
          if (isBound) {
            const bindKey = node.bindSelected!
            seenKeys.add(bindKey)
            editableCount += 1
            const rawVal = state[bindKey]
            value = typeof rawVal === 'string' ? rawVal : ''
          }

          const chartTabScope = cloneScope(tabScope)
          charts.push({
            id: nextWidgetId(node.id, 'chart', charts.length),
            ...(title ? { title } : {}),
            chartType: node.chartType,
            data: points,
            ...(unit ? { unit } : {}),
            ...(isBound ? { bindSelected: node.bindSelected } : {}),
            ...(typeof node.height === 'number' && Number.isFinite(node.height)
              ? { height: Math.max(140, Math.min(360, Math.round(node.height))) }
              : {}),
            ...(value !== undefined ? { value } : {}),
            ...(chartTabScope ? { tabScope: chartTabScope } : {}),
          })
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
          if (!isSafeStateKey(node.bind)) {
            addBlocked('invalid_field_key')
            break
          }
          if (seenKeys.has(node.bind)) {
            addBlocked('duplicate_field_key')
            break
          }
          if (editableCount >= MAX_EDITABLE_FIELDS) {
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
          editableCount += 1
          const fieldTabScope = cloneScope(tabScope)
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
            value: sanitizeFieldValue(state[node.bind], node.type, min, options),
            ...(fieldTabScope ? { tabScope: fieldTabScope } : {}),
          })
          break
        }

        case 'button':
          pushSubmitButton(node, tabScope)
          break

        default:
          addBlocked('unsupported_node')
          break
      }
    }
  }

  walk(spec.body, 0, undefined, [])
  if (spec.footer?.actions) {
    for (const btn of spec.footer.actions) {
      if (evalGenUiCondition(btn.visibleWhen, state)) {
        pushSubmitButton(btn, [])
      }
    }
  }

  return {
    tabGroups,
    infoRows,
    fields,
    tables,
    charts,
    submitActions,
    submitButtonMap,
    blockedReasons: Array.from(blockedSet),
  }
}

function buildWireGenUiSpecPayload(
  spec: GenUiSpec,
  stateObj: GenUiState,
  interaction: 'passive' | 'blocking',
  isInteractiveStatus: boolean,
  helpers: GenUiProjectHelpers,
): {
  genui: WireGenUi
  blocked: boolean
  blockedReasons: string[]
  hasPossibleSubmit: boolean
} {
  const subtitle = spec.subtitle
    ? helpers.sanitizeLine(interpolateGenUiText(spec.subtitle, stateObj), MAX_SUMMARY_CHARS) ||
      undefined
    : undefined
  const collected = collectSpecNodes(spec, stateObj, helpers)
  const blocked = collected.blockedReasons.length > 0
  const hasEditableBindings =
    collected.fields.length > 0 ||
    collected.tables.some((t) => t.selectable !== 'none' && Boolean(t.bindSelection)) ||
    collected.charts.some((c) => Boolean(c.bindSelected))
  const hasPossibleSubmit =
    collected.submitActions.some(
      (a) => !a.disabled || Boolean(a.disabledWhen && hasEditableBindings),
    ) ||
    (hasEditableBindings && specHasSubmitButton(spec))
  const canSave = isInteractiveStatus && !blocked && hasEditableBindings

  return {
    genui: {
      mode: 'spec',
      interaction,
      ...(subtitle ? { subtitle } : {}),
      ...(collected.tabGroups.length > 0 ? { tabGroups: collected.tabGroups } : {}),
      ...(collected.infoRows.length > 0 ? { infoRows: collected.infoRows } : {}),
      fields: collected.fields,
      ...(collected.tables.length > 0 ? { tables: collected.tables } : {}),
      ...(collected.charts.length > 0 ? { charts: collected.charts } : {}),
      submitActions: blocked ? [] : collected.submitActions,
      canSave,
      ...(blocked ? { blockedReasons: collected.blockedReasons } : {}),
    },
    blocked,
    blockedReasons: collected.blockedReasons,
    hasPossibleSubmit,
  }
}

export interface GenUiProjectOptions {
  allowLocalHtmlWindow?: boolean
}

export function projectGenUiEntry(
  entry: GenUiEntry,
  helpers: GenUiProjectHelpers,
  options?: GenUiProjectOptions,
): ProjectedReviewEntry {
  const { sanitizeLine, sanitizeMultiline, computeDigest, buildBody, pushRow } = helpers
  const cleanTitle = sanitizeLine(entry.title, MAX_TITLE_CHARS) || 'Interactive card'
  const isWaiting = entry.status === 'waiting'
  const isActive = entry.status === 'active'
  const isInteractiveStatus = isWaiting || isActive
  const stateObj: GenUiState = entry.state && typeof entry.state === 'object' ? entry.state : {}
  const hasArtifact = typeof entry.artifactId === 'string' && ARTIFACT_ID.test(entry.artifactId)
  const htmlWindowAllowed = options?.allowLocalHtmlWindow === true
  const validHtml = entry.mode === 'html' && validateGenUiHtml(entry.html).ok
  const canPromoteHtml =
    entry.mode === 'html' && !hasArtifact && entry.status !== 'error' && validHtml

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
    // STRICT SECURITY: NEVER execute or expose raw entry.html source in thread projections.
    const canOpenLocalHtml = htmlWindowAllowed && validHtml && entry.status !== 'error'
    pushRow(
      rows,
      'Mode',
      canOpenLocalHtml
        ? 'HTML micro-app (isolated offline window)'
        : 'HTML micro-app (not executed in GPUI)',
    )
    pushRow(rows, 'Interaction', entry.interaction)
    if (entry.submission) {
      pushRow(rows, 'Submitted', entry.submission.summary ?? entry.submission.action)
    }
    const fallback = entry.fallbackMarkdown
      ? sanitizeMultiline(entry.fallbackMarkdown, MAX_PREVIEW_CHARS)
      : { text: '', truncated: false }
    if (fallback.text) previewText = fallback.text

    if (isInteractiveStatus) {
      if (!canOpenLocalHtml) {
        unsupported = 'unsupported_kind'
        warning =
          'HTML micro-apps are not executed in GPUI for safety. Showing fallback text only; you may dismiss this card.'
      }
      actions.push({ id: 'dismiss', style: 'secondary' })
    }
    if (hasArtifact) {
      actions.push({ id: 'open', style: 'secondary' })
    }
    genui = {
      mode: 'html',
      interaction: entry.interaction,
      fields: [],
      submitActions: [],
      canSave: false,
      ...(canPromoteHtml ? { canPromote: true } : {}),
      ...(hasArtifact ? { hasArtifact: true } : {}),
      ...(isInteractiveStatus && !canOpenLocalHtml
        ? { blockedReasons: ['html_mode_not_executed'] }
        : {}),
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
      const built = buildWireGenUiSpecPayload(
        spec,
        stateObj,
        entry.interaction,
        isInteractiveStatus,
        helpers,
      )

      if (entry.submission) {
        pushRow(
          rows,
          'Submitted',
          sanitizeLine(entry.submission.summary ?? entry.submission.action, MAX_SUMMARY_CHARS),
        )
      }

      if (isInteractiveStatus) {
        if (built.blocked) {
          unsupported = 'incomplete_scope'
          warning = built.blockedReasons.includes('sensitive_field')
            ? 'Sensitive or password-like fields are blocked from inline collection. Submission is disabled.'
            : 'Card includes unsupported or invalid interactive controls; submission is disabled to prevent sending partial data.'
        } else {
          if (built.genui.canSave) {
            actions.push({ id: 'save', style: 'secondary' })
          }
          if (built.hasPossibleSubmit) {
            actions.push({ id: 'submit', style: 'primary' })
          }
        }
        actions.push({ id: 'dismiss', style: 'secondary' })
      }
      if (hasArtifact) {
        actions.push({ id: 'open', style: 'secondary' })
      }

      genui = hasArtifact ? { ...built.genui, hasArtifact: true } : built.genui
    }
  }

  const summary =
    entry.status === 'waiting'
      ? entry.mode === 'html'
        ? htmlWindowAllowed && validHtml
          ? 'Waiting · HTML interactive card'
          : 'Waiting · HTML card (dismiss only)'
        : 'Waiting for your response'
      : entry.status === 'active'
        ? 'Interactive card'
        : entry.status === 'submitted'
          ? sanitizeLine(entry.submission?.summary ?? 'Submitted', MAX_SUMMARY_CHARS)
          : entry.status === 'dismissed'
            ? 'Dismissed'
            : 'Error / expired'

  const htmlDigest =
    entry.mode === 'html' && typeof entry.html === 'string'
      ? computeDigest({ kind: 'genui_html_source', html: entry.html })
      : null

  const digest = computeDigest({
    kind: entry.kind,
    id: entry.id,
    mode: entry.mode,
    interaction: entry.interaction,
    status: entry.status,
    title: entry.title,
    state: stateObj,
    artifactId: hasArtifact ? entry.artifactId : null,
    submission: entry.submission ?? null,
    // Bind spec structure for spec cards; for HTML cards bind an irreversible HTML hash plus
    // metadata & fallback, never leaking raw HTML source into the projected payload.
    spec: entry.mode === 'spec' ? (entry.spec ?? null) : null,
    htmlDigest,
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

type BoundControl =
  | { kind: 'field'; field: WireGenUiField }
  | { kind: 'table'; selectable: 'single' | 'multi'; allowedIds: Set<string> }
  | { kind: 'chart'; allowedLabels: Set<string> }

function buildBoundControls(
  fields: readonly WireGenUiField[],
  tables: readonly WireGenUiTable[] | undefined,
  charts: readonly WireGenUiChart[] | undefined,
): Map<string, BoundControl> {
  const map = new Map<string, BoundControl>()
  for (const field of fields) {
    map.set(field.key, { kind: 'field', field })
  }
  for (const table of tables ?? []) {
    if (table.selectable !== 'none' && table.bindSelection) {
      map.set(table.bindSelection, {
        kind: 'table',
        selectable: table.selectable,
        allowedIds: new Set(table.rows.map((r) => r.id)),
      })
    }
  }
  for (const chart of charts ?? []) {
    if (chart.bindSelected) {
      map.set(chart.bindSelected, {
        kind: 'chart',
        allowedLabels: new Set(chart.data.map((p) => p.label)),
      })
    }
  }
  return map
}

function validateBoundValue(
  control: BoundControl,
  val: unknown,
): { ok: true; value: GenUiValue } | { ok: false } {
  if (control.kind === 'table') {
    if (control.selectable === 'single') {
      if (typeof val !== 'string') return { ok: false }
      if (val !== '' && !control.allowedIds.has(val)) return { ok: false }
      return { ok: true, value: val }
    }
    if (
      !Array.isArray(val) ||
      val.length > GENUI_LIMITS.maxTableRows ||
      val.length > control.allowedIds.size
    ) {
      return { ok: false }
    }
    const deduped: string[] = []
    const seen = new Set<string>()
    for (const item of val) {
      if (typeof item !== 'string' || !control.allowedIds.has(item)) {
        return { ok: false }
      }
      if (!seen.has(item)) {
        seen.add(item)
        deduped.push(item)
      }
    }
    return { ok: true, value: deduped }
  }

  if (control.kind === 'chart') {
    if (typeof val !== 'string') return { ok: false }
    if (val !== '' && !control.allowedLabels.has(val)) return { ok: false }
    return { ok: true, value: val }
  }

  const { field } = control
  switch (field.kind) {
    case 'switch':
      if (typeof val !== 'boolean') return { ok: false }
      return { ok: true, value: val }

    case 'select':
    case 'segmented':
    case 'radio_group': {
      if (typeof val !== 'string') return { ok: false }
      if (!field.options?.some((o) => o.value === val)) return { ok: false }
      return { ok: true, value: val }
    }

    case 'checkbox_group': {
      if (!Array.isArray(val) || val.length > MAX_FIELD_OPTIONS) return { ok: false }
      const allowed = new Set(field.options?.map((o) => o.value) ?? [])
      const deduped: string[] = []
      const seen = new Set<string>()
      for (const item of val) {
        if (typeof item !== 'string' || !allowed.has(item)) return { ok: false }
        if (!seen.has(item)) {
          seen.add(item)
          deduped.push(item)
        }
      }
      return { ok: true, value: deduped }
    }

    case 'slider':
    case 'number_input': {
      if (typeof val !== 'number' || !Number.isFinite(val)) return { ok: false }
      if (field.min !== undefined && val < field.min) return { ok: false }
      if (field.max !== undefined && val > field.max) return { ok: false }
      return { ok: true, value: val }
    }

    case 'text_input': {
      if (typeof val !== 'string') return { ok: false }
      const maxLen = field.maxLength ?? GENUI_LIMITS.maxTextChars
      if (val.length > maxLen || FORBIDDEN_INPUT_RE.test(val)) return { ok: false }
      return { ok: true, value: val }
    }

    case 'date_picker': {
      if (typeof val !== 'string') return { ok: false }
      if (val !== '' && !DATE_RE.test(val)) return { ok: false }
      return { ok: true, value: val }
    }
  }
}

/**
 * Validates client-supplied GenUI edits against BOTH the displayed card projection
 * and the authoritative `entry.spec` (iteratively unlocking `visibleWhen` controls
 * revealed by valid edits), merges them on top of authoritative `entry.state`,
 * and checks the target submit button when submitting.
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

  const specCheck = validateGenUiSpec(entry.spec)
  if (!specCheck.ok) {
    return { ok: false, code: 'operation_restricted' }
  }

  const authoritativeState: GenUiState =
    entry.state && typeof entry.state === 'object' ? entry.state : {}
  const displayedControls = buildBoundControls(
    projectedGenUi.fields,
    projectedGenUi.tables,
    projectedGenUi.charts,
  )

  const incoming = rawState as Record<string, unknown>
  const remaining = new Map<string, unknown>()
  for (const [key, val] of Object.entries(incoming)) {
    if (!isSafeStateKey(key)) {
      return { ok: false, code: 'unexpected_field' }
    }
    remaining.set(key, val)
  }

  const merged: GenUiState = { ...authoritativeState }
  const appliedKeys = new Set<string>()

  for (let pass = 0; pass < MAX_MERGE_PASSES; pass++) {
    const current = collectSpecNodes(specCheck.value, merged, helpers)
    if (current.blockedReasons.length > 0) {
      return { ok: false, code: 'operation_restricted' }
    }
    if (remaining.size === 0) break

    const specControls = buildBoundControls(current.fields, current.tables, current.charts)
    let progressed = false
    for (const [key, val] of Array.from(remaining.entries())) {
      const specControl = specControls.get(key)
      if (!specControl) continue
      if (pass === 0) {
        const displayed = displayedControls.get(key)
        if (!displayed) {
          return { ok: false, code: 'unexpected_field' }
        }
        if (displayed.kind !== specControl.kind) {
          return { ok: false, code: 'operation_restricted' }
        }
        const dispCheck = validateBoundValue(displayed, val)
        if (!dispCheck.ok) {
          return { ok: false, code: 'invalid_request' }
        }
      }
      const specValCheck = validateBoundValue(specControl, val)
      if (!specValCheck.ok) {
        return { ok: false, code: 'invalid_request' }
      }
      merged[key] = specValCheck.value
      remaining.delete(key)
      appliedKeys.add(key)
      progressed = true
    }
    if (!progressed) break
  }

  if (remaining.size > 0) {
    return { ok: false, code: 'unexpected_field' }
  }

  const stateCheck = validateGenUiState(merged)
  if (!stateCheck.ok) {
    return { ok: false, code: 'invalid_request' }
  }

  const postCollected = collectSpecNodes(specCheck.value, stateCheck.value, helpers)
  if (postCollected.blockedReasons.length > 0) {
    return { ok: false, code: 'operation_restricted' }
  }
  const postControls = buildBoundControls(
    postCollected.fields,
    postCollected.tables,
    postCollected.charts,
  )
  for (const key of appliedKeys) {
    if (!postControls.has(key)) {
      return { ok: false, code: 'unexpected_field' }
    }
  }

  if (actionId === undefined) {
    return { ok: true, mergedState: stateCheck.value }
  }

  if (!isSafeStateKey(actionId)) {
    return { ok: false, code: 'invalid_request' }
  }
  const button = postCollected.submitButtonMap.get(actionId)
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

/**
 * Pure read-only draft re-projection for GPUI live editing: validates `rawState` against the
 * authoritative `entry.spec`, recomputes `visibleWhen` and dynamic expressions/metrics using
 * `@shared/genui`, and returns a fresh `WireGenUi` WITHOUT persisting or calling any host RPC.
 */
export function previewGenUiDraft(
  entry: GenUiEntry,
  projectedGenUi: WireGenUi,
  rawState: unknown,
  helpers: GenUiProjectHelpers,
):
  | { ok: true; genui: WireGenUi }
  | { ok: false; code: 'invalid_request' | 'operation_restricted' | 'unexpected_field' } {
  const isInteractiveStatus = entry.status === 'waiting' || entry.status === 'active'
  if (!isInteractiveStatus || entry.mode !== 'spec' || !entry.spec) {
    return { ok: false, code: 'operation_restricted' }
  }
  const checked = validateAndMergeGenUiState(entry, projectedGenUi, rawState, undefined, helpers)
  if (!checked.ok) return checked

  const specCheck = validateGenUiSpec(entry.spec)
  if (!specCheck.ok) {
    return { ok: false, code: 'operation_restricted' }
  }
  const built = buildWireGenUiSpecPayload(
    specCheck.value,
    checked.mergedState,
    entry.interaction,
    isInteractiveStatus,
    helpers,
  )
  if (built.blocked) {
    return { ok: false, code: 'operation_restricted' }
  }
  return { ok: true, genui: built.genui }
}
