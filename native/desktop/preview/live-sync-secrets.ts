// Local-service capability for the optional E2EE domain. No public message,
// renderer snapshot, log, backup or diagnostic contains these values.
import { isAbsolute } from 'node:path'
import { isPortableAgent, type SyncUnavailableScope } from '@shared/config-sync-bridge'
import { isAccessKey } from '@shared/remote/own-relay'
import { isOwnRelayId } from '@shared/remote/relay'
import { CLOUDFLARE_TOKEN } from '@shared/sharing'
import type { SshCredentialSecret } from '@shared/ssh-vault'
import { MAX_KEY_BYTES, MAX_OAUTH_BYTES } from '../../../src/host-services/market-keys'
import type {
  LocalSyncAdapter,
  SyncApplyBatch,
  SyncApplyItemOutcome,
  SyncApplyResult,
} from '../../../src/host-services/sync/manager'
import type {
  LocalSecretsVaultInput,
  LocalSyncInput,
} from '../../../src/host-services/sync/provider'
import type { DesktopRuntime } from './live-services'
import { PreviewError } from './protocol'

const fields = {
  'provider-key': ['provider_key', 'providerId', 'apiKey', 'providerKeys'],
  'mcp-values': ['mcp_values', 'serverId', 'values', 'mcpValues'],
  'mcp-oauth': ['mcp_oauth', 'serverId', 'state', 'mcpOauth'],
  'agent-env': ['agent_env', 'agentId', 'env', 'agentEnv'],
  'plugin-secret': ['plugin_secret', 'pluginId', 'values', 'pluginSecrets'],
  'bot-webhook-secret': ['bot_webhook_secret', 'entryId', 'secret', 'botWebhookSecrets'],
  'bot-channel-secret': ['bot_channel_secret', 'connectionId', 'values', 'botChannelSecrets'],
} as const

type MarketPatch = NonNullable<Parameters<NonNullable<DesktopRuntime['syncMarketSecrets']>>[1]>
type Op =
  | { store: 'skip' }
  | { store: 'market'; patch: MarketPatch }
  | { store: 'ssh'; id: string; secret: SshCredentialSecret | null }
  | { store: 'relay'; id: string; key: string | null }
  | { store: 'cloudflare'; token: string | null }

function invalid(): never {
  throw new PreviewError('invalid_request')
}
function validId(value: string) {
  return (
    !!value &&
    value.length <= 200 &&
    !/[\0\r\n]/.test(value) &&
    !Object.hasOwn(Object.prototype, value)
  )
}
function object(value: unknown): value is Record<string, unknown> {
  return (
    typeof value === 'object' &&
    value !== null &&
    !Array.isArray(value) &&
    (Object.getPrototypeOf(value) === Object.prototype || Object.getPrototypeOf(value) === null)
  )
}
function text(value: unknown, max: number): value is string {
  return typeof value === 'string' && value.length > 0 && Buffer.byteLength(value, 'utf8') <= max
}

function operation(itemId: string, upsert: boolean, value: unknown): Op {
  if (typeof itemId !== 'string' || !itemId || itemId.length > 256) invalid()
  if (upsert && !object(value)) invalid()
  const record = upsert ? (value as Record<string, unknown>) : undefined
  function exact(kind: string, ...keys: string[]) {
    if (!record) return
    if (
      record.kind !== kind ||
      Object.keys(record).length !== keys.length + 1 ||
      keys.some((key) => !Object.hasOwn(record, key))
    )
      invalid()
  }
  if (itemId === 'service:cloudflare-token') {
    exact('cloudflare_token', 'apiToken')
    if (record && (typeof record.apiToken !== 'string' || !CLOUDFLARE_TOKEN.test(record.apiToken)))
      invalid()
    return { store: 'cloudflare', token: record ? (record.apiToken as string) : null }
  }
  if (itemId === 'service:own-relay-key' || itemId.startsWith('service:own-relay-key:')) {
    const legacy = itemId === 'service:own-relay-key'
    const id = legacy ? 'default' : itemId.slice('service:own-relay-key:'.length)
    exact('own_relay_key', 'accessKey', ...(legacy ? [] : ['relayId']))
    if (
      !validId(id) ||
      !isOwnRelayId(id) ||
      (record && ((!legacy && record.relayId !== id) || !isAccessKey(record.accessKey)))
    )
      invalid()
    return { store: 'relay', id, key: record ? (record.accessKey as string) : null }
  }
  const index = itemId.indexOf(':')
  const prefix = itemId.slice(0, index)
  const id = itemId.slice(index + 1)
  if (index <= 0 || !validId(id)) invalid()
  if (prefix === 'ssh-secret') {
    exact('ssh_secret', 'credentialId', 'secret')
    if (!/^[A-Za-z0-9._-]{1,128}$/.test(id)) invalid()
    if (!record) return { store: 'ssh', id, secret: null }
    const secret = record.secret
    if (
      record.credentialId !== id ||
      !object(secret) ||
      Object.keys(secret).some(
        (key) =>
          !['privateKey', 'password', 'passphrase'].includes(key) ||
          !text(secret[key], key === 'privateKey' ? 65536 : 4096),
      )
    )
      invalid()
    if (secret.password ? secret.privateKey || secret.passphrase : !secret.privateKey) invalid()
    return { store: 'ssh', id, secret: { ...secret } }
  }
  if (!Object.hasOwn(fields, prefix)) invalid()
  const [kind, idField, valueField, field] = fields[prefix as keyof typeof fields]
  if (prefix === 'provider-key' && record && Object.hasOwn(record, 'addresses')) {
    exact(kind, idField, valueField, 'addresses')
  } else {
    exact(kind, idField, valueField)
  }
  if (record && record[idField] !== id) invalid()
  const v = record ? record[valueField] : null
  let addresses: string[] | undefined
  if (record) {
    if (prefix === 'provider-key' && Object.hasOwn(record, 'addresses')) {
      const rawAddresses = record.addresses
      if (
        !Array.isArray(rawAddresses) ||
        rawAddresses.length > 64 ||
        rawAddresses.some((entry) => !text(entry, MAX_KEY_BYTES) || /[\0\r\n]/.test(entry))
      )
        invalid()
      addresses = [...rawAddresses]
    }
    if (valueField === 'values' || valueField === 'env') {
      if (
        !object(v) ||
        !Object.keys(v).length ||
        Object.keys(v).length > (field === 'botChannelSecrets' ? 16 : 64) ||
        Object.entries(v).some(
          ([key, val]) => !validId(key) || key.length > 128 || !text(val, MAX_KEY_BYTES),
        )
      )
        invalid()
    } else if (!text(v, valueField === 'state' ? MAX_OAUTH_BYTES : MAX_KEY_BYTES)) invalid()
  }
  if (prefix === 'agent-env' && !isPortableAgent(id)) {
    return { store: 'skip' }
  }
  return {
    store: 'market',
    patch: {
      [field]: { [id]: object(v) ? { ...v } : v },
      ...(addresses !== undefined ? { providerKeyAddresses: { [id]: addresses } } : {}),
    },
  }
}

export function secretSyncSupported(runtime: DesktopRuntime): boolean {
  return isAbsolute(runtime.profile) && !!runtime.syncMarketSecrets && !!runtime.syncRelaySecrets
}

export function createSecretSyncAdapter(
  runtime: DesktopRuntime,
  assertAlive: () => void,
): LocalSyncAdapter {
  if (!secretSyncSupported(runtime)) throw new PreviewError('operation_restricted')
  const endpoints = new Map<string, { url: string; pin: string | null }>()
  const unavailable = new Set<SyncUnavailableScope>()
  const readLocalInput = async (): Promise<LocalSyncInput> => {
    assertAlive()
    unavailable.clear()
    endpoints.clear()
    const vault: LocalSecretsVaultInput = {}
    try {
      // The original protocol has no unavailableScopes flag for own-relay keys.
      // Abort the pass rather than deriving tombstones from an unreadable store.
      const config = await runtime.settings.readTrustedSnapshot()
      for (const { id, url, pin } of config.remote.ownRelays) endpoints.set(id, { url, pin })
      vault.ownRelayKeys = await runtime.syncRelaySecrets!(assertAlive)
    } catch {
      assertAlive()
      throw new PreviewError('request_failed')
    }
    assertAlive()
    try {
      const {
        providerKeys,
        providerKeyAddresses,
        mcpValues,
        mcpOauth,
        agentEnv,
        pluginSecrets,
        botWebhookSecrets,
        botChannelSecrets,
      } = await runtime.syncMarketSecrets!(assertAlive)
      Object.assign(vault, {
        providerKeys,
        providerKeyAddresses,
        mcpValues,
        mcpOauth,
        agentEnv,
        pluginSecrets,
        botWebhookSecrets,
        botChannelSecrets,
      })
    } catch {
      unavailable.add('secrets.marketKeys')
    }
    assertAlive()
    try {
      if (!runtime.ssh) throw new PreviewError('operation_restricted')
      vault.sshSecrets = await runtime.ssh.syncSecrets(assertAlive)
    } catch {
      unavailable.add('secrets.ssh')
    }
    assertAlive()
    try {
      if (!runtime.syncCloudflare) throw new PreviewError('operation_restricted')
      vault.cloudflareToken = await runtime.syncCloudflare(assertAlive)
    } catch {
      unavailable.add('secrets.cloudflare')
    }
    assertAlive()
    return {
      secretsVault: vault,
      ...(unavailable.size ? { unavailableScopes: [...unavailable] } : {}),
    }
  }
  async function apply(op: Op) {
    switch (op.store) {
      case 'skip':
        return
      case 'market':
        if (unavailable.has('secrets.marketKeys')) throw new PreviewError('operation_restricted')
        await runtime.syncMarketSecrets!(assertAlive, op.patch)
        return
      case 'ssh':
        if (!runtime.ssh || unavailable.has('secrets.ssh'))
          throw new PreviewError('operation_restricted')
        await runtime.ssh.syncSecrets(assertAlive, { id: op.id, secret: op.secret })
        return
      case 'relay':
        await runtime.syncRelaySecrets!(assertAlive, {
          id: op.id,
          key: op.key,
          endpoint: endpoints.get(op.id),
        })
        return
      case 'cloudflare':
        if (!runtime.syncCloudflare || unavailable.has('secrets.cloudflare'))
          throw new PreviewError('operation_restricted')
        await runtime.syncCloudflare(assertAlive, op.token)
    }
  }
  async function applyRemoteChanges(batch: SyncApplyBatch): Promise<SyncApplyResult> {
    assertAlive()
    if (Object.keys(batch.settings).length) invalid()
    const ids = new Set<string>()
    const items = [...batch.upserts, ...batch.deletes].map((entry, index) => {
      const write = index < batch.upserts.length
      if (entry.domain !== 'secrets' || write !== 'value' in entry) invalid()
      const op = operation(entry.itemId, write, 'value' in entry ? entry.value : undefined)
      const id = op.store === 'relay' ? 'service:own-relay-key:' + op.id : entry.itemId
      if (ids.has(id)) invalid()
      ids.add(id)
      return { op, itemId: entry.itemId, write }
    })
    const upserts: SyncApplyItemOutcome[] = [],
      deletes: SyncApplyItemOutcome[] = []
    for (const { op, itemId, write } of items) {
      assertAlive()
      const result: SyncApplyItemOutcome = { domain: 'secrets', itemId, status: 'applied' }
      try {
        await apply(op)
      } catch (error) {
        assertAlive()
        if (error instanceof PreviewError && error.code === 'session_closed') throw error
        result.status =
          error instanceof PreviewError && ['conflict', 'operation_restricted'].includes(error.code)
            ? 'deferred'
            : 'failed'
        result.reason = result.status === 'deferred' ? 'vault_unavailable' : 'vault_write_failed'
      }
      assertAlive()
      if (write) upserts.push(result)
      else deletes.push(result)
    }
    return { upserts, deletes }
  }
  return {
    readLocalInput,
    applyRemoteChanges,
    restoreBackupState: async () => {
      throw new PreviewError('operation_restricted')
    },
  }
}
