// Artifact publishing is a local desktop capability. The renderer never receives a
// Cloudflare token, account identifier, access code, request header or raw network error.
import { createHash, randomUUID } from 'node:crypto'
import { lstat } from 'node:fs/promises'
import { isAbsolute, join } from 'node:path'
import { guardKettuFetch } from '@shared/kettu-hosts'
import { CLOUDFLARE_TOKEN, type SharingStatus } from '@shared/sharing'
import type { HostEvent } from '@shared/agent-host'
import { Sharing, type SharingDeps, type SharingHost } from '../../../src/host-services/sharing'
import { pageUrl, parseSharingFile } from '../../../src/host-services/sharing/store'
import { readJsonFile } from '../../../src/host-services/json-file'
import { checkStore, type AccountService } from './live-account'
import { copyRecoveryCodeToClipboard } from './live-account-sync'
import { liveIdentityCipher } from './live-identity-cipher'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

type Input = Record<string, unknown>
type Account = Pick<AccountService, 'sharingAccess' | 'onRelayAccountChange'>
type Page = SharingStatus['published'][number]

function only(data: Input, keys: string[]) {
  if (Object.keys(data).some((key) => key !== 'action' && !keys.includes(key)))
    throw new PreviewError('unexpected_field')
}

function digest(value: string): string {
  return createHash('sha256').update(value).digest('hex')
}

function address(page: Page): string {
  const value = pageUrl(page.url)
  if (!value) throw new PreviewError('operation_restricted')
  const url = new URL(value)
  if (url.username || url.password || url.search || url.hash)
    throw new PreviewError('operation_restricted')
  return url.href
}

function subdomain(raw: string | null): string | null {
  return raw && /^[a-z0-9][a-z0-9-]{0,62}$/i.test(raw) ? raw : null
}

function pageKey(page: Page): string {
  // Never accept a renderer-provided URL, account id or artifact path.
  return digest(
    JSON.stringify([
      page.id,
      page.publishedAt,
      page.target,
      page.url,
      page.version,
      page.otherAccount,
    ]),
  )
}

export function sharingSnapshot(status: SharingStatus) {
  return {
    signedIn: !!status.kettu.account,
    storage: status.kettu.storage && {
      used: status.kettu.storage.used,
      limit: status.kettu.storage.limit,
    },
    enabled: status.auto.enabled,
    notice: status.auto.notice,
    blockedFull: status.auto.blocked.filter((entry) => entry.reason === 'storage_full').length,
    blockedLarge: status.auto.blocked.filter((entry) => entry.reason === 'page_too_large').length,
    cloudflare: status.cloudflare
      ? {
          subdomain: subdomain(status.cloudflare.subdomain),
          plainText: status.cloudflare.plainText,
        }
      : null,
    published: status.published.map((page) => ({
      key: pageKey(page),
      artifactDigest: digest(page.id),
      url: address(page),
      target: page.target,
      version: page.version,
      publishedAt: page.publishedAt,
      otherAccount: page.otherAccount,
    })),
  }
}

interface SharingOptions {
  now?: SharingDeps['now']
  host: SharingHost
  account: () => Account
  fetch?: SharingDeps['fetch']
  cipher?: typeof liveIdentityCipher
  copy?: (text: string, signal: AbortSignal) => Promise<void>
}

export class LiveArtifactSharing {
  private service?: Sharing
  private loading?: Promise<Sharing>
  private detach?: () => void
  private choices?: { items: string[]; fingerprint: string; expires: number }
  private identity?: () => string | null
  private consent?: { owner: string; approval: string; expires: number }
  private readonly shutdown = new AbortController()
  private tokenQueue = Promise.resolve()
  private readonly file: string
  constructor(
    private ctx: ServiceContext,
    private options: SharingOptions,
  ) {
    this.file = join(ctx.profile, 'published-artifacts.json')
  }
  private now() {
    return this.options.now?.() ?? Date.now()
  }
  private check() {
    if (this.shutdown.signal.aborted || !isAbsolute(this.ctx.profile))
      throw new PreviewError('operation_restricted')
  }
  // Repainting the same notice must not invalidate its open dialog. A different
  // account or a new notice always needs its own, single-use response.
  private project(status: SharingStatus) {
    const snapshot = sharingSnapshot(status)
    const owner = this.identity?.()
    if (
      !owner ||
      !this.ctx.cloud() ||
      !snapshot.notice ||
      !snapshot.enabled ||
      !snapshot.signedIn
    ) {
      this.consent = undefined
      return snapshot
    }
    if (this.consent?.owner !== owner || this.consent.expires <= this.now()) {
      this.consent = { owner, approval: randomUUID(), expires: this.now() + 5 * 60_000 }
    }
    return { ...snapshot, approval: this.consent.approval }
  }
  private async open() {
    this.check()
    await checkStore(this.file)
    const account = this.options.account()
    const access = await account.sharingAccess()
    const base = new URL(access.base)
    const cipher = this.options.cipher ?? liveIdentityCipher
    this.check()
    this.identity = () => access.account()?.id ?? null
    const service = await Sharing.load({
      userDataPath: this.ctx.profile,
      now: () => this.now(),
      contentDir: join(this.ctx.profile, 'artifacts', 'content'),
      host: this.options.host,
      locale: () => this.ctx.locale(),
      kettu: { ...access, account: () => (this.shutdown.signal.aborted ? null : access.account()) },
      cipher: {
        encrypt: async (text) => (await cipher.encrypt(text)).toString('base64'),
        decrypt: async (data) => (await cipher.decrypt(Buffer.from(data, 'base64'))).result,
      },
      encryptionAvailable: async () => (await cipher.available()) && !cipher.plainText(),
      plainText: () => false,
      fetch: guardKettuFetch(
        async (url, init) => {
          this.check()
          const target = new URL(url)
          if (
            target.username ||
            target.password ||
            (target.origin !== base.origin && target.origin !== 'https://api.cloudflare.com')
          )
            throw new PreviewError('operation_restricted')
          const signals = [this.shutdown.signal, AbortSignal.timeout(30_000)]
          if (init.signal) signals.push(init.signal)
          return (this.options.fetch ?? fetch)(url, {
            ...init,
            redirect: 'error',
            signal: AbortSignal.any(signals),
          })
        },
        () => this.ctx.cloud(),
        [access.base],
      ),
      changed: (status) => {
        if (!this.shutdown.signal.aborted)
          this.ctx.emit(0, { event: 'artifactSharing', status: this.project(status) })
      },
    })
    this.check()
    this.detach = account.onRelayAccountChange(() => {
      if (this.consent?.owner !== this.identity?.()) this.consent = undefined
      service.kettuChanged()
    })
    this.service = service
    return service
  }
  private async load() {
    this.check()
    this.loading ??= this.open().catch((error) => {
      this.loading = undefined
      throw error
    })
    return this.loading
  }
  async resume() {
    // An untouched profile has no publishing preferences. Avoid loading the
    // account, opening a store or making network requests on that path.
    try {
      await lstat(this.file)
      const service = await this.load()
      if (service.status().auto.enabled) service.artifactsChanged()
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT' && !this.shutdown.signal.aborted)
        this.ctx.emit(0, { event: 'artifactSharingFailed' })
    }
  }
  receive(event: HostEvent) {
    if (event.type === 'artifacts.changed' || event.type === 'artifacts.version')
      this.service?.artifactsChanged()
  }
  async close() {
    this.shutdown.abort()
    await this.tokenQueue
    this.detach?.()
    this.choices = undefined
    this.consent = undefined
    this.identity = undefined
    if (this.service) await this.service.flush()
  }

  private serial<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.tokenQueue.then(operation)
    this.tokenQueue = result.then(
      () => undefined,
      () => undefined,
    )
    return result
  }

  // Internal capability for the encrypted sync adapter, never an IPC action.
  syncCloudflare(assertAlive: () => void, token?: string | null): Promise<string | null> {
    return this.serial(async () => {
      this.check()
      assertAlive()
      await checkStore(this.file)
      const cipher = this.options.cipher ?? liveIdentityCipher
      if (!(await cipher.available()) || cipher.plainText())
        throw new PreviewError('operation_restricted')
      if (this.service) await this.service.flush()
      const read = await readJsonFile(this.file)
      const stored = read.kind === 'ok' ? parseSharingFile(read.value) : null
      if ((read.kind !== 'missing' && !stored) || stored?.account?.plainText)
        throw new PreviewError('request_failed')
      if (!this.service && !stored?.account && token == null) return null
      const service = await this.load()
      const current = await service.cloudflareToken()
      if ((current !== null) !== !!stored?.account) throw new PreviewError('conflict')
      this.check()
      assertAlive()
      if (token === undefined || token === current) return current
      if (token === null) service.remove()
      else {
        // Never silently pick the first account of a multi-account token.
        const result = await service.connect(token, stored?.account?.accountId ?? null, () => {
          this.check()
          assertAlive()
        })
        if ('accounts' in result) throw new PreviewError('conflict')
        if ('failed' in result) throw new PreviewError('request_failed')
      }
      this.choices = undefined
      await service.flush()
      assertAlive()
      const next = await readJsonFile(this.file)
      const saved = next.kind === 'ok' ? parseSharingFile(next.value) : null
      if (
        !saved ||
        saved.account?.plainText ||
        (token === null ? !!saved.account : !saved.account) ||
        (await service.cloudflareToken()) !== token
      )
        throw new PreviewError('request_failed')
      return token
    })
  }

  handle(data: Input) {
    return data.action === 'connectCloudflare' || data.action === 'removeCloudflare'
      ? this.serial(() => this.handleRequest(data))
      : this.handleRequest(data)
  }

  private async handleRequest(data: Input) {
    this.check()
    const service = await this.load()
    await checkStore(this.file)
    this.check()
    service.kettuChanged()
    const snapshot = () => this.project(service.status())
    switch (data.action) {
      case 'artifactSharing': {
        only(data, [])
        if (this.ctx.cloud() && service.status().kettu.account) await service.refresh()
        return { status: snapshot() }
      }
      case 'setArtifactAuto': {
        only(data, ['value', 'confirmed', 'approval'])
        if (typeof data.value !== 'boolean') throw new PreviewError('invalid_request')
        if (!this.ctx.cloud()) throw new PreviewError('operation_restricted')
        const state = service.status()
        if (
          data.confirmed !== undefined ||
          data.approval !== undefined ||
          (state.auto.notice && data.value)
        ) {
          const prior = this.consent
          if (
            !prior ||
            !state.auto.enabled ||
            !state.auto.notice ||
            prior.owner !== this.identity?.() ||
            prior.expires <= this.now() ||
            data.confirmed !== data.value ||
            data.approval !== prior.approval
          )
            throw new PreviewError('operation_restricted')
        }
        this.consent = undefined
        const result = service.setAuto(data.value)
        if ('failed' in result) return { failed: result.failed }
        break
      }
      case 'connectCloudflare': {
        only(data, ['token', 'index'])
        const token = typeof data.token === 'string' ? data.token.trim() : ''
        if (!CLOUDFLARE_TOKEN.test(token)) return { failed: 'invalid_token' }
        let id: string | null = null
        if (data.index !== undefined) {
          const pending = this.choices
          const index = data.index
          if (
            typeof index !== 'number' ||
            !Number.isSafeInteger(index) ||
            !pending ||
            pending.expires <= this.now() ||
            pending.fingerprint !== digest(token) ||
            !pending.items[index]
          ) {
            throw new PreviewError('conflict')
          }
          id = pending.items[index]!
        }
        this.choices = undefined
        const result = await service.connect(token, id)
        if ('failed' in result) return { failed: result.failed }
        if ('accounts' in result) {
          const accounts = result.accounts.slice(0, 100)
          this.choices = {
            items: accounts.map((a) => a.id),
            fingerprint: digest(token),
            expires: this.now() + 120_000,
          }
          return {
            choices: accounts.map((account, index) => ({
              index,
              name: account.name.includes(token)
                ? 'Cloudflare'
                : account.name.replace(/\p{Cc}/gu, ' ').slice(0, 90),
              subdomain: subdomain(account.subdomain),
            })),
          }
        }
        break
      }
      case 'removeCloudflare': {
        only(data, ['confirmed', 'subdomain'])
        const account = service.status().cloudflare
        if (data.confirmed !== true || !account || data.subdomain !== account.subdomain)
          throw new PreviewError('conflict')
        this.choices = undefined
        service.remove()
        break
      }
      case 'copyPublished':
      case 'unpublishArtifact': {
        only(data, data.action === 'copyPublished' ? ['key'] : ['key', 'confirmed'])
        const page = service.status().published.find((item) => pageKey(item) === data.key)
        if (!page) throw new PreviewError('conflict')
        if (data.action === 'copyPublished') {
          const link = address(page)
          const text = page.code ? link + ' Access code: ' + page.code : link
          await (this.options.copy ?? copyRecoveryCodeToClipboard)(text, this.shutdown.signal)
          return { copied: true }
        }
        if (
          data.confirmed !== true ||
          page.otherAccount ||
          (page.target === 'kettu' && !this.ctx.cloud())
        )
          throw new PreviewError('operation_restricted')
        const result = await service.unpublish(page.id)
        if ('failed' in result) return { failed: result.failed }
        break
      }
      default:
        throw new PreviewError('invalid_request')
    }
    await service.flush()
    return { status: snapshot() }
  }
}

const publishingActions = new Set([
  'artifactSharing',
  'setArtifactAuto',
  'connectCloudflare',
  'removeCloudflare',
  'copyPublished',
  'unpublishArtifact',
])
export function isArtifactSharingAction(action: unknown): boolean {
  return typeof action === 'string' && publishingActions.has(action)
}
