// Only the Node host owns the account, the loopback listener and the refresh token.
import { execFile } from 'node:child_process'
import { lstat } from 'node:fs/promises'
import { hostname } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { isDeepStrictEqual, promisify } from 'node:util'
import type { AccountStatus } from '@shared/account'
import type { HostEvent } from '@shared/agent-host'
import { parseAccountRelayGroups, relayTokenGroups, type RelayGroup } from '@shared/remote/relay'
import {
  createShortPairingCode,
  revokeShortPairingCode,
  type ShortPairingCode,
} from '@shared/remote/short-pairing'
import { version } from '../../../package.json'
import { privateFolder } from '../../../src/daemon/key'
import { Account, NotSignedIn } from '../../../src/host-services/account'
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
import { nodeSystemReleaseForRun } from '../../../src/host-services/system-name'
import { LiveAgents, type LiveAgent } from './live-agents'
import {
  copyRecoveryCodeToClipboard,
  createOfficialSyncBackend,
  projectWireSyncSnapshot,
  validateSyncWireRequest,
  type LiveConfigSyncDeps,
  type LiveConfigSyncHandle,
} from './live-account-sync'
import { liveIdentityCipher } from './live-identity-cipher'
import type { DesktopRuntime, ServiceContext } from './live-services'
import { PreviewError } from './protocol'

export type AccountRuntime = Pick<DesktopRuntime, 'settings' | 'agentsReady'>

type Action = 'status' | 'refresh' | 'sign-in' | 'cancel' | 'sign-out' | 'manage'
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
      case 'status':
      case 'refresh':
      case 'sign-in':
      case 'cancel':
      case 'sign-out':
      case 'manage':
        return action
    }
  }
  throw new PreviewError('invalid_request')
}

function display(status: AccountStatus) {
  switch (status.state) {
    case 'signing-in':
      return { state: status.state }
    case 'signed-out':
      return { state: status.state, reason: status.reason, failure: status.failure }
    case 'signed-in':
      return {
        state: status.state,
        name: status.account.name,
        email: status.account.email,
        subscription: status.subscription,
        plan: status.plan?.name,
        devices: status.usage?.devices,
        maxDevices: status.plan?.maxDevices,
        storageBytes: status.usage?.storageBytes,
        maxStorageBytes: status.plan?.storageBytes,
        points: status.points,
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

async function checkStore(file: string): Promise<void> {
  await checkPath(dirname(file), true)
  await checkPath(file)
  await checkPath(file + '.tmp')
}

export class AccountService {
  private account?: Account
  private loading?: Promise<Account | undefined>
  private readonly shutdown = new AbortController()
  private busy?: Action
  private cancelled = false
  private saving?: PromiseWithResolvers<void>
  private problem?: Problem
  private agents: Agent[] | null = null
  private listing?: Promise<void>
  private dirty = false
  private revision = 0
  private readonly relayListeners = new Set<() => void>()
  private lastRelayAccountId: string | null | undefined = undefined
  private sync?: LiveConfigSyncHandle
  private syncLoading?: Promise<LiveConfigSyncHandle>
  private syncEpoch = 0
  private syncAbort = new AbortController()
  private lastSyncAccountId: string | null | undefined = undefined
  private lastSyncCloud: boolean | undefined = undefined
  private readonly unsubCloudDisable?: () => void

  constructor(
    private readonly ctx: ServiceContext,
    private readonly runtime?: AccountRuntime,
  ) {
    this.unsubCloudDisable = this.runtime?.settings.onCloudDisable?.(() => {
      this.reconcileSyncLifecycle(true)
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
    this.abortSyncOperations()
    try {
      this.sync?.invalidate()
    } catch {
      // Isolate sync invalidation errors from account lifecycle.
    }
  }

  private reconcileSyncLifecycle(force = false): void {
    const currentAccountId = this.syncAccountId()
    const currentCloud = this.enabled()
    if (this.lastSyncAccountId === undefined && this.lastSyncCloud === undefined) {
      this.lastSyncAccountId = currentAccountId
      this.lastSyncCloud = currentCloud
      if (force) this.invalidateSync()
      return
    }
    const accountChanged = currentAccountId !== this.lastSyncAccountId
    const cloudDisabled = this.lastSyncCloud === true && !currentCloud
    this.lastSyncAccountId = currentAccountId
    this.lastSyncCloud = currentCloud
    if (force || accountChanged || cloudDisabled) {
      this.invalidateSync()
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

  protected request(url: string, init: RequestInit): Promise<Response> {
    const signal = this.shutdown.signal
    return fetch(url, {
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
      api: new AccountApi(ACCOUNT_URL, (url, init) => {
        if (!this.enabled()) throw new PreviewError('operation_restricted')
        return this.request(url, init)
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
      cloud: () => this.enabled() && !this.cancelled,
      openBrowser: (url) => this.openBrowser(url),
      bringToFront: () => {},
      avatar: async () => null,
      failureText: () =>
        this.ctx.locale() === 'zh-CN'
          ? '登录失败，请返回 Kettu 重试。'
          : 'Sign-in failed. Return to Kettu and try again.',
      changed: (status) => {
        if (this.account !== account) return
        if (status.state !== 'signing-in') {
          this.saving?.resolve()
          this.saving = undefined
        }
        this.push(status)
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
    this.syncRelayAccountChange()
    this.reconcileSyncLifecycle()
    return account
  }

  private snapshot(status?: AccountStatus) {
    return {
      revision: ++this.revision,
      cloud: this.ctx.cloud(),
      account: this.saving
        ? { state: 'saving' }
        : status
          ? display(status)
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
    const [account] = await Promise.all([
      (this.loading ??= this.load().catch(() => {
        this.loading = undefined
        return undefined
      })),
      this.list(),
    ])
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

  private createSyncDeps(): LiveConfigSyncDeps {
    const runtime = this.runtime
    if (!runtime || !isAbsolute(this.ctx.profile)) {
      throw new PreviewError('operation_restricted')
    }
    return {
      profile: this.ctx.profile,
      cloud: () => this.enabled(),
      accountId: () => this.syncAccountId(),
      deviceId: () => this.loadSyncDeviceId(),
      settings: {
        snapshot: () => runtime.settings.snapshot(),
        applyExternalPatch: async (rawPatch: unknown) => {
          if (this.shutdown.signal.aborted) throw new PreviewError('operation_restricted')
          return runtime.settings.applyExternalPatch(rawPatch)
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

  private ensureSync(): Promise<LiveConfigSyncHandle> {
    if (this.shutdown.signal.aborted || !this.runtime) {
      throw new PreviewError('operation_restricted')
    }
    if (this.sync) return Promise.resolve(this.sync)
    if (this.syncLoading) return this.syncLoading
    const epochAtStart = this.syncEpoch
    const deps = this.createSyncDeps()
    const loading = this.createSync(deps)
      .then(async (instance) => {
        if (this.shutdown.signal.aborted) {
          await instance.close().catch(() => undefined)
          throw new PreviewError('operation_restricted')
        }
        this.sync = instance
        if (this.syncEpoch !== epochAtStart) {
          try {
            instance.invalidate()
          } catch {
            // Isolate sync invalidation errors from initialization.
          }
        }
        return instance
      })
      .finally(() => {
        if (this.syncLoading === loading) this.syncLoading = undefined
      })
    this.syncLoading = loading
    return loading
  }

  private async handleSync(data: unknown): Promise<unknown> {
    if (this.shutdown.signal.aborted || !this.runtime) {
      throw new PreviewError('operation_restricted')
    }
    await this.ensureLoadedAccount()
    this.reconcileSyncLifecycle()
    const sync = await this.ensureSync()
    if (this.shutdown.signal.aborted) {
      throw new PreviewError('operation_restricted')
    }
    try {
      const result = await sync.handle(data)
      return projectWireSyncSnapshot(result)
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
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
    const syncAction = validateSyncWireRequest(data)
    if (syncAction !== null) {
      return this.handleSync(data)
    }
    const action = actionOf(data)
    if (this.shutdown.signal.aborted) throw new PreviewError('operation_restricted')
    if (action === 'status') return this.status()
    const account = this.account
    if (!account) throw new PreviewError('operation_restricted')
    if (action === 'cancel') {
      if (this.saving) return this.snapshot(account.status())
      if (this.busy === 'sign-in') this.cancelled = true
      if (account.status().state === 'signing-in') {
        // An outstanding exchange can still fail after cancellation. Retire
        // this instance so its late callback cannot end a subsequent login.
        return this.reload(account)
      }
      return this.snapshot(account.status())
    }
    if (this.busy) throw new PreviewError('session_busy')
    const status = account.status()
    if (
      (action !== 'sign-out' && !this.enabled()) ||
      (action === 'sign-in' ? status.state !== 'signed-out' : status.state !== 'signed-in')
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
      } else if (status.state === 'signed-in') {
        await this.openBrowser(status.manageUrl)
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

  marketFetch(url: string, init: RequestInit): Promise<Response> {
    if (!this.enabled()) throw new PreviewError('operation_restricted')
    return this.request(url, init)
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

  private relayAvailable(): boolean {
    return this.enabled() && !this.saving && this.busy !== 'sign-out'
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
    this.unsubCloudDisable?.()
    this.abortSyncOperations()
    this.lastRelayAccountId = null
    this.emitRelayAccountChange()
    this.relayListeners.clear()
    const pendingSync = this.syncLoading
    const activeSync = this.sync
    this.sync = undefined
    this.syncLoading = undefined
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
