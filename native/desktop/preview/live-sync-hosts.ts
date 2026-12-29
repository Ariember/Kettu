// Local-only adapter for the reviewed hosts/network and optional SSH domains.
// Import never pairs a device, opens a listener or grants a forwarding permission.
import { DEVICE_ID } from '@shared/remote/device'
import {
  isHostDisplayName,
  normalizeHostDisplayName,
  normalizeHostRelayRoute,
  type HostStatus,
} from '@shared/remote/hosts'
import { isOwnRelayId, relayOrigin } from '@shared/remote/relay'
import type { SettingsFile } from '@shared/settings'
import {
  mergeSettings,
  validateSettingsPatch,
  withAddedOwnRelay,
  withUpdatedOwnRelay,
  withoutOwnRelay,
} from '../../../src/host-services/settings-schema'
import type {
  LocalSyncAdapter,
  SyncApplyBatch,
  SyncApplyItemOutcome,
  SyncApplyResult,
} from '../../../src/host-services/sync/manager'
import {
  exportPortableWorkspace,
  type LocalSyncInput,
  type LocalHostsNetworkInput,
  type PortableOwnRelayItem,
} from '../../../src/host-services/sync/provider'
import {
  mergeSyncedRelayOrder,
  portableRelayOrder,
} from '../../../src/host-services/sync/relay-order'
import type { DesktopRuntime } from './live-services'
import { applySyncSsh, isSyncSsh, orderedSshChanges, readSyncSsh } from './live-sync-ssh'
import { PreviewError } from './protocol'

interface Selection {
  hostsNetwork: boolean
  sshBookmarks: boolean
}
type Change = SyncApplyBatch['upserts'][number] | SyncApplyBatch['deletes'][number]

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
}

export function describeHostChange(domain: string, itemId: string, value?: unknown): string[] {
  if (domain !== 'hosts-network' && domain !== 'optional') return []
  if (itemId.startsWith('ssh-credential:')) return ['credential']
  if (itemId.startsWith('ssh-bookmark:')) {
    return record(value) && !!value.credentialId ? ['ssh', 'credential'] : ['ssh']
  }
  if (domain !== 'hosts-network') return []
  if (itemId.startsWith('host-alias:'))
    return record(value) && !!value.relayRoute ? ['alias', 'relay'] : ['alias']
  if (itemId.startsWith('own-relay:')) return ['relay']
  if (itemId !== 'relay-prefs:default') return []
  const result = ['relay']
  if (record(value)) {
    if ('webhookRelayId' in value) result.push('webhook')
    if ('allowUserForwards' in value || 'allowLanForwards' in value) result.push('forward')
    if ('inboxRequireConfirm' in value || 'inboxMinFreeBytes' in value) result.push('inbox')
  }
  return result
}

export function hostSyncSupport(runtime: DesktopRuntime): Selection {
  // hosts-network includes SSH. A missing or quarantined vault must never be
  // treated as an empty one by the deletion detector.
  const sshBookmarks = runtime.ssh?.syncAvailable() === true
  return { hostsNetwork: sshBookmarks && !!runtime.syncNetwork, sshBookmarks }
}

function activeClient(runtime: DesktopRuntime) {
  try {
    return runtime.remoteHub?.client()
  } catch (error) {
    if (error instanceof PreviewError && error.code === 'session_not_started') return undefined
    throw error
  }
}

function owned(host: HostStatus) {
  return (
    !host.removed &&
    !(
      host.connection.state === 'stopped' &&
      (host.connection.reason === 'removed' || host.connection.reason === 'other_account')
    )
  )
}

function relayPrefs(remote: SettingsFile['remote']): LocalHostsNetworkInput['relayPrefs'] {
  return {
    relayMode: remote.relayMode,
    relayRegions: remote.relayRegions ? [...remote.relayRegions] : null,
    officialRelay: remote.officialRelay,
    communityRelay: remote.communityRelay,
    relayOrder: portableRelayOrder(remote.relayOrder, remote.ownRelays),
    webhookRelayId: remote.webhookRelayId,
    allowUserForwards: remote.allowUserForwards,
    allowLanForwards: remote.allowLanForwards,
    inboxRequireConfirm: remote.inbox.requireConfirm,
    inboxMinFreeBytes: remote.inbox.minFreeBytes,
  }
}

function invalid(): never {
  throw new PreviewError('invalid_request')
}
function defer(): never {
  throw new PreviewError('conflict')
}

async function applyAlias(runtime: DesktopRuntime, entry: Change, assertAlive: () => void) {
  const id = entry.itemId.slice('host-alias:'.length)
  const value =
    'value' in entry
      ? entry.value
      : { kind: 'host_alias', hostId: id, displayName: null, relayRoute: 'follow' }
  if (
    !DEVICE_ID.test(id) ||
    !record(value) ||
    value.kind !== 'host_alias' ||
    value.hostId !== id ||
    Object.keys(value).some((key) => !['kind', 'hostId', 'displayName', 'relayRoute'].includes(key))
  )
    invalid()
  const { displayName, relayRoute } = value
  const route = normalizeHostRelayRoute(relayRoute)
  if (
    (displayName !== null && displayName !== undefined && !isHostDisplayName(displayName)) ||
    (relayRoute !== undefined && !route) ||
    (displayName === undefined && !route)
  )
    invalid()
  const client = activeClient(runtime)
  if (!client) return 'host_list_unavailable'
  if (!client.list().some((host) => host.id === id && owned(host))) return 'host_not_paired'
  assertAlive()
  if (
    displayName !== undefined &&
    !client.setDisplayName(id, normalizeHostDisplayName(displayName))
  )
    defer()
  if (route && !client.setHostRelayRoute(id, route)) defer()
  if (!(await client.options.hosts.flushWritten())) throw new PreviewError('request_failed')
  assertAlive()
  if (client !== activeClient(runtime)) defer()
  return undefined
}

function ownRelay(
  current: SettingsFile,
  hasKey: (id: string) => boolean,
  id: string,
  value?: unknown,
): SettingsFile {
  if (!isOwnRelayId(id)) invalid()
  const existing = current.remote.ownRelays.find((relay) => relay.id === id)
  if (value === undefined) {
    if (hasKey(id)) defer()
    return existing ? withoutOwnRelay(current, id).settings : current
  }
  if (
    !record(value) ||
    value.id !== id ||
    value.kind !== 'own_relay' ||
    (value.name !== null && typeof value.name !== 'string') ||
    (value.pin !== null && typeof value.pin !== 'string') ||
    typeof value.enabled !== 'boolean' ||
    typeof value.url !== 'string' ||
    relayOrigin(value.url) !== value.url ||
    Object.keys(value).some((key) => !['kind', 'id', 'name', 'url', 'pin', 'enabled'].includes(key))
  )
    invalid()
  const item: PortableOwnRelayItem = {
    kind: 'own_relay',
    id,
    name: value.name,
    pin: value.pin,
    url: value.url,
    enabled: value.enabled,
  }
  if (hasKey(id) && (!existing || existing.url !== item.url || existing.pin !== item.pin)) defer()
  if (existing) return withUpdatedOwnRelay(current, item).settings
  const { settings, added } = withAddedOwnRelay(current, item)
  if (added.id !== id) invalid()
  return settings
}

function networkPatch(current: SettingsFile, hasKey: (id: string) => boolean, entry: Change) {
  if ('value' in entry && !record(entry.value)) invalid()
  if (entry.itemId.startsWith('own-relay:')) {
    return ownRelay(
      current,
      hasKey,
      entry.itemId.slice('own-relay:'.length),
      'value' in entry ? entry.value : undefined,
    )
  }
  if (entry.itemId !== 'relay-prefs:default') invalid()
  // The singleton always exists. Deleting it cannot reset device permissions.
  if (!('value' in entry)) defer()
  const value = entry.value
  if (!record(value) || value.kind !== 'relay_prefs') invalid()
  const keys = [
    'officialRelay',
    'communityRelay',
    'relayRegions',
    'relayMode',
    'webhookRelayId',
    'allowUserForwards',
    'allowLanForwards',
  ]
  const extras = [
    'kind',
    'relayOrder',
    'inboxRequireConfirm',
    'inboxMinFreeBytes',
    'ownRelays',
    'ownRelayUrl',
    'ownRelayPin',
    'ownRelayEnabled',
  ]
  if (Object.keys(value).some((key) => !keys.includes(key) && !extras.includes(key))) invalid()
  let next = current
  if (value.ownRelays !== undefined) {
    if (!Array.isArray(value.ownRelays)) invalid()
    for (const item of value.ownRelays) {
      if (!record(item) || !isOwnRelayId(item.id)) invalid()
      next = ownRelay(next, hasKey, item.id, { ...item, kind: 'own_relay' })
    }
  } else if (value.ownRelayUrl) {
    next = ownRelay(next, hasKey, 'default', {
      kind: 'own_relay',
      id: 'default',
      name: null,
      url: value.ownRelayUrl,
      pin: value.ownRelayPin ?? null,
      enabled: value.ownRelayEnabled ?? true,
    })
  }
  const remote: Record<string, unknown> = {}
  for (const key of keys) if (Object.hasOwn(value, key)) remote[key] = value[key]
  const inbox: Record<string, unknown> = {}
  if ('inboxRequireConfirm' in value) inbox.requireConfirm = value.inboxRequireConfirm
  if ('inboxMinFreeBytes' in value) inbox.minFreeBytes = value.inboxMinFreeBytes
  if (Object.keys(inbox).length) remote.inbox = inbox
  if ('relayOrder' in value) {
    if (
      !Array.isArray(value.relayOrder) ||
      !value.relayOrder.every(
        (slot) =>
          typeof slot === 'string' &&
          (slot === 'community' ||
            slot === 'official' ||
            (slot.startsWith('own:') && isOwnRelayId(slot.slice(4)))),
      )
    )
      invalid()
    if (
      value.relayOrder.some(
        (slot) =>
          slot.startsWith('own:') &&
          !next.remote.ownRelays.some((relay) => slot === 'own:' + relay.id),
      )
    )
      defer()
    remote.relayOrder = mergeSyncedRelayOrder(value.relayOrder, next.remote.ownRelays)
  }
  const updated = mergeSettings(next, validateSettingsPatch({ remote }))
  const after = updated.remote
  const before = current.remote
  if (
    (after.allowUserForwards && !before.allowUserForwards) ||
    (after.allowLanForwards && !before.allowLanForwards) ||
    (before.inbox.requireConfirm && !after.inbox.requireConfirm) ||
    before.inbox.minFreeBytes > after.inbox.minFreeBytes ||
    (after.webhookRelayId && !after.ownRelays.some(({ id }) => id === after.webhookRelayId))
  )
    defer()
  return updated
}

function selected(selection: Selection, entry: Change): boolean {
  return (
    (entry.domain === 'hosts-network' && selection.hostsNetwork) ||
    (entry.domain === 'optional' && selection.sshBookmarks && isSyncSsh(entry.itemId))
  )
}

export function createHostSyncAdapter(
  runtime: DesktopRuntime,
  selection: Selection,
  assertAlive: () => void,
): LocalSyncAdapter {
  async function readLocalInput(): Promise<LocalSyncInput> {
    assertAlive()
    const input: LocalSyncInput = {}
    if (!selection.hostsNetwork && !selection.sshBookmarks) return input
    const ssh = await readSyncSsh(runtime.ssh)
    assertAlive()
    if (selection.sshBookmarks) input.optional = ssh
    if (selection.hostsNetwork) {
      const { remote } = await runtime.settings.readTrustedSnapshot()
      assertAlive()
      const hosts = activeClient(runtime)?.list()
      if (!hosts) input.unavailableScopes = ['hostsNetwork.hostAliases']
      const hostAliases = hosts
        ?.filter(owned)
        .filter((host) => host.displayName || (host.relayRoute && host.relayRoute !== 'follow'))
        .map((host) => ({
          hostId: host.id,
          ...(host.displayName ? { displayName: host.displayName } : {}),
          ...(host.relayRoute && host.relayRoute !== 'follow'
            ? { relayRoute: host.relayRoute }
            : {}),
        }))
      input.hostsNetwork = {
        ...ssh,
        ownRelays: remote.ownRelays.map((relay) => ({ ...relay })),
        relayPrefs: relayPrefs(remote),
        ...(hostAliases ? { hostAliases } : {}),
      }
    }
    assertAlive()
    return input
  }

  async function apply(entry: Change): Promise<SyncApplyItemOutcome> {
    const { domain, itemId } = entry
    assertAlive()
    try {
      let reason: string | undefined
      if (isSyncSsh(itemId)) reason = await applySyncSsh(runtime.ssh, entry, assertAlive)
      else if (itemId.startsWith('host-alias:'))
        reason = await applyAlias(runtime, entry, assertAlive)
      else if (!runtime.syncNetwork) reason = 'network_unavailable'
      else {
        const keys =
          itemId.startsWith('own-relay:') ||
          ('value' in entry &&
            record(entry.value) &&
            ('ownRelays' in entry.value || 'ownRelayUrl' in entry.value))
        await runtime.syncNetwork(
          keys,
          (current, hasKey) => networkPatch(current, hasKey, entry),
          assertAlive,
        )
      }
      assertAlive()
      return reason
        ? { domain, itemId, status: 'deferred', reason }
        : { domain, itemId, status: 'applied' }
    } catch (error) {
      assertAlive()
      if (error instanceof PreviewError && error.code === 'conflict') {
        return { domain, itemId, status: 'deferred', reason: 'local_review_required' }
      }
      return {
        domain,
        itemId,
        status: 'failed',
        reason:
          error instanceof PreviewError && error.code === 'invalid_request'
            ? 'invalid_host_item'
            : 'host_update_failed',
      }
    }
  }

  async function applyRemoteChanges(batch: SyncApplyBatch): Promise<Required<SyncApplyResult>> {
    assertAlive()
    const outcomes = new Map<Change, SyncApplyItemOutcome>()
    const all: Change[] = [...batch.deletes, ...batch.upserts].filter((entry) =>
      selected(selection, entry),
    )
    const ssh = orderedSshChanges(all.filter((entry) => isSyncSsh(entry.itemId)))
    const other = all.filter((entry) => !isSyncSsh(entry.itemId))
    // Resolve removals/disables first to free capacity; relay order and webhook
    // selection must see the final list of self-hosted relays.
    const rank = (entry: Change) =>
      entry.itemId === 'relay-prefs:default'
        ? 3
        : !('value' in entry)
          ? 0
          : record(entry.value) && entry.value.enabled === false
            ? 1
            : 2
    other.sort((a, b) => rank(a) - rank(b))
    for (const entry of [...ssh, ...other]) {
      outcomes.set(entry, await apply(entry))
    }
    assertAlive()
    return {
      settings: [],
      upserts: batch.upserts.flatMap((item) => outcomes.get(item) ?? []),
      deletes: batch.deletes.flatMap((item) => outcomes.get(item) ?? []),
    }
  }

  return {
    readLocalInput,
    applyRemoteChanges,
    async restoreBackupState(snapshot, context) {
      assertAlive()
      const domains = context?.domains
      const included = (domain: 'optional' | 'hosts-network') =>
        !domains?.length || domains.includes(domain)
      const restore = {
        hostsNetwork: selection.hostsNetwork && included('hosts-network'),
        sshBookmarks:
          selection.sshBookmarks &&
          included('optional') &&
          (!context?.optionalDomains || context.optionalDomains.sshBookmarks === true),
      }
      if (!restore.hostsNetwork && !restore.sshBookmarks) return
      const current = exportPortableWorkspace(await readLocalInput(), {
        optionalDomains: { sshBookmarks: restore.sshBookmarks },
      })
      const batch: SyncApplyBatch = { settings: {}, upserts: [], deletes: [] }
      for (const domain of ['hosts-network', 'optional'] as const) {
        const target = snapshot[domain]
        if (!target) continue
        for (const [itemId, value] of Object.entries(target)) {
          if (selected(restore, { domain, itemId })) batch.upserts.push({ domain, itemId, value })
        }
        for (const itemId of Object.keys(current[domain])) {
          if (
            !selected(restore, { domain, itemId }) ||
            Object.hasOwn(target, itemId) ||
            itemId === 'relay-prefs:default'
          )
            continue
          if (
            itemId.startsWith('host-alias:') &&
            snapshot.unavailableScopes?.includes('hostsNetwork.hostAliases')
          )
            continue
          if (
            isSyncSsh(itemId) &&
            restore.sshBookmarks &&
            restore.hostsNetwork &&
            Object.hasOwn(
              snapshot[domain === 'optional' ? 'hosts-network' : 'optional'] ?? {},
              itemId,
            )
          )
            continue
          batch.deletes.push({ domain, itemId })
        }
      }
      const applied = await applyRemoteChanges(batch)
      if ([...applied.upserts, ...applied.deletes].some((entry) => entry.status !== 'applied')) {
        throw new PreviewError('conflict')
      }
    },
  }
}
