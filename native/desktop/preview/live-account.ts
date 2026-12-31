// Only the Node host owns the account, the loopback listener and the refresh token.
import { execFile } from 'node:child_process'
import { lstat } from 'node:fs/promises'
import { hostname } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { isDeepStrictEqual, promisify } from 'node:util'
import { isPublicMarketplaceRequest } from '@shared/kettu-hosts'
import type { AccountStatus } from '@shared/account'
import { submitFailure, type ReportUpload } from '@shared/account-api'
import type { ReportSubmitFailure } from '@shared/report'
import type { HostEvent } from '@shared/agent-host'
import { parseAccountRelayGroups, relayTokenGroups, type RelayGroup } from '@shared/remote/relay'
import {
  createShortPairingCode,
  redeemShortPairingCode,
  revokeShortPairingCode,
  type ShortPairingCode,
} from '@shared/remote/short-pairing'
import { version } from '../../../package.json'
import { hostFetch } from '../../../src/agent-host/network'
import { privateFolder } from '../../../src/daemon/key'
import { Account, NotSignedIn } from '../../../src/host-services/account'
import { accountAvatarRequestUrl, Avatars } from '../../../src/host-services/avatars'
import { createLogger } from '../../../src/host-services/log'
import {
  ACCOUNT_URL,
  AccountApi,
  AccountServiceError,
  clientInfo,
} from '../../../src/host-services/account/service'
import {
  accountDeviceIdFile,
  accountFile,
  loadAccountDeviceId,
  peekAccount,
} from '../../../src/host-services/account/store'
import type { KettuAccess } from '../../../src/host-services/sharing'
import { KettuUnauthorized } from '../../../src/host-services/sharing/kettu'
import type { AutoSyncEnvironment } from '../../../src/host-services/sync/auto-sync'
import { nodeSystemReleaseForRun } from '../../../src/host-services/system-name'
import { LiveAgents, type LiveAgent } from './live-agents'
import {
  copyRecoveryCodeToClipboard,
  createOfficialSyncBackend,
  parseTakeoverBotRequest,
  projectWireSyncSnapshot,
  projectWireTakeoverBotResult,
  validateSyncWireRequest,
  type LiveConfigSyncDeps,
  type LiveConfigSyncHandle,
  type TakeoverBotRequest,
  type WireTakeoverBotResult,
} from './live-account-sync'
import type { ConfigSyncDesktopResume } from './live-config-sync'
import { liveIdentityCipher } from './live-identity-cipher'
import type { BetaVerificationStatus, BetaVoteInput } from '@shared/updates'
import type { DesktopBetaVerificationAccess } from './live-desktop-updates'
import type { DesktopRuntime, ServiceContext } from './live-services'
import { createWorkspaceSync } from './live-sync-workspace'
import { backendRequest, LocalSyncBackends } from './live-sync-backends'
import * as syncNetwork from './live-sync-hosts'
import * as syncSecrets from './live-sync-secrets'
import { PreviewError } from './protocol'
import { comparisonRequest, projectComparison, type CompareRequest } from './live-sync-comparison'

export type AccountRuntime = Pick<DesktopRuntime, 'settings' | 'agentsReady'> &
  Partial<DesktopRuntime> & {
    hostId?: () => Promise<string | null> | string | null
    autoSync?: AutoSyncEnvironment & { folders?: readonly string[] }
  }

export type ReportAccess = (
  upload: ReportUpload,
) => Promise<{ ok: true; id: string } | { ok: false; reason: ReportSubmitFailure }>

export interface AccountDesktopResume {
  revision?: number
  sync?: ConfigSyncDesktopResume
}

type DesktopSyncHandle = LiveConfigSyncHandle & {
  restoreDesktopState?(state: ConfigSyncDesktopResume): void
  sleepDesktopState?(): ConfigSyncDesktopResume | undefined
}

const SYNC_ACCOUNT_HASH_RE = /^[0-9a-f]{32}$/
const MAX_SYNC_BACKUPS_RESUME = 10

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function parsePositiveRevision(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseSyncDesktopResume(raw: unknown): ConfigSyncDesktopResume {
  if (!isPlainRecord(raw)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (key !== 'revision' && key !== 'cloud' && key !== 'accountHash' && key !== 'backupCount') {
      throw new PreviewError('invalid_request')
    }
  }
  if (!Object.hasOwn(raw, 'revision')) throw new PreviewError('invalid_request')
  const revision = parsePositiveRevision(raw.revision)
  const hasCloud = Object.hasOwn(raw, 'cloud') && raw.cloud !== undefined
  const hasAccountHash = Object.hasOwn(raw, 'accountHash') && raw.accountHash !== undefined
  const hasBackupCount = Object.hasOwn(raw, 'backupCount') && raw.backupCount !== undefined
  if (!hasCloud) {
    if (hasAccountHash || hasBackupCount) throw new PreviewError('invalid_request')
    return { revision }
  }
  if (typeof raw.cloud !== 'boolean') throw new PreviewError('invalid_request')
  let accountHash: string | null = null
  if (hasAccountHash && raw.accountHash !== null) {
    if (
      typeof raw.accountHash !== 'string' ||
      !SYNC_ACCOUNT_HASH_RE.test(raw.accountHash) ||
      !raw.cloud
    ) {
      throw new PreviewError('invalid_request')
    }
    accountHash = raw.accountHash
  }
  let backupCount: number | undefined
  if (hasBackupCount) {
    if (
      !raw.cloud ||
      accountHash === null ||
      typeof raw.backupCount !== 'number' ||
      !Number.isSafeInteger(raw.backupCount) ||
      raw.backupCount < 0 ||
      raw.backupCount > MAX_SYNC_BACKUPS_RESUME
    ) {
      throw new PreviewError('invalid_request')
    }
    backupCount = raw.backupCount
  }
  return {
    revision,
    cloud: raw.cloud,
    accountHash,
    ...(backupCount !== undefined ? { backupCount } : {}),
  }
}

export function parseAccountDesktopResume(raw: unknown): AccountDesktopResume {
  if (!isPlainRecord(raw)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (key !== 'revision' && key !== 'sync') {
      throw new PreviewError('invalid_request')
    }
  }
  const out: AccountDesktopResume = {}
  if (Object.hasOwn(raw, 'revision') && raw.revision !== undefined) {
    out.revision = parsePositiveRevision(raw.revision)
  }
  if (Object.hasOwn(raw, 'sync') && raw.sync !== undefined) {
    out.sync = parseSyncDesktopResume(raw.sync)
  }
  return out
}

type Action =
  | 'profile'
  | 'status'
  | 'refresh'
  | 'sign-in'
  | 'cancel'
  | 'sign-out'
  | 'manage'
  | 'devices'
  | 'points'
type Problem = 'refresh' | 'storage' | 'revoke'
type Agent = Pick<LiveAgent, 'id' | 'name' | 'state'>

function actionOf(data: unknown): Action {
  if (
    data &&
    typeof data === 'object' &&
    !Array.isArray(data) &&
    Object.hasOwn(data, 'action') &&
    Object.keys(data).length === 1
  ) {
    const action = (data as Record<string, unknown>).action
    switch (action) {
      case 'profile':
      case 'status':
      case 'refresh':
      case 'sign-in':
      case 'cancel':
      case 'sign-out':
      case 'manage':
      case 'devices':
      case 'points':
        return action
    }
  }
  throw new PreviewError('invalid_request')
}

const avatarLog = createLogger('account-avatar')
const syncLog = createLogger('account-sync')
const MAX_RELAY_GRANT_TOKEN_CHARS = 4096

function hasUnsafeRelayTokenChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x20 || code === 0x7f || (code >= 0x80 && code <= 0x9f)) {
      return true
    }
  }
  return false
}

function approvedAvatar(raw: string): string | null {
  const canonical = accountAvatarRequestUrl(raw, ACCOUNT_URL)
  if (!canonical) return null
  const url = new URL(canonical)
  if (url.protocol !== 'https:' || url.hash) return null
  // Official profile pictures never need a user's credentials, signed query,
  // or account cookie. Only the public CDN size/version parameters are kept.
  for (const [key, value] of url.searchParams) {
    if (!['v', 's', 'sz', 'size', 'd'].includes(key) || !/^\d{1,10}$/.test(value)) return null
  }
  return url.href
}

function display(status: AccountStatus, cloud: boolean) {
  switch (status.state) {
    case 'signing-in':
      return { state: status.state }
    case 'signed-out':
      return {
        state: status.state,
        reason: status.reason,
        failure: status.failure,
        ...(status.devicesUrl && { manageDevices: true }),
      }
    case 'signed-in':
      return {
        state: status.state,
        name: status.account.name,
        email: status.account.email,
        ...(cloud && status.account.avatar && { avatar: status.account.avatar }),
        subscription: status.subscription,
        plan: status.plan?.name,
        devices: status.usage?.devices,
        maxDevices: status.plan?.maxDevices,
        storageBytes: status.usage?.storageBytes,
        maxStorageBytes: status.plan?.storageBytes,
        points: status.points,
        ...(status.refreshProblem && { refreshProblem: status.refreshProblem }),
        plainText: status.plainText,
      }
  }
}

const system32 = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32')
const run = promisify(execFile)

// The live host has already canonicalized and locked the profile. Do not follow
// links inside it into a different installation's account or device identity.
async function checkPath(path: string, folder = false): Promise<void> {
  const info = await lstat(path).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return null
    throw new PreviewError('request_failed')
  })
  if (info && (folder ? !info.isDirectory() : !info.isFile() || info.nlink !== 1)) {
    throw new PreviewError('operation_restricted')
  }
}

export async function checkStore(file: string): Promise<void> {
  await checkPath(dirname(file), true)
  await checkPath(file)
  await checkPath(file + '.tmp')
}

export class AccountService {
  private account?: Account
  private loading?: Promise<Account | undefined>
  private readonly shutdown = new AbortController()
  private readonly avatars = new Avatars(
    (url, init) => {
      if (!this.enabled() || this.cancelled || this.busy === 'sign-out') {
        throw new PreviewError('operation_restricted')
      }
      return this.request(url, { ...init, credentials: 'omit', referrerPolicy: 'no-referrer' })
    },
    approvedAvatar,
    Date.now,
    () => avatarLog.warn('Could not load the account picture'),
  )
  private busy?: Action
  private starting?: { action: Action; cancelled: boolean }
  private cancelled = false
  private saving?: PromiseWithResolvers<void>
  private problem?: Problem
  private agents: Agent[] | null = null
  private listing?: Promise<void>
  private dirty = false
  private revision = 0
  private readonly relayListeners = new Set<() => void>()
  private lastRelayAccountId: string | null | undefined = undefined
  private sync?: DesktopSyncHandle
  private pendingSyncResume?: ConfigSyncDesktopResume
  private readonly backends?: LocalSyncBackends
  private backendMenu?: 'listing' | 'changing'
  private syncLoading?: Promise<DesktopSyncHandle>
  private syncEpoch = 0
  private syncAbort = new AbortController()
  private lastSyncAccountId: string | null | undefined = undefined
  private lastSyncCloud: boolean | undefined = undefined
  private readonly unsubCloudChange?: () => void
  private readonly unsubPrivacyChange?: () => void

  constructor(
    private readonly ctx: ServiceContext,
    private readonly runtime?: AccountRuntime,
    private readonly syncRelay?: import('./live-sync-relay').LiveSyncRelay,
    backendCipher = liveIdentityCipher,
  ) {
    if (runtime?.profile === ctx.profile && runtime.syncRelaySecrets) {
      this.backends = new LocalSyncBackends({
        profile: ctx.profile,
        cipher: backendCipher,
        checkStore,
        owner: () => this.backendOwner(),
        remote: () => runtime.settings.snapshot().remote,
        keys: runtime.syncRelaySecrets,
      })
    }
    if (this.runtime?.settings.onCloudChange) {
      this.unsubCloudChange = this.runtime.settings.onCloudChange((enabled) => {
        if (this.runtime?.onHostAccount) void this.restoreHostAccount()
        if (!enabled) {
          this.avatars.resetRetryState()
          this.reconcileSyncLifecycle(true)
        } else {
          this.reconcileSyncLifecycle()
        }
      })
    } else {
      this.unsubCloudChange = this.runtime?.settings.onCloudDisable?.(() => {
        this.avatars.resetRetryState()
        this.reconcileSyncLifecycle(true)
      })
    }
    this.unsubPrivacyChange = this.runtime?.settings.onPrivacyChange?.(() => {
      if (!this.shutdown.signal.aborted && this.account) {
        this.push(this.account.status())
      }
    })
  }

  private enabled(): boolean {
    return !this.shutdown.signal.aborted && this.ctx.cloud()
  }

  private syncAccountId(): string | null {
    if (this.shutdown.signal.aborted || this.saving || this.busy === 'sign-out' || !this.account) {
      return null
    }
    if (this.account.status().state !== 'signed-in') return null
    const id = this.account.signedIn()?.id.trim()
    return id ? id : null
  }

  private backendOwner(): string | null | undefined {
    if (this.shutdown.signal.aborted || this.saving || this.busy === 'sign-out') return
    if (!this.enabled()) return null
    if (!this.account) return
    if (this.account.status().state === 'signed-out') return null
    return this.syncAccountId() ?? undefined
  }

  private storageAccountId(): string | null {
    const owner = this.backendOwner()
    if (owner === undefined) return null
    return this.backends?.scope(owner) ?? owner
  }

  private storageEnabled(): boolean {
    return (
      this.enabled() ||
      (!!this.backends && !this.backends.isOfficial && this.backendOwner() !== undefined)
    )
  }

  private async loadBackend(): Promise<void> {
    const owner = this.backendOwner()
    if (owner !== undefined && this.backends) await this.backends.load(owner)
  }

  private abortSyncOperations(): void {
    this.syncEpoch += 1
    const current = this.syncAbort
    if (!this.shutdown.signal.aborted) {
      this.syncAbort = new AbortController()
    }
    if (!current.signal.aborted) {
      current.abort()
    }
  }

  private invalidateSync(): void {
    if (this.pendingSyncResume) {
      // Preserve the revision floor while revoking optimistic reuse of an
      // obsolete cold snapshot before LiveConfigSync is instantiated.
      this.pendingSyncResume = { revision: this.pendingSyncResume.revision }
    }
    this.backends?.clear()
    this.abortSyncOperations()
    try {
      this.sync?.invalidate()
    } catch {
      // Isolate sync invalidation errors from account lifecycle.
    }
  }

  private reconcileSyncLifecycle(force = false): void {
    const currentCloud = this.enabled()
    const currentAccountId = currentCloud ? this.syncAccountId() : null
    if (this.lastSyncAccountId === undefined && this.lastSyncCloud === undefined) {
      this.lastSyncAccountId = currentAccountId
      this.lastSyncCloud = currentCloud
      if (force) this.invalidateSync()
      return
    }
    const accountChanged = currentAccountId !== this.lastSyncAccountId
    const cloudChanged = this.lastSyncCloud !== currentCloud
    this.lastSyncAccountId = currentAccountId
    this.lastSyncCloud = currentCloud
    if (force || accountChanged || cloudChanged) {
      this.invalidateSync()
    }
    try {
      this.sync?.onAccountChanged?.()
    } catch {
      // Isolate automatic sync notifications from account lifecycle.
    }
  }

  protected copyRecoveryCode(code: string, signal: AbortSignal): Promise<void> {
    return copyRecoveryCodeToClipboard(code, signal)
  }

  protected async createSync(deps: LiveConfigSyncDeps): Promise<LiveConfigSyncHandle> {
    const { LiveConfigSync } = await import('./live-config-sync')
    return new LiveConfigSync(deps)
  }

  private emitRelayAccountChange(): void {
    for (const listener of [...this.relayListeners]) {
      try {
        listener()
      } catch {
        // Isolate subscriber errors from account lifecycle.
      }
    }
  }

  private syncRelayAccountChange(force = false): void {
    const current = this.relayAccountId()
    if (this.lastRelayAccountId === undefined) {
      this.lastRelayAccountId = current
      if (force) this.emitRelayAccountChange()
      return
    }
    if (force || current !== this.lastRelayAccountId) {
      this.lastRelayAccountId = current
      this.emitRelayAccountChange()
    }
  }

  protected async openBrowser(url: string): Promise<void> {
    if (!this.enabled() || new URL(url).origin !== ACCOUNT_URL) {
      throw new PreviewError('operation_restricted')
    }
    const options = { windowsHide: true, timeout: 15_000, signal: this.shutdown.signal }
    if (process.platform === 'win32') {
      await run(join(system32, 'rundll32.exe'), ['url.dll,FileProtocolHandler', url], options)
    } else {
      await run(process.platform === 'darwin' ? '/usr/bin/open' : 'xdg-open', [url], options)
    }
  }

  protected request(url: string, init: RequestInit, fetcher = fetch): Promise<Response> {
    const signal = this.shutdown.signal
    return fetcher(url, {
      ...init,
      signal: init.signal ? AbortSignal.any([signal, init.signal]) : signal,
    })
  }

  private async load(): Promise<Account> {
    const profile = this.ctx.profile
    if (!isAbsolute(profile)) throw new PreviewError('operation_restricted')
    const file = accountFile(profile)
    await checkPath(dirname(file), true)
    await checkPath(file)
    // Account.load quarantines malformed files. Looking at Settings must be read-only.
    if ((await peekAccount(file)).kind === 'unreadable') throw new PreviewError('request_failed')
    let reading = true
    const account: Account = await Account.load({
      file,
      api: new AccountApi(ACCOUNT_URL, async (url, init) => {
        if (!this.enabled()) throw new PreviewError('operation_restricted')
        // The Marketplace may have to refresh its access token before fetching listings.
        const res = await this.request(url, { ...init, redirect: 'error' }, hostFetch)
        if (
          res.redirected ||
          res.type === 'opaqueredirect' ||
          (res.status >= 300 && res.status < 400)
        ) {
          return new Response('{"error":"redirect_blocked"}', {
            status: 400,
            headers: { 'content-type': 'application/json' },
          })
        }
        return res
      }),
      cipher: {
        ...liveIdentityCipher,
        // Once Account.keep begins sealing the token the browser callback has
        // succeeded. Let its atomic write settle before closing the profile.
        available: async () => {
          if (account.status().state === 'signing-in') {
            if (!this.enabled() || this.account !== account) {
              throw new PreviewError('operation_restricted')
            }
            this.saving = Promise.withResolvers<void>()
            this.push(account.status())
            await checkStore(file)
          }
          return liveIdentityCipher.available()
        },
      },
      clientInfo: async () =>
        clientInfo({
          kind: 'desktop',
          name: hostname(),
          os: await nodeSystemReleaseForRun(),
          arch: process.arch,
          version,
          device_id: await loadAccountDeviceId(profile),
        }),
      locale: () => this.ctx.locale(),
      // Closing waits for an accepted callback to finish its atomic write. Explicit
      // cancellation or disabling cloud access still invalidates the sign-in.
      cloud: () =>
        this.ctx.cloud() && !this.cancelled && (!this.shutdown.signal.aborted || !!this.saving),
      openBrowser: (url) => this.openBrowser(url),
      bringToFront: () => this.runtime?.bringToFront?.(),
      avatar: (url) => this.avatars.load(url),
      resetAvatarRetry: () => this.avatars.resetRetryState(),
      failureText: () =>
        this.ctx.locale() === 'zh-CN'
          ? '登录失败，请返回 Oinas 重试。'
          : 'Sign-in failed. Return to Oinas and try again.',
      changed: (status) => {
        if (this.account !== account) return
        if (status.state !== 'signing-in') {
          this.saving?.resolve()
          this.saving = undefined
        }
        this.push(status)
        this.publishHostAccount()
        this.syncRelayAccountChange()
        this.reconcileSyncLifecycle()
      },
      // Account reports recoverable failures via its logger, sometimes with a
      // service response or a local path. Only forward the operation category.
      log: {
        debug() {},
        info() {},
        warn: () => {
          if (reading) throw new PreviewError('request_failed')
          if (this.account !== account) return
          if (this.busy === 'refresh') this.problem = 'refresh'
          if (this.busy === 'sign-out') this.problem = 'revoke'
        },
        error: () => {
          if (reading) throw new PreviewError('request_failed')
          if (this.account !== account) return
          if (this.busy === 'refresh' || this.busy === 'sign-out' || this.saving)
            this.problem = 'storage'
        },
      },
    })
    reading = false
    if (this.shutdown.signal.aborted) {
      account.stop()
      throw new PreviewError('operation_restricted')
    }
    this.account = account
    this.publishHostAccount()
    this.syncRelayAccountChange()
    this.reconcileSyncLifecycle()
    return account
  }

  private publishHostAccount(): void {
    if (this.shutdown.signal.aborted || !this.runtime?.onHostAccount) return
    const status = this.enabled() ? this.account?.status() : undefined
    const id = status?.state === 'signed-in' ? this.account?.signedIn()?.id : null
    if (!id || status?.state !== 'signed-in') this.runtime.onHostAccount(null, null)
    else this.runtime.onHostAccount(id, { name: status.account.name, email: status.account.email })
  }

  /**
   * Rehydrates monotonic account and sync revisions from cold Rust state
   * without eagerly reading account.json or loading LiveConfigSync.
   */
  restoreDesktopState(raw: unknown): void {
    if (this.shutdown.signal.aborted) throw new PreviewError('operation_restricted')
    const parsed = parseAccountDesktopResume(raw)
    if (parsed.revision !== undefined) {
      const next = parsed.revision + this.revision
      if (!Number.isSafeInteger(next) || next < 1) throw new PreviewError('invalid_request')
      this.revision = next
    }
    if (parsed.sync !== undefined) {
      if (this.sync) {
        this.pendingSyncResume = undefined
        this.sync.restoreDesktopState?.(parsed.sync)
      } else {
        this.pendingSyncResume = parsed.sync
      }
    }
  }

  sleepDesktopState(): AccountDesktopResume | undefined {
    if (this.shutdown.signal.aborted) return undefined
    const sync = this.sync
      ? this.sync.sleepDesktopState?.()
      : this.pendingSyncResume
        ? { ...this.pendingSyncResume }
        : undefined
    if (this.revision === 0 && !sync) return undefined
    return {
      ...(this.revision > 0 ? { revision: this.revision } : {}),
      ...(sync ? { sync } : {}),
    }
  }

  canSleep(): boolean {
    return (
      !this.shutdown.signal.aborted &&
      !this.busy &&
      !this.starting &&
      !this.saving &&
      !this.listing &&
      !this.backendMenu &&
      !this.sync?.running &&
      this.account?.status().state !== 'signing-in'
    )
  }

  async restoreHostAccount(): Promise<void> {
    if (this.enabled() && !this.account && (await this.ensureLoadedAccount())) return
    this.publishHostAccount()
  }

  private snapshot(status?: AccountStatus) {
    return {
      revision: ++this.revision,
      cloud: this.ctx.cloud(),
      hideAccount: this.runtime?.settings.snapshot().privacy?.hideAccount === true,
      account: this.saving
        ? { state: 'saving' }
        : status
          ? display(status, this.enabled())
          : { state: 'unavailable' },
      problem:
        this.problem === 'refresh' && status?.state !== 'signed-in' ? undefined : this.problem,
      agents: this.agents,
    }
  }

  private push(status: AccountStatus): void {
    if (!this.shutdown.signal.aborted) this.ctx.emit(0, this.snapshot(status))
  }

  private async status() {
    const [account] = await Promise.all([this.ensureLoadedAccount(), this.list()])
    return this.snapshot(account?.status())
  }

  private reload(account: Account) {
    account.stop()
    this.account = undefined
    this.loading = undefined
    this.syncRelayAccountChange()
    this.reconcileSyncLifecycle(true)
    return this.status()
  }

  private async signOut(account: Account) {
    if (!this.ctx.cloud()) this.problem = 'revoke'
    this.syncRelayAccountChange()
    this.reconcileSyncLifecycle(true)
    await account.signOut()
    this.syncRelayAccountChange()
    this.reconcileSyncLifecycle()
    // A failed removal must not leave the UI claiming a durable sign-out.
    if (this.problem === 'storage') return this.reload(account)
    return this.snapshot(account.status())
  }

  private async ensureLoadedAccount(): Promise<Account | undefined> {
    if (this.shutdown.signal.aborted) return undefined
    if (this.account) return this.account
    return (this.loading ??= this.load().catch(() => {
      this.loading = undefined
      return undefined
    }))
  }

  private async loadSyncDeviceId(): Promise<string> {
    if (this.shutdown.signal.aborted) throw new PreviewError('operation_restricted')
    const profile = this.ctx.profile
    if (!isAbsolute(profile)) throw new PreviewError('operation_restricted')
    const device = accountDeviceIdFile(profile)
    await checkStore(device)
    if (process.platform !== 'win32') await privateFolder(dirname(device))
    if (this.shutdown.signal.aborted) throw new PreviewError('operation_restricted')
    return loadAccountDeviceId(profile)
  }

  private async withSyncAccessToken<T>(
    accountId: string,
    expectedEpoch: number,
    signal: AbortSignal,
    call: (token: string) => Promise<T>,
    refused: (error: unknown) => boolean,
  ): Promise<T> {
    const isStillValid = (): boolean =>
      !signal.aborted &&
      this.enabled() &&
      this.syncEpoch === expectedEpoch &&
      this.syncAccountId() === accountId
    if (!isStillValid()) throw new NotSignedIn()
    const account = this.account ?? (await this.ensureLoadedAccount())
    if (!isStillValid() || !account || account.status().state !== 'signed-in') {
      throw new NotSignedIn()
    }
    const file = accountFile(this.ctx.profile)
    await checkStore(file)
    if (!isStillValid() || this.account !== account) {
      throw new NotSignedIn()
    }
    return account.withAccessToken(call, refused)
  }

  async resumeSync(): Promise<void> {
    if (
      !this.runtime ||
      (!this.syncRelay && !this.runtime.autoSync) ||
      this.shutdown.signal.aborted
    )
      return
    try {
      const folder = await lstat(join(this.ctx.profile, 'sync')).catch((error: unknown) => {
        if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') return null
        throw error
      })
      if (!folder) return
      if (!folder.isDirectory() || folder.isSymbolicLink())
        throw new PreviewError('operation_restricted')
      // A guest can opt in to a private destination while Kettu Cloud is
      // off. Only resume a saved grant in that destination's own scope.
      if (this.enabled()) await this.ensureLoadedAccount()
      this.reconcileSyncLifecycle()
      const epoch = this.syncEpoch
      await this.loadBackend()
      if (!this.storageEnabled() || !this.storageAccountId()) return
      const sync = await this.ensureSync()
      this.checkSyncDestination(epoch)
      await sync.resume?.()
      if (this.runtime.autoSync && !this.shutdown.signal.aborted && this.syncEpoch === epoch) {
        sync.startAutomatic?.(this.runtime.autoSync)
      }
    } catch {
      if (!this.shutdown.signal.aborted) syncLog.warn('Unable to resume preference sync')
    }
  }

  private createSyncDeps(): LiveConfigSyncDeps {
    const runtime = this.runtime
    if (!runtime || !isAbsolute(this.ctx.profile)) {
      throw new PreviewError('operation_restricted')
    }
    return {
      profile: this.ctx.profile,
      cloud: () => this.storageEnabled(),
      accountId: () => this.storageAccountId(),
      deviceId: () => this.loadSyncDeviceId(),
      ...(runtime.hostId ? { hostId: () => runtime.hostId!() } : {}),
      hostName: () =>
        runtime.settings.snapshot().appearance?.thisComputerName?.trim() || hostname(),
      relay: this.syncRelay,
      initialRelayPush: () => this.backends?.relayPush === true,
      ...(runtime.autoSync ? { autoSync: runtime.autoSync } : {}),
      warn: (message: string) => syncLog.warn(message),
      workspace:
        runtime.configSync && runtime.profile === this.ctx.profile
          ? createWorkspaceSync({ ...runtime, profile: this.ctx.profile }, syncNetwork, syncSecrets)
          : undefined,
      publish: (snapshot) => {
        if (this.storageEnabled() && this.storageAccountId())
          this.ctx.emit(0, projectWireSyncSnapshot(snapshot))
      },
      settings: {
        snapshot: () => runtime.settings.snapshot(),
        applyExternalPatch: async (rawPatch: unknown, options?: { fromSync?: boolean }) => {
          if (this.shutdown.signal.aborted) throw new PreviewError('operation_restricted')
          return runtime.settings.applyExternalPatch(rawPatch, options)
        },
      },
      ready: () => runtime.agentsReady(),
      backend: (deviceId: string, accountId: string, signal: AbortSignal) => {
        const expectedEpoch = this.syncEpoch
        const combinedSignal = AbortSignal.any([
          this.shutdown.signal,
          this.syncAbort.signal,
          signal,
        ])
        if (this.backends && !this.backends.isOfficial) {
          return this.backends.create(deviceId, accountId, combinedSignal)
        }
        return createOfficialSyncBackend({
          deviceId,
          accountId,
          signal: combinedSignal,
          isActive: () =>
            !combinedSignal.aborted &&
            this.enabled() &&
            this.syncEpoch === expectedEpoch &&
            this.syncAccountId() === accountId,
          withAccessToken: (call, refused) =>
            this.withSyncAccessToken(accountId, expectedEpoch, combinedSignal, call, refused),
          request: (url, init) => this.request(url, init),
        })
      },
      copyRecoveryCode: (code: string, signal: AbortSignal) => {
        const combinedSignal = AbortSignal.any([
          this.shutdown.signal,
          this.syncAbort.signal,
          signal,
        ])
        return this.copyRecoveryCode(code, combinedSignal)
      },
    }
  }

  private ensureSync(): Promise<DesktopSyncHandle> {
    if (this.shutdown.signal.aborted || !this.runtime) {
      throw new PreviewError('operation_restricted')
    }
    if (this.sync) return Promise.resolve(this.sync)
    if (this.syncLoading) return this.syncLoading
    const epochAtStart = this.syncEpoch
    const deps = this.createSyncDeps()
    const loading: Promise<DesktopSyncHandle> = this.createSync(deps)
      .then(async (instance) => {
        if (this.shutdown.signal.aborted) {
          await instance.close().catch(() => undefined)
          throw new PreviewError('operation_restricted')
        }
        const handle: DesktopSyncHandle = instance
        const pending = this.pendingSyncResume
        this.pendingSyncResume = undefined
        if (pending) {
          try {
            handle.restoreDesktopState?.(pending)
          } catch {
            // Isolate desktop resume errors from sync initialization.
          }
        }
        this.sync = handle
        if (this.syncEpoch !== epochAtStart) {
          try {
            handle.invalidate()
          } catch {
            // Isolate sync invalidation errors from initialization.
          }
        }
        return handle
      })
      .finally(() => {
        if (this.syncLoading === loading) this.syncLoading = undefined
      })
    this.syncLoading = loading
    return loading
  }

  /** Starts background automatic config sync once a sync instance is active. */
  async startAutomaticSync(
    environment?: AutoSyncEnvironment & { folders?: readonly string[] },
  ): Promise<void> {
    if (this.shutdown.signal.aborted || !this.runtime) return
    const env = environment ?? this.runtime.autoSync
    if (!env) return
    const sync = await this.ensureSync()
    if (!this.shutdown.signal.aborted) {
      sync.startAutomatic?.(env)
    }
  }

  /** Signals that a synced local setting or workspace item changed. */
  notifyLocalSyncChange(): void {
    if (this.shutdown.signal.aborted) return
    this.sync?.localChanged?.()
  }

  /** Signals system wake/resume so automatic sync pulls remote changes. */
  resumeAutomaticSync(): void {
    if (this.shutdown.signal.aborted) return
    this.avatars.resetRetryState()
    this.sync?.resumed?.()
  }

  /** Flushes pending automatic sync uploads before shutdown, bounded by `timeoutMs`. */
  async flushAutomaticSync(timeoutMs?: number): Promise<void> {
    await this.sync?.flushAutomatic?.(timeoutMs)
  }

  private async handleTakeoverBot(request: TakeoverBotRequest): Promise<WireTakeoverBotResult> {
    if (
      this.shutdown.signal.aborted ||
      !this.runtime ||
      !this.runtime.configSync ||
      this.runtime.profile !== this.ctx.profile
    ) {
      throw new PreviewError('operation_restricted')
    }
    if (this.enabled()) await this.ensureLoadedAccount()
    this.reconcileSyncLifecycle()
    const epoch = this.syncEpoch
    if (this.backendMenu === 'changing') throw new PreviewError('session_busy')
    await this.loadBackend()
    const sync = await this.ensureSync()
    if (this.shutdown.signal.aborted) {
      throw new PreviewError('operation_restricted')
    }
    this.checkSyncDestination(epoch)
    if (!sync.takeoverBot) throw new PreviewError('operation_restricted')
    try {
      const result = await sync.takeoverBot(request)
      this.checkSyncDestination(epoch)
      return projectWireTakeoverBotResult(result)
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  private async handleSync(data: unknown, compare?: CompareRequest): Promise<unknown> {
    if (this.shutdown.signal.aborted || !this.runtime) {
      throw new PreviewError('operation_restricted')
    }
    if (this.enabled()) await this.ensureLoadedAccount()
    this.reconcileSyncLifecycle()
    const epoch = this.syncEpoch
    if (this.backendMenu === 'changing') throw new PreviewError('session_busy')
    await this.loadBackend()
    const sync = await this.ensureSync()
    if (this.shutdown.signal.aborted) {
      throw new PreviewError('operation_restricted')
    }
    this.checkSyncDestination(epoch)
    try {
      if (compare) {
        if (!sync.compare) throw new PreviewError('operation_restricted')
        const raw = await sync.compare(compare)
        this.checkSyncDestination(epoch)
        return projectComparison(raw, compare)
      }
      const result = await sync.handle(data)
      return projectWireSyncSnapshot(result)
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  // Selection and sync initialization both await local I/O. Neither may
  // finish an operation against a destination chosen during that wait.
  private checkSyncDestination(epoch: number): void {
    if (this.syncEpoch !== epoch) throw new PreviewError('conflict')
    if (this.backendMenu === 'changing') throw new PreviewError('session_busy')
  }

  private list(): Promise<void> {
    this.dirty = true
    return (this.listing ??= (async () => {
      do {
        this.dirty = false
        try {
          const agents = await new LiveAgents(this.ctx.port).list()
          this.agents = agents.map(({ id, name, state }) => ({ id, name, state }))
        } catch {
          this.agents = null
        }
      } while (this.dirty && !this.shutdown.signal.aborted)
    })().finally(() => {
      this.listing = undefined
    }))
  }

  receive(event: HostEvent): void {
    if (this.shutdown.signal.aborted || !this.account) return
    if (event.type !== 'agent.status' && event.type !== 'agent.removed') return
    if (this.listing) {
      this.dirty = true
      return
    }
    const previous = this.agents
    void this.list().then(() => {
      if (this.account && !isDeepStrictEqual(previous, this.agents))
        this.push(this.account.status())
    })
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    const selection = backendRequest(data)
    if (selection !== undefined) {
      if (!this.backends || !this.runtime || this.shutdown.signal.aborted)
        throw new PreviewError('operation_restricted')
      if (this.enabled()) await this.ensureLoadedAccount()
      this.reconcileSyncLifecycle()
      const owner = this.backendOwner()
      if (owner === undefined) throw new PreviewError('operation_restricted')
      if (this.backendMenu || (selection && this.sync?.running))
        throw new PreviewError('session_busy')
      this.backendMenu = selection ? 'changing' : 'listing'
      try {
        await this.runtime.agentsReady()
        if (this.backendOwner() !== owner) throw new PreviewError('conflict')
        if (selection && this.sync?.running) throw new PreviewError('session_busy')
        return await this.backends.menu(owner, selection, () => {
          this.abortSyncOperations()
          this.sync?.invalidate()
        })
      } finally {
        this.backendMenu = undefined
      }
    }
    const takeover = parseTakeoverBotRequest(data)
    if (takeover) return this.handleTakeoverBot(takeover)
    const compare = comparisonRequest(data)
    if (compare) return this.handleSync(data, compare)
    const syncAction = validateSyncWireRequest(data)
    if (syncAction !== null) {
      return this.handleSync(data)
    }
    const action = actionOf(data)
    if (this.shutdown.signal.aborted) throw new PreviewError('operation_restricted')
    // The first sidebar paint only needs the profile. agents.list waits for CLI discovery.
    if (action === 'profile') return this.snapshot((await this.ensureLoadedAccount())?.status())
    if (action === 'status') return this.status()
    if (action === 'cancel') {
      if (this.starting?.action === 'sign-in') this.starting.cancelled = true
      if (this.busy === 'sign-in') this.cancelled = true
      const account = this.account ?? (await this.ensureLoadedAccount())
      if (this.shutdown.signal.aborted || !account) throw new PreviewError('operation_restricted')
      if (this.saving) return this.snapshot(account.status())
      if (account.status().state === 'signing-in') {
        // An outstanding exchange can still fail after cancellation. Retire
        // this instance so its late callback cannot end a subsequent login.
        return this.reload(account)
      }
      return this.snapshot(account.status())
    }
    if (this.busy || this.starting) throw new PreviewError('session_busy')
    if (action !== 'sign-out' && !this.enabled()) throw new PreviewError('operation_restricted')
    let account = this.account
    if (!account) {
      // Cold Rust may have served profile/status before waking Node on a mutation.
      const start = { action, cancelled: false }
      this.starting = start
      try {
        account = await this.ensureLoadedAccount()
      } finally {
        if (this.starting === start) this.starting = undefined
      }
      if (this.shutdown.signal.aborted || !account) throw new PreviewError('operation_restricted')
      if (start.cancelled) return this.snapshot(account.status())
      if (this.busy) throw new PreviewError('session_busy')
    }
    const status = account.status()
    if (
      (action !== 'sign-out' && !this.enabled()) ||
      (action === 'sign-in' || action === 'devices'
        ? status.state !== 'signed-out'
        : status.state !== 'signed-in') ||
      (action === 'devices' && (status.state !== 'signed-out' || !status.devicesUrl)) ||
      (action === 'points' && (status.state !== 'signed-in' || status.points === null))
    )
      throw new PreviewError('operation_restricted')
    this.busy = action
    this.problem = undefined
    try {
      const file = accountFile(this.ctx.profile)
      await checkStore(file)
      if (action === 'sign-in') {
        const device = accountDeviceIdFile(this.ctx.profile)
        await checkStore(device)
        if (process.platform !== 'win32') await privateFolder(dirname(file))
        if (!this.cancelled && this.enabled()) await account.signIn()
      } else if (action === 'sign-out') {
        return await this.signOut(account)
      } else if (action === 'refresh') {
        await Promise.all([account.check(), this.list()])
      } else if (action === 'devices' && status.state === 'signed-out' && status.devicesUrl) {
        await this.openBrowser(status.devicesUrl)
      } else if (status.state === 'signed-in') {
        await this.openBrowser(action === 'points' ? status.pointsUrl : status.manageUrl)
      }
      return this.snapshot(account.status())
    } catch {
      throw new PreviewError('request_failed')
    } finally {
      this.busy = undefined
      this.cancelled = false
    }
  }

  cloudEnabled(): boolean {
    return this.enabled()
  }

  isClosed(): boolean {
    return this.shutdown.signal.aborted
  }

  catalogEnabled(): boolean {
    return !this.isClosed() && (this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud())
  }

  marketFetch(url: string, init: RequestInit, anonymous = false): Promise<Response> {
    if (anonymous) {
      if (!this.catalogEnabled() || !isPublicMarketplaceRequest(url, init, [ACCOUNT_URL])) {
        throw new PreviewError('operation_restricted')
      }
      init = {
        ...init,
        credentials: 'omit',
        referrerPolicy: 'no-referrer',
        cache: 'no-store',
      }
    } else if (!this.enabled()) {
      throw new PreviewError('operation_restricted')
    }
    return this.request(url, init, hostFetch)
  }

  async withAccessToken<T>(
    call: (token: string) => Promise<T>,
    refused: (error: unknown) => boolean,
  ): Promise<T> {
    if (!this.enabled()) throw new NotSignedIn()
    const account =
      this.account ??
      (await (this.loading ??= this.load().catch(() => {
        this.loading = undefined
        return undefined
      })))
    if (!this.enabled() || !account || account.status().state !== 'signed-in') {
      throw new NotSignedIn()
    }
    const file = accountFile(this.ctx.profile)
    await checkStore(file)
    if (!this.enabled() || this.account !== account) {
      throw new NotSignedIn()
    }
    return account.withAccessToken(call, refused)
  }

  /** Host-only internal Bot account context access. Never exposed as an account wire action. */
  async botAccountToken(): Promise<{ signedIn: boolean; accessToken: string | null }> {
    const canRead = (): boolean =>
      !this.shutdown.signal.aborted && this.enabled() && !this.saving && this.busy !== 'sign-out'
    if (!canRead()) return { signedIn: false, accessToken: null }
    const account = await this.ensureLoadedAccount()
    if (
      !canRead() ||
      !account ||
      this.account !== account ||
      account.status().state !== 'signed-in'
    ) {
      return { signedIn: false, accessToken: null }
    }
    try {
      await checkStore(accountFile(this.ctx.profile))
    } catch {
      return { signedIn: false, accessToken: null }
    }
    if (!canRead() || this.account !== account || account.status().state !== 'signed-in') {
      return { signedIn: false, accessToken: null }
    }
    const current = await account.currentToken().catch(() => null)
    if (!canRead() || this.account !== account || account.status().state !== 'signed-in') {
      return { signedIn: false, accessToken: null }
    }
    const accessToken =
      typeof current?.token === 'string' && current.token.length > 0 ? current.token : null
    return { signedIn: true, accessToken }
  }

  /** Bound to the sign-in that was current when the user prepared a report. */
  async reportAccess(): Promise<ReportAccess | null> {
    if (!this.enabled() || !(await this.ensureLoadedAccount())) return null
    const owner = this.syncAccountId()
    if (!owner || !this.enabled()) return null
    const signal = this.syncAbort.signal
    const valid = () => !signal.aborted && this.enabled() && owner === this.syncAccountId()
    const api = new AccountApi(ACCOUNT_URL, (url, init) => {
      if (!valid() || url !== ACCOUNT_URL + '/api/v1/reports' || init.method !== 'POST') {
        throw new NotSignedIn()
      }
      return this.request(url, {
        ...init,
        redirect: 'error',
        signal: init.signal ? AbortSignal.any([signal, init.signal]) : signal,
      })
    })
    return async (upload) => {
      if (!valid()) return { ok: false, reason: 'signed_out' }
      try {
        const id = await this.withAccessToken(
          (token) => api.submitReport(token, upload),
          (error) =>
            valid() && error instanceof AccountServiceError && error.code === 'unauthorized',
        )
        return valid() ? { ok: true, id } : { ok: false, reason: 'signed_out' }
      } catch (error) {
        return {
          ok: false,
          reason: valid() && !(error instanceof NotSignedIn) ? submitFailure(error) : 'signed_out',
        }
      }
    }
  }

  /** Bound to the current signed-in Kettu account for Beta verification status & votes. */
  betaAccess(): DesktopBetaVerificationAccess {
    const isSignedIn = (): boolean => this.enabled() && this.syncAccountId() !== null
    const ensureSignedIn = async (): Promise<boolean> => {
      if (!this.enabled()) return false
      if (!(await this.ensureLoadedAccount())) return false
      return this.enabled() && this.syncAccountId() !== null
    }
    const callApi = async <T>(
      expectedMethod: 'GET' | 'POST',
      expectedUrl: string,
      run: (api: AccountApi, token: string) => Promise<T>,
    ): Promise<T> => {
      if (!this.enabled() || !(await this.ensureLoadedAccount())) {
        throw new NotSignedIn()
      }
      const owner = this.syncAccountId()
      if (!owner || !this.enabled()) {
        throw new NotSignedIn()
      }
      const epoch = this.syncEpoch
      const signal = this.syncAbort.signal
      const valid = (): boolean =>
        !signal.aborted &&
        this.enabled() &&
        this.syncEpoch === epoch &&
        owner === this.syncAccountId()
      const api = new AccountApi(ACCOUNT_URL, (url, init) => {
        if (!valid() || url !== expectedUrl || init.method !== expectedMethod) {
          throw new NotSignedIn()
        }
        return this.request(url, {
          ...init,
          redirect: 'error',
          signal: init.signal ? AbortSignal.any([signal, init.signal]) : signal,
        })
      })
      const result = await this.withAccessToken(
        async (token) => {
          if (!valid()) throw new NotSignedIn()
          return run(api, token)
        },
        (error) =>
          valid() &&
          error instanceof AccountServiceError &&
          (error.status === 401 || error.code === 'unauthorized' || error.code === 'invalid_token'),
      )
      if (!valid()) throw new NotSignedIn()
      return result
    }
    return {
      isSignedIn,
      ensureSignedIn,
      fetchStatus: (ver: string): Promise<BetaVerificationStatus> => {
        const expectedUrl = `${ACCOUNT_URL}/api/v1/beta/status?version=${encodeURIComponent(ver)}`
        return callApi('GET', expectedUrl, (api, token) => api.betaStatus(token, ver))
      },
      submitVote: (input: BetaVoteInput): Promise<BetaVerificationStatus> => {
        const expectedUrl = `${ACCOUNT_URL}/api/v1/beta/vote`
        return callApi('POST', expectedUrl, (api, token) => api.betaVote(token, input))
      },
    }
  }

  /** Host-only dependency for Sharing. This object is never an account wire response. */
  async sharingAccess(): Promise<KettuAccess> {
    if (this.enabled() && !(await this.ensureLoadedAccount())) {
      throw new PreviewError('request_failed')
    }
    const account = () =>
      this.enabled() && this.syncAccountId() ? (this.account?.signedIn() ?? null) : null
    const withToken = async <T>(call: (token: string) => Promise<T>): Promise<T> => {
      const owner = account()?.id
      if (!owner) throw new NotSignedIn()
      const epoch = this.syncEpoch
      const checkOwner = () => {
        if (this.syncEpoch !== epoch || owner !== account()?.id) throw new NotSignedIn()
      }
      return this.withAccessToken(
        async (token) => {
          checkOwner()
          const result = await call(token)
          checkOwner()
          return result
        },
        (error) => {
          checkOwner()
          return error instanceof KettuUnauthorized
        },
      )
    }
    return { base: ACCOUNT_URL, account, withToken }
  }

  private relayAvailable(): boolean {
    return this.enabled() && !this.saving && this.busy !== 'sign-out'
  }

  async redeemPairingCode(code: string, signal: AbortSignal) {
    if (!this.enabled() || signal.aborted) throw new PreviewError('operation_restricted')
    const redeemed = await redeemShortPairingCode({
      code,
      signal,
      base: ACCOUNT_URL,
      fetch: (url, init) => {
        if (!this.enabled() || signal.aborted) throw new PreviewError('operation_restricted')
        return this.request(url, { ...init, redirect: 'error' })
      },
    })
    if (!this.enabled() || signal.aborted) throw new PreviewError('operation_restricted')
    return redeemed
  }

  async issuePairingCode(
    link: string,
    expiresAt: number,
    signal: AbortSignal,
  ): Promise<ShortPairingCode | null> {
    if (!this.enabled()) throw new PreviewError('operation_restricted')
    // A direct-only host may not have opened the account page or requested
    // a relay grant yet. Load the local account before choosing the request.
    const account = await this.ensureLoadedAccount()
    if (signal.aborted || !this.enabled()) throw new PreviewError('operation_restricted')
    if (!account) throw new PreviewError('request_failed')
    const issue = (token?: string) =>
      createShortPairingCode({
        link,
        expiresAt,
        signal,
        base: ACCOUNT_URL,
        token,
        fetch: (url, init) => {
          if (signal.aborted || !this.enabled()) throw new PreviewError('operation_restricted')
          return this.request(url, { ...init, redirect: 'error' })
        },
      })
    return this.relayAccountId() ? this.withAccessToken(issue, () => false) : issue()
  }

  revokePairingCode(code: string): Promise<void> {
    if (!this.enabled()) return Promise.resolve()
    return revokeShortPairingCode({
      code,
      base: ACCOUNT_URL,
      fetch: (url, init) => this.request(url, { ...init, redirect: 'error' }),
    })
  }

  relayAccountId(): string | null {
    if (!this.relayAvailable() || !this.account) return null
    if (this.account.status().state !== 'signed-in') return null
    const id = this.account.signedIn()?.id.trim()
    return id ? id : null
  }

  onRelayAccountChange(listener: () => void): () => void {
    if (this.shutdown.signal.aborted) return () => {}
    this.relayListeners.add(listener)
    return () => {
      this.relayListeners.delete(listener)
    }
  }

  async relayGrant(): Promise<{
    account: string
    token: string
    expiresAt: number
    groups: RelayGroup[]
  }> {
    if (!this.relayAvailable()) {
      throw new PreviewError('operation_restricted')
    }
    const account = await this.ensureLoadedAccount()
    if (!this.relayAvailable()) {
      throw new PreviewError('operation_restricted')
    }
    if (!account) {
      if (!isAbsolute(this.ctx.profile)) throw new PreviewError('operation_restricted')
      await checkStore(accountFile(this.ctx.profile))
      throw new PreviewError('request_failed')
    }
    const accountId = this.relayAccountId()
    if (!accountId || this.account !== account) {
      throw new PreviewError('auth_required')
    }
    const file = accountFile(this.ctx.profile)
    await checkStore(file)
    if (!this.relayAvailable()) {
      throw new PreviewError('operation_restricted')
    }
    if (this.account !== account || this.relayAccountId() !== accountId) {
      throw new PreviewError('auth_required')
    }
    try {
      const result = await account.relayToken()
      if (!this.relayAvailable()) {
        throw new PreviewError('operation_restricted')
      }
      if (this.account !== account || this.relayAccountId() !== accountId) {
        throw new PreviewError('auth_required')
      }
      if (
        typeof result.token !== 'string' ||
        result.token.length === 0 ||
        result.token.length > MAX_RELAY_GRANT_TOKEN_CHARS ||
        hasUnsafeRelayTokenChar(result.token) ||
        !Number.isSafeInteger(result.expiresAt) ||
        result.expiresAt <= Date.now()
      ) {
        throw new PreviewError('request_failed')
      }
      return {
        account: accountId,
        token: result.token,
        expiresAt: result.expiresAt,
        // Free accounts use the community pool. Only an explicit entitlement enables premium.
        groups: parseAccountRelayGroups(result.relayGroups) ??
          relayTokenGroups(result.token) ??
          account.knownRelayGroups() ?? ['community'],
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      if (!this.relayAvailable()) {
        throw new PreviewError('operation_restricted')
      }
      if (error instanceof NotSignedIn || account.status().state !== 'signed-in') {
        throw new PreviewError('auth_required')
      }
      if (error instanceof AccountServiceError) {
        if (
          error.status === 401 ||
          error.code === 'unauthorized' ||
          error.code === 'invalid_token' ||
          error.code === 'invalid_grant' ||
          error.code === 'account_disabled'
        ) {
          throw new PreviewError('auth_required')
        }
        if (error.status === 404 || error.status === 501) {
          throw new PreviewError('unsupported_op')
        }
        if (error.status === 403) {
          throw new PreviewError('operation_restricted')
        }
      }
      throw new PreviewError('request_failed')
    }
  }

  async close(): Promise<void> {
    this.shutdown.abort()
    this.avatars.resetRetryState()
    this.unsubCloudChange?.()
    this.unsubPrivacyChange?.()
    this.backends?.close()
    this.abortSyncOperations()
    this.lastRelayAccountId = null
    this.emitRelayAccountChange()
    this.relayListeners.clear()
    const pendingSync = this.syncLoading
    const activeSync = this.sync
    this.sync = undefined
    this.syncLoading = undefined
    this.pendingSyncResume = undefined
    try {
      const syncInstance = activeSync ?? (await pendingSync?.catch(() => undefined))
      if (syncInstance) {
        await syncInstance.close().catch(() => undefined)
      }
    } finally {
      if (this.saving) await this.saving.promise
      this.account?.stop()
      await this.listing
    }
  }
}
