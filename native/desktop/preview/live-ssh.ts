// Local Managed SSH Servers host store and service for GPUI `--live` mode (`service: 'ssh'`).
// Reuses SshVault, SshSecretsStore and SshAuditLog inside the locked GPUI profile.
// Never auto-reads ~/.ssh, probes, networks or executes ssh on load; never falls back to
// plaintext secret writes; never overwrites damaged files; projects only safe metadata and
// minimal audit records (time, action, aliases, ok) without commands, paths, outputs or secrets.
import { randomUUID } from 'node:crypto'
import { lstat } from 'node:fs/promises'
import { homedir } from 'node:os'
import { isAbsolute, join } from 'node:path'
import type { HostToMain } from '@shared/host-control'
import { writeLog } from '@shared/log/process-log'
import {
  isValidSshAlias,
  isValidSshHost,
  isValidSshPort,
  isValidSshUsername,
  MAX_MANAGED_SSH_SERVERS,
  MAX_SSH_ALIAS_CHARS,
  MAX_SSH_CREDENTIALS,
  serverSignInMode,
  type ManagedSshServer,
  type SshAgentProvider,
  type SshAuditAction,
  type SshAuditRecord,
  type SshAuthType,
  type SshCredentialMeta,
  type SshImportCandidate,
  type SshRemoteOsFamily,
  type SshSecretsPush,
  type SshServerCheckStatus,
  type SshServerSource,
  type SshServerTier,
  type SshSignInMode,
  type SshTestResult,
  type SshVaultSnapshot,
} from '@shared/ssh-vault'
import type { AgentHost } from '../../../src/agent-host/host'
import { privateFolder } from '../../../src/daemon/key'
import { readJsonFile } from '../../../src/host-services/json-file'
import type { Logger } from '../../../src/host-services/log'
import { SshAuditLog, sshAuditFile } from '../../../src/host-services/ssh-audit'
import { defaultSshConfigFile, type Resolve } from '../../../src/host-services/ssh-config'
import { sshKnownHostsFile } from '../../../src/host-services/ssh-known-hosts'
import { SshSecretsStore, sshSecretsFile } from '../../../src/host-services/ssh-secrets'
import { SshVault, sshVaultFile } from '../../../src/host-services/ssh-vault'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { liveIdentityCipher } from './live-identity-cipher'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

export type SshHostBridge = Pick<AgentHost, 'setSshVault' | 'setSshSecrets'>

export interface LiveSshLoadOptions {
  cipher?: IdentityCipher
  sshConfig?: {
    home?: string
    file?: string
    platform?: NodeJS.Platform
    resolve?: Resolve
  }
}

export interface WireSshServer {
  id: string
  alias: string
  host: string
  port: number
  username: string
  groups: string[]
  tier: SshServerTier
  note: string
  signIn: SshSignInMode
  source: SshServerSource
  proxyJump: string | null
  credentialId: string | null
  credentialName: string | null
  hasHostKey: boolean
  hostKeyAlgorithm: string | null
  checkStatus: SshServerCheckStatus | null
  checkedAt: number | null
  remoteOs: SshRemoteOsFamily | null
  updatedAt: number
}

export interface WireSshCredential {
  id: string
  name: string
  authType: SshAuthType
  keyAlgorithm: string | null
  hasPassphrase: boolean
  agentProvider: SshAgentProvider | null
  hasAgentKeyFilter: boolean
  hasKeyFile: boolean
  updatedAt: number
}

// Strict minimal audit projection: timestamp, action, server aliases, ok only.
// Never includes command, path, output, summary, sessionId, hostName, or exitCodes.
export interface WireSshAuditEntry {
  id: string
  timestamp: number
  action: SshAuditAction
  servers: string[]
  ok: boolean
}

export interface WireSshImportCandidate {
  alias: string
  host: string
  port: number
  username: string
  jumpAlias: string | null
  gitOnly: boolean
  alreadyAdded: boolean
}

export interface WireSshSnapshot {
  revision: number
  enabled: boolean
  encryptedSecrets: boolean
  plainTextSecrets: boolean
  servers: WireSshServer[]
  credentials: WireSshCredential[]
  audit: WireSshAuditEntry[]
  activeLeases: number | null
  activeForwards: number | null
}

const LOG_SOURCE = 'ssh'
const MAX_AUDIT_RETURN = 50
const MAX_IMPORT_CACHE_MS = 10 * 60_000
const MAX_ID_CHARS = 128
const MAX_NAME_CHARS = 80
const MAX_NOTE_CHARS = 240
const MAX_PASSWORD_CHARS = 4096

const AUDIT_ACTIONS: ReadonlySet<string> = new Set<SshAuditAction>([
  'grant',
  'revoke',
  'read_file',
  'exec',
  'list_ports',
  'port_forward',
  'blocked',
])

const EMPTY_VAULT: SshVaultSnapshot = {
  enabled: false,
  servers: [],
  credentials: [],
  plainTextSecrets: false,
}

const EMPTY_SECRETS: SshSecretsPush = {
  byId: {},
  plainText: false,
}

function logSsh(level: 'warn' | 'error', code: string): void {
  writeLog(level, LOG_SOURCE, code)
}

const sshStoreLog: Logger = {
  debug() {},
  info() {},
  warn() {
    logSsh('warn', 'ssh_store_warning')
  },
  error() {
    logSsh('error', 'ssh_store_error')
  },
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function hasOnlyKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): boolean {
  return Object.keys(obj).every((k) => allowed.has(k))
}

function isSafeString(value: unknown, maxLen: number): value is string {
  return (
    typeof value === 'string' && value.length <= maxLen && !/[\p{Cc}\ud800-\udfff]/u.test(value)
  )
}

function isSafePassword(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    Buffer.byteLength(value, 'utf8') <= MAX_PASSWORD_CHARS &&
    !/[\0\r\n\ud800-\udfff]/u.test(value)
  )
}

async function checkProfileDir(profile: string): Promise<void> {
  if (typeof profile !== 'string' || profile.trim().length === 0 || !isAbsolute(profile)) {
    throw new PreviewError('operation_restricted')
  }
  const info = await lstat(profile).catch(() => null)
  if (!info || info.isSymbolicLink() || !info.isDirectory()) {
    throw new PreviewError('operation_restricted')
  }
}

async function checkRegularFileOrMissing(filePath: string): Promise<void> {
  const info = await lstat(filePath).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return null
    throw new PreviewError('request_failed')
  })
  if (info && (info.isSymbolicLink() || !info.isFile() || info.nlink !== 1)) {
    throw new PreviewError('operation_restricted')
  }
}

async function checkAllStorePaths(profile: string): Promise<void> {
  await checkProfileDir(profile)
  for (const file of [
    sshVaultFile(profile),
    sshSecretsFile(profile),
    sshAuditFile(profile),
    `${sshAuditFile(profile)}.1`,
    sshKnownHostsFile(profile),
  ]) {
    await checkRegularFileOrMissing(file)
    await checkRegularFileOrMissing(`${file}.tmp`)
  }
}

// Pre-validate existing JSON files before handing them to SshVault / SshSecretsStore so
// damaged or newer-version files are NEVER quarantined or overwritten.
async function precheckVaultFile(
  file: string,
): Promise<{ ok: true; needsNoAutoMigrate: boolean } | { ok: false; code: string }> {
  const read = await readJsonFile(file)
  if (read.kind === 'missing') return { ok: true, needsNoAutoMigrate: false }
  if (read.kind === 'unreadable') return { ok: false, code: 'ssh_vault_unreadable' }
  const raw = read.value
  if (
    !isPlainObject(raw) ||
    raw.version !== 1 ||
    typeof raw.enabled !== 'boolean' ||
    !Array.isArray(raw.servers) ||
    !Array.isArray(raw.credentials)
  ) {
    return { ok: false, code: 'ssh_vault_invalid' }
  }
  const hasLegacyServer =
    raw.configSignInMigrated !== true &&
    raw.servers.some(
      (item) =>
        isPlainObject(item) && !item.deletedAt && item.signIn === undefined && !item.credentialId,
    )
  return { ok: true, needsNoAutoMigrate: hasLegacyServer }
}

async function precheckSecretsFile(
  file: string,
  canEncrypt: boolean,
): Promise<{ ok: true } | { ok: false; code: string }> {
  const read = await readJsonFile(file)
  if (read.kind === 'missing') return { ok: true }
  if (read.kind === 'unreadable') return { ok: false, code: 'ssh_secrets_unreadable' }
  const raw = read.value
  if (
    !isPlainObject(raw) ||
    raw.version !== 1 ||
    typeof raw.encrypted !== 'boolean' ||
    typeof raw.plainText !== 'boolean'
  ) {
    return { ok: false, code: 'ssh_secrets_invalid' }
  }
  if (raw.encrypted) {
    if (typeof raw.payload !== 'string' || !canEncrypt) {
      return { ok: false, code: 'ssh_secrets_undecryptable' }
    }
  } else if (!isPlainObject(raw.payload)) {
    return { ok: false, code: 'ssh_secrets_invalid' }
  }
  return { ok: true }
}

function isValidAuditRecord(raw: unknown): raw is SshAuditRecord {
  if (!isPlainObject(raw)) return false
  return (
    typeof raw.id === 'string' &&
    raw.id.length > 0 &&
    raw.id.length <= MAX_ID_CHARS &&
    typeof raw.timestamp === 'number' &&
    Number.isFinite(raw.timestamp) &&
    typeof raw.action === 'string' &&
    AUDIT_ACTIONS.has(raw.action) &&
    Array.isArray(raw.servers) &&
    typeof raw.ok === 'boolean'
  )
}

function projectServer(
  server: ManagedSshServer,
  credNames: ReadonlyMap<string, string>,
): WireSshServer {
  const credId = server.credentialId ?? null
  return {
    id: server.id,
    alias: server.alias,
    host: server.host,
    port: server.port,
    username: server.username,
    groups: [...server.groups],
    tier: server.tier,
    note: server.note,
    signIn: serverSignInMode(server),
    source: server.source ?? (serverSignInMode(server) === 'ssh_config' ? 'ssh_config' : 'manual'),
    proxyJump: server.proxyJump ?? null,
    credentialId: credId,
    credentialName: credId ? (credNames.get(credId) ?? null) : null,
    hasHostKey: server.hostKey !== undefined,
    hostKeyAlgorithm: server.hostKey?.algorithm ?? null,
    checkStatus: server.lastCheck?.status ?? null,
    checkedAt: server.lastCheck?.checkedAt ?? null,
    remoteOs: server.remoteOs ?? null,
    updatedAt: server.updatedAt,
  }
}

function projectCredential(cred: SshCredentialMeta): WireSshCredential {
  return {
    id: cred.id,
    name: cred.name,
    authType: cred.authType,
    keyAlgorithm: cred.keyAlgorithm ?? null,
    hasPassphrase: cred.hasPassphrase === true,
    agentProvider: cred.agentProvider ?? null,
    hasAgentKeyFilter: Boolean(cred.agentPublicKey),
    hasKeyFile: Boolean(cred.keyFilePath),
    updatedAt: cred.updatedAt,
  }
}

function projectAuditEntry(rec: SshAuditRecord): WireSshAuditEntry {
  return {
    id: rec.id,
    timestamp: rec.timestamp,
    action: rec.action,
    servers: rec.servers
      .filter(
        (s): s is string =>
          typeof s === 'string' && s.length > 0 && s.length <= MAX_SSH_ALIAS_CHARS,
      )
      .slice(0, 16),
    ok: rec.ok === true,
  }
}

interface CachedImportBatch {
  token: string
  revision: number
  createdAt: number
  candidates: SshImportCandidate[]
}

export class LiveSsh {
  private host: SshHostBridge | null = null
  private closed = false
  private unavailable: boolean
  private revision = 1
  private queue: Promise<void> = Promise.resolve()
  private importBatch: CachedImportBatch | null = null

  private constructor(
    private readonly profile: string,
    private readonly vault: SshVault | null,
    private readonly secrets: SshSecretsStore | null,
    private readonly audit: SshAuditLog | null,
    private readonly encryptedSecrets: boolean,
    private readonly explicitConfigOptions?: LiveSshLoadOptions['sshConfig'],
  ) {
    this.unavailable = vault === null || secrets === null || audit === null
  }

  static async load(profile: string, options?: LiveSshLoadOptions): Promise<LiveSsh> {
    try {
      await checkAllStorePaths(profile)
    } catch {
      logSsh('warn', 'ssh_profile_restricted')
      return new LiveSsh(profile, null, null, null, false, options?.sshConfig)
    }

    const cipher = options?.cipher ?? liveIdentityCipher
    const canEncrypt = (await cipher.available().catch(() => false)) && !cipher.plainText()

    const vaultFile = sshVaultFile(profile)
    const secretsFile = sshSecretsFile(profile)
    const vaultPre = await precheckVaultFile(vaultFile)
    if (!vaultPre.ok) {
      logSsh('warn', vaultPre.code)
      return new LiveSsh(profile, null, null, null, canEncrypt, options?.sshConfig)
    }
    const secretsPre = await precheckSecretsFile(secretsFile, canEncrypt)
    if (!secretsPre.ok) {
      logSsh('warn', secretsPre.code)
      return new LiveSsh(profile, null, null, null, canEncrypt, options?.sshConfig)
    }

    let instance: LiveSsh | null = null
    // Guard cipher so SshSecretsStore can never persist plaintext secrets when OS encryption is absent.
    const strictCipher: IdentityCipher = {
      available: async () => canEncrypt,
      plainText: () => !canEncrypt,
      encrypt: async (plainText) => {
        if (!canEncrypt) throw new PreviewError('operation_restricted')
        return cipher.encrypt(plainText)
      },
      decrypt: async (encrypted) => {
        if (!canEncrypt) throw new PreviewError('operation_restricted')
        return cipher.decrypt(encrypted)
      },
    }

    try {
      const secrets = await SshSecretsStore.load({
        file: secretsFile,
        cipher: strictCipher,
        changed: (push) => {
          instance?.pushSecrets(push)
        },
        log: sshStoreLog,
      })
      const loadConfigOptions = vaultPre.needsNoAutoMigrate
        ? {
            home: profile,
            file: join(profile, '.no-auto-ssh-config'),
            platform: process.platform,
            resolve: async () => 'missing' as const,
          }
        : options?.sshConfig
      const vault = await SshVault.load({
        file: vaultFile,
        secrets,
        changed: (snapshot) => {
          instance?.pushVault(snapshot)
        },
        log: sshStoreLog,
        ...(loadConfigOptions ? { sshConfig: loadConfigOptions } : {}),
      })
      const audit = new SshAuditLog(sshAuditFile(profile), sshStoreLog)
      instance = new LiveSsh(profile, vault, secrets, audit, canEncrypt, options?.sshConfig)
      return instance
    } catch {
      logSsh('warn', 'ssh_load_failed')
      return new LiveSsh(profile, null, null, null, canEncrypt, options?.sshConfig)
    }
  }

  bind(host: SshHostBridge): void {
    if (this.closed) return
    this.host = host
    this.pushSecrets(this.secrets && !this.unavailable ? this.secrets.pushPayload() : EMPTY_SECRETS)
    this.pushVault(this.vault && !this.unavailable ? this.vault.snapshot() : EMPTY_VAULT)
  }

  handleEvent(message: HostToMain): boolean {
    if (message.type === 'host:ssh-audit') {
      if (this.closed || this.unavailable || !this.audit) return true
      if (!isValidAuditRecord(message.record)) {
        logSsh('warn', 'ssh_audit_invalid')
        return true
      }
      const record = message.record
      this.enqueueBackground(async () => {
        if (this.closed || this.unavailable || !this.audit) return
        await this.prepareWrite()
        await this.audit.append(record)
      })
      return true
    }
    if (message.type === 'host:ssh-probe-results') {
      if (this.closed || this.unavailable || !this.vault) return true
      if (!Array.isArray(message.results) || message.results.length === 0) return true
      const results: SshTestResult[] = message.results
      this.enqueueBackground(async () => {
        if (this.closed || this.unavailable || !this.vault) return
        await this.prepareWrite()
        await this.vault.applyProbeResults(results)
        this.revision += 1
      })
      return true
    }
    return false
  }

  async close(): Promise<void> {
    this.closed = true
    this.host = null
    this.importBatch = null
    await this.queue
    await this.audit?.flush()
  }

  /** Internal helper for SshService. */
  async readSnapshot(counts?: {
    activeLeases: number | null
    activeForwards: number | null
  }): Promise<WireSshSnapshot> {
    return this.runSerialized(async () => {
      const { vault, audit } = this.requireAvailable()
      const snap = vault.snapshot()
      const credNames = new Map(snap.credentials.map((c) => [c.id, c.name]))
      const rawAudit = await audit.query({ limit: MAX_AUDIT_RETURN })
      return {
        revision: this.revision,
        enabled: snap.enabled,
        encryptedSecrets: this.encryptedSecrets,
        plainTextSecrets: snap.plainTextSecrets,
        servers: snap.servers.map((s) => projectServer(s, credNames)),
        credentials: snap.credentials.map(projectCredential),
        audit: rawAudit.map(projectAuditEntry),
        activeLeases: counts?.activeLeases ?? null,
        activeForwards: counts?.activeForwards ?? null,
      }
    })
  }

  async setEnabled(enabled: boolean, expectedRevision: number): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      await vault.setEnabled(enabled)
    })
  }

  async discoverConfig(): Promise<{
    importToken: string
    revision: number
    candidates: WireSshImportCandidate[]
  }> {
    return this.runSerialized(async () => {
      const { vault } = this.requireAvailable()
      const home = this.explicitConfigOptions?.home ?? homedir()
      const platform = this.explicitConfigOptions?.platform ?? process.platform
      const file = this.explicitConfigOptions?.file ?? defaultSshConfigFile(home, platform)
      const result = await vault.discoverFromSshConfig({
        home,
        platform,
        file,
        ...(this.explicitConfigOptions?.resolve
          ? { resolve: this.explicitConfigOptions.resolve }
          : {}),
      })
      if (result.state !== 'ok') {
        logSsh('warn', 'ssh_config_discover_failed')
        throw new PreviewError('request_failed')
      }
      const token = `ssh_imp_${randomUUID()}`
      this.importBatch = {
        token,
        revision: this.revision,
        createdAt: Date.now(),
        candidates: result.candidates,
      }
      return {
        importToken: token,
        revision: this.revision,
        candidates: result.candidates.map((c) => ({
          alias: c.alias,
          host: c.host,
          port: c.port,
          username: c.username,
          jumpAlias: c.jumpAlias ?? null,
          gitOnly: c.gitOnly === true,
          alreadyAdded: c.alreadyAdded === true,
        })),
      }
    })
  }

  async importConfig(
    importToken: string,
    aliases: readonly string[],
    tier: SshServerTier,
    expectedRevision: number,
  ): Promise<{ importedCount: number; skippedCount: number }> {
    return this.runMutation(expectedRevision, async (vault) => {
      const batch = this.importBatch
      if (
        !batch ||
        batch.token !== importToken ||
        batch.revision !== expectedRevision ||
        Date.now() - batch.createdAt > MAX_IMPORT_CACHE_MS
      ) {
        throw new PreviewError('conflict')
      }
      const wanted = new Set(aliases)
      const selected = batch.candidates.filter((c) => wanted.has(c.alias))
      if (selected.length === 0) throw new PreviewError('invalid_request')
      this.importBatch = null
      const result = await vault.importServers(selected, { tier, signIn: 'ssh_config' })
      return { importedCount: result.imported.length, skippedCount: result.skipped.length }
    })
  }

  async upsertServer(
    input: {
      id?: string
      alias: string
      host: string
      port: number
      username: string
      tier: SshServerTier
      note: string
      signIn: SshSignInMode
      credentialId: string | null
    },
    expectedRevision: number,
  ): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      if (input.id && !snap.servers.some((s) => s.id === input.id)) {
        throw new PreviewError('not_found')
      }
      if (!input.id && snap.servers.length >= MAX_MANAGED_SSH_SERVERS) {
        throw new PreviewError('operation_restricted')
      }
      if (
        snap.servers.some(
          (s) => s.id !== input.id && s.alias.toLowerCase() === input.alias.toLowerCase(),
        )
      ) {
        throw new PreviewError('conflict')
      }
      if (
        input.signIn === 'credential' &&
        input.credentialId &&
        !snap.credentials.some((c) => c.id === input.credentialId)
      ) {
        throw new PreviewError('not_found')
      }
      await vault.upsertServer({
        ...(input.id ? { id: input.id } : {}),
        alias: input.alias,
        host: input.host,
        port: input.port,
        username: input.username,
        tier: input.tier,
        note: input.note,
        signIn: input.signIn,
        credentialId: input.signIn === 'credential' ? input.credentialId : null,
      })
    })
  }

  async deleteServer(serverId: string, expectedRevision: number): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      if (!snap.servers.some((s) => s.id === serverId)) {
        throw new PreviewError('not_found')
      }
      await vault.deleteServers([serverId])
    })
  }

  async upsertCredential(
    input: {
      id?: string
      name: string
      authType: 'ssh_agent' | 'managed_password'
      agentProvider?: 'system' | '1password'
      password?: string
    },
    expectedRevision: number,
  ): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      const existing = input.id ? snap.credentials.find((c) => c.id === input.id) : undefined
      if (input.id && !existing) throw new PreviewError('not_found')
      if (!existing && snap.credentials.length >= MAX_SSH_CREDENTIALS) {
        throw new PreviewError('operation_restricted')
      }
      if (input.authType === 'managed_password') {
        // Strictly require OS-backed encryption before persisting any secret; never fall back to plaintext.
        if (!this.encryptedSecrets) throw new PreviewError('operation_restricted')
        if (!input.password && existing?.authType !== 'managed_password') {
          throw new PreviewError('invalid_request')
        }
        await vault.upsertCredential({
          ...(input.id ? { id: input.id } : {}),
          name: input.name,
          authType: 'managed_password',
          ...(input.password ? { password: input.password } : {}),
        })
        return
      }
      await vault.upsertCredential({
        ...(input.id ? { id: input.id } : {}),
        name: input.name,
        authType: 'ssh_agent',
        agentProvider: input.agentProvider ?? 'system',
      })
    })
  }

  async deleteCredential(credentialId: string, expectedRevision: number): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      if (!snap.credentials.some((c) => c.id === credentialId)) {
        throw new PreviewError('not_found')
      }
      await vault.deleteCredential(credentialId)
    })
  }

  private requireAvailable(): { vault: SshVault; audit: SshAuditLog } {
    if (this.closed || this.unavailable || !this.vault || !this.audit) {
      throw new PreviewError('operation_restricted')
    }
    return { vault: this.vault, audit: this.audit }
  }

  private async prepareWrite(): Promise<void> {
    await checkAllStorePaths(this.profile)
    if (process.platform !== 'win32') await privateFolder(this.profile)
  }

  private runSerialized<T>(work: () => Promise<T>): Promise<T> {
    const next = this.queue.then(work)
    this.queue = next.then(
      () => undefined,
      () => undefined,
    )
    return next
  }

  private enqueueBackground(work: () => Promise<void>): void {
    this.queue = this.queue.then(work).catch(() => {
      logSsh('warn', 'ssh_event_failed')
    })
  }

  private runMutation<T>(
    expectedRevision: number,
    work: (vault: SshVault) => Promise<T>,
  ): Promise<T> {
    return this.runSerialized(async () => {
      const { vault } = this.requireAvailable()
      if (expectedRevision !== this.revision) {
        throw new PreviewError('conflict')
      }
      await this.prepareWrite()
      let mutated = false
      try {
        mutated = true
        const result = await work(vault)
        this.revision += 1
        this.importBatch = null
        return result
      } catch (error) {
        if (error instanceof PreviewError) throw error
        // A disk/encryption failure inside SshVault/SshSecretsStore can leave memory ahead of disk.
        // Mark unavailable so subsequent reads/writes never pretend the failed write landed.
        if (mutated) {
          this.unavailable = true
          this.pushVault(EMPTY_VAULT)
          this.pushSecrets(EMPTY_SECRETS)
        }
        logSsh('error', 'ssh_write_failed')
        throw new PreviewError('request_failed')
      }
    })
  }

  private pushVault(snapshot: SshVaultSnapshot): void {
    if (this.closed || !this.host) return
    try {
      this.host.setSshVault(snapshot)
    } catch {
      logSsh('warn', 'ssh_host_push_failed')
    }
  }

  private pushSecrets(push: SshSecretsPush): void {
    if (this.closed || !this.host) return
    try {
      this.host.setSshSecrets(push)
    } catch {
      logSsh('warn', 'ssh_host_push_failed')
    }
  }
}

const READ_KEYS = new Set(['action'])
const SET_ENABLED_KEYS = new Set(['action', 'enabled', 'confirmed', 'expectedRevision'])
const DISCOVER_KEYS = new Set(['action'])
const IMPORT_KEYS = new Set([
  'action',
  'importToken',
  'aliases',
  'tier',
  'confirmed',
  'expectedRevision',
])
const UPSERT_SERVER_KEYS = new Set([
  'action',
  'id',
  'alias',
  'host',
  'port',
  'username',
  'tier',
  'note',
  'signIn',
  'credentialId',
  'confirmed',
  'expectedRevision',
])
const DELETE_SERVER_KEYS = new Set(['action', 'serverId', 'confirmed', 'expectedRevision'])
const UPSERT_CRED_KEYS = new Set([
  'action',
  'id',
  'name',
  'authType',
  'agentProvider',
  'password',
  'confirmed',
  'expectedRevision',
])
const DELETE_CRED_KEYS = new Set(['action', 'credentialId', 'confirmed', 'expectedRevision'])

function requireConfirmedRevision(raw: Record<string, unknown>): number {
  if (raw.confirmed !== true) throw new PreviewError('operation_restricted')
  if (
    typeof raw.expectedRevision !== 'number' ||
    !Number.isSafeInteger(raw.expectedRevision) ||
    raw.expectedRevision < 1
  ) {
    throw new PreviewError('invalid_request')
  }
  return raw.expectedRevision
}

export class SshService {
  constructor(
    private readonly ctx: ServiceContext,
    private readonly ssh: LiveSsh,
  ) {}

  private async queryRuntimeCounts(): Promise<{
    activeLeases: number | null
    activeForwards: number | null
  }> {
    const [leases, forwards] = await Promise.all([
      this.ctx.port.request('ssh.listLeases', undefined).catch(() => null),
      this.ctx.port.request('ssh.listForwards', undefined).catch(() => null),
    ])
    return {
      activeLeases: Array.isArray(leases) ? leases.length : null,
      activeForwards: Array.isArray(forwards) ? forwards.length : null,
    }
  }

  private async snapshot(): Promise<WireSshSnapshot> {
    const counts = await this.queryRuntimeCounts()
    return this.ssh.readSnapshot(counts)
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (!isPlainObject(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }

    switch (data.action) {
      case 'get':
      case 'refresh': {
        if (!hasOnlyKeys(data, READ_KEYS)) throw new PreviewError('unexpected_field')
        return this.snapshot()
      }
      case 'setEnabled': {
        if (!hasOnlyKeys(data, SET_ENABLED_KEYS)) throw new PreviewError('unexpected_field')
        if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
        const rev = requireConfirmedRevision(data)
        await this.ssh.setEnabled(data.enabled, rev)
        return this.snapshot()
      }
      case 'discoverConfig': {
        if (!hasOnlyKeys(data, DISCOVER_KEYS)) throw new PreviewError('unexpected_field')
        return this.ssh.discoverConfig()
      }
      case 'importConfig': {
        if (!hasOnlyKeys(data, IMPORT_KEYS)) throw new PreviewError('unexpected_field')
        const rev = requireConfirmedRevision(data)
        if (!isSafeString(data.importToken, 128) || !data.importToken.startsWith('ssh_imp_')) {
          throw new PreviewError('invalid_request')
        }
        if (
          !Array.isArray(data.aliases) ||
          data.aliases.length === 0 ||
          data.aliases.length > MAX_MANAGED_SSH_SERVERS ||
          !data.aliases.every((a) => typeof a === 'string' && isValidSshAlias(a))
        ) {
          throw new PreviewError('invalid_request')
        }
        const tier: SshServerTier =
          data.tier === undefined
            ? 'standard'
            : data.tier === 'standard' || data.tier === 'production'
              ? data.tier
              : (() => {
                  throw new PreviewError('invalid_request')
                })()
        const imported = await this.ssh.importConfig(data.importToken, data.aliases, tier, rev)
        return { ...(await this.snapshot()), ...imported }
      }
      case 'upsertServer': {
        if (!hasOnlyKeys(data, UPSERT_SERVER_KEYS)) throw new PreviewError('unexpected_field')
        const rev = requireConfirmedRevision(data)
        if (
          data.id !== undefined &&
          (!isSafeString(data.id, MAX_ID_CHARS) || data.id.trim().length === 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        if (typeof data.alias !== 'string' || !isValidSshAlias(data.alias.trim())) {
          throw new PreviewError('invalid_request')
        }
        if (typeof data.host !== 'string' || !isValidSshHost(data.host.trim())) {
          throw new PreviewError('invalid_request')
        }
        if (typeof data.username !== 'string' || !isValidSshUsername(data.username.trim())) {
          throw new PreviewError('invalid_request')
        }
        const port = data.port === undefined ? 22 : data.port
        if (typeof port !== 'number' || !isValidSshPort(port)) {
          throw new PreviewError('invalid_request')
        }
        if (data.tier !== 'standard' && data.tier !== 'production') {
          throw new PreviewError('invalid_request')
        }
        const note = data.note === undefined ? '' : data.note
        if (!isSafeString(note, MAX_NOTE_CHARS)) throw new PreviewError('invalid_request')
        if (data.signIn !== 'ssh_config' && data.signIn !== 'credential') {
          throw new PreviewError('invalid_request')
        }
        const credentialId = data.credentialId === undefined ? null : data.credentialId
        if (
          credentialId !== null &&
          (!isSafeString(credentialId, MAX_ID_CHARS) || credentialId.trim().length === 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.ssh.upsertServer(
          {
            ...(data.id ? { id: data.id } : {}),
            alias: data.alias.trim(),
            host: data.host.trim(),
            port,
            username: data.username.trim(),
            tier: data.tier,
            note: note.trim(),
            signIn: data.signIn,
            credentialId,
          },
          rev,
        )
        return this.snapshot()
      }
      case 'deleteServer': {
        if (!hasOnlyKeys(data, DELETE_SERVER_KEYS)) throw new PreviewError('unexpected_field')
        const rev = requireConfirmedRevision(data)
        if (!isSafeString(data.serverId, MAX_ID_CHARS) || data.serverId.trim().length === 0) {
          throw new PreviewError('invalid_request')
        }
        await this.ssh.deleteServer(data.serverId, rev)
        return this.snapshot()
      }
      case 'upsertCredential': {
        if (!hasOnlyKeys(data, UPSERT_CRED_KEYS)) throw new PreviewError('unexpected_field')
        const rev = requireConfirmedRevision(data)
        if (
          data.id !== undefined &&
          (!isSafeString(data.id, MAX_ID_CHARS) || data.id.trim().length === 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        if (!isSafeString(data.name, MAX_NAME_CHARS) || data.name.trim().length === 0) {
          throw new PreviewError('invalid_request')
        }
        if (data.authType !== 'ssh_agent' && data.authType !== 'managed_password') {
          throw new PreviewError('invalid_request')
        }
        let agentProvider: 'system' | '1password' | undefined
        if (data.agentProvider !== undefined) {
          if (data.authType !== 'ssh_agent') throw new PreviewError('unexpected_field')
          if (data.agentProvider !== 'system' && data.agentProvider !== '1password') {
            throw new PreviewError('invalid_request')
          }
          agentProvider = data.agentProvider
        }
        let password: string | undefined
        if (data.password !== undefined) {
          if (data.authType !== 'managed_password') throw new PreviewError('unexpected_field')
          if (!isSafePassword(data.password)) throw new PreviewError('invalid_request')
          password = data.password
        }
        await this.ssh.upsertCredential(
          {
            ...(data.id ? { id: data.id } : {}),
            name: data.name.trim(),
            authType: data.authType,
            ...(agentProvider ? { agentProvider } : {}),
            ...(password ? { password } : {}),
          },
          rev,
        )
        return this.snapshot()
      }
      case 'deleteCredential': {
        if (!hasOnlyKeys(data, DELETE_CRED_KEYS)) throw new PreviewError('unexpected_field')
        const rev = requireConfirmedRevision(data)
        if (
          !isSafeString(data.credentialId, MAX_ID_CHARS) ||
          data.credentialId.trim().length === 0
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.ssh.deleteCredential(data.credentialId, rev)
        return this.snapshot()
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }
}
