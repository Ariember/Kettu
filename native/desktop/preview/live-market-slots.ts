// Workbench plugin slot configuration service for GPUI --live mode (`slots.*` actions).
// Reads installed, enabled scripted plugins via `plugins.list`, computes `offered`,
// `shown`, `placement`, `position`, and deterministic slot ordering aligned with upstream
// `renderer/src/features/slots/choices.ts` and `stores/plugin-surfaces.ts`, persists
// visibility edits through local `LiveSettings` (`applyAgentPatch` / `mutate`), and
// coalesces `slotsChanged` push notifications on plugin or slot-appearance changes.
import type { HostEvent } from '@shared/agent-host'
import {
  PLACED_SLOTS,
  type PluginPlacedEntry,
  type PluginPlacedSlot,
} from '@shared/plugin-slot-content'
import { isPluginSlotKey, pluginSlotKey, type PluginSlotKey } from '@shared/plugin-slot-key'
import {
  isPluginSlot,
  PLUGIN_SLOT_ENTRY_ID,
  PLUGIN_SLOT_IDS,
  PLUGIN_SLOT_LIMITS,
  slotOffered,
  slotSpec,
  type PluginSlotDecl,
  type PluginSlotId,
} from '@shared/plugin-slots'
import { isPluginViewIcon, PLUGIN_VIEW_ID } from '@shared/plugin-views'
import { PLUGIN_ID, pluginText, type InstalledKettuPlugin, type PluginTexts } from '@shared/plugins'
import { portErrorCode } from '@shared/port-rpc'
import { DEFAULT_SETTINGS, type SettingsFile, type SettingsPatch } from '@shared/settings'
import { pluginWidgetMeta } from '@shared/tray-widgets'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import type { Service, ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const MAX_PLUGINS = 200
const MAX_SLOTS_PER_PLUGIN = 32
const EVENT_COALESCE_MS = 250

const LIST_KEYS = new Set(['action', 'refresh'])
const PLACED_KEYS = new Set(['action', 'slot', 'refresh'])
const SHOW_KEYS = new Set(['action', 'key', 'shown'])
const PLACED_SLOT_SET = new Set<string>(PLACED_SLOTS)

const SLOT_ORDER = new Map<PluginSlotId, number>(
  PLUGIN_SLOT_IDS.map((slot, index) => [slot, index]),
)

export type SlotAppearance = SettingsFile['appearance']
export type SlotPlacement = 'left' | 'right'

/**
 * Narrow client-side appearance store contract satisfied by `LiveSettings` directly
 * (on local windows) or by an appearance-only adapter wrapping local `LiveSettings`
 * (on remote host windows, matching upstream where `appearance` is client-owned).
 */
export interface SlotAppearanceStore {
  snapshot(): Pick<SettingsFile, 'appearance'> & {
    general?: Pick<SettingsFile['general'], 'language'>
  }
  applyAgentPatch?(raw: unknown): Promise<void>
  mutate?(
    transform: (current: SettingsFile) => SettingsFile | Promise<SettingsFile>,
    markAgentEdits?: boolean,
  ): Promise<void>
  onAppearanceChange?(listener: () => void): () => void
  onExternalChange?(listener: () => void): () => void
}

export interface WirePluginSlotEntry {
  pluginId: string
  pluginName: string
  slot: PluginSlotId
  id: string
  key: PluginSlotKey
  title: string
  description: string | null
  icon: string | null
  view: string | null
  when: Record<string, string[]>
  shown: boolean
  offered: boolean
  placement?: SlotPlacement
  position?: number
}

interface ProjectedSource {
  pluginId: string
  pluginName: string
  installedAt: number
  declIndex: number
  decl: PluginSlotDecl
  key: PluginSlotKey
  title: string
  description: string | null
  icon: string | null
  view: string | null
  when: Record<string, string[]>
  offered: boolean
}

type ParsedSlotsRequest =
  | { action: 'slots.list'; refresh: boolean }
  | { action: 'slots.placed'; slot: PluginPlacedSlot; refresh: boolean }
  | { action: 'slots.show'; key: PluginSlotKey; shown: boolean }

function isPlacedSlot(value: unknown): value is PluginPlacedSlot {
  return typeof value === 'string' && PLACED_SLOT_SET.has(value)
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function assertAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function sanitizeSingleLine(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  let clean = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u001f\u007f-\u009f\ud800-\udfff]/g, ' ')
    .replace(/\bBearer\s+\S+/gi, 'Bearer [redacted]')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > maxLen) {
    clean = `${clean.slice(0, Math.max(0, maxLen - 1)).trimEnd()}…`
  }
  return clean
}

function localizedText(texts: PluginTexts | undefined, fallback: string, locale: string): string {
  if (!texts || typeof texts !== 'object') return fallback
  const first = Object.values(texts).find((item) => typeof item === 'string' && item.trim() !== '')
  return pluginText(texts, first ?? fallback, locale)
}

function isUnsupportedRpcError(error: unknown): boolean {
  const rawCode = portErrorCode(error)
  if (
    rawCode === 'method_not_found' ||
    rawCode === 'unknown_method' ||
    rawCode === 'not_found' ||
    rawCode === 'unsupported' ||
    rawCode === 'unsupported_method'
  ) {
    return true
  }
  const code = toSafeErrorCode(error, 'request_failed')
  if (code === 'not_found' || code === 'unsupported_version') return true
  return error instanceof Error && /unknown method|not implemented/i.test(error.message)
}

function without<T>(list: readonly T[], item: T): T[] {
  return list.filter((other) => other !== item)
}

/** Whether a plugin slot entry is shown, matching upstream `renderer/src/features/slots/choices.ts`. */
export function entryShown(
  appearance: SlotAppearance,
  slot: PluginSlotId,
  key: PluginSlotKey,
  offered: boolean,
): boolean {
  switch (slot) {
    case 'sidebar.page':
      return !appearance.sidebarHidden.includes(key)
    case 'topbar.action':
      return (
        (appearance.toolbarLeft.includes(key) || appearance.toolbarRight.includes(key)) &&
        !appearance.toolbarHidden.includes(key)
      )
    case 'tray.widget':
      return appearance.trayWidgets.some((item) => item.kind === key)
    default:
      return appearance.pluginSlots[key] ?? !offered
  }
}

/**
 * Produces the `SettingsPatch` that shows or hides a plugin slot entry, matching upstream
 * `renderer/src/features/slots/choices.ts`.
 */
export function showEntryPatch(
  appearance: SlotAppearance,
  slot: PluginSlotId,
  key: PluginSlotKey,
  shown: boolean,
  offered: boolean,
): SettingsPatch {
  switch (slot) {
    case 'sidebar.page': {
      const others = without(appearance.sidebarHidden, key)
      return { appearance: { sidebarHidden: shown ? others : [...others, key] } }
    }
    case 'topbar.action': {
      const { toolbarLeft, toolbarRight } = appearance
      const toolbarHidden = without(appearance.toolbarHidden, key)
      if (!shown) return { appearance: { toolbarHidden: [...toolbarHidden, key] } }
      return toolbarLeft.includes(key) || toolbarRight.includes(key)
        ? { appearance: { toolbarHidden } }
        : {
            appearance: {
              toolbarHidden,
              toolbarLeft: [...toolbarLeft],
              toolbarRight: [...toolbarRight, key],
            },
          }
    }
    case 'tray.widget': {
      const others = appearance.trayWidgets.filter((item) => item.kind !== key)
      const size = pluginWidgetMeta(key).defaultSize
      return { appearance: { trayWidgets: shown ? [...others, { kind: key, size }] : others } }
    }
    default: {
      // A choice matching the entry's default is removed so future manifest defaults take effect.
      const pluginSlots = { ...appearance.pluginSlots, [key]: shown }
      if (shown === !offered) delete pluginSlots[key]
      return { appearance: { pluginSlots } }
    }
  }
}

function sanitizeWhen(
  slot: PluginSlotId,
  rawWhen: Record<string, string[]> | undefined,
): Record<string, string[]> {
  if (!rawWhen || typeof rawWhen !== 'object' || Array.isArray(rawWhen)) return {}
  const allowed = new Set<string>(slotSpec(slot).when)
  if (allowed.size === 0) return {}
  const out: Record<string, string[]> = {}
  for (const name of Object.keys(rawWhen).sort()) {
    if (!allowed.has(name)) continue
    const rawValues = rawWhen[name]
    if (!Array.isArray(rawValues)) continue
    const values: string[] = []
    const seen = new Set<string>()
    for (const item of rawValues) {
      if (values.length >= PLUGIN_SLOT_LIMITS.conditions) break
      const clean = sanitizeSingleLine(item, PLUGIN_SLOT_LIMITS.condition)
      if (!clean || seen.has(clean)) continue
      seen.add(clean)
      values.push(clean)
    }
    if (values.length > 0) out[name] = values
  }
  return out
}

function appearanceSlotDigest(appearance: SlotAppearance, language: string | undefined): string {
  return JSON.stringify({
    lang: language ?? '',
    sidebarOrder: appearance.sidebarOrder,
    sidebarHidden: appearance.sidebarHidden,
    toolbarLeft: appearance.toolbarLeft,
    toolbarRight: appearance.toolbarRight,
    toolbarHidden: appearance.toolbarHidden,
    trayWidgets: appearance.trayWidgets,
    pluginSlots: appearance.pluginSlots,
  })
}

function projectPluginSources(
  plugins: readonly InstalledKettuPlugin[],
  locale: string,
): ProjectedSource[] {
  const orderedPlugins = [...plugins]
    .filter(
      (plugin) =>
        plugin &&
        plugin.enabled === true &&
        plugin.recall?.stopped !== true &&
        typeof plugin.id === 'string' &&
        PLUGIN_ID.test(plugin.id) &&
        Boolean(plugin.contents?.script) &&
        Array.isArray(plugin.contents.slots) &&
        plugin.contents.slots.length > 0,
    )
    .sort((a, b) => {
      const aAt =
        typeof a.installedAt === 'number' && Number.isFinite(a.installedAt)
          ? a.installedAt
          : Infinity
      const bAt =
        typeof b.installedAt === 'number' && Number.isFinite(b.installedAt)
          ? b.installedAt
          : Infinity
      return aAt - bAt || a.id.localeCompare(b.id)
    })
    .slice(0, MAX_PLUGINS)

  const seenKeys = new Set<string>()
  const sources: ProjectedSource[] = []

  for (const plugin of orderedPlugins) {
    const { contents } = plugin
    const pluginName =
      sanitizeSingleLine(pluginText(contents.titles, contents.title, locale), 160) ||
      sanitizeSingleLine(contents.name, 120) ||
      plugin.id
    const nonPageViews = (Array.isArray(contents.views) ? contents.views : []).filter(
      (item) => item && !item.page && typeof item.id === 'string' && PLUGIN_VIEW_ID.test(item.id),
    )
    const usable: {
      decl: PluginSlotDecl
      view: string | null
      viewIcon: unknown
      when: Record<string, string[]>
    }[] = []

    for (const rawDecl of (contents.slots ?? []).slice(0, MAX_SLOTS_PER_PLUGIN)) {
      if (!rawDecl || !isPluginSlot(rawDecl.slot) || !PLUGIN_SLOT_ENTRY_ID.test(rawDecl.id)) {
        continue
      }
      const spec = slotSpec(rawDecl.slot)
      let view: string | null = null
      let viewIcon: unknown
      if (spec.holds === 'view' || (spec.opens && rawDecl.view !== undefined)) {
        const viewDecl =
          typeof rawDecl.view === 'string' && PLUGIN_VIEW_ID.test(rawDecl.view)
            ? nonPageViews.find((item) => item.id === rawDecl.view)
            : undefined
        if (spec.holds === 'view' && !viewDecl) {
          continue
        }
        if (viewDecl) {
          view = viewDecl.id
          viewIcon = viewDecl.icon
        }
      }
      const when = sanitizeWhen(rawDecl.slot, rawDecl.when)
      if (spec.needs && !spec.needs.some((name) => when[name] !== undefined)) {
        continue
      }
      usable.push({ decl: rawDecl, view, viewIcon, when })
    }
    if (usable.length === 0) continue

    const validDecls = usable.map((item) => item.decl)
    const installedAt =
      typeof plugin.installedAt === 'number' && Number.isFinite(plugin.installedAt)
        ? plugin.installedAt
        : Infinity

    for (let declIndex = 0; declIndex < usable.length; declIndex++) {
      const { decl, view, viewIcon, when } = usable[declIndex]!
      const key = pluginSlotKey(plugin.id, decl.id)
      if (seenKeys.has(key)) continue
      seenKeys.add(key)

      const icon = isPluginViewIcon(decl.icon)
        ? decl.icon
        : isPluginViewIcon(viewIcon)
          ? viewIcon
          : null
      const title =
        sanitizeSingleLine(localizedText(decl.title, decl.id, locale), PLUGIN_SLOT_LIMITS.title) ||
        decl.id
      const description = decl.description
        ? sanitizeSingleLine(
            localizedText(decl.description, '', locale),
            PLUGIN_SLOT_LIMITS.description,
          ) || null
        : null
      const offered = slotOffered(decl, validDecls)

      sources.push({
        pluginId: plugin.id,
        pluginName,
        installedAt,
        declIndex,
        decl,
        key,
        title,
        description,
        icon,
        view,
        when,
        offered,
      })
    }
  }

  return sources
}

function projectPlacedFallback(
  slot: PluginPlacedSlot,
  rawEntries: readonly PluginPlacedEntry[],
): ProjectedSource[] {
  const seenKeys = new Set<string>()
  const sources: ProjectedSource[] = []
  for (let index = 0; index < rawEntries.length && sources.length < MAX_PLUGINS; index++) {
    const raw = rawEntries[index]
    if (
      !raw ||
      typeof raw.pluginId !== 'string' ||
      !PLUGIN_ID.test(raw.pluginId) ||
      typeof raw.entryId !== 'string' ||
      !PLUGIN_SLOT_ENTRY_ID.test(raw.entryId)
    ) {
      continue
    }
    const key = pluginSlotKey(raw.pluginId, raw.entryId)
    if (seenKeys.has(key)) continue
    seenKeys.add(key)
    const title = sanitizeSingleLine(raw.title, PLUGIN_SLOT_LIMITS.title) || raw.entryId
    const pluginName = sanitizeSingleLine(raw.plugin, 160) || raw.pluginId
    const description = raw.description
      ? sanitizeSingleLine(raw.description, PLUGIN_SLOT_LIMITS.description) || null
      : null
    const icon = isPluginViewIcon(raw.icon) ? raw.icon : null
    const decl: PluginSlotDecl = {
      slot,
      id: raw.entryId,
      title: { en: title },
    }
    sources.push({
      pluginId: raw.pluginId,
      pluginName,
      installedAt: index,
      declIndex: index,
      decl,
      key,
      title,
      description,
      icon,
      view: null,
      when: {},
      offered: true,
    })
  }
  return sources
}

function buildWireEntries(
  sources: readonly ProjectedSource[],
  appearance: SlotAppearance,
): WirePluginSlotEntry[] {
  const sidebarRank = new Map<string, number>(
    appearance.sidebarOrder.map((key, index) => [key, index]),
  )
  const toolbarLeftRank = new Map<string, number>(
    appearance.toolbarLeft.map((key, index) => [key, index]),
  )
  const toolbarRightRank = new Map<string, number>(
    appearance.toolbarRight.map((key, index) => [key, index]),
  )
  const trayRank = new Map<string, number>(
    appearance.trayWidgets.map((item, index) => [item.kind, index]),
  )

  const bySlot = new Map<PluginSlotId, ProjectedSource[]>()
  for (const src of sources) {
    let list = bySlot.get(src.decl.slot)
    if (!list) {
      list = []
      bySlot.set(src.decl.slot, list)
    }
    list.push(src)
  }

  const orderedSlots = [...bySlot.keys()].sort(
    (a, b) => (SLOT_ORDER.get(a) ?? 999) - (SLOT_ORDER.get(b) ?? 999),
  )

  const compareInstall = (a: ProjectedSource, b: ProjectedSource): number =>
    a.installedAt - b.installedAt ||
    a.pluginId.localeCompare(b.pluginId) ||
    a.declIndex - b.declIndex

  const entries: WirePluginSlotEntry[] = []

  for (const slot of orderedSlots) {
    const list = bySlot.get(slot) ?? []

    if (slot === 'sidebar.page') {
      const sorted = [...list].sort((a, b) => {
        const aRank = sidebarRank.get(a.key) ?? Infinity
        const bRank = sidebarRank.get(b.key) ?? Infinity
        return aRank - bRank || compareInstall(a, b)
      })
      let nextUnlistedPos = appearance.sidebarOrder.length
      for (const src of sorted) {
        const listedPos = sidebarRank.get(src.key)
        const position = listedPos !== undefined ? listedPos : nextUnlistedPos++
        entries.push({
          pluginId: src.pluginId,
          pluginName: src.pluginName,
          slot: src.decl.slot,
          id: src.decl.id,
          key: src.key,
          title: src.title,
          description: src.description,
          icon: src.icon,
          view: src.view,
          when: src.when,
          shown: entryShown(appearance, src.decl.slot, src.key, src.offered),
          offered: src.offered,
          position,
        })
      }
      continue
    }

    if (slot === 'topbar.action') {
      const rankOf = (key: PluginSlotKey): [number, number] => {
        const left = toolbarLeftRank.get(key)
        if (left !== undefined) return [0, left]
        const right = toolbarRightRank.get(key)
        if (right !== undefined) return [1, right]
        return [2, Infinity]
      }
      const sorted = [...list].sort((a, b) => {
        const [aGroup, aPos] = rankOf(a.key)
        const [bGroup, bPos] = rankOf(b.key)
        return aGroup - bGroup || aPos - bPos || compareInstall(a, b)
      })
      for (const src of sorted) {
        const left = toolbarLeftRank.get(src.key)
        const right = toolbarRightRank.get(src.key)
        const placement: SlotPlacement | undefined =
          left !== undefined ? 'left' : right !== undefined ? 'right' : undefined
        const position: number | undefined = left !== undefined ? left : right
        entries.push({
          pluginId: src.pluginId,
          pluginName: src.pluginName,
          slot: src.decl.slot,
          id: src.decl.id,
          key: src.key,
          title: src.title,
          description: src.description,
          icon: src.icon,
          view: src.view,
          when: src.when,
          shown: entryShown(appearance, src.decl.slot, src.key, src.offered),
          offered: src.offered,
          ...(placement !== undefined ? { placement } : {}),
          ...(position !== undefined ? { position } : {}),
        })
      }
      continue
    }

    const sorted =
      slot === 'tray.widget'
        ? [...list].sort((a, b) => {
            const aRank = trayRank.get(a.key) ?? Infinity
            const bRank = trayRank.get(b.key) ?? Infinity
            return aRank - bRank || compareInstall(a, b)
          })
        : [...list].sort(compareInstall)

    for (const src of sorted) {
      entries.push({
        pluginId: src.pluginId,
        pluginName: src.pluginName,
        slot: src.decl.slot,
        id: src.decl.id,
        key: src.key,
        title: src.title,
        description: src.description,
        icon: src.icon,
        view: src.view,
        when: src.when,
        shown: entryShown(appearance, src.decl.slot, src.key, src.offered),
        offered: src.offered,
      })
    }
  }

  return entries
}

export class MarketSlots implements Required<Service> {
  private closing = false
  private cachedPlugins: readonly InstalledKettuPlugin[] | null = null
  private pluginsListUnsupported = false
  private pluginsGeneration = 0
  private pluginsInFlight: Promise<readonly InstalledKettuPlugin[]> | null = null
  private lastEmitAt = 0
  private emitTimer: ReturnType<typeof setTimeout> | null = null
  private lastAppearanceDigest: string | null = null
  private readonly unsubscribers: (() => void)[] = []

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings | SlotAppearanceStore,
    private readonly now: () => number = () => Date.now(),
  ) {
    if (this.settings) {
      const snap = this.settings.snapshot()
      this.lastAppearanceDigest = appearanceSlotDigest(snap.appearance, snap.general?.language)
      const onSettingsChanged = (): void => this.notifyAppearanceChanged()
      const unsubscribe =
        this.settings.onAppearanceChange?.(onSettingsChanged) ??
        this.settings.onExternalChange?.(onSettingsChanged)
      if (unsubscribe) this.unsubscribers.push(unsubscribe)
    }
  }

  /**
   * Re-checks the appearance snapshot (e.g. after GPUI saves `appearance.trayWidgets` or
   * `appearance.pluginSlots` via `settings.patch`) and emits `slotsChanged` only if a
   * slot-relevant appearance field or display language actually changed.
   */
  notifyAppearanceChanged(): void {
    if (this.closing || !this.settings) return
    const nextSnap = this.settings.snapshot()
    const nextDigest = appearanceSlotDigest(nextSnap.appearance, nextSnap.general?.language)
    if (nextDigest === this.lastAppearanceDigest) return
    this.lastAppearanceDigest = nextDigest
    this.scheduleSlotsChanged()
  }

  private syncAppearanceDigest(): void {
    if (!this.settings || this.closing) return
    const snap = this.settings.snapshot()
    this.lastAppearanceDigest = appearanceSlotDigest(snap.appearance, snap.general?.language)
  }

  private locale(): string {
    const lang = this.settings?.snapshot().general?.language
    if (typeof lang === 'string' && lang.trim().length > 0 && lang !== 'system') {
      return lang
    }
    return this.ctx.locale()
  }

  private appearance(): SlotAppearance {
    return this.settings?.snapshot().appearance ?? DEFAULT_SETTINGS.appearance
  }

  private scheduleSlotsChanged(): void {
    if (this.closing) return
    const nowMs = this.now()
    const elapsed = nowMs - this.lastEmitAt
    if (elapsed >= EVENT_COALESCE_MS) {
      if (this.emitTimer !== null) {
        clearTimeout(this.emitTimer)
        this.emitTimer = null
      }
      this.lastEmitAt = nowMs
      this.ctx.emit(0, { event: 'slotsChanged' })
      return
    }
    if (this.emitTimer === null) {
      this.emitTimer = setTimeout(() => {
        this.emitTimer = null
        if (this.closing) return
        this.lastEmitAt = this.now()
        this.ctx.emit(0, { event: 'slotsChanged' })
      }, EVENT_COALESCE_MS - elapsed)
    }
  }

  private parseRequest(data: unknown): ParsedSlotsRequest {
    if (!isPlainRecord(data)) throw new PreviewError('invalid_request')
    const { action } = data
    if (typeof action !== 'string' || !action.startsWith('slots.')) {
      throw new PreviewError('invalid_request')
    }
    switch (action) {
      case 'slots.list':
        assertAllowedKeys(data, LIST_KEYS)
        if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return { action, refresh: data.refresh === true }
      case 'slots.placed':
        assertAllowedKeys(data, PLACED_KEYS)
        if (!isPlacedSlot(data.slot)) {
          throw new PreviewError('invalid_request')
        }
        if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return { action, slot: data.slot, refresh: data.refresh === true }
      case 'slots.show':
        assertAllowedKeys(data, SHOW_KEYS)
        if (!isPluginSlotKey(data.key) || typeof data.shown !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return { action, key: data.key, shown: data.shown }
      default:
        throw new PreviewError('invalid_request')
    }
  }

  private async loadPlugins(forceRefresh: boolean): Promise<readonly InstalledKettuPlugin[]> {
    if (!forceRefresh && this.cachedPlugins !== null) {
      return this.cachedPlugins
    }
    if (!forceRefresh && this.pluginsInFlight) {
      return this.pluginsInFlight
    }
    const gen = this.pluginsGeneration
    const task = this.ctx.port
      .request('plugins.list', undefined)
      .then((res) => {
        const list = Array.isArray(res?.plugins) ? res.plugins : []
        if (!this.closing && this.pluginsGeneration === gen) {
          this.pluginsListUnsupported = false
          this.cachedPlugins = list
        }
        return list
      })
      .catch((error: unknown) => {
        if (isUnsupportedRpcError(error)) {
          if (!this.closing && this.pluginsGeneration === gen) {
            this.pluginsListUnsupported = true
            this.cachedPlugins = []
          }
          return [] as InstalledKettuPlugin[]
        }
        throw error
      })
      .finally(() => {
        if (this.pluginsInFlight === task) {
          this.pluginsInFlight = null
        }
      })
    this.pluginsInFlight = task
    return task
  }

  private async persistPatch(patch: SettingsPatch): Promise<void> {
    const store = this.settings
    if (!store) throw new PreviewError('operation_restricted')
    if (typeof store.applyAgentPatch === 'function') {
      await store.applyAgentPatch(patch)
    } else if (typeof store.mutate === 'function') {
      const validated = validateSettingsPatch(patch)
      await store.mutate((current) => mergeSettings(current, validated))
    } else {
      throw new PreviewError('operation_restricted')
    }
    this.syncAppearanceDigest()
  }

  private async loadPlacedFallback(slot: PluginPlacedSlot): Promise<ProjectedSource[]> {
    try {
      const res = await this.ctx.port.request('plugins.placed', { slot })
      const entries = Array.isArray(res?.entries) ? res.entries : []
      return projectPlacedFallback(slot, entries)
    } catch (error: unknown) {
      if (isUnsupportedRpcError(error)) return []
      throw error
    }
  }

  private async handleList(refresh: boolean): Promise<{ entries: WirePluginSlotEntry[] }> {
    const plugins = await this.loadPlugins(refresh)
    if (this.closing) throw new PreviewError('operation_restricted')
    this.syncAppearanceDigest()
    const sources = projectPluginSources(plugins, this.locale())
    return { entries: buildWireEntries(sources, this.appearance()) }
  }

  private async handlePlaced(
    slot: PluginPlacedSlot,
    refresh: boolean,
  ): Promise<{ entries: WirePluginSlotEntry[] }> {
    const plugins = await this.loadPlugins(refresh)
    if (this.closing) throw new PreviewError('operation_restricted')
    this.syncAppearanceDigest()
    const sources = this.pluginsListUnsupported
      ? await this.loadPlacedFallback(slot)
      : projectPluginSources(plugins, this.locale()).filter((item) => item.decl.slot === slot)
    if (this.closing) throw new PreviewError('operation_restricted')
    return { entries: buildWireEntries(sources, this.appearance()) }
  }

  private async handleShow(
    key: PluginSlotKey,
    shown: boolean,
  ): Promise<{ entries: WirePluginSlotEntry[] }> {
    if (!this.settings) throw new PreviewError('operation_restricted')
    const plugins = await this.loadPlugins(false)
    if (this.closing) throw new PreviewError('operation_restricted')
    const sources = projectPluginSources(plugins, this.locale())
    const target = sources.find((item) => item.key === key)
    if (!target) throw new PreviewError('not_found')

    const beforeAppearance = this.appearance()
    const beforeShown = entryShown(beforeAppearance, target.decl.slot, key, target.offered)
    if (beforeShown !== shown) {
      const patch = showEntryPatch(beforeAppearance, target.decl.slot, key, shown, target.offered)
      await this.persistPatch(patch)
      if (this.closing) throw new PreviewError('operation_restricted')
      this.scheduleSlotsChanged()
    }
    return { entries: buildWireEntries(sources, this.appearance()) }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('operation_restricted')
    const req = this.parseRequest(data)
    try {
      switch (req.action) {
        case 'slots.list':
          return await this.handleList(req.refresh)
        case 'slots.placed':
          return await this.handlePlaced(req.slot, req.refresh)
        case 'slots.show':
          return await this.handleShow(req.key, req.shown)
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private invalidatePluginsAndNotify(): void {
    this.pluginsGeneration += 1
    this.cachedPlugins = null
    this.pluginsInFlight = null
    this.scheduleSlotsChanged()
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'plugins.changed') {
      this.invalidatePluginsAndNotify()
      return
    }
    // Upstream `PlacedEntries.event` (`src/shared/plugin-placed.ts`): a host-wide
    // `plugins.items` event with `again: true` signals a host locale change (which
    // also changes localized plugin/entry names).
    if (event.type === 'plugins.items' && event.sessionId === null && event.again === true) {
      this.invalidatePluginsAndNotify()
    }
  }

  async close(): Promise<void> {
    this.closing = true
    if (this.emitTimer !== null) {
      clearTimeout(this.emitTimer)
      this.emitTimer = null
    }
    for (const unsubscribe of this.unsubscribers.splice(0)) {
      try {
        unsubscribe()
      } catch {
        // Ignore cleanup listener errors during shutdown.
      }
    }
    this.cachedPlugins = null
    this.pluginsInFlight = null
  }
}
