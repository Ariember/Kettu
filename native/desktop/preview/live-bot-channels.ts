// The local main window may manage Bot webhooks. Webhook IDs, full URLs,
// secrets and test errors stay on the host.
import { isBotPrivate, type BotChannelProject, type BotView } from '@shared/bots'
import type { ServiceContext } from './live-services'
import { liveIdentityCipher } from './live-identity-cipher'
import { copyRecoveryCodeToClipboard } from './live-account-sync'
import {
  BotWebhookController,
  WEBHOOK_OPERATIONS,
  type ProjectedWebhooks,
  type WebhookCopyKind,
  type WebhookOperation,
  type WireWebhookOpenTarget,
} from './live-bot-webhooks'
import { PreviewError, toSafeErrorCode } from './protocol'

type Operation = 'list' | WebhookOperation

const CONFIRMED_OPERATIONS = new Set<Operation>(['webhookRotate', 'webhookRemove'])
const MAX_AGE_MS = 30 * 60_000

type Options = {
  now?: () => number
  protected?: () => Promise<boolean>
  copy?: (text: string, signal: AbortSignal) => Promise<void>
}

interface LoadedState {
  bot: BotView
  projects: BotChannelProject[]
  webhooks: ProjectedWebhooks
}

function check(value: unknown): asserts value {
  if (!value) throw new PreviewError('invalid_request')
}

function allowed(value: unknown): asserts value {
  if (!value) throw new PreviewError('operation_restricted')
}

function safeLabel(value: unknown, fallback: string, limit = 80): string {
  if (typeof value !== 'string') return fallback
  const clean = value
    .replace(/[\p{Cc}\ud800-\udfff]+/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  return clean ? clean.slice(0, limit) : fallback
}

function at(value: unknown, length: number): number {
  check(typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 && value < length)
  return value
}

function projectKey(project: BotChannelProject): string {
  return `${project.hostId ?? ''}\n${project.path}`
}

function collectProjects(bot: BotView): BotChannelProject[] {
  const out: BotChannelProject[] = []
  const seen = new Set<string>()
  const add = (
    project: { hostId: string | null; path: string; name?: string } | undefined | null,
  ) => {
    if (!project || typeof project.path !== 'string' || !project.path) return
    const key = projectKey({ hostId: project.hostId, path: project.path, name: '' })
    if (seen.has(key)) return
    seen.add(key)
    const fallbackName = project.path.split(/[\\/]/).filter(Boolean).pop() ?? project.path
    out.push({
      hostId: project.hostId ?? null,
      path: project.path,
      name: safeLabel(project.name || fallbackName, 'Project', 120),
    })
  }
  for (const grant of Array.isArray(bot.grants) ? bot.grants : []) {
    if (grant && grant.kind === 'project') {
      add({ hostId: grant.hostId, path: grant.path, name: grant.name })
    }
  }
  for (const binding of Object.values(bot.channels ?? {})) {
    if (binding?.project) add(binding.project)
  }
  for (const hook of Array.isArray(bot.webhooks) ? bot.webhooks : []) {
    if (hook?.project) add(hook.project)
  }
  return out.slice(0, 64)
}

export class BotChannelSettings {
  private readonly abort = new AbortController()
  private readonly webhooks: BotWebhookController
  private review?: {
    botId: string
    revision: number
    webhookSignatures: string[]
    projects: BotChannelProject[]
    expires: number
  }
  private revision = 0
  private writeQueue: Promise<void> = Promise.resolve()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly known: (botId: string) => boolean,
    private readonly options: Options = {},
  ) {
    this.webhooks = new BotWebhookController(
      ctx,
      () => this.now(),
      this.options.copy ?? copyRecoveryCodeToClipboard,
    )
  }

  private now() {
    return this.options.now?.() ?? Date.now()
  }

  close() {
    this.review = undefined
    this.webhooks.clearBot()
    this.abort.abort()
  }

  cancelPairing(data: Record<string, unknown>) {
    if (Object.keys(data).some((key) => !['action', 'botId', 'revision'].includes(key)))
      throw new PreviewError('unexpected_field')
    check(
      typeof data.botId === 'string' &&
        typeof data.revision === 'number' &&
        Number.isSafeInteger(data.revision),
    )
    const reviewed = this.review?.botId === data.botId && this.review?.revision === data.revision
    if (reviewed) this.review = undefined
    return { cancelled: Boolean(reviewed) }
  }

  private assertCurrent(botId: string) {
    allowed(!this.abort.signal.aborted && this.known(botId))
  }

  private async load(botId: string): Promise<LoadedState> {
    this.assertCurrent(botId)
    const bot = await this.ctx.port.request('bots.get', { botId })
    this.assertCurrent(botId)
    check(bot.id === botId)
    await this.webhooks.primeRequests(bot)
    this.assertCurrent(botId)
    const projects = collectProjects(bot)
    return {
      bot,
      projects,
      webhooks: this.webhooks.project(bot, projects),
    }
  }

  private validateRequest(data: Record<string, unknown>) {
    const op = data.operation as Operation
    check(op === 'list' || WEBHOOK_OPERATIONS.has(op as WebhookOperation))
    const needsIndex = op !== 'list' && op !== 'webhookCreate' && op !== 'webhookDismissSecret'
    const keys = [
      'action',
      'operation',
      'botId',
      ...(op === 'list' ? [] : ['revision']),
      ...(needsIndex ? ['index'] : []),
      ...(CONFIRMED_OPERATIONS.has(op) ? ['confirmed'] : []),
      ...(op === 'webhookOpenSession' ? ['item'] : []),
      ...(op === 'webhookCreate' ? ['webhook'] : []),
      ...(op === 'webhookUpdate' ? ['changes'] : []),
      ...(op === 'webhookCopy' ? ['kind'] : []),
    ]
    if (Object.keys(data).some((k) => !keys.includes(k))) throw new PreviewError('unexpected_field')
    check(typeof data.botId === 'string' && data.botId.length > 0)
    return { op, botId: data.botId }
  }

  private runSerialized<T>(fn: () => Promise<T>): Promise<T> {
    const prev = this.writeQueue
    let release!: () => void
    this.writeQueue = new Promise<void>((resolve) => {
      release = resolve
    })
    return prev.then(fn).finally(release)
  }

  async handle(data: Record<string, unknown>) {
    try {
      const { op, botId } = this.validateRequest(data)
      this.assertCurrent(botId)
      if (op === 'list') {
        return await this.execute(op, botId, data)
      }
      return await this.runSerialized(() => this.execute(op, botId, data))
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async execute(op: Operation, botId: string, data: Record<string, unknown>) {
    this.assertCurrent(botId)
    if (this.review && this.review.botId !== botId) {
      this.webhooks.clearBot(this.review.botId)
    }
    const protectedStore = await (this.options.protected?.() ??
      (!liveIdentityCipher.plainText() && liveIdentityCipher.available()))
    let loaded = await this.load(botId)
    const extra: {
      createdWebhookIndex?: number
      copied?: WebhookCopyKind
      openTarget?: WireWebhookOpenTarget
    } = {}

    if (op !== 'list') {
      const prior = this.review
      allowed(
        prior &&
          data.revision === prior.revision &&
          prior.expires > this.now() &&
          prior.botId === botId,
      )
      if (CONFIRMED_OPERATIONS.has(op)) {
        allowed(data.confirmed === true)
      }
      const res = await this.changeWebhook(botId, loaded, prior, op, data)
      if (res.copied) extra.copied = res.copied
      if (res.openTarget) extra.openTarget = res.openTarget
      this.review = undefined
      if (op !== 'webhookCopy' && op !== 'webhookOpenSession') {
        loaded = await this.load(botId)
      }
    }

    this.assertCurrent(botId)
    const revision = ++this.revision
    this.review = {
      botId,
      revision,
      webhookSignatures: loaded.webhooks.rows.map((row) => row.signature),
      projects: loaded.projects,
      expires: this.now() + MAX_AGE_MS,
    }
    if (op === 'webhookCreate' && loaded.webhooks.snapshot.madeSecret) {
      extra.createdWebhookIndex = loaded.webhooks.snapshot.madeSecret.webhookIndex
    }
    return {
      botId,
      revision,
      protectedStore,
      privateBot: isBotPrivate(loaded.bot),
      projects: loaded.projects.map((p) => ({ name: p.name, remote: p.hostId !== null })),
      channels: [],
      webhooks: loaded.webhooks.snapshot,
      ...extra,
    }
  }

  private async changeWebhook(
    botId: string,
    loaded: LoadedState,
    prior: NonNullable<BotChannelSettings['review']>,
    op: WebhookOperation,
    data: Record<string, unknown>,
  ): Promise<{ copied?: WebhookCopyKind; openTarget?: WireWebhookOpenTarget }> {
    if (op === 'webhookDismissSecret') {
      this.webhooks.clearSecret(botId)
      return {}
    }
    if (op === 'webhookCreate') {
      await this.webhooks.create(botId, loaded.webhooks, prior.projects, data.webhook)
      return {}
    }
    const index = at(data.index, loaded.webhooks.rows.length)
    const row = loaded.webhooks.rows[index]!
    if (row.signature !== prior.webhookSignatures[index]) throw new PreviewError('conflict')
    switch (op) {
      case 'webhookUpdate':
        await this.webhooks.update(botId, row, prior.projects, data.changes)
        return {}
      case 'webhookRotate':
        await this.webhooks.rotate(botId, loaded.webhooks, row)
        return {}
      case 'webhookRemove':
        await this.webhooks.remove(botId, row)
        return {}
      case 'webhookConfirmGrant':
        await this.webhooks.confirmGrant(botId, row)
        return {}
      case 'webhookCalls':
        await this.webhooks.loadMoreCalls(botId, row, loaded.bot.webhookDeliveries)
        return {}
      case 'webhookOpenSession': {
        const openTarget = await this.webhooks.resolveDeliverySession(botId, row, data.item)
        return { openTarget }
      }
      case 'webhookCopy': {
        const copied = await this.webhooks.copyValue(
          botId,
          loaded.webhooks,
          row,
          data.kind,
          this.abort.signal,
        )
        return { copied }
      }
    }
  }
}
