// The sync provider has two legacy homes for SSH metadata. They share the
// single local vault, its write queue, and its disabled/enabled state.
import {
  MAX_MANAGED_SSH_SERVERS,
  MAX_SSH_CREDENTIALS,
  isConfigSshServer,
  normalizeSshGroups,
  validateManualSshServerInput,
  type ManagedSshServer,
  type SshCredentialMeta,
} from '@shared/ssh-vault'
import type { SyncApplyBatch } from '../../../src/host-services/sync/manager'
import {
  sanitizeSshBookmark,
  sanitizeSshCredential,
  type PortableSshBookmarkItem,
  type PortableSshCredentialItem,
} from '../../../src/host-services/sync/provider'
import type { LiveSsh, SyncedSshVault } from './live-ssh'
import { PreviewError } from './protocol'

type Change = SyncApplyBatch['upserts'][number] | SyncApplyBatch['deletes'][number]

export function isSyncSsh(id: string): boolean {
  return id.startsWith('ssh-credential:') || id.startsWith('ssh-bookmark:')
}

function stableId(id: unknown): id is string {
  return (
    typeof id === 'string' &&
    /^[A-Za-z0-9._-]{1,128}$/.test(id) &&
    !Object.hasOwn(Object.prototype, id)
  )
}

function managed(cred: SshCredentialMeta | undefined): boolean {
  return cred?.authType === 'managed_key' || cred?.authType === 'managed_password'
}

// Strip file references even before exportPortableWorkspace. In particular a
// known_hosts trust record can include the absolute path to a local user file.
export async function readSyncSsh(ssh: LiveSsh | undefined) {
  if (!ssh?.syncAvailable()) throw new PreviewError('operation_restricted')
  const { servers, credentials } = await ssh.syncSnapshot()
  const sshCredentials: SshCredentialMeta[] = []
  for (const entry of credentials) {
    const item = sanitizeSshCredential(entry)
    if (!item) continue
    sshCredentials.push({ ...item, updatedAt: entry.updatedAt })
  }
  const portableCredentialIds = new Set(sshCredentials.map((cred) => cred.id))
  const sshBookmarks: ManagedSshServer[] = []
  for (const entry of servers) {
    const item = sanitizeSshBookmark(entry, { portableCredentialIds })
    if (!item) continue
    const { hostKey, ...bookmark } = item
    sshBookmarks.push({
      ...bookmark,
      updatedAt: entry.updatedAt,
      ...(hostKey && entry.hostKey
        ? { hostKey: { ...hostKey, verifiedAt: entry.hostKey.verifiedAt } }
        : {}),
    })
  }
  return { sshCredentials, sshBookmarks }
}

function invalid(): never {
  throw new PreviewError('invalid_request')
}

function defer(): never {
  throw new PreviewError('conflict')
}

function credential(input: unknown, id: string): PortableSshCredentialItem {
  const item = input as Partial<PortableSshCredentialItem> | null
  if (
    item?.kind !== 'ssh_credential' ||
    item.id !== id ||
    typeof item.name !== 'string' ||
    !item.name.trim() ||
    item.name.length > 80 ||
    (item.authType !== 'managed_key' && item.authType !== 'managed_password') ||
    (item.keyAlgorithm !== undefined &&
      (typeof item.keyAlgorithm !== 'string' || item.keyAlgorithm.length > 64)) ||
    (item.keyFingerprint !== undefined &&
      (typeof item.keyFingerprint !== 'string' || item.keyFingerprint.length > 128)) ||
    (item.hasPassphrase !== undefined && typeof item.hasPassphrase !== 'boolean') ||
    Object.keys(item).some(
      (key) =>
        ![
          'kind',
          'id',
          'name',
          'authType',
          'keyAlgorithm',
          'keyFingerprint',
          'hasPassphrase',
        ].includes(key),
    )
  )
    invalid()
  const clean = sanitizeSshCredential({
    ...item,
    id,
    name: item.name,
    authType: item.authType,
    updatedAt: 0,
  })
  if (!clean) invalid()
  return clean
}

function bookmark(input: unknown, id: string): PortableSshBookmarkItem {
  const item = input as PortableSshBookmarkItem | null
  if (
    item?.kind !== 'ssh_bookmark' ||
    item.id !== id ||
    typeof item.alias !== 'string' ||
    typeof item.host !== 'string' ||
    typeof item.username !== 'string' ||
    !Number.isSafeInteger(item.port) ||
    typeof item.note !== 'string' ||
    item.note.length > 240 ||
    (item.tier !== 'production' && item.tier !== 'standard') ||
    (item.signIn !== undefined && item.signIn !== 'credential' && item.signIn !== 'ssh_config') ||
    !Array.isArray(item.groups) ||
    !item.groups.every((group) => typeof group === 'string') ||
    (item.jumpServerId !== undefined &&
      (!stableId(item.jumpServerId) || item.jumpServerId === id)) ||
    (item.credentialId !== undefined &&
      (!stableId(item.credentialId) || item.signIn === 'ssh_config')) ||
    (item.hostKey !== undefined &&
      (typeof item.hostKey?.fingerprint !== 'string' ||
        typeof item.hostKey.algorithm !== 'string')) ||
    Object.keys(item).some(
      (key) =>
        ![
          'kind',
          'id',
          'alias',
          'host',
          'port',
          'username',
          'note',
          'tier',
          'groups',
          'signIn',
          'credentialId',
          'jumpServerId',
          'hostKey',
        ].includes(key),
    )
  )
    invalid()
  return item
}

// Run deletions before adds to free alias/credential slots. A child may arrive
// before its jump host, or in a later batch; a cycle never gets auto-resolved.
export function orderedSshChanges(changes: Change[]): Change[] {
  const order = changes.filter((entry) => !('value' in entry))
  order.push(
    ...changes.filter((entry) => 'value' in entry && entry.itemId.startsWith('ssh-credential:')),
  )
  const pending = changes.filter(
    (entry) => 'value' in entry && entry.itemId.startsWith('ssh-bookmark:'),
  )
  while (pending.length) {
    const waiting = new Set(pending.map((entry) => entry.itemId))
    const keep: Change[] = []
    for (const entry of pending) {
      const jump =
        'value' in entry && (entry.value as { jumpServerId?: unknown } | null)?.jumpServerId
      if (typeof jump === 'string' && waiting.has('ssh-bookmark:' + jump)) keep.push(entry)
      else order.push(entry)
    }
    if (keep.length === pending.length) {
      order.push(...keep)
      break
    }
    pending.splice(0, pending.length, ...keep)
  }
  return order
}

async function applyEntry(
  vault: SyncedSshVault,
  hasSecret: (id: string) => boolean,
  entry: Change,
): Promise<boolean> {
  const id = entry.itemId.slice(entry.itemId.indexOf(':') + 1)
  if (!stableId(id)) invalid()
  const { servers, credentials } = vault.snapshot()
  if (entry.itemId.startsWith('ssh-credential:')) {
    const previous = credentials.find((cred) => cred.id === id)
    if (previous && !managed(previous)) defer()
    if (!('value' in entry)) {
      if (hasSecret(id)) defer()
      await vault.deleteSyncedCredentials([id])
      return true
    }
    const item = credential(entry.value, id)
    if (
      hasSecret(id) &&
      (!previous ||
        item.authType !== previous.authType ||
        item.keyFingerprint !== previous.keyFingerprint)
    )
      defer()
    if (!previous && credentials.length >= MAX_SSH_CREDENTIALS) defer()
    await vault.upsertSyncedCredential(item)
    return true
  }
  if (!('value' in entry)) {
    await vault.deleteServers([id])
    return true
  }
  const item = bookmark(entry.value, id)
  const previous = servers.find((server) => server.id === id)
  if (!previous && servers.length >= MAX_MANAGED_SSH_SERVERS) defer()
  if (item.jumpServerId && !servers.some((server) => server.id === item.jumpServerId)) defer()
  const valid = validateManualSshServerInput({ ...item, port: String(item.port) }, servers, {
    editingServerId: id,
  })
  if (!valid.ok) invalid()
  const previousCred = credentials.find((cred) => cred.id === previous?.credentialId)
  const endpointChanged =
    previous &&
    (previous.host !== valid.host ||
      previous.port !== valid.port ||
      previous.username !== valid.username ||
      previous.jumpServerId !== item.jumpServerId)
  // Do not redirect a local credential, SSH config alias, or trusted server.
  if (
    previous &&
    isConfigSshServer(previous) &&
    (endpointChanged || previous.alias !== valid.alias || item.signIn === 'credential')
  )
    defer()
  if (
    previous?.credentialId &&
    endpointChanged &&
    (!managed(previousCred) || hasSecret(previous.credentialId))
  )
    defer()
  if (
    previous?.hostKey &&
    item.hostKey &&
    previous.hostKey.fingerprint !== item.hostKey.fingerprint
  )
    defer()
  if (
    item.credentialId &&
    (!managed(credentials.find((cred) => cred.id === item.credentialId)) ||
      (hasSecret(item.credentialId) && previous?.credentialId !== item.credentialId))
  )
    defer()
  await vault.upsertServer(
    {
      id,
      alias: valid.alias,
      host: valid.host,
      username: valid.username,
      port: valid.port,
      jumpServerId: valid.jumpServerId,
      groups: normalizeSshGroups(item.groups),
      tier: item.tier,
      note: item.note,
      signIn: item.signIn,
      credentialId:
        item.credentialId ??
        (managed(previousCred) || item.signIn === 'ssh_config' ? null : undefined),
    },
    { preserveId: true, preserveEnabled: true },
  )
  // A portable key is a hint, never a replacement for the local verification
  // dialog. Keep it pending until this endpoint has been independently checked.
  return !item.hostKey || (!!previous?.hostKey && !endpointChanged)
}

export async function applySyncSsh(
  ssh: LiveSsh | undefined,
  entry: Change,
  assertAlive: () => void,
) {
  if (!ssh?.syncAvailable()) return 'ssh_vault_unavailable'
  const { revision } = await ssh.syncSnapshot()
  assertAlive()
  let verified = false
  await ssh.syncMutation(revision, async (vault, hasSecret) => {
    try {
      assertAlive()
    } catch {
      throw new PreviewError('session_closed')
    }
    verified = await applyEntry(vault, hasSecret, entry)
  })
  assertAlive()
  return verified ? undefined : 'ssh_host_key_review'
}
