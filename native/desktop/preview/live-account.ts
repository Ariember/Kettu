// Only the Node host owns the account, the loopback listener and the refresh token.
import { execFile } from 'node:child_process'
import { lstat } from 'node:fs/promises'
import { hostname } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { isDeepStrictEqual, promisify } from 'node:util'
import type { AccountStatus } from '@shared/account'
import type { HostEvent } from '@shared/agent-host'
import { version } from '../../../package.json'
import { NO_SYSTEM_ENCRYPTION, privateFolder } from '../../../src/daemon/key'
import { Account } from '../../../src/host-services/account'
import { ACCOUNT_URL, AccountApi, clientInfo } from '../../../src/host-services/account/service'
import {
  accountDeviceIdFile,
  accountFile,
  loadAccountDeviceId,
  peekAccount,
} from '../../../src/host-services/account/store'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { nodeSystemReleaseForRun } from '../../../src/host-services/system-name'
import { LiveAgents, type LiveAgent } from './live-agents'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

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

// Windows has no POSIX 0600. Use current-user DPAPI, with the input on a private
// pipe, never in the command line or environment. Never fall back to clear text.
function dpapi(method: 'Protect' | 'Unprotect', input: Buffer): Promise<Buffer> {
  const script = [
    "$ErrorActionPreference = 'Stop'",
    'Add-Type -AssemblyName System.Security',
    '$bytes = [Convert]::FromBase64String([Console]::In.ReadToEnd())',
    `$result = [System.Security.Cryptography.ProtectedData]::${method}($bytes, $null, 'CurrentUser')`,
    '[Console]::Out.Write([Convert]::ToBase64String($result))',
  ].join('; ')
  return new Promise((resolve, reject) => {
    const failed = () => reject(new PreviewError('request_failed'))
    const child = execFile(
      join(system32, 'WindowsPowerShell', 'v1.0', 'powershell.exe'),
      ['-NoProfile', '-NonInteractive', '-Command', script],
      { windowsHide: true, timeout: 15_000, maxBuffer: 32_768 },
      (error, output) => {
        if (error || !output) return failed()
        resolve(Buffer.from(output, 'base64'))
      },
    )
    child.stdin!.on('error', failed).end(input.toString('base64'))
  })
}

const cipher: IdentityCipher =
  process.platform === 'win32'
    ? {
        available: async () => true,
        plainText: () => false,
        encrypt: (value) => dpapi('Protect', Buffer.from(value)),
        decrypt: async (value) => ({
          result: (await dpapi('Unprotect', value)).toString(),
          shouldReEncrypt: false,
        }),
      }
    : NO_SYSTEM_ENCRYPTION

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

  constructor(private readonly ctx: ServiceContext) {}

  private enabled(): boolean {
    return !this.shutdown.signal.aborted && this.ctx.cloud()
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
        ...cipher,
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
          return cipher.available()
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
    return this.status()
  }

  private async signOut(account: Account) {
    if (!this.ctx.cloud()) this.problem = 'revoke'
    await account.signOut()
    // A failed removal must not leave the UI claiming a durable sign-out.
    if (this.problem === 'storage') return this.reload(account)
    return this.snapshot(account.status())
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

  async close(): Promise<void> {
    this.shutdown.abort()
    if (this.saving) await this.saving.promise
    this.account?.stop()
    await this.listing
  }
}
