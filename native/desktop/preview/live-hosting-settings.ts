// Host-only settings edits. No general settings patch can start a listener or set a relay key.
import { MIN_OWN_PORT, isPort } from '@shared/remote/address'
import { isDeviceName } from '@shared/remote/device'
import { isAccessKey, ownRelayProblem, parseRelayLink } from '@shared/remote/own-relay'
import { isOwnRelayId, isRelayGroup } from '@shared/remote/relay'
import {
  isRemotePreventSleep,
  MAX_ENABLED_OWN_RELAYS,
  MAX_SAVED_OWN_RELAYS,
  type SettingsFile,
  type RemotePreventSleep,
} from '@shared/settings'
import {
  deleteAccessKeyFor,
  setAccessKeyFor,
  type IdentityCipher,
} from '../../../src/host-services/remote-identity'
import {
  mergeSettings,
  validateSettingsPatch,
  withAddedOwnRelay,
  withRelayOrder,
  withUpdatedOwnRelay,
  withoutOwnRelay,
} from '../../../src/host-services/settings-schema'
import { checkRelayHere } from '../../../src/remote-host/relay-net'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

export type HostingSettings = Pick<LiveSettings, 'snapshot' | 'mutate' | 'onCloudChange'>
export type HostingEdit =
  | { field: 'name'; value: string | null }
  | { field: 'preventSleep'; value: RemotePreventSleep }
  | { field: 'direct' | 'discoverable'; value: boolean }
  | { field: 'port'; value: number }
  | { field: 'pool'; slot: string; value: boolean }
  | { field: 'move'; slot: string; value: -1 | 1 | string }
  | { field: 'addRelay'; value: string }
  | { field: 'removeRelay'; value: string }

function isSlot(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    (isRelayGroup(value) || (value.startsWith('own:') && isOwnRelayId(value.slice(4))))
  )
}

export function parseHostingEdit(data: Record<string, unknown>): HostingEdit {
  const { field, value, slot } = data
  const needsSlot = field === 'pool' || field === 'move'
  if (data.confirmed !== true || (!needsSlot && 'slot' in data))
    throw new PreviewError('invalid_request')
  switch (field) {
    case 'name':
      if (value === null || isDeviceName(value)) return { field, value }
      break
    case 'preventSleep':
      if (isRemotePreventSleep(value)) return { field, value }
      break
    case 'direct':
    case 'discoverable':
      if (typeof value === 'boolean') return { field, value }
      break
    case 'port':
      if (isPort(value) && value >= MIN_OWN_PORT) return { field, value }
      break
    case 'pool':
    case 'move':
      if (isSlot(slot)) {
        if (field === 'pool' && typeof value === 'boolean') return { field, value, slot }
        if (field === 'move' && (value === -1 || value === 1 || isSlot(value)))
          return { field, value, slot }
      }
      break
    case 'addRelay':
      if (typeof value === 'string' && value.length <= 2048) return { field, value }
      break
    case 'removeRelay':
      if (isOwnRelayId(value)) return { field, value }
      break
  }
  throw new PreviewError('invalid_request')
}

function applyEdit(
  current: SettingsFile,
  edit: Exclude<HostingEdit, { field: 'addRelay' }>,
): SettingsFile {
  switch (edit.field) {
    case 'move': {
      const order = [...current.remote.relayOrder]
      const at = order.indexOf(edit.slot)
      // Arrows move one slot. A drag targets the other relay's current slot,
      // so one drop persists and publishes just one change, even across rows.
      const to = typeof edit.value === 'string' ? order.indexOf(edit.value) : at + edit.value
      if (at < 0 || to < 0 || to === at || to >= order.length) throw new PreviewError('conflict')
      order.splice(at, 1)
      order.splice(to, 0, edit.slot)
      return withRelayOrder(current, order)
    }
    case 'pool':
      if (edit.slot.startsWith('own:')) {
        return withUpdatedOwnRelay(current, { id: edit.slot.slice(4), enabled: edit.value })
          .settings
      }
      return mergeSettings(
        current,
        validateSettingsPatch({ remote: { [edit.slot + 'Relay']: edit.value } }),
      )
    case 'port':
    case 'direct':
      return mergeSettings(
        current,
        validateSettingsPatch({
          remote: { direct: { [edit.field === 'direct' ? 'enabled' : 'port']: edit.value } },
        }),
      )
    case 'removeRelay': {
      const { settings, removed } = withoutOwnRelay(current, edit.value)
      if (!removed) throw new PreviewError('not_found')
      return settings
    }
    default:
      return mergeSettings(current, validateSettingsPatch({ remote: { [edit.field]: edit.value } }))
  }
}

export async function editHostingSettings(
  settings: HostingSettings,
  edit: HostingEdit,
  profile: string,
  cipher: IdentityCipher,
  checkFiles: () => Promise<void>,
  isClosed: () => boolean,
  probe: typeof checkRelayHere = checkRelayHere,
): Promise<void> {
  if (edit.field === 'addRelay') {
    const target = parseRelayLink(edit.value)
    if (!target || ownRelayProblem(target.url) || !isAccessKey(target.key))
      throw new PreviewError('invalid_request')
    const { url, key, pin } = target
    const current = settings.snapshot()
    const entries = current.remote.ownRelays
    if (entries.length >= MAX_SAVED_OWN_RELAYS || entries.some((entry) => entry.url === url))
      throw new PreviewError('conflict')
    await checkFiles()
    if (!(await cipher.available()) || cipher.plainText())
      throw new PreviewError('operation_restricted')
    const verified = await probe({ url, key, pin })
    if (isClosed()) throw new PreviewError('session_closed')
    if (!verified.ok)
      throw new PreviewError(
        verified.problem === 'key_refused' ? 'auth_required' : 'request_failed',
      )
    const enabled = entries.filter((entry) => entry.enabled).length < MAX_ENABLED_OWN_RELAYS
    const { added } = withAddedOwnRelay(current, { url, pin, enabled })
    await setAccessKeyFor(profile, cipher, added.id, key)
    try {
      await settings.mutate((latest) => {
        if (latest.remote.ownRelays.some((entry) => entry.id === added.id))
          throw new PreviewError('conflict')
        return withAddedOwnRelay(latest, added).settings
      })
    } catch (error) {
      await deleteAccessKeyFor(profile, cipher, added.id)
      throw error
    }
    return
  }
  if (edit.field === 'removeRelay') await checkFiles()
  await settings.mutate((current) => applyEdit(current, edit))
}
