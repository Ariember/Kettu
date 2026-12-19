// A separate native confirmation authorizes one exact checked theme. Staging
// is host-owned, discarded after preview, and rebuilt from the same immutable
// bytes on submit. Neither the path nor signed-in account crosses the UI pipe.
import { randomUUID } from 'node:crypto'
import { HANDLE, LISTING_NOTES_CHARS, MARKET_WAIT_MS, PUBLISH_LIMITS } from '@shared/market-publish'
import type { MarketPublishAsk } from '@shared/thread'
import type { ThemePackageContext } from './live-theme-package'
import { PreviewError } from './protocol'

export interface PublishSource {
  id: string
  slug: string
  zip: Buffer
  files: Array<{ path: string; size: number }>
}

function checked(ask: MarketPublishAsk, source: PublishSource, owner: string | null) {
  if (
    ask.action !== 'publish' ||
    ask.item.kind !== 'theme' ||
    !ask.version ||
    ask.runs.length ||
    ask.files.length !== source.files.length
  )
    return null
  const sizes = new Map(source.files.map(({ path, size }) => [path, size]))
  let bytes = 0
  for (const { path, size } of ask.files) {
    if (sizes.get(path) !== size) return null
    sizes.delete(path)
    bytes += size
  }
  if (sizes.size || bytes !== ask.bytes) return null
  return {
    name: ask.item.name,
    slug: ask.item.slug,
    description: ask.item.description,
    version: ask.version,
    previous: ask.previous,
    listingId: ask.listingId,
    visibility: ask.visibility,
    notes: ask.notes,
    owner,
    publisher: ask.publisher?.suggested ?? null,
    files: source.files,
    bytes,
  }
}

type Review = NonNullable<ReturnType<typeof checked>>
type Answer = { visibility?: 'public' | 'private'; handle?: string; notes?: string }
interface Pending {
  source: PublishSource
  account: string
  review: Review
  token: string
  expires: number
}

function answerFor(review: Review, data: Record<string, unknown>): Answer {
  const result: Answer = {}
  if (review.listingId === null) {
    if (data.notes !== undefined || (data.visibility !== 'public' && data.visibility !== 'private'))
      throw new PreviewError('invalid_request')
    result.visibility = data.visibility
  } else {
    if (
      data.visibility !== undefined ||
      typeof data.notes !== 'string' ||
      data.notes.length > LISTING_NOTES_CHARS
    )
      throw new PreviewError('invalid_request')
    result.notes = data.notes
  }
  if (review.publisher !== null) {
    if (typeof data.handle !== 'string' || !HANDLE.test(data.handle.trim()))
      throw new PreviewError('invalid_request')
    result.handle = data.handle.trim()
  } else if (data.handle !== undefined) throw new PreviewError('unexpected_field')
  return result
}

export class ThemePublication {
  private pending?: Pending

  clear() {
    this.pending = undefined
  }

  matches(id: string, token: unknown): boolean {
    return this.pending?.source.id === id && this.pending.token === token
  }

  async review(host: ThemePackageContext, source: PublishSource) {
    this.clear()
    if (
      source.files.length > PUBLISH_LIMITS.files ||
      source.files.reduce((n, item) => n + item.size, 0) > PUBLISH_LIMITS.bytes
    )
      return { issue: 'too-large' }
    return this.check(host, source)
  }

  async publish(host: ThemePackageContext, id: string, data: Record<string, unknown>) {
    const pending = this.pending
    if (
      !pending ||
      pending.source.id !== id ||
      data.review !== pending.token ||
      pending.expires <= Date.now()
    )
      throw new PreviewError('conflict')
    const answer = answerFor(pending.review, data)
    this.clear()
    return this.check(host, pending.source, { pending, answer })
  }

  private async check(
    host: ThemePackageContext,
    source: PublishSource,
    commit?: { pending: Pending; answer: Answer },
  ) {
    let staged: string | undefined
    let submitting = false
    try {
      const { account, mine } = await host.port.request('market.published', undefined)
      if (!account) return { issue: 'signed-out' }
      if (!mine) return { issue: 'market-check' }
      if (commit && commit.pending.account !== account.email) return { issue: 'market-changed' }
      const plan = await host.port.request('market.checkZipPublish', {
        fileName: source.slug + '.zip',
        dataBase64: source.zip.toString('base64'),
      })
      staged = plan.stagedPath
      if (!staged || plan.problems.length || !plan.ask) return { issue: 'market-check' }
      const review = checked(plan.ask, source, mine.publisher?.handle ?? null)
      if (!review || !host.cloud()) return { issue: 'market-changed' }
      if (!commit) {
        const token = randomUUID()
        this.pending = {
          source,
          account: account.email,
          review,
          token,
          expires: Date.now() + MARKET_WAIT_MS,
        }
        return { review: { ...review, token } }
      }
      if (JSON.stringify(commit.pending.review) !== JSON.stringify(review))
        return { issue: 'market-changed' }
      submitting = true
      const result = await host.port.request('market.publishFolder', {
        path: staged,
        ...commit.answer,
      })
      // The host consumes managed staging on success.
      staged = undefined
      return {
        published: {
          id: result.id,
          name: result.name,
          version: result.held ?? review.version,
          held: result.held !== undefined,
        },
      }
    } catch {
      return { issue: submitting ? 'market-publish' : 'market-check' }
    } finally {
      if (staged) await host.port.request('market.discardPublishStaging', { path: staged })
    }
  }
}
