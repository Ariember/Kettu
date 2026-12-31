// Local Managed SSH Servers host store and service for GPUI `--live` mode (`service: 'ssh'`).
// Reuses SshVault, SshSecretsStore and SshAuditLog inside the locked GPUI profile.
// Never auto-reads ~/.ssh, probes, networks or executes ssh on load; never falls back to
// plaintext secret writes; never overwrites damaged files; projects only safe metadata and
// minimal audit records (time, action, aliases, ok) without commands, paths, outputs or secrets.
import { randomUUID } from 'node:crypto'
import { lstat } from 'node:fs/promises'
import { homedir } from 'node:os'
import { isAbsolute, join } from 'node:path'
import type { HostEvent } from '@shared/agent-host'
import type { HostToMain } from '@shared/host-control'
import { writeLog } from '@shared/log/process-log'
import { isSignInAnswer, MAX_SIGN_IN_PROMPTS } from '@shared/ssh-sign-in'
import {
  findDuplicateSshServer,
  findSshServerNameConflict,
  isValidSshAgentProvider,
  isValidSshAlias,
  isConfigSshServer,
  normalizeSshAgentSocketPath,
  normalizeSshGroups,
  normalizeSshServerName,
  parseSshCsvBatch,
  validateJumpChain,
  isValidSshHost,
  isValidSshPort,
  isValidSshUsername,
  MAX_MANAGED_SSH_SERVERS,
  MAX_SSH_ALIAS_CHARS,
  MAX_SSH_CREDENTIALS,
  sanitizeSshRawError,
  serverSignInMode,
  type ManagedSshServer,
  type SshAccessLease,
  type SshAgentProvider,
  type SshAuditAction,
  type SshAuditRecord,
  type SshAuthFailureReason,
  type SshAuthType,
  type SshBulkUpdatePatch,
  type SshCredentialMeta,
  type SshCredentialSecret,
  type SshDraftProbeParams,
  type SshDraftProbeResult,
  type SshImportCandidate,
  type SshPortForward,
  type SshProbeErrorCode,
  type SshRemoteOsFamily,
  type SshRevokeLeaseParams,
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
import { isSshAgentSocketPath, SshVault, sshVaultFile } from '../../../src/host-services/ssh-vault'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { liveIdentityCipher } from './live-identity-cipher'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'
import {
  credentialInput,
  inspectSelectedKey,
  validateDraftLogin,
  validateInlineLogin,
} from './live-ssh-credential'
import {
  currentServerResult,
  isValidHostKeyDigest,
  keyReview,
  trustedKey,
  type KeyReview,
} from './live-ssh-trust'
import { openVerifiedSshConfig, type ConfigActions } from './live-ssh-config'

export type SshHostBridge = Pick<AgentHost, 'setSshVault' | 'setSshSecrets'>

// Host-only sync cannot read credential values, run commands or trust keys.
export type SyncedSshVault = Pick<
  SshVault,
  | 'snapshot'
  | 'upsertServer'
  | 'upsertSyncedCredential'
  | 'deleteServers'
  | 'deleteSyncedCredentials'
>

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
  name: string | null
  host: string
  port: number
  username: string
  groups: string[]
  tier: SshServerTier
  note: string
  signIn: SshSignInMode
  source: SshServerSource
  proxyJump: string | null
  jumpServerId: string | null
  credentialId: string | null
  credentialName: string | null
  syncCredentialIssue: ManagedSshServer['syncCredentialIssue'] | null
  hasHostKey: boolean
  hostKeyAlgorithm: string | null
  trustedKey: ReturnType<typeof trustedKey>
  keyReview: KeyReview | null
  checkStatus: SshServerCheckStatus | null
  checkedAt: number | null
  remoteOs: SshRemoteOsFamily | null
  remoteOsLabel: string | null
  errorCode: SshProbeErrorCode | null
  authReason: SshAuthFailureReason | null
  unreachableCause: string | null
  lastError: string | null
  latencyMs: number | null
  updatedAt: number
}

export interface WireSshCredential {
  id: string
  name: string
  authType: SshAuthType
  keyAlgorithm: string | null
  keyFingerprint?: string
  keyFileName?: string
  hasPassphrase: boolean
  agentProvider: SshAgentProvider | null
  hasAgentKeyFilter: boolean
  hasAgentSocket: boolean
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
  leases: SshAccessLease[]
  forwards: SshPortForward[]
  activeLeases: number | null
  activeForwards: number | null
}

const LOG_SOURCE = 'ssh'
const MAX_AUDIT_RETURN = 200
const MAX_IMPORT_CACHE_MS = 10 * 60_000
const MAX_ID_CHARS = 128
const MAX_NOTE_CHARS = 240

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
  if (read.kind === 'unreadable' || read.kind === 'failed')
    return { ok: false, code: 'ssh_vault_unreadable' }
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
  if (read.kind === 'unreadable' || read.kind === 'failed')
    return { ok: false, code: 'ssh_secrets_unreadable' }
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

function sanitizeDiagnosticText(raw: string | undefined): string | null {
  if (typeof raw !== 'string') return null
  raw = sanitizeSshRawError(raw)
  let out = ''
  for (let i = 0; i < raw.length && out.length < 512; i += 1) {
    const code = raw.charCodeAt(i)
    if ((code < 32 && code !== 9 && code !== 10 && code !== 13) || code === 127) continue
    out += raw[i]
  }
  const trimmed = out.trim()
  return trimmed.length > 0 ? trimmed : null
}

function projectServer(
  server: ManagedSshServer,
  credNames: ReadonlyMap<string, string>,
): WireSshServer {
  const credId = server.credentialId ?? null
  const trusted = trustedKey(server)
  const lastError = sanitizeDiagnosticText(server.lastCheck?.error)
  return {
    id: server.id,
    alias: server.alias,
    name: server.name?.trim() || null,
    host: server.host,
    port: server.port,
    username: server.username,
    groups: [...server.groups],
    tier: server.tier,
    note: server.note,
    signIn: serverSignInMode(server),
    source: server.source ?? (serverSignInMode(server) === 'ssh_config' ? 'ssh_config' : 'manual'),
    proxyJump: server.proxyJump ?? null,
    jumpServerId: server.jumpServerId ?? null,
    credentialId: credId,
    syncCredentialIssue: server.syncCredentialIssue ?? null,
    credentialName: credId ? (credNames.get(credId) ?? null) : null,
    hasHostKey: server.hostKey !== undefined,
    hostKeyAlgorithm: trusted?.algorithm ?? null,
    trustedKey: trusted,
    keyReview: keyReview(server),
    checkStatus: server.lastCheck?.status ?? null,
    checkedAt: server.lastCheck?.checkedAt ?? null,
    remoteOs: server.remoteOs ?? null,
    remoteOsLabel: server.remoteOsLabel ?? null,
    errorCode: server.lastCheck?.errorCode ?? null,
    authReason: server.lastCheck?.authReason ?? null,
    unreachableCause: server.lastCheck?.unreachableCause ?? null,
    lastError,
    latencyMs: server.lastCheck?.latencyMs ?? null,
    updatedAt: server.updatedAt,
  }
}

function projectCredential(cred: SshCredentialMeta, loginDetails: boolean): WireSshCredential {
  // Only the settings dialog asks for public key details. Never send paths or key payloads.
  const file =
    loginDetails && cred.authType === 'key_file' && cred.keyFilePath?.split(/[\\/]/).pop()
  const fingerprint = loginDetails && cred.keyFingerprint
  return {
    ...(file && isSafeString(file, 255) ? { keyFileName: file } : {}),
    ...(fingerprint && isValidHostKeyDigest(cred.keyAlgorithm ?? 'key', fingerprint)
      ? { keyFingerprint: fingerprint }
      : {}),
    id: cred.id,
    name: cred.name,
    authType: cred.authType,
    keyAlgorithm: cred.keyAlgorithm ?? null,
    hasPassphrase: cred.hasPassphrase === true,
    agentProvider: cred.agentProvider ?? null,
    hasAgentKeyFilter: Boolean(cred.agentPublicKey),
    hasAgentSocket: Boolean(cred.agentSocketPath),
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
  source: 'config' | 'csv'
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
      this.enqueueBackground(() => this.applyProbeResultsLocked(results))
      return true
    }
    return false
  }

  private async applyProbeResultsLocked(results: readonly SshTestResult[]): Promise<void> {
    if (this.closed || this.unavailable || !this.vault || results.length === 0) return
    await this.prepareWrite()
    const byId = new Map(this.vault.snapshot().servers.map((server) => [server.id, server]))
    const current = results.filter((result) =>
      currentServerResult(byId.get(result.serverId), result),
    )
    if (!current.length) return
    await this.vault.applyProbeResults(current)
    this.revision += 1
    this.importBatch = null
  }

  async applyProbeResults(results: readonly SshTestResult[]): Promise<void> {
    if (this.closed || this.unavailable || !this.vault || results.length === 0) return
    await this.runSerialized(() => this.applyProbeResultsLocked(results))
  }

  get desktopRevision(): number {
    return this.revision
  }

  restoreDesktopRevision(revision: number): void {
    // Keep any changes already made during startup so an old view conflicts.
    const next = revision + (this.revision - 1)
    if (!Number.isSafeInteger(next) || next < 1) throw new PreviewError('invalid_request')
    this.revision = next
  }

  hasActiveImportBatch(now = Date.now()): boolean {
    const batch = this.importBatch
    if (!batch) return false
    if (batch.revision !== this.revision || now - batch.createdAt > MAX_IMPORT_CACHE_MS) {
      this.importBatch = null
      return false
    }
    return batch.candidates.some((entry) => !entry.alreadyAdded)
  }

  async credentialIds(): Promise<ReadonlySet<string>> {
    return this.runSerialized(async () => {
      const { vault } = this.requireAvailable()
      return new Set(vault.snapshot().credentials.map((cred) => cred.id))
    })
  }

  async close(): Promise<void> {
    this.closed = true
    this.host = null
    this.importBatch = null
    await this.queue
    await this.audit?.flush()
  }

  /** Internal helper for SshService. */
  async readSnapshot(
    runtime?: {
      leases: SshAccessLease[] | null
      forwards: SshPortForward[] | null
    },
    loginDetails = false,
  ): Promise<WireSshSnapshot> {
    return this.runSerialized(async () => {
      const { vault, audit } = this.requireAvailable()
      const snap = vault.snapshot()
      const credNames = new Map(snap.credentials.map((c) => [c.id, c.name]))
      const rawAudit = await audit.query({ limit: MAX_AUDIT_RETURN })
      const leases = runtime?.leases ?? null
      const forwards = runtime?.forwards ?? null
      return {
        revision: this.revision,
        enabled: snap.enabled,
        encryptedSecrets: this.encryptedSecrets,
        plainTextSecrets: snap.plainTextSecrets,
        servers: snap.servers.map((s) => projectServer(s, credNames)),
        credentials: snap.credentials.map((cred) => projectCredential(cred, loginDetails)),
        audit: rawAudit.map(projectAuditEntry),
        leases: leases ?? [],
        forwards: forwards ?? [],
        activeLeases: leases ? leases.length : null,
        activeForwards: forwards ? forwards.length : null,
      }
    })
  }

  syncAvailable(): boolean {
    return !this.closed && !this.unavailable
  }

  // Only host-side E2EE sync can request these. The public snapshot never contains credentials.
  syncSecrets(
    assertAlive: () => void,
    change?: { id: string; secret: SshCredentialSecret | null },
  ) {
    return this.runSerialized(async () => {
      assertAlive()
      const { vault } = this.requireAvailable()
      const secrets = this.secrets
      if (!this.encryptedSecrets || !secrets || secrets.pushPayload().plainText)
        throw new PreviewError('operation_restricted')
      if (!change) return secrets.pushPayload().byId
      const { id, secret } = change
      if (secret) {
        const meta = vault.snapshot().credentials.find((cred) => cred.id === id)
        if (!meta) throw new PreviewError('conflict')
        if (meta.authType === 'managed_key' && secret.privateKey && !secret.password) {
          const { deriveSshKeyFingerprint } =
            await import('../../../src/host-services/ssh-key-parse')
          const key = deriveSshKeyFingerprint(secret.privateKey, secret.passphrase)
          if (meta.keyFingerprint && key.fingerprint !== meta.keyFingerprint)
            throw new PreviewError('conflict')
        } else if (
          meta.authType !== 'managed_password' ||
          !secret.password ||
          secret.privateKey ||
          secret.passphrase
        ) {
          throw new PreviewError('conflict')
        }
      }
      await this.prepareWrite()
      assertAlive()
      if (!this.syncAvailable()) throw new PreviewError('session_closed')
      try {
        if (secret) await secrets.set(id, secret)
        else await secrets.delete(id)
      } catch {
        this.unavailable = true
        this.pushVault(EMPTY_VAULT)
        this.pushSecrets(EMPTY_SECRETS)
        throw new PreviewError('request_failed')
      }
      this.revision += 1
      this.importBatch = null
      assertAlive()
      return secrets.pushPayload().byId
    })
  }

  syncSnapshot() {
    return this.runSerialized(async () => {
      const { vault } = this.requireAvailable()
      const { servers, credentials } = vault.snapshot()
      return { servers, credentials, revision: this.revision }
    })
  }

  syncMutation(
    expectedRevision: number,
    work: (vault: SyncedSshVault, hasSecret: (id: string) => boolean) => Promise<void>,
  ): Promise<void> {
    return this.runMutation(expectedRevision, async (vault) => {
      const secrets = this.secrets
      if (!secrets || !this.syncAvailable()) throw new PreviewError('operation_restricted')
      await work(vault, (id) => secrets.has(id))
    })
  }

  async openConfig(serverId: string, expectedRevision?: number, actions?: ConfigActions) {
    return this.runSerialized(async () => {
      const { vault } = this.requireAvailable()
      const revision = expectedRevision ?? this.revision
      if (this.revision !== revision) throw new PreviewError('conflict')
      const server = vault.snapshot().servers.find((item) => item.id === serverId)
      if (!server) throw new PreviewError('not_found')
      if (!isConfigSshServer(server)) throw new PreviewError('operation_restricted')
      let file: string
      try {
        file = await vault.configFileFor(serverId)
      } catch {
        throw new PreviewError('operation_restricted')
      }
      return openVerifiedSshConfig(
        file,
        () => !this.closed && !this.unavailable && this.revision === revision,
        actions,
      )
    })
  }

  async setEnabled(enabled: boolean, expectedRevision?: number): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      await vault.setEnabled(enabled)
    })
  }

  async trustKey(serverId: string, review: KeyReview, expectedRevision?: number) {
    await this.runMutation(expectedRevision, async (vault) => {
      const server = vault.snapshot().servers.find((s) => s.id === serverId)
      if (!server) throw new PreviewError('not_found')
      const observed = keyReview(server)
      if (observed) {
        if (
          observed.algorithm !== review.algorithm ||
          observed.fingerprint !== review.fingerprint ||
          observed.expected !== review.expected
        ) {
          throw new PreviewError('conflict')
        }
      } else if (
        server.hostKey !== undefined ||
        review.expected !== null ||
        !isValidHostKeyDigest(review.algorithm, review.fingerprint)
      ) {
        throw new PreviewError('conflict')
      }
      // Never accept key material or a host pattern from the wire.
      await vault.trustHostKeys([
        {
          serverId,
          algorithm: review.algorithm,
          fingerprint: review.fingerprint,
          replace: review.expected !== null,
        },
      ])
    })
  }

  previewCsv(text: string) {
    return this.runSerialized(async () => {
      const { vault } = this.requireAvailable()
      this.importBatch = null
      const snap = vault.snapshot()
      const aliases = new Set(snap.servers.map((server) => server.alias.toLowerCase()))
      const parsed = parseSshCsvBatch(text, aliases)
      const candidates = parsed.candidates.filter((item) => !item.alreadyAdded)
      if (candidates.length + snap.servers.length > MAX_MANAGED_SSH_SERVERS)
        throw new PreviewError('invalid_request')
      const token = 'ssh_csv_' + randomUUID()
      if (candidates.length > 0) {
        this.importBatch = {
          source: 'csv',
          token,
          revision: this.revision,
          createdAt: Date.now(),
          candidates,
        }
      }
      // Parser explanations can contain pieces of pasted input. Project only
      // typed validation codes, never endpoints, passwords or free-form reasons.
      return {
        importToken: candidates.length ? token : null,
        revision: this.revision,
        ready: candidates.length,
        skipped: parsed.candidates.length - candidates.length,
        errors: parsed.errors.slice(0, 4).map(({ line, reason, aliasError }) => ({
          line,
          code:
            aliasError ??
            (reason.startsWith('Invalid port')
              ? 'port'
              : reason.startsWith('Invalid username')
                ? 'user'
                : reason.startsWith('Invalid host')
                  ? 'host'
                  : reason.startsWith('Duplicate alias')
                    ? 'duplicate'
                    : 'endpoint'),
        })),
      }
    })
  }

  async importCsv(
    importToken: string,
    credentialId: string | null,
    expectedRevision?: number,
    inlineLoginRaw?: Record<string, unknown>,
  ) {
    return this.runMutation(expectedRevision, async (vault) => {
      const batch = this.importBatch
      if (
        !batch ||
        batch.source !== 'csv' ||
        batch.token !== importToken ||
        batch.revision !== this.revision ||
        Date.now() - batch.createdAt > MAX_IMPORT_CACHE_MS
      )
        throw new PreviewError('conflict')
      if (credentialId && inlineLoginRaw) throw new PreviewError('invalid_request')
      const snap = vault.snapshot()
      if (credentialId && !snap.credentials.some((c) => c.id === credentialId))
        throw new PreviewError('invalid_request')
      let resolvedCredentialId = credentialId
      let createdCredentialId: string | null = null
      if (inlineLoginRaw) {
        if (snap.credentials.length >= MAX_SSH_CREDENTIALS) {
          throw new PreviewError('operation_restricted')
        }
        const validated = await validateInlineLogin(
          inlineLoginRaw,
          undefined,
          undefined,
          this.encryptedSecrets,
        )
        if (validated.mode !== 'create') throw new PreviewError('invalid_request')
        if (this.closed || this.unavailable) throw new PreviewError('operation_restricted')
        const created = await vault.upsertCredential(validated.input)
        createdCredentialId = created.id
        resolvedCredentialId = created.id
      }
      try {
        this.importBatch = null
        const result = await vault.importServers(batch.candidates, {
          signIn: 'credential',
          ...(resolvedCredentialId ? { credentialId: resolvedCredentialId } : {}),
        })
        return {
          importedCount: result.imported.length,
          skippedCount: result.skipped.length,
          importedIds: result.imported.map((s) => s.id),
          ...(createdCredentialId ? { credentialId: createdCredentialId } : {}),
        }
      } catch (error) {
        if (createdCredentialId) {
          await vault.deleteCredential(createdCredentialId).catch(() => {})
        }
        throw error
      }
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
        source: 'config',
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
    expectedRevision?: number,
    group?: string,
  ): Promise<{ importedCount: number; skippedCount: number; importedIds: string[] }> {
    return this.runMutation(expectedRevision, async (vault) => {
      const batch = this.importBatch
      if (
        !batch ||
        batch.source !== 'config' ||
        batch.token !== importToken ||
        batch.revision !== this.revision ||
        Date.now() - batch.createdAt > MAX_IMPORT_CACHE_MS
      ) {
        throw new PreviewError('conflict')
      }
      const wanted = new Set(aliases)
      const selected = batch.candidates.filter((c) => wanted.has(c.alias))
      if (
        selected.length === 0 ||
        selected.length !== aliases.length ||
        selected.some((c) => c.alreadyAdded)
      )
        throw new PreviewError('invalid_request')
      this.importBatch = null
      const result = await vault.importServers(selected, {
        tier,
        signIn: 'ssh_config',
        ...(group ? { group } : {}),
      })
      return {
        importedCount: result.imported.length,
        skippedCount: result.skipped.length,
        importedIds: result.imported.map((s) => s.id),
      }
    })
  }

  async upsertServer(
    input: {
      id?: string
      alias?: string
      name?: string | null
      host: string
      port: number
      username: string
      tier: SshServerTier
      note: string
      signIn: SshSignInMode
      credentialId: string | null
      group?: string
      jumpServerId?: string | null
      trustKey?: { algorithm: string; fingerprint: string }
      inlineLogin?: Record<string, unknown>
    },
    expectedRevision?: number,
  ): Promise<{ serverId: string; credentialId?: string; affectedServerIds: string[] }> {
    return this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      const existing = input.id ? snap.servers.find((s) => s.id === input.id) : undefined
      if (input.id && !existing) throw new PreviewError('not_found')
      // Imported connection details belong to the SSH config. Its addresses
      // cannot be silently replaced by a metadata edit.
      if (
        existing &&
        isConfigSshServer(existing) &&
        ((input.alias !== undefined && input.alias !== existing.alias) ||
          input.host !== existing.host ||
          input.port !== existing.port ||
          input.username !== existing.username)
      )
        throw new PreviewError('operation_restricted')
      if (input.jumpServerId && validateJumpChain(snap.servers, input.id, input.jumpServerId))
        throw new PreviewError('invalid_request')
      const groups =
        input.group === undefined
          ? (existing?.groups ?? [])
          : input.group
            ? normalizeSshGroups([input.group, ...(existing?.groups.slice(1) ?? [])])
            : []
      if (!input.id && snap.servers.length >= MAX_MANAGED_SSH_SERVERS) {
        throw new PreviewError('operation_restricted')
      }
      const effectiveAlias = input.alias ?? existing?.alias
      const displayName = input.name === undefined ? existing?.name : input.name
      if (
        ((!existing || !isConfigSshServer(existing)) &&
          findDuplicateSshServer(snap.servers, input, input.id)) ||
        (normalizeSshServerName(displayName) !== normalizeSshServerName(existing?.name) &&
          findSshServerNameConflict(snap.servers, displayName || effectiveAlias || '', input.id))
      ) {
        throw new PreviewError('conflict')
      }
      if (
        effectiveAlias !== undefined &&
        snap.servers.some(
          (s) => s.id !== input.id && s.alias.toLowerCase() === effectiveAlias.toLowerCase(),
        )
      ) {
        throw new PreviewError('conflict')
      }

      let resolvedSignIn = input.signIn
      let resolvedCredentialId = input.signIn === 'credential' ? input.credentialId : null
      let createdCredentialId: string | undefined
      let updatedCredentialId: string | undefined

      if (input.inlineLogin) {
        const targetId = typeof input.inlineLogin.id === 'string' ? input.inlineLogin.id : undefined
        const existingCred = targetId ? snap.credentials.find((c) => c.id === targetId) : undefined
        if (
          input.inlineLogin.mode === 'update' &&
          (!existingCred ||
            existing?.credentialId !== existingCred.id ||
            input.inlineLogin.authType !== existingCred.authType)
        ) {
          throw new PreviewError('conflict')
        }
        if (input.inlineLogin.mode === 'create' && snap.credentials.length >= MAX_SSH_CREDENTIALS) {
          throw new PreviewError('operation_restricted')
        }
        const validated = await validateInlineLogin(
          input.inlineLogin,
          existingCred,
          existingCred ? this.secrets?.get(existingCred.id) : undefined,
          this.encryptedSecrets,
        )
        if (this.closed || this.unavailable) throw new PreviewError('operation_restricted')
        const savedCred = await vault.upsertCredential(validated.input)
        resolvedSignIn = 'credential'
        resolvedCredentialId = savedCred.id
        if (validated.mode === 'create') createdCredentialId = savedCred.id
        else updatedCredentialId = savedCred.id
      } else if (
        resolvedSignIn === 'credential' &&
        resolvedCredentialId &&
        !snap.credentials.some((c) => c.id === resolvedCredentialId)
      ) {
        throw new PreviewError('not_found')
      }

      try {
        const saved = await vault.upsertServer({
          ...(input.id ? { id: input.id } : {}),
          ...(effectiveAlias !== undefined ? { alias: effectiveAlias } : {}),
          ...(input.name !== undefined ? { name: input.name } : {}),
          host: input.host,
          port: input.port,
          username: input.username,
          tier: input.tier,
          groups,
          source: existing && isConfigSshServer(existing) ? 'ssh_config' : 'manual',
          ...(input.jumpServerId !== undefined ? { jumpServerId: input.jumpServerId } : {}),
          note: input.note,
          signIn: resolvedSignIn,
          credentialId: resolvedSignIn === 'credential' ? resolvedCredentialId : null,
        })
        if (input.trustKey) {
          await vault.trustHostKeys([
            {
              serverId: saved.id,
              algorithm: input.trustKey.algorithm,
              fingerprint: input.trustKey.fingerprint,
            },
          ])
        }
        const affected = new Set<string>([saved.id])
        if (updatedCredentialId) {
          for (const srv of vault.snapshot().servers) {
            if (srv.credentialId === updatedCredentialId) affected.add(srv.id)
          }
        }
        return {
          serverId: saved.id,
          ...(resolvedCredentialId ? { credentialId: resolvedCredentialId } : {}),
          affectedServerIds: [...affected],
        }
      } catch (error) {
        if (createdCredentialId) {
          await vault.deleteCredential(createdCredentialId).catch(() => {})
        }
        throw error
      }
    })
  }

  async bulkUpdateServers(
    ids: readonly string[],
    patch: SshBulkUpdatePatch,
    expectedRevision?: number,
  ): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      const known = new Set(snap.servers.map((s) => s.id))
      if (ids.some((id) => !known.has(id))) throw new PreviewError('not_found')
      if (patch.credentialId && !snap.credentials.some((c) => c.id === patch.credentialId)) {
        throw new PreviewError('not_found')
      }
      await vault.bulkUpdateServers(ids, patch)
    })
  }

  async deleteServer(serverId: string, expectedRevision?: number): Promise<void> {
    await this.deleteServers([serverId], expectedRevision)
  }

  async deleteServers(serverIds: readonly string[], expectedRevision?: number): Promise<void> {
    await this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      const known = new Set(snap.servers.map((s) => s.id))
      if (serverIds.some((id) => !known.has(id))) {
        throw new PreviewError('not_found')
      }
      await vault.deleteServers(serverIds)
    })
  }

  async inspectKeyFile(file: unknown, expectedRevision?: number) {
    return this.runSerialized(async () => {
      this.requireAvailable()
      if (expectedRevision !== undefined && expectedRevision !== this.revision) {
        throw new PreviewError('conflict')
      }
      return inspectSelectedKey(file)
    })
  }

  async upsertCredential(
    input: Record<string, unknown>,
    expectedRevision?: number,
  ): Promise<string> {
    return this.runMutation(expectedRevision, async (vault) => {
      const snap = vault.snapshot()
      const existing = input.id ? snap.credentials.find((c) => c.id === input.id) : undefined
      if (input.id && !existing) throw new PreviewError('not_found')
      if (!existing && snap.credentials.length >= MAX_SSH_CREDENTIALS) {
        throw new PreviewError('operation_restricted')
      }
      const checked = await credentialInput(
        input,
        existing,
        existing ? this.secrets?.get(existing.id) : undefined,
        this.encryptedSecrets,
      )
      if (this.closed || this.unavailable) throw new PreviewError('operation_restricted')
      const saved = await vault.upsertCredential(checked)
      return saved.id
    })
  }

  async deleteCredential(credentialId: string, expectedRevision?: number): Promise<void> {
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
    expectedRevision: number | undefined,
    work: (vault: SshVault) => Promise<T>,
  ): Promise<T> {
    return this.runSerialized(async () => {
      const { vault } = this.requireAvailable()
      if (expectedRevision !== undefined && expectedRevision !== this.revision) {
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
const OPEN_CONFIG_KEYS = new Set(['action', 'serverId', 'confirmed', 'expectedRevision'])
const TRUST_KEYS = new Set([
  'action',
  'serverId',
  'algorithm',
  'fingerprint',
  'expected',
  'confirmed',
  'expectedRevision',
])
const PREVIEW_CSV_KEYS = new Set(['action', 'text'])
const IMPORT_CSV_KEYS = new Set([
  'action',
  'importToken',
  'credentialId',
  'inlineLogin',
  'confirmed',
  'expectedRevision',
])
const IMPORT_KEYS = new Set([
  'action',
  'importToken',
  'aliases',
  'tier',
  'group',
  'confirmed',
  'expectedRevision',
])
const UPSERT_SERVER_KEYS = new Set([
  'action',
  'id',
  'alias',
  'name',
  'host',
  'port',
  'username',
  'tier',
  'group',
  'jumpServerId',
  'note',
  'signIn',
  'credentialId',
  'trustKey',
  'inlineLogin',
  'confirmed',
  'expectedRevision',
])
const BULK_UPDATE_KEYS = new Set(['action', 'ids', 'patch', 'confirmed', 'expectedRevision'])
const DELETE_SERVER_KEYS = new Set(['action', 'serverId', 'confirmed', 'expectedRevision'])
const DELETE_SERVERS_KEYS = new Set(['action', 'serverIds', 'confirmed', 'expectedRevision'])
const INSPECT_FILE_KEYS = new Set(['action', 'keyFilePath', 'confirmed', 'expectedRevision'])
const DELETE_CRED_KEYS = new Set(['action', 'credentialId', 'confirmed', 'expectedRevision'])
const PROBE_SERVERS_KEYS = new Set(['action', 'serverIds', 'signIn'])
const PROBE_DRAFT_KEYS = new Set([
  'action',
  'requestId',
  'host',
  'port',
  'username',
  'jumpServerId',
  'login',
  'trustedKey',
  'signIn',
])
const CANCEL_DRAFT_PROBE_KEYS = new Set(['action', 'requestId'])
const CLAIM_SIGN_IN_KEYS = new Set(['action', 'askId'])
const ANSWER_SIGN_IN_KEYS = new Set(['action', 'askId', 'round', 'answers'])
const LIST_KEY_FILES_KEYS = new Set(['action'])
const LIST_AGENT_KEYS_KEYS = new Set(['action', 'agentProvider', 'agentSocketPath'])
const REVOKE_LEASE_KEYS = new Set(['action', 'leaseId', 'sessionId', 'serverId', 'all'])
const STOP_FORWARD_KEYS = new Set(['action', 'id', 'sessionId', 'all'])

function primaryGroup(raw: unknown): string | undefined {
  if (raw === undefined) return undefined
  if (!isSafeString(raw, 48)) throw new PreviewError('invalid_request')
  const group = raw.trim()
  if (group && normalizeSshGroups([group]).length !== 1) throw new PreviewError('invalid_request')
  return group
}

function optionalRevision(raw: Record<string, unknown>): number | undefined {
  if (raw.confirmed !== undefined && typeof raw.confirmed !== 'boolean') {
    throw new PreviewError('invalid_request')
  }
  if (raw.expectedRevision === undefined) return undefined
  if (
    typeof raw.expectedRevision !== 'number' ||
    !Number.isSafeInteger(raw.expectedRevision) ||
    raw.expectedRevision < 1
  ) {
    throw new PreviewError('invalid_request')
  }
  return raw.expectedRevision
}

function projectTestResult(result: SshTestResult) {
  return {
    serverId: result.serverId,
    alias: result.alias,
    status: result.status,
    algorithm: result.algorithm ?? null,
    fingerprint: result.fingerprint ?? null,
    expectedFingerprint: result.expectedFingerprint ?? null,
    remoteOs: result.remoteOs ?? null,
    remoteOsLabel: result.remoteOsLabel ?? null,
    errorCode: result.errorCode ?? null,
    authReason: result.authReason ?? null,
    unreachableCause: result.unreachableCause ?? null,
    error: sanitizeDiagnosticText(result.error),
    latencyMs: result.latencyMs ?? null,
  }
}

export class SshService {
  constructor(
    private readonly ctx: ServiceContext,
    private readonly ssh: LiveSsh,
    private readonly configActions?: ConfigActions,
  ) {}

  receive(event: HostEvent): boolean {
    switch (event.type) {
      case 'ssh.signInOffer':
        this.ctx.emit(0, { event: 'signInOffer', askId: event.askId })
        return true
      case 'ssh.signInAsk':
        this.ctx.emit(0, { event: 'signInAsk', ask: event.ask })
        return true
      case 'ssh.signInEnded':
        this.ctx.emit(0, { event: 'signInEnded', askId: event.askId, reason: event.reason })
        return true
      case 'ssh.leases':
        this.ctx.emit(0, { event: 'leases', leases: event.leases })
        return true
      case 'ssh.forwards':
        this.ctx.emit(0, { event: 'forwards', forwards: event.forwards })
        return true
      default:
        return false
    }
  }

  private async queryRuntime(): Promise<{
    leases: SshAccessLease[] | null
    forwards: SshPortForward[] | null
  }> {
    const [leases, forwards] = await Promise.all([
      this.ctx.port.request('ssh.listLeases', undefined).catch(() => null),
      this.ctx.port.request('ssh.listForwards', undefined).catch(() => null),
    ])
    return {
      leases: Array.isArray(leases) ? leases : null,
      forwards: Array.isArray(forwards) ? forwards : null,
    }
  }

  private async snapshot(loginDetails: boolean): Promise<WireSshSnapshot> {
    const runtime = await this.queryRuntime()
    return this.ssh.readSnapshot(runtime, loginDetails)
  }

  async handle(_id: number, _token: number, request: unknown): Promise<unknown> {
    if (!isPlainObject(request) || typeof request.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    const { loginDetails = false, ...data } = request
    if (typeof loginDetails !== 'boolean') throw new PreviewError('invalid_request')

    switch (data.action) {
      case 'get':
      case 'refresh': {
        if (!hasOnlyKeys(data, READ_KEYS)) throw new PreviewError('unexpected_field')
        return this.snapshot(loginDetails)
      }
      case 'setEnabled': {
        if (!hasOnlyKeys(data, SET_ENABLED_KEYS)) throw new PreviewError('unexpected_field')
        if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
        const rev = optionalRevision(data)
        await this.ssh.setEnabled(data.enabled, rev)
        return this.snapshot(loginDetails)
      }
      case 'openConfig': {
        if (!hasOnlyKeys(data, OPEN_CONFIG_KEYS)) throw new PreviewError('unexpected_field')
        if (!isSafeString(data.serverId, MAX_ID_CHARS) || !data.serverId)
          throw new PreviewError('invalid_request')
        const revision = optionalRevision(data)
        return this.ssh.openConfig(data.serverId, revision, this.configActions)
      }
      case 'trustKey': {
        if (!hasOnlyKeys(data, TRUST_KEYS)) throw new PreviewError('unexpected_field')
        const revision = optionalRevision(data)
        if (
          !isSafeString(data.serverId, MAX_ID_CHARS) ||
          !data.serverId ||
          !isSafeString(data.algorithm, 128) ||
          !isSafeString(data.fingerprint, 64) ||
          (data.expected !== null && !isSafeString(data.expected, 64))
        )
          throw new PreviewError('invalid_request')
        await this.ssh.trustKey(
          data.serverId,
          { algorithm: data.algorithm, fingerprint: data.fingerprint, expected: data.expected },
          revision,
        )
        return this.snapshot(loginDetails)
      }
      case 'previewCsv': {
        if (!hasOnlyKeys(data, PREVIEW_CSV_KEYS)) throw new PreviewError('unexpected_field')
        if (
          typeof data.text !== 'string' ||
          !data.text.trim() ||
          Buffer.byteLength(data.text, 'utf8') > 65536 ||
          data.text.includes('\0')
        )
          throw new PreviewError('invalid_request')
        return this.ssh.previewCsv(data.text)
      }
      case 'importCsv': {
        if (!hasOnlyKeys(data, IMPORT_CSV_KEYS)) throw new PreviewError('unexpected_field')
        const rev = optionalRevision(data)
        if (!isSafeString(data.importToken, 128) || !data.importToken.startsWith('ssh_csv_'))
          throw new PreviewError('invalid_request')
        const credentialId = data.credentialId ?? null
        if (
          credentialId !== null &&
          (!isSafeString(credentialId, MAX_ID_CHARS) || !credentialId.trim())
        )
          throw new PreviewError('invalid_request')
        let inlineLogin: Record<string, unknown> | undefined
        if (data.inlineLogin !== undefined) {
          if (!isPlainObject(data.inlineLogin)) throw new PreviewError('invalid_request')
          inlineLogin = data.inlineLogin
        }
        const imported = await this.ssh.importCsv(data.importToken, credentialId, rev, inlineLogin)
        return { ...(await this.snapshot(loginDetails)), ...imported }
      }
      case 'discoverConfig': {
        if (!hasOnlyKeys(data, DISCOVER_KEYS)) throw new PreviewError('unexpected_field')
        return this.ssh.discoverConfig()
      }
      case 'importConfig': {
        if (!hasOnlyKeys(data, IMPORT_KEYS)) throw new PreviewError('unexpected_field')
        const rev = optionalRevision(data)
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
        const imported = await this.ssh.importConfig(
          data.importToken,
          data.aliases,
          tier,
          rev,
          primaryGroup(data.group),
        )
        return { ...(await this.snapshot(loginDetails)), ...imported }
      }
      case 'upsertServer': {
        if (!hasOnlyKeys(data, UPSERT_SERVER_KEYS)) throw new PreviewError('unexpected_field')
        const rev = optionalRevision(data)
        if (
          data.id !== undefined &&
          (!isSafeString(data.id, MAX_ID_CHARS) || data.id.trim().length === 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        let alias: string | undefined
        if (data.alias !== undefined) {
          if (typeof data.alias !== 'string' || !isValidSshAlias(data.alias.trim())) {
            throw new PreviewError('invalid_request')
          }
          alias = data.alias.trim()
        }
        let name: string | null | undefined
        if (data.name !== undefined) {
          if (data.name === null) {
            name = null
          } else if (isSafeString(data.name, 80)) {
            name = normalizeSshServerName(data.name) ?? null
          } else {
            throw new PreviewError('invalid_request')
          }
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
        const jumpServerId = data.jumpServerId
        if (
          jumpServerId !== null &&
          jumpServerId !== undefined &&
          (!isSafeString(jumpServerId, MAX_ID_CHARS) || !jumpServerId.trim())
        )
          throw new PreviewError('invalid_request')
        let trustKey: { algorithm: string; fingerprint: string } | undefined
        if (data.trustKey !== undefined) {
          if (
            !isPlainObject(data.trustKey) ||
            !hasOnlyKeys(data.trustKey, new Set(['algorithm', 'fingerprint'])) ||
            !isValidHostKeyDigest(data.trustKey.algorithm, data.trustKey.fingerprint)
          ) {
            throw new PreviewError('invalid_request')
          }
          trustKey = {
            algorithm: data.trustKey.algorithm as string,
            fingerprint: data.trustKey.fingerprint as string,
          }
        }
        let inlineLogin: Record<string, unknown> | undefined
        if (data.inlineLogin !== undefined) {
          if (!isPlainObject(data.inlineLogin)) throw new PreviewError('invalid_request')
          inlineLogin = data.inlineLogin
        }
        const saved = await this.ssh.upsertServer(
          {
            ...(data.id ? { id: data.id } : {}),
            ...(alias !== undefined ? { alias } : {}),
            ...(name !== undefined ? { name } : {}),
            host: data.host.trim(),
            port,
            username: data.username.trim(),
            tier: data.tier,
            group: primaryGroup(data.group),
            jumpServerId,
            note: note.trim(),
            signIn: data.signIn,
            credentialId,
            ...(trustKey ? { trustKey } : {}),
            ...(inlineLogin ? { inlineLogin } : {}),
          },
          rev,
        )
        return { ...(await this.snapshot(loginDetails)), ...saved }
      }
      case 'bulkUpdateServers': {
        if (!hasOnlyKeys(data, BULK_UPDATE_KEYS)) throw new PreviewError('unexpected_field')
        const rev = optionalRevision(data)
        if (
          !Array.isArray(data.ids) ||
          data.ids.length === 0 ||
          data.ids.length > MAX_MANAGED_SSH_SERVERS ||
          !data.ids.every((id) => isSafeString(id, MAX_ID_CHARS) && id.trim().length > 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        if (!isPlainObject(data.patch)) throw new PreviewError('invalid_request')
        const allowedPatch = new Set([
          'addGroup',
          'replaceGroups',
          'tier',
          'signIn',
          'credentialId',
        ])
        if (!hasOnlyKeys(data.patch, allowedPatch)) throw new PreviewError('unexpected_field')
        const patch: SshBulkUpdatePatch = {}
        if (data.patch.addGroup !== undefined) {
          const group = primaryGroup(data.patch.addGroup)
          if (!group) throw new PreviewError('invalid_request')
          patch.addGroup = group
        }
        if (data.patch.replaceGroups !== undefined) {
          if (
            !Array.isArray(data.patch.replaceGroups) ||
            data.patch.replaceGroups.length > 8 ||
            !data.patch.replaceGroups.every((g) => isSafeString(g, 48))
          ) {
            throw new PreviewError('invalid_request')
          }
          patch.replaceGroups = normalizeSshGroups(data.patch.replaceGroups)
        }
        if (data.patch.tier !== undefined) {
          if (data.patch.tier !== 'standard' && data.patch.tier !== 'production') {
            throw new PreviewError('invalid_request')
          }
          patch.tier = data.patch.tier
        }
        if (data.patch.signIn !== undefined) {
          if (data.patch.signIn !== 'ssh_config' && data.patch.signIn !== 'credential') {
            throw new PreviewError('invalid_request')
          }
          patch.signIn = data.patch.signIn
        }
        if (data.patch.credentialId !== undefined) {
          if (
            data.patch.credentialId !== null &&
            (!isSafeString(data.patch.credentialId, MAX_ID_CHARS) ||
              data.patch.credentialId.trim().length === 0)
          ) {
            throw new PreviewError('invalid_request')
          }
          patch.credentialId = data.patch.credentialId
        }
        await this.ssh.bulkUpdateServers(data.ids, patch, rev)
        return this.snapshot(loginDetails)
      }
      case 'deleteServer': {
        if (!hasOnlyKeys(data, DELETE_SERVER_KEYS)) throw new PreviewError('unexpected_field')
        const rev = optionalRevision(data)
        if (!isSafeString(data.serverId, MAX_ID_CHARS) || data.serverId.trim().length === 0) {
          throw new PreviewError('invalid_request')
        }
        await this.ssh.deleteServer(data.serverId, rev)
        return this.snapshot(loginDetails)
      }
      case 'deleteServers': {
        if (!hasOnlyKeys(data, DELETE_SERVERS_KEYS)) throw new PreviewError('unexpected_field')
        const rev = optionalRevision(data)
        if (
          !Array.isArray(data.serverIds) ||
          data.serverIds.length === 0 ||
          data.serverIds.length > MAX_MANAGED_SSH_SERVERS ||
          !data.serverIds.every((id) => isSafeString(id, MAX_ID_CHARS) && id.trim().length > 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.ssh.deleteServers(data.serverIds, rev)
        return this.snapshot(loginDetails)
      }
      case 'inspectKeyFile': {
        if (!hasOnlyKeys(data, INSPECT_FILE_KEYS)) throw new PreviewError('unexpected_field')
        return this.ssh.inspectKeyFile(data.keyFilePath, optionalRevision(data))
      }
      case 'upsertCredential': {
        const rev = optionalRevision(data)
        if (
          data.id !== undefined &&
          (!isSafeString(data.id, MAX_ID_CHARS) || data.id.trim().length === 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        const credentialId = await this.ssh.upsertCredential(data, rev)
        return { ...(await this.snapshot(loginDetails)), credentialId }
      }
      case 'deleteCredential': {
        if (!hasOnlyKeys(data, DELETE_CRED_KEYS)) throw new PreviewError('unexpected_field')
        const rev = optionalRevision(data)
        if (
          !isSafeString(data.credentialId, MAX_ID_CHARS) ||
          data.credentialId.trim().length === 0
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.ssh.deleteCredential(data.credentialId, rev)
        return this.snapshot(loginDetails)
      }
      case 'probeServers': {
        if (!hasOnlyKeys(data, PROBE_SERVERS_KEYS)) throw new PreviewError('unexpected_field')
        if (
          !Array.isArray(data.serverIds) ||
          data.serverIds.length === 0 ||
          data.serverIds.length > MAX_MANAGED_SSH_SERVERS ||
          !data.serverIds.every((id) => isSafeString(id, MAX_ID_CHARS) && id.trim().length > 0)
        ) {
          throw new PreviewError('invalid_request')
        }
        if (data.signIn !== undefined && typeof data.signIn !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const results = await this.ctx.port.request('ssh.probeServers', {
          serverIds: data.serverIds,
          ...(data.signIn !== undefined ? { signIn: data.signIn } : {}),
        })
        if (Array.isArray(results) && results.length > 0) {
          await this.ssh.applyProbeResults(results)
        }
        return {
          ...(await this.snapshot(loginDetails)),
          results: Array.isArray(results) ? results.map(projectTestResult) : [],
        }
      }
      case 'probeDraft': {
        if (!hasOnlyKeys(data, PROBE_DRAFT_KEYS)) throw new PreviewError('unexpected_field')
        if (!isSafeString(data.requestId, MAX_ID_CHARS) || !data.requestId.trim()) {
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
        if (
          data.jumpServerId !== undefined &&
          (!isSafeString(data.jumpServerId, MAX_ID_CHARS) || !data.jumpServerId.trim())
        ) {
          throw new PreviewError('invalid_request')
        }
        if (data.signIn !== undefined && typeof data.signIn !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        let trusted: SshDraftProbeParams['trustedKey']
        if (data.trustedKey !== undefined) {
          if (
            !isPlainObject(data.trustedKey) ||
            !hasOnlyKeys(data.trustedKey, new Set(['algorithm', 'fingerprint'])) ||
            !isValidHostKeyDigest(data.trustedKey.algorithm, data.trustedKey.fingerprint)
          ) {
            throw new PreviewError('invalid_request')
          }
          trusted = {
            algorithm: data.trustedKey.algorithm as string,
            fingerprint: data.trustedKey.fingerprint as string,
          }
        }
        const credIds = await this.ssh.credentialIds()
        const login = await validateDraftLogin(data.login, credIds)
        const result: SshDraftProbeResult = await this.ctx.port.request('ssh.probeDraft', {
          requestId: data.requestId.trim(),
          host: data.host.trim(),
          port,
          username: data.username.trim(),
          ...(data.jumpServerId ? { jumpServerId: data.jumpServerId.trim() } : {}),
          login,
          ...(trusted ? { trustedKey: trusted } : {}),
          ...(data.signIn !== undefined ? { signIn: data.signIn } : {}),
        })
        const { status, algorithm, fingerprint, expectedFingerprint, errorCode } = result
        const error = sanitizeDiagnosticText(result.error)
        return {
          status,
          ...(algorithm ? { algorithm } : {}),
          ...(fingerprint ? { fingerprint } : {}),
          ...(expectedFingerprint ? { expectedFingerprint } : {}),
          ...(errorCode ? { errorCode } : {}),
          ...(error ? { error } : {}),
        }
      }
      case 'cancelDraftProbe': {
        if (!hasOnlyKeys(data, CANCEL_DRAFT_PROBE_KEYS)) throw new PreviewError('unexpected_field')
        if (!isSafeString(data.requestId, MAX_ID_CHARS) || !data.requestId.trim()) {
          throw new PreviewError('invalid_request')
        }
        await this.ctx.port.request('ssh.cancelDraftProbe', { requestId: data.requestId.trim() })
        return { cancelled: true }
      }
      case 'claimSignIn': {
        if (!hasOnlyKeys(data, CLAIM_SIGN_IN_KEYS)) throw new PreviewError('unexpected_field')
        if (!isSafeString(data.askId, MAX_ID_CHARS) || !data.askId.trim()) {
          throw new PreviewError('invalid_request')
        }
        return this.ctx.port.request('ssh.claimSignIn', { askId: data.askId.trim() })
      }
      case 'answerSignIn': {
        if (!hasOnlyKeys(data, ANSWER_SIGN_IN_KEYS)) throw new PreviewError('unexpected_field')
        if (!isSafeString(data.askId, MAX_ID_CHARS) || !data.askId.trim()) {
          throw new PreviewError('invalid_request')
        }
        if (typeof data.round !== 'number' || !Number.isSafeInteger(data.round) || data.round < 1) {
          throw new PreviewError('invalid_request')
        }
        let answers: string[] | null
        if (data.answers === null) {
          answers = null
        } else if (
          Array.isArray(data.answers) &&
          data.answers.length <= MAX_SIGN_IN_PROMPTS &&
          data.answers.every(isSignInAnswer)
        ) {
          answers = data.answers
        } else {
          throw new PreviewError('invalid_request')
        }
        return this.ctx.port.request('ssh.answerSignIn', {
          askId: data.askId.trim(),
          round: data.round,
          answers,
        })
      }
      case 'listKeyFiles': {
        if (!hasOnlyKeys(data, LIST_KEY_FILES_KEYS)) throw new PreviewError('unexpected_field')
        const files = await this.ctx.port.request('ssh.listKeyFiles', undefined)
        return { files: Array.isArray(files) ? files : [] }
      }
      case 'listAgentKeys': {
        if (!hasOnlyKeys(data, LIST_AGENT_KEYS_KEYS)) throw new PreviewError('unexpected_field')
        const agentProvider = data.agentProvider === undefined ? 'system' : data.agentProvider
        if (!isValidSshAgentProvider(agentProvider)) throw new PreviewError('invalid_request')
        let agentSocketPath: string | undefined
        if (data.agentSocketPath !== undefined) {
          if (!isSafeString(data.agentSocketPath, 4096)) throw new PreviewError('invalid_request')
          const normalized = normalizeSshAgentSocketPath(data.agentSocketPath)
          if (normalized) {
            if (agentProvider === 'system' || !isSshAgentSocketPath(normalized)) {
              throw new PreviewError('invalid_request')
            }
            agentSocketPath = normalized
          }
        }
        if (agentProvider === 'custom' && !agentSocketPath) {
          throw new PreviewError('invalid_request')
        }
        return this.ctx.port.request('ssh.listAgentKeys', {
          agentProvider,
          ...(agentSocketPath ? { agentSocketPath } : {}),
        })
      }
      case 'revokeLease': {
        if (!hasOnlyKeys(data, REVOKE_LEASE_KEYS)) throw new PreviewError('unexpected_field')
        let params: SshRevokeLeaseParams
        if (data.all === true) {
          params = { all: true }
        } else if (isSafeString(data.leaseId, MAX_ID_CHARS) && data.leaseId.trim()) {
          params = {
            leaseId: data.leaseId.trim(),
            ...(isSafeString(data.sessionId, MAX_ID_CHARS) && data.sessionId.trim()
              ? { sessionId: data.sessionId.trim() }
              : {}),
            ...(isSafeString(data.serverId, MAX_ID_CHARS) && data.serverId.trim()
              ? { serverId: data.serverId.trim() }
              : {}),
          }
        } else {
          throw new PreviewError('invalid_request')
        }
        const result = await this.ctx.port.request('ssh.revokeLease', params)
        return { ...(await this.snapshot(loginDetails)), revoked: result?.revoked ?? 0 }
      }
      case 'stopForward': {
        if (!hasOnlyKeys(data, STOP_FORWARD_KEYS)) throw new PreviewError('unexpected_field')
        const params: { id?: string; sessionId?: string; all?: boolean } = {}
        if (data.all === true) {
          params.all = true
        } else if (isSafeString(data.id, MAX_ID_CHARS) && data.id.trim()) {
          params.id = data.id.trim()
        } else if (isSafeString(data.sessionId, MAX_ID_CHARS) && data.sessionId.trim()) {
          params.sessionId = data.sessionId.trim()
        } else {
          throw new PreviewError('invalid_request')
        }
        const result = await this.ctx.port.request('ssh.stopForward', params)
        return { ...(await this.snapshot(loginDetails)), stopped: result?.stopped ?? 0 }
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }
}
