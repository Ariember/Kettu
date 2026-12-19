// This is the narrowly scoped first-run dialog, not a way to import another
// client's persisted grants. Other domains require a separate local opt-in.
import type { SyncRemoteStatus, SyncStorageBackend } from '@shared/config-sync'
import { defaultSyncPreferences, type SyncPreferences } from './live-sync-options'
import { PreviewError } from './protocol'

export interface Starter {
  settings: boolean
  clientPrefs: boolean
  themes: boolean
}

export function parseStarter(raw: unknown): Starter {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw) || Object.keys(raw).length !== 3)
    throw new PreviewError('invalid_request')
  const pick = (key: keyof Starter): boolean => {
    const value: unknown = Object.getOwnPropertyDescriptor(raw, key)?.value
    if (typeof value !== 'boolean') throw new PreviewError('invalid_request')
    return value
  }
  const selection = {
    settings: pick('settings'),
    clientPrefs: pick('clientPrefs'),
    themes: pick('themes'),
  }
  if (!Object.values(selection).some(Boolean)) throw new PreviewError('invalid_request')
  return selection
}

export function freshPreferences(
  selection: Starter,
  initialRelayPush: boolean,
  previous?: SyncPreferences,
): SyncPreferences {
  return {
    ...defaultSyncPreferences,
    enabled: true,
    settings: selection.settings,
    clientPrefs: selection.clientPrefs,
    relayPush: previous?.relayPush ?? initialRelayPush,
    // Existing grants without these newer fields deliberately keep manual
    // comparisons and local approval. A new grant uses the desktop defaults.
    autoTrustHandoff: previous ? previous.autoTrustHandoff === true : true,
    executableGate: previous ? previous.executableGate !== false : false,
    ...(selection.themes ? { collections: { themes: true } } : {}),
  }
}

export type FreshVault = {
  backendId: string
  deviceId: string
  vaultGeneration: number
  cursor: number
}

export function sameEmptyVault(
  vault: FreshVault,
  backend: SyncStorageBackend,
  deviceId: string,
  status: SyncRemoteStatus,
): boolean {
  return (
    !!vault.backendId &&
    vault.backendId === backend.id &&
    vault.deviceId === deviceId &&
    Number.isSafeInteger(vault.vaultGeneration) &&
    vault.vaultGeneration > 0 &&
    Number.isSafeInteger(vault.cursor) &&
    vault.cursor >= 0 &&
    status.enabled === true &&
    !status.proRequired &&
    status.vaultGeneration === vault.vaultGeneration &&
    status.cursor === vault.cursor &&
    status.usedBytes === 0 &&
    (status.itemCount === undefined || status.itemCount === 0)
  )
}
