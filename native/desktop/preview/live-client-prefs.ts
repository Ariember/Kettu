// The mobile clients consume one derived preferences object. Only the same
// approved, typed keys as the desktop operation may participate in a review.
import { isHarnessId } from '@shared/agents'
import { encodeSyncItemId } from '@shared/config-sync'
import { validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { computeSyncChecksum } from '../../../src/host-services/sync/merge'
import {
  CLIENT_PREFS_KEYS,
  type PortableClientPrefsItem,
} from '../../../src/host-services/sync/provider'
import { PreviewError } from './protocol'

export const CLIENT_PREFS_ID = 'prefs:default'
export const CLIENT_PREFS_WIRE_ID = encodeSyncItemId(CLIENT_PREFS_ID)
const LOCAL_KEYS = CLIENT_PREFS_KEYS
const LOCAL_FIELDS = new Set<string>(LOCAL_KEYS)

export interface ClientConflict {
  fields: string[]
  usage: boolean
  clientOnly?: true
}

export interface PendingClientReview {
  conflict: ClientConflict
  // This stays on the service side. Neither the saved values nor the identifier
  // used for stale-review detection are ever part of the desktop snapshot.
  fingerprint: string
}

function record(raw: unknown): raw is Record<string, unknown> {
  return !!raw && typeof raw === 'object' && !Array.isArray(raw)
}

export function projectClientConflict(raw: unknown): ClientConflict {
  if (
    !record(raw) ||
    typeof raw.usage !== 'boolean' ||
    (raw.clientOnly !== undefined && raw.clientOnly !== true) ||
    !Array.isArray(raw.fields) ||
    raw.fields.length === 0 ||
    raw.fields.length > LOCAL_FIELDS.size ||
    new Set(raw.fields).size !== raw.fields.length ||
    raw.fields.some(
      (key) =>
        typeof key !== 'string' ||
        !LOCAL_FIELDS.has(key) ||
        (!raw.usage && key.startsWith('usage.')),
    )
  ) {
    throw new PreviewError('request_failed')
  }
  return {
    fields: [...raw.fields],
    usage: raw.usage,
    ...(raw.clientOnly ? { clientOnly: true } : {}),
  }
}

// Validate the portable schema on both sides, including keys that this build
// only carries through. A newer or malformed object must not be truncated.
export function clientFields(raw: unknown): Record<string, unknown> {
  if (!record(raw) || raw.kind !== 'client_prefs' || !record(raw.fields))
    throw new PreviewError('conflict')
  const fields: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(raw.fields)) {
    if (
      !CLIENT_PREFS_KEYS.some((portable) => portable === key) ||
      (key === 'general.defaultAgent' &&
        value !== null &&
        (typeof value !== 'string' || !isHarnessId(value)))
    )
      throw new PreviewError('conflict')
    const [section, field] = key.split('.') as [string, string]
    const checked = validateSettingsPatch({
      [section]: { [field]: structuredClone(value) },
    }) as Record<string, Record<string, unknown>>
    if (!checked[section] || !Object.hasOwn(checked[section], field))
      throw new PreviewError('conflict')
    fields[key] = structuredClone(checked[section][field])
  }
  return fields
}

export function reviewedClientPrefs(
  local: PortableClientPrefsItem,
  baseline: unknown,
): PortableClientPrefsItem {
  const fields = baseline == null ? {} : clientFields(baseline)
  for (const [key, value] of Object.entries(clientFields(local))) {
    fields[key] = value
  }
  return { kind: 'client_prefs', fields }
}

export function reviewClientConflict(
  id: string,
  local: PortableClientPrefsItem,
  remote: unknown,
  usage: boolean,
  clientOnly = false,
): PendingClientReview {
  const localFields = clientFields(local)
  const remoteFields = remote === null ? {} : clientFields(remote)
  const fields = LOCAL_KEYS.filter(
    (key) =>
      Object.hasOwn(localFields, key) &&
      (!Object.hasOwn(remoteFields, key) ||
        computeSyncChecksum(localFields[key]) !== computeSyncChecksum(remoteFields[key])),
  )
  return {
    conflict: { fields, usage, ...(clientOnly ? { clientOnly: true } : {}) },
    fingerprint: computeSyncChecksum({
      id,
      usage,
      clientOnly,
      fields,
      localFields,
      remoteFields,
      deleted: remote === null,
    }),
  }
}
