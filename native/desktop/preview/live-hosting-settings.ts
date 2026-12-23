// Host-only settings edits. No general settings patch can start a listener or set a relay key.
import { lstat, realpath } from 'node:fs/promises'
import { isAbsolute, resolve } from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import {
  addressKey,
  MAX_OWN_ADDRESSES,
  MIN_OWN_PORT,
  isPort,
  parseAddress,
} from '@shared/remote/address'
import { isDeviceName } from '@shared/remote/device'
import { checkListen, type DirectListen } from '@shared/remote/listen'
import { isAccessKey, ownRelayProblem, parseRelayLink } from '@shared/remote/own-relay'
import {
  isOwnRelayId,
  isRelayGroup,
  isRelayRoutingMode,
  type RelayRoutingMode,
} from '@shared/remote/relay'
import {
  isRemotePreventSleep,
  isValidInboxMinFreeBytes,
  MAX_ENABLED_OWN_RELAYS,
  MAX_SAVED_OWN_RELAYS,
  type SettingsFile,
  type RemotePreventSleep,
} from '@shared/settings'
import {
  loadAccessKeys,
  saveAccessKeys,
  type IdentityCipher,
} from '../../../src/host-services/remote-identity'
import {
  mergeSettings,
  normalizeOwnRelayName,
  validateSettingsPatch,
  withAddedOwnRelay,
  withInboxDir,
  withRelayOrder,
  withRelayMode,
  withUpdatedOwnRelay,
  withoutOwnRelay,
} from '../../../src/host-services/settings-schema'
import { checkRelayHere } from '../../../src/remote-host/relay-net'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

export type HostingSettings = Pick<LiveSettings, 'snapshot' | 'mutate' | 'onCloudChange'>
export type HostingEdit =
  | { field: 'relayMode'; value: RelayRoutingMode }
  | { field: 'name'; value: string | null }
  | { field: 'preventSleep'; value: RemotePreventSleep }
  | { field: 'direct' | 'directWeb' | 'discoverable'; value: boolean }
  | { field: 'port' | 'inboxMinFree'; value: number }
  | { field: 'addAddress' | 'removeAddress'; value: NonNullable<ReturnType<typeof parseAddress>> }
  | { field: 'listen'; value: DirectListen }
  | { field: 'inboxDir'; value: string | null }
  | { field: 'allowUserForwards' | 'allowLanForwards' | 'inboxConfirm'; value: boolean }
  | { field: 'pool'; slot: string; value: boolean }
  | { field: 'move'; slot: string; value: -1 | 1 | string }
  | { field: 'addRelay'; value: RelayDraft }
  | { field: 'updateRelay'; value: RelayDraft }
  | { field: 'removeRelay'; value: string }
  | { field: 'webhookRelayId'; value: string | null }

type RelayDraft = {
  id?: string
  url: string
  pin: string | null
  name: string | null
  key: string | null
}
function relayDraft(field: 'addRelay' | 'updateRelay', raw: unknown): RelayDraft {
  const form = typeof raw === 'string' && field === 'addRelay' ? { address: raw } : raw
  if (!form || typeof form !== 'object' || Array.isArray(form))
    throw new PreviewError('invalid_request')
  const data = form as Record<string, unknown>
  if (
    Object.keys(data).some((k) => !['id', 'address', 'name', 'key'].includes(k)) ||
    (field === 'updateRelay' ? !isOwnRelayId(data.id) : 'id' in data) ||
    typeof data.address !== 'string' ||
    data.address.length > 2048 ||
    /[\0\r\n]/.test(data.address) ||
    (data.key != null && (typeof data.key !== 'string' || data.key.length > 2048))
  )
    throw new PreviewError('invalid_request')
  const alias = normalizeOwnRelayName(data.name ?? null)
  if (alias === 'invalid') throw new PreviewError('invalid_request')
  const rawKey = typeof data.key === 'string' ? data.key.trim() : ''
  const rawAddress = data.address.trim()
  const target = parseRelayLink(
    /^[a-z][a-z0-9+.-]*:\/\//i.test(rawAddress) ? rawAddress : 'https://' + rawAddress,
  )
  if (!target) throw new PreviewError('invalid_request')
  const problem = ownRelayProblem(target.url)
  if (problem) throw new PreviewError(`relay_${problem}`)
  const link = /^https?:\/\//i.test(rawKey) ? parseRelayLink(rawKey) : null
  if (
    /^https?:\/\//i.test(rawKey) &&
    (!link?.key || link.url !== target.url || (target.pin !== null && target.pin !== link.pin))
  )
    throw new PreviewError('invalid_request')
  const pin = link?.pin ?? target.pin
  if (pin && !target.url.startsWith('https:')) throw new PreviewError('invalid_request')
  const typed = link?.key ?? rawKey
  const key = target.key || typed || null
  if (
    (key !== null && !isAccessKey(key)) ||
    (field === 'addRelay' && !key) ||
    (target.key && typed && typed !== target.key)
  )
    throw new PreviewError('invalid_request')
  return {
    url: target.url,
    pin,
    key,
    name: alias,
    ...(field === 'updateRelay' ? { id: data.id as string } : {}),
  }
}

async function saveRelay(
  settings: HostingSettings,
  draft: RelayDraft,
  profile: string,
  cipher: IdentityCipher,
  checkFiles: () => Promise<void>,
  isClosed: () => boolean,
  probe: typeof checkRelayHere,
) {
  const { id, url, key, name } = draft
  const current = settings.snapshot()
  const entries = current.remote.ownRelays
  const previous = id ? entries.find((e) => e.id === id) : undefined
  if (id && !previous) throw new PreviewError('not_found')
  if (!previous && entries.length >= MAX_SAVED_OWN_RELAYS)
    throw new PreviewError('relay_limit_reached')
  if (entries.some((e) => e.id !== id && e.url === url)) throw new PreviewError('relay_duplicate')
  const pin = draft.pin ?? (previous?.url === url ? previous.pin : null)
  const destinationChanged = !!previous && (previous.url !== url || previous.pin !== pin)
  // A retained key is bound to the exact reviewed origin and certificate pin.
  if (destinationChanged && !key) throw new PreviewError('auth_required')
  const enabled = entries.filter((e) => e.enabled).length < MAX_ENABLED_OWN_RELAYS
  const target = previous
    ? withUpdatedOwnRelay(current, { id: previous.id, url, pin, name }).updated
    : withAddedOwnRelay(current, { url, pin, name, enabled }).added
  const update = (latest: SettingsFile) => {
    if (isClosed()) throw new PreviewError('session_closed')
    const saved = latest.remote.ownRelays.find((e) => e.id === target.id)
    if (!isDeepStrictEqual(saved, previous)) throw new PreviewError('conflict')
    return previous
      ? withUpdatedOwnRelay(latest, target).settings
      : withAddedOwnRelay(latest, target).settings
  }
  if (!key) {
    await settings.mutate(update)
    return
  }
  await checkFiles()
  if (!(await cipher.available()) || cipher.plainText())
    throw new PreviewError('operation_restricted')
  const before = await loadAccessKeys(profile, cipher, { encryptedOnly: true })
  const verified = await probe({ url, key, pin })
  if (isClosed()) throw new PreviewError('session_closed')
  if (!verified.ok) throw new PreviewError(`relay_${verified.problem}`)
  await checkFiles()
  if (isClosed()) throw new PreviewError('session_closed')
  if (!isDeepStrictEqual(settings.snapshot().remote.ownRelays, entries))
    throw new PreviewError('conflict')
  await saveAccessKeys(profile, cipher, { ...before, [target.id]: key }, { encryptedOnly: true })
  try {
    await settings.mutate(update)
  } catch (error) {
    await checkFiles()
    await saveAccessKeys(profile, cipher, before, { encryptedOnly: true })
    throw error
  }
}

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
    case 'relayMode':
      if (isRelayRoutingMode(value)) return { field, value }
      break
    case 'name':
      if (value === null || isDeviceName(value)) return { field, value }
      break
    case 'preventSleep':
      if (isRemotePreventSleep(value)) return { field, value }
      break
    case 'direct':
    case 'directWeb':
    case 'allowUserForwards':
    case 'allowLanForwards':
    case 'inboxConfirm':
    case 'discoverable':
      if (typeof value === 'boolean') return { field, value }
      break
    case 'addAddress':
    case 'removeAddress': {
      const address = typeof value === 'string' && value.length <= 300 ? parseAddress(value) : null
      if (address) return { field, value: address }
      break
    }
    case 'listen': {
      const listen = checkListen(value)
      if (typeof listen !== 'string') return { field, value: listen }
      break
    }
    case 'inboxDir':
      if (
        value === null ||
        (typeof value === 'string' &&
          value.length <= 4096 &&
          isAbsolute(value) &&
          !/[\p{Cc}]/u.test(value) &&
          !value.split(/[\\/]/).includes('..'))
      )
        return { field, value }
      break
    case 'inboxMinFree':
      if (isValidInboxMinFreeBytes(value)) return { field, value }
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
    case 'updateRelay':
      return { field, value: relayDraft(field, value) }
    case 'removeRelay':
      if (isOwnRelayId(value)) return { field, value }
      break
    case 'webhookRelayId':
      if (value === null || isOwnRelayId(value)) return { field, value }
      break
  }
  throw new PreviewError('invalid_request')
}

function applyEdit(
  current: SettingsFile,
  edit: Exclude<HostingEdit, { field: 'addRelay' | 'updateRelay' }>,
): SettingsFile {
  switch (edit.field) {
    case 'addAddress':
    case 'removeAddress': {
      const addresses = [...current.remote.direct.addresses]
      const index = addresses.findIndex((a) => addressKey(a) === addressKey(edit.value))
      if (edit.field === 'addAddress') {
        if (index !== -1 || addresses.length >= MAX_OWN_ADDRESSES)
          throw new PreviewError('conflict')
        addresses.push(edit.value)
      } else {
        if (index < 0) throw new PreviewError('not_found')
        addresses.splice(index, 1)
      }
      return mergeSettings(current, validateSettingsPatch({ remote: { direct: { addresses } } }))
    }
    case 'inboxDir':
      return withInboxDir(current, edit.value)
    case 'inboxMinFree':
    case 'inboxConfirm':
      return mergeSettings(
        current,
        validateSettingsPatch({
          remote: {
            inbox: {
              [edit.field === 'inboxConfirm' ? 'requireConfirm' : 'minFreeBytes']: edit.value,
            },
          },
        }),
      )
    case 'relayMode':
      return withRelayMode(current, edit.value)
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
    case 'listen':
      return mergeSettings(
        current,
        validateSettingsPatch({ remote: { direct: { listen: edit.value } } }),
      )
    case 'directWeb':
      return mergeSettings(
        current,
        validateSettingsPatch({ remote: { direct: { web: edit.value } } }),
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
  if (edit.field === 'addRelay' || edit.field === 'updateRelay') {
    return saveRelay(settings, edit.value, profile, cipher, checkFiles, isClosed, probe)
  }
  if (edit.field === 'inboxDir' && edit.value !== null) {
    const path = resolve(edit.value)
    const info = await lstat(path).catch(() => null)
    if (!info?.isDirectory() || info.isSymbolicLink() || (await realpath(path)) !== path)
      throw new PreviewError('invalid_request')
    if (isClosed()) throw new PreviewError('session_closed')
    edit = { field: 'inboxDir', value: path }
  }
  if (edit.field === 'removeRelay') await checkFiles()
  await settings.mutate((current) => applyEdit(current, edit))
}
