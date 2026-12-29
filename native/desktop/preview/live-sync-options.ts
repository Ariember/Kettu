// No arbitrary setting names, values or paths cross this boundary. The choice
// made in a conflict never becomes part of a saved domain selection.
import { SYNC_MAX_BACKUPS } from '@shared/config-sync'
import { PreviewError } from './protocol'
import { parseCollections, type CollectionChoices } from './live-sync-domains'

export const SYNC_EXTRAS = {
  layout: ['appearance.appIcon', 'appearance.sidebarArrangement', 'appearance.sidebarOrder'],
  usage: [
    'usage.tokenUnit',
    'usage.turnDisplay',
    'usage.indicators',
    'usage.sidebar',
    'usage.limits',
  ],
  terminal: ['terminal.fontSize'],
  // These select a separate domain or resolve a reviewed conflict. They
  // deliberately do not grant access to any additional desktop settings.
  clientPrefs: [],
  clientOnly: [],
  clientLocal: [],
  clientRemote: [],
  collections: [],
  collectionsOnly: [],
} as const

export type SyncExtra = keyof typeof SYNC_EXTRAS

export function parseSyncExtras(data: Record<string, unknown>): SyncExtra[] {
  if (!Object.hasOwn(data, 'extras')) return []
  const extras = data.extras
  if (!Array.isArray(extras) || extras.length > Object.keys(SYNC_EXTRAS).length) {
    throw new PreviewError('invalid_request')
  }
  const checked: SyncExtra[] = []
  for (const extra of extras) {
    if (
      typeof extra !== 'string' ||
      !Object.hasOwn(SYNC_EXTRAS, extra) ||
      checked.includes(extra as SyncExtra)
    ) {
      throw new PreviewError('invalid_request')
    }
    checked.push(extra as SyncExtra)
  }
  const client = checked.includes('clientPrefs')
  const choices = Number(checked.includes('clientLocal')) + Number(checked.includes('clientRemote'))
  if (
    (client && data.action !== 'syncNow') ||
    choices > Number(client) ||
    (checked.includes('collectionsOnly') &&
      (!checked.includes('collections') ||
        checked.includes('layout') ||
        checked.includes('terminal') ||
        checked.includes('usage') ||
        client)) ||
    (checked.includes('clientOnly') &&
      (!client || checked.includes('layout') || checked.includes('terminal')))
  ) {
    throw new PreviewError('invalid_request')
  }
  return checked
}

export interface SyncPreferences {
  enabled: boolean
  relayPush: boolean
  settings: boolean
  clientPrefs: boolean
  layout: boolean
  usage: boolean
  terminal: boolean
  autoTrustHandoff?: boolean
  executableGate?: boolean
  collections?: CollectionChoices
}

export const defaultSyncPreferences: Readonly<SyncPreferences> = Object.freeze({
  enabled: false,
  relayPush: false,
  settings: true,
  clientPrefs: false,
  layout: false,
  usage: false,
  terminal: false,
})

export function parseSyncPreferences(raw: unknown): SyncPreferences {
  if (
    !raw ||
    typeof raw !== 'object' ||
    Array.isArray(raw) ||
    Object.keys(raw).length !==
      Object.keys(defaultSyncPreferences).length +
        Number(Object.hasOwn(raw, 'collections')) +
        Number(Object.hasOwn(raw, 'autoTrustHandoff')) +
        Number(Object.hasOwn(raw, 'executableGate'))
  )
    throw new PreviewError('invalid_request')
  const out: SyncPreferences = { ...defaultSyncPreferences }
  for (const key of ['autoTrustHandoff', 'executableGate'] as const) {
    if (!Object.hasOwn(raw, key)) continue
    const flag = Object.getOwnPropertyDescriptor(raw, key)?.value as unknown
    if (typeof flag !== 'boolean') throw new PreviewError('invalid_request')
    out[key] = flag
  }
  if (Object.hasOwn(raw, 'collections')) {
    const selected = parseCollections(Object.getOwnPropertyDescriptor(raw, 'collections')?.value)
    if (Object.keys(selected).length) out.collections = selected
  }
  for (const key of Object.keys(defaultSyncPreferences) as Array<
    Exclude<keyof SyncPreferences, 'collections'>
  >) {
    const field = Object.getOwnPropertyDescriptor(raw, key)
    if (!field || typeof field.value !== 'boolean') throw new PreviewError('invalid_request')
    out[key] = field.value
  }
  if (
    (!out.settings && (out.layout || out.terminal)) ||
    (!out.settings && !out.clientPrefs && out.usage)
  )
    throw new PreviewError('invalid_request')
  return out
}

export function configuredExtras(prefs: SyncPreferences): SyncExtra[] {
  const extras: SyncExtra[] = []
  if (prefs.layout) extras.push('layout')
  if (prefs.usage) extras.push('usage')
  if (prefs.terminal) extras.push('terminal')
  if (prefs.clientPrefs) extras.push('clientPrefs')
  if (!prefs.settings && prefs.clientPrefs) extras.push('clientOnly')
  if (prefs.collections && Object.keys(prefs.collections).length) {
    extras.push('collections')
    if (!prefs.settings && !prefs.clientPrefs) extras.push('collectionsOnly')
  }
  return extras
}

export function parseBackupIndex(data: Record<string, unknown>): number {
  const backup = data.backup
  if (
    !Object.hasOwn(data, 'backup') ||
    typeof backup !== 'number' ||
    !Number.isInteger(backup) ||
    backup < 0 ||
    backup >= SYNC_MAX_BACKUPS
  ) {
    throw new PreviewError('invalid_request')
  }
  return backup
}
