// Internal AgentHost <-> live-service credential store boundary for GPUI.
// Owns MarketKeys inside the locked GPUI profile, enforces profile/symlink/hardlink
// guards, pushes key snapshots to AgentHost, and settles every secret callId exactly once
// with fixed safe error codes (never leaking secrets, ciphertexts, URLs, paths or raw exceptions).
import { lstat } from 'node:fs/promises'
import { isAbsolute } from 'node:path'
import type { HostToMain } from '@shared/host-control'
import { writeLog } from '@shared/log/process-log'
import type { MarketKeyState, MarketKeysPatch, MarketServer } from '@shared/marketplace'
import type { McpInstallEntry } from '@shared/mcp-discovery'
import type { AgentHost } from '../../../src/agent-host/host'
import { privateFolder } from '../../../src/daemon/key'
import type { Logger } from '../../../src/host-services/log'
import {
  MarketKeys,
  MarketKeysError,
  marketKeysFile,
  type MarketKeysPush,
} from '../../../src/host-services/market-keys'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { liveIdentityCipher } from './live-identity-cipher'
import { PreviewError } from './protocol'

export type CredentialCallHost = Pick<
  AgentHost,
  | 'setMarketKeys'
  | 'mcpBackupKeyResult'
  | 'pluginSecretResult'
  | 'botWebhookSecretResult'
  | 'botChannelSecretResult'
  | 'providerKeyResult'
>

export type CredentialErrorCode =
  'credentials_unavailable' | 'invalid_credential' | 'credentials_write_failed'

export interface LiveCredentialsOptions {
  profile: string
  servers(): readonly MarketServer[]
  cipher?: IdentityCipher
  plainTextAllowed?: boolean
}

const LOG_SOURCE = 'credentials'

type CredentialLogCode =
  | CredentialErrorCode
  | 'credentials_store_warning'
  | 'credentials_store_error'
  | 'credentials_oauth_refused'
  | 'credentials_queue_failed'
  | 'credentials_host_push_failed'
  | 'credentials_host_reply_failed'

function logCode(level: 'warn' | 'error', code: CredentialLogCode): void {
  writeLog(level, LOG_SOURCE, code)
}

// Never forward MarketKeys' free-form messages or raw errors (which may include paths or details).
const credentialLog: Logger = {
  debug() {},
  info() {},
  warn() {
    logCode('warn', 'credentials_store_warning')
  },
  error() {
    logCode('error', 'credentials_store_error')
  },
}

function mapCredentialError(error: unknown): CredentialErrorCode {
  if (error instanceof MarketKeysError) {
    return error.code === 'invalid_params' ? 'invalid_credential' : 'credentials_unavailable'
  }
  if (error instanceof PreviewError) {
    return error.code === 'operation_restricted'
      ? 'credentials_unavailable'
      : 'credentials_write_failed'
  }
  return 'credentials_write_failed'
}

function mapCredentialErrorToPreviewError(code: CredentialErrorCode): PreviewError {
  switch (code) {
    case 'invalid_credential':
      return new PreviewError('invalid_request')
    case 'credentials_unavailable':
      return new PreviewError('operation_restricted')
    case 'credentials_write_failed':
      return new PreviewError('request_failed')
  }
}

// Verify the locked profile directory exists and is not redirected, and that neither
// market-keys.json nor its atomic temporary sibling is a symlink, hardlink or folder.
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

async function checkStorePaths(profile: string, file: string): Promise<void> {
  await checkProfileDir(profile)
  await checkRegularFileOrMissing(file)
  await checkRegularFileOrMissing(`${file}.tmp`)
}

function pushMarketKeys(host: Pick<AgentHost, 'setMarketKeys'>, contents: MarketKeysPush): void {
  try {
    host.setMarketKeys(
      contents.values,
      contents.oauth,
      contents.agentEnv,
      contents.pluginSecrets,
      contents.backupKey,
      contents.botWebhookSecrets,
      contents.botChannelSecrets,
      contents.providerKeys,
      contents.providerKeysPlainText,
      contents.providerKeyAddresses,
    )
  } catch {
    logCode('warn', 'credentials_host_push_failed')
  }
}

function refuseUnboundCall(callId: number, reply: () => void): boolean {
  if (!Number.isSafeInteger(callId)) return true
  try {
    reply()
  } catch {
    logCode('warn', 'credentials_host_reply_failed')
  }
  return true
}

// Standalone / unbound fallback: always explicitly refuse every credential callId.
export function answerUnboundCredentialCall(
  host: Partial<CredentialCallHost>,
  message: HostToMain,
): boolean {
  switch (message.type) {
    case 'host:mcp-backup-key':
      return refuseUnboundCall(message.callId, () =>
        host.mcpBackupKeyResult?.(message.callId, 'credentials_unavailable'),
      )
    case 'host:plugin-secret':
      return refuseUnboundCall(message.callId, () =>
        host.pluginSecretResult?.(message.callId, 'credentials_unavailable'),
      )
    case 'host:bot-webhook-secret':
      return refuseUnboundCall(message.callId, () =>
        host.botWebhookSecretResult?.(message.callId, 'credentials_unavailable'),
      )
    case 'host:bot-channel-secret':
      return refuseUnboundCall(message.callId, () =>
        host.botChannelSecretResult?.(message.callId, 'credentials_unavailable'),
      )
    case 'host:provider-key':
      return refuseUnboundCall(message.callId, () =>
        host.providerKeyResult?.(message.callId, 'credentials_unavailable'),
      )
    case 'host:market-oauth':
      return true
    default:
      return false
  }
}

// Live-only internal MarketKeys coordinator bound by startLiveService for a real
// locked profile. Guarantees exact-once settlement across async writes, failures and shutdown.
export class LiveCredentials {
  private closed = false
  private host: CredentialCallHost | null = null
  private activeHost: CredentialCallHost | null = null
  private queue: Promise<void> = Promise.resolve()
  private readonly pending = new Map<string, () => void>()
  private readonly inFlight = new Set<Promise<void>>()
  private seq = 0

  private constructor(
    private readonly profile: string,
    private readonly file: string,
    private readonly store: MarketKeys,
    private readonly cipher: IdentityCipher,
  ) {}

  static async load(options: LiveCredentialsOptions): Promise<LiveCredentials> {
    const profile = options.profile
    await checkProfileDir(profile)
    const file = marketKeysFile(profile)
    await checkStorePaths(profile, file)
    const cipher = options.cipher ?? liveIdentityCipher
    let instance: LiveCredentials | null = null
    const store = await MarketKeys.load({
      file,
      cipher,
      // Windows has no POSIX 0600 file permissions: never fall back to clear text there.
      plainTextAllowed: options.plainTextAllowed ?? process.platform !== 'win32',
      servers: options.servers,
      changed: (contents) => {
        instance?.pushChanged(contents)
      },
      log: credentialLog,
    })
    // Wait for any startup resave or prune so the initial bind pushes settled contents.
    await store.flush()
    instance = new LiveCredentials(profile, file, store, cipher)
    return instance
  }

  bind(host: CredentialCallHost): void {
    if (this.closed) return
    this.host = host
    pushMarketKeys(host, this.store.contentsForHost())
  }

  handle(host: CredentialCallHost, message: HostToMain): boolean {
    switch (message.type) {
      case 'host:mcp-backup-key':
        if (!Number.isSafeInteger(message.callId)) return true
        this.handleCall(
          'mcp-backup-key',
          message.callId,
          host,
          (error) => host.mcpBackupKeyResult(message.callId, error),
          async () => {
            await this.store.ensureBackupKey()
            // If backupKey already existed before bind(), ensure the calling host has it.
            if (this.host !== host) pushMarketKeys(host, this.store.contentsForHost())
          },
        )
        return true
      case 'host:plugin-secret':
        if (!Number.isSafeInteger(message.callId)) return true
        this.handleCall(
          'plugin-secret',
          message.callId,
          host,
          (error) => host.pluginSecretResult(message.callId, error),
          () => this.store.setPluginSecret(message.pluginId, message.key, message.value),
        )
        return true
      case 'host:bot-webhook-secret':
        if (!Number.isSafeInteger(message.callId)) return true
        this.handleCall(
          'bot-webhook-secret',
          message.callId,
          host,
          (error) => host.botWebhookSecretResult(message.callId, error),
          () => this.store.setBotWebhookSecret(message.entryId, message.value),
        )
        return true
      case 'host:bot-channel-secret':
        if (!Number.isSafeInteger(message.callId)) return true
        this.handleCall(
          'bot-channel-secret',
          message.callId,
          host,
          (error) => host.botChannelSecretResult(message.callId, error),
          () => this.store.setBotChannelSecrets(message.connectionId, message.values),
        )
        return true
      case 'host:provider-key':
        if (!Number.isSafeInteger(message.callId)) return true
        this.handleCall(
          'provider-key',
          message.callId,
          host,
          (error) => host.providerKeyResult(message.callId, error),
          () => this.store.setProviderKey(message.providerId, message.value, message.addresses),
        )
        return true
      case 'host:market-oauth':
        this.handleMarketOAuth(host, message.serverId, message.state)
        return true
      default:
        return false
    }
  }

  private pushChanged(contents: MarketKeysPush): void {
    if (this.closed) return
    const target = this.host ?? this.activeHost
    if (target) pushMarketKeys(target, contents)
  }

  // Host-internal only. The backup encryption key never leaves this profile.
  syncSecrets(assertAlive: () => void, patch?: Parameters<MarketKeys['applySyncSecrets']>[0]) {
    return this.runExclusive(async () => {
      assertAlive()
      if (
        this.closed ||
        !this.store.canSyncEncrypted() ||
        !(await this.cipher.available()) ||
        this.cipher.plainText()
      )
        throw new PreviewError('operation_restricted')
      if (patch) await this.prepareWrite()
      else await checkStorePaths(this.profile, this.file)
      assertAlive()
      if (this.closed) throw new PreviewError('session_closed')
      if (patch) await this.store.applySyncSecrets(patch, { requireEncryption: true })
      assertAlive()
      const {
        providerKeys,
        providerKeyAddresses,
        values,
        oauth,
        agentEnv,
        pluginSecrets,
        botWebhookSecrets,
        botChannelSecrets,
      } = this.store.contentsForHost()
      return {
        providerKeys,
        providerKeyAddresses,
        mcpValues: values,
        mcpOauth: oauth,
        agentEnv,
        pluginSecrets,
        botWebhookSecrets,
        botChannelSecrets,
      }
    })
  }

  private async prepareWrite(): Promise<void> {
    await checkStorePaths(this.profile, this.file)
    if (process.platform !== 'win32') await privateFolder(this.profile)
  }

  private createSettler(
    kind: string,
    callId: number,
    reply: (error: string | null) => void,
  ): (error: string | null) => void {
    const key = `${kind}:${callId}:${++this.seq}`
    let settled = false
    const settle = (error: string | null): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      try {
        reply(error)
      } catch {
        logCode('warn', 'credentials_host_reply_failed')
      }
    }
    this.pending.set(key, () => settle('credentials_unavailable'))
    return settle
  }

  private enqueue(work: () => Promise<void>): void {
    const task = this.queue
      .then(work)
      .catch(() => {
        logCode('error', 'credentials_queue_failed')
      })
      .finally(() => {
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
    this.queue = task
  }

  private runExclusive<T>(work: () => Promise<T>): Promise<T> {
    const run = this.queue.then(work)
    const tracked = run
      .then(
        () => undefined,
        () => undefined,
      )
      .finally(() => {
        this.inFlight.delete(tracked)
      })
    this.inFlight.add(tracked)
    this.queue = tracked
    return run
  }

  /**
   * Atomically persists MCP install secrets on the serialized MarketKeys queue before
   * running `publish`, rolling back the encrypted store if `publish` rejects.
   */
  async installMarketKeys(
    entries: readonly McpInstallEntry[],
    publish: () => Promise<void> | void,
  ): Promise<void> {
    if (this.closed) throw new PreviewError('operation_restricted')
    await this.runExclusive(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      const needsWrite = entries.some((entry) => Object.keys(entry.secrets).length > 0)
      let publishFailed = false
      let publishError: unknown
      try {
        if (needsWrite) {
          if (!(await this.cipher.available())) {
            throw new MarketKeysError('unavailable', 'cannot encrypt')
          }
          await this.prepareWrite()
          if (this.closed) throw new PreviewError('operation_restricted')
        }
        await this.store.install(
          entries,
          async () => {
            try {
              await publish()
            } catch (error) {
              publishFailed = true
              publishError = error
              throw error
            }
          },
          { requireEncryption: true },
        )
      } catch (error) {
        if (publishFailed && error === publishError) {
          throw error instanceof PreviewError ? error : new PreviewError('request_failed')
        }
        const code = mapCredentialError(error)
        logCode('warn', code)
        throw mapCredentialErrorToPreviewError(code)
      }
    })
  }

  marketKeyState(): MarketKeyState {
    return this.store.state()
  }

  agentEnvState(): Record<string, string[]> {
    return this.store.agentEnvState()
  }

  /**
   * Sets or clears individual declared MCP server secret inputs on the serialized MarketKeys
   * queue, aligning with upstream `marketplace.setKeys` without leaking secrets or raw errors.
   */
  async setMarketKeys(patch: MarketKeysPatch): Promise<MarketKeyState> {
    if (this.closed) throw new PreviewError('operation_restricted')
    return this.runExclusive(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      const hasSecretWrite =
        patch !== null &&
        typeof patch === 'object' &&
        patch.values !== null &&
        typeof patch.values === 'object' &&
        Object.values(patch.values).some((v) => typeof v === 'string' && v.trim().length > 0)
      try {
        if (hasSecretWrite && !(await this.cipher.available())) {
          throw new MarketKeysError('unavailable', 'cannot encrypt')
        }
        await this.prepareWrite()
        if (this.closed) throw new PreviewError('operation_restricted')
        return await this.store.set(patch)
      } catch (error) {
        const code = mapCredentialError(error)
        logCode('warn', code)
        throw mapCredentialErrorToPreviewError(code)
      }
    })
  }

  /**
   * Sets or clears a single agent environment variable in MarketKeys on the serialized queue,
   * aligning with upstream `marketplace.setAgentEnv`.
   */
  async setAgentEnv(agentId: string, variable: string, value: string | null): Promise<void> {
    if (this.closed) throw new PreviewError('operation_restricted')
    await this.runExclusive(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      try {
        if (typeof value === 'string' && value.length > 0 && !(await this.cipher.available())) {
          throw new MarketKeysError('unavailable', 'cannot encrypt')
        }
        await this.prepareWrite()
        if (this.closed) throw new PreviewError('operation_restricted')
        await this.store.setAgentEnv(agentId, variable, value)
      } catch (error) {
        const code = mapCredentialError(error)
        logCode('warn', code)
        throw mapCredentialErrorToPreviewError(code)
      }
    })
  }

  /**
   * Prunes secrets for removed MCP servers on the serialized MarketKeys queue and surfaces
   * persistence failures instead of silently swallowing them.
   */
  async pruneMarketKeys(): Promise<void> {
    if (this.closed) throw new PreviewError('operation_restricted')
    await this.runExclusive(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      try {
        await this.prepareWrite()
        if (this.closed) throw new PreviewError('operation_restricted')
        await this.store.pruneStrict()
      } catch (error) {
        const code = mapCredentialError(error)
        logCode('warn', code)
        throw mapCredentialErrorToPreviewError(code)
      }
    })
  }

  private handleCall(
    kind: string,
    callId: number,
    host: CredentialCallHost,
    reply: (error: string | null) => void,
    run: () => Promise<void>,
  ): void {
    const settle = this.createSettler(kind, callId, reply)
    if (this.closed) {
      settle('credentials_unavailable')
      return
    }
    this.enqueue(async () => {
      if (this.closed) {
        settle('credentials_unavailable')
        return
      }
      this.activeHost = host
      try {
        await this.prepareWrite()
        if (this.closed) {
          settle('credentials_unavailable')
          return
        }
        await run()
        if (this.closed) {
          settle('credentials_unavailable')
          return
        }
        settle(null)
      } catch (error) {
        const code = mapCredentialError(error)
        logCode('warn', code)
        settle(code)
      } finally {
        if (this.activeHost === host) this.activeHost = null
      }
    })
  }

  private handleMarketOAuth(host: CredentialCallHost, serverId: unknown, state: unknown): void {
    if (this.closed) return
    this.enqueue(async () => {
      if (this.closed) return
      this.activeHost = host
      try {
        await this.prepareWrite()
        if (this.closed) return
        await this.store.setOAuth(serverId, state)
      } catch {
        logCode('warn', 'credentials_oauth_refused')
        // Always answer a refused sign-in with the unchanged store so AgentHost does not wait.
        if (!this.closed) pushMarketKeys(this.host ?? host, this.store.contentsForHost())
      } finally {
        if (this.activeHost === host) this.activeHost = null
      }
    })
  }

  async flush(): Promise<void> {
    await Promise.allSettled([...this.inFlight])
    await this.store.flush()
  }

  async close(): Promise<void> {
    this.closed = true
    this.host = null
    this.activeHost = null
    for (const abort of [...this.pending.values()]) abort()
    this.pending.clear()
    await this.flush()
  }
}
