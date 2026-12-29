// Keep workflow source URLs, paths, hashes and YAML on the host. Updating
// downloads the revised file but can never approve or start the workflow.
import { createHash, randomBytes } from 'node:crypto'
import { redactLogText } from '@shared/log/process-log'
import { LISTING_ID, VERSION } from '@shared/market-publish'
import {
  communityUpdateVersion,
  type MarketplaceUpdateSummaryInput,
} from '@shared/marketplace-updates'
import { LEGACY_OFFICIAL, workflowText, type WireWorkflowEntry } from '@shared/workflow'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

const digest = (text: string) => createHash('sha256').update(text).digest('hex')

function fingerprint(item: WireWorkflowEntry) {
  return digest(
    JSON.stringify([
      item.id,
      item.source,
      item.origin,
      item.hash,
      item.enabled !== false,
      item.approval,
      item.addedAt,
    ]),
  )
}

interface Target {
  id: string
  fingerprint: string
  next: string | null
  github: boolean
  expires: number
}

function validGithubUrl(value: string): boolean {
  try {
    const url = new URL(value)
    return (
      url.protocol === 'https:' &&
      ['github.com', 'raw.githubusercontent.com'].includes(url.hostname) &&
      !url.port &&
      !url.username &&
      !url.password &&
      !url.search &&
      !url.hash
    )
  } catch {
    return false
  }
}

export class InstalledWorkflows {
  private rows = new Map<string, Target>()
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly now = () => performance.now(),
  ) {}

  close() {
    this.closed = true
    this.rows.clear()
  }

  inventory(input: MarketplaceUpdateSummaryInput) {
    if (this.closed) throw new PreviewError('operation_restricted')
    this.rows = new Map()
    return (input.workflows ?? [])
      .filter((item) => /^[a-z0-9][a-z0-9-]{0,63}$/.test(item.id))
      .map((item) => {
        const name = item.workflow
          ? workflowText(item.workflow, input.locale ?? 'en').name
          : item.name
        const title = redactLogText(name)
          .replace(/[\p{Cc}\p{Cf}]/gu, ' ')
          .trim()
          .slice(0, 128)
        const origin = item.origin
        const listing = origin?.kind === 'community' && VERSION.test(origin.version) ? origin : null
        const update =
          listing && this.ctx.cloud()
            ? communityUpdateVersion(input.standings?.[listing.listingId], listing.version)
            : null
        const next = update && VERSION.test(update) ? update : null
        const github = origin?.kind === 'github' && validGithubUrl(origin.url)
        const editable = item.source !== LEGACY_OFFICIAL && /^[0-9a-f]{64}$/.test(item.hash)
        const key = editable ? 'workflow_' + randomBytes(16).toString('hex') : null
        if (key) {
          this.rows.set(key, {
            id: item.id,
            fingerprint: fingerprint(item),
            next,
            github,
            expires: this.now() + 5 * 60_000,
          })
        }
        return {
          id: item.id,
          // Match catalog cards without exposing the source listing in settings snapshots.
          listingKey:
            listing && LISTING_ID.test(listing.listingId) ? digest(listing.listingId) : null,
          key,
          title: title || item.id,
          on: item.enabled !== false,
          review:
            !item.workflow ||
            item.approval === 'changed' ||
            item.approval === 'pending' ||
            item.problems.length > 0,
          github,
          version: listing?.version ?? null,
          update: next,
        }
      })
  }

  async handle(data: Record<string, unknown>) {
    if (this.closed || typeof data.key !== 'string') throw new PreviewError('operation_restricted')
    const row = this.rows.get(data.key)
    if (!row || row.expires <= this.now()) throw new PreviewError('conflict')
    const update = data.operation === 'workflowUpdate'
    if (update) {
      if (data.confirmed !== true || (!row.github && (!row.next || !this.ctx.cloud())))
        throw new PreviewError('operation_restricted')
    } else if (data.operation !== 'workflowEnable' || typeof data.enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const rows = this.rows
    rows.delete(data.key)
    const { port } = this.ctx
    const current = (await port.request('workflows.list', undefined)).find((w) => w.id === row.id)
    if (
      this.closed ||
      this.rows !== rows ||
      this.now() >= row.expires ||
      !current ||
      fingerprint(current) !== row.fingerprint
    ) {
      throw new PreviewError('conflict')
    }
    const workflowId = current.id
    if (!update) {
      const enabled = data.enabled === true
      if ((current.enabled !== false) === enabled) throw new PreviewError('conflict')
      const result = await port.request('workflows.setEnabled', { workflowId, enabled })
      if (result.id !== workflowId || (result.enabled !== false) !== enabled)
        throw new PreviewError('request_failed')
      return { changed: true }
    }

    let entry: WireWorkflowEntry
    const { origin, hash } = current
    if (row.github && origin?.kind === 'github') {
      const result = await port.request('workflows.update', {
        workflowId,
        reviewed: { hash, sourceHash: digest(origin.url) },
      })
      entry = result.entry
      if (entry.id !== workflowId) throw new PreviewError('request_failed')
      if (!result.changed) return { changed: false, workflow: 'current' }
    } else if (row.next && origin?.kind === 'community' && this.ctx.cloud()) {
      entry = await port.request('market.addCommunityWorkflow', {
        id: origin.listingId,
        reviewed: { workflowId, hash, fromVersion: origin.version, toVersion: row.next },
      })
      if (
        entry.id !== workflowId ||
        entry.origin?.kind !== 'community' ||
        entry.origin.listingId !== origin.listingId ||
        entry.origin.version !== row.next
      )
        throw new PreviewError('request_failed')
    } else {
      throw new PreviewError('operation_restricted')
    }
    const ready = entry.approval === 'approved' && !!entry.workflow && !entry.problems.length
    return { changed: true, workflow: ready ? 'updated' : 'review' }
  }
}
