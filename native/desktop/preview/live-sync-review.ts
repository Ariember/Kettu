// No raw values, identifiers, commands, file names, credentials or device names
// cross this wire. Indices are scoped to a single reviewed account revision.
import { isBotHandle } from '@shared/bots'
import type {
  ConfigSyncDomain,
  PendingExecutableApproval,
  SyncConflictCopy,
} from '@shared/config-sync'
import { inspectExecutableCandidate } from '../../../src/host-services/sync/gate'
import { isScopeUnavailable } from '../../../src/host-services/sync/manager'
import {
  exportPortableWorkspace,
  type ExportedSyncItems,
  type LocalBotOwnerIdentity,
} from '../../../src/host-services/sync/provider'
import type {
  CollectionChangePlan,
  ConfigSyncManager,
  LocalSyncAdapter,
} from '../../../src/host-services/sync/manager'
import { computeSyncChecksum } from '../../../src/host-services/sync/merge'
import {
  optionalChoices,
  collections,
  collectionOf,
  isCollection,
  type Collection,
  type CollectionChoices,
} from './live-sync-domains'
import type { WorkspaceSync } from './live-sync-workspace'
import { compareReviewedDocuments, type CompareRequest } from './live-sync-comparison'
import { PreviewError } from './protocol'

const directions = ['receive', 'removeLocal', 'send', 'removeRemote'] as const
const risks = [
  'relay',
  'credential',
  'webhook',
  'forward',
  'inbox',
  'ssh',
  'alias',
  'executable',
] as const
const decisions = [
  'apply',
  'cancel',
  'approve',
  'reject',
  'local',
  'remote',
  'both',
  'takeover',
] as const
const OBJECT_LIMIT = 32
type Direction = (typeof directions)[number]
type Risk = (typeof risks)[number]
export type ReviewChoice = (typeof decisions)[number]
export interface ReviewRequest {
  choice: ReviewChoice
  index: number
  indices?: number[]
}
interface Change {
  collection: Collection
  operation: Direction
  count: number
  risks: Risk[]
}
interface DocumentSummary {
  localBytes: number
  remoteBytes: number
  localLines: number
  remoteLines: number
  localAt: number
  remoteAt: number
}
interface Item {
  documents?: DocumentSummary
  collection: Collection
  reference: string
  risks: Risk[]
}
export interface WorkspaceSummary {
  supported: Collection[]
  compareTicket?: string
  changes?: Change[]
  restoring?: true
  approvals?: Item[]
  conflicts?: Item[]
  deferred?: number
  remoteBots?: number
  botHandles?: string[]
}

function fail(): never {
  throw new PreviewError('request_failed')
}
function record(input: unknown): Record<string, unknown> {
  if (!input || typeof input !== 'object' || Array.isArray(input)) fail()
  return input as Record<string, unknown>
}

export function parseReviewRequest(data: Record<string, unknown>): ReviewRequest {
  const choice = decisions.find((d) => data.choice === d)
  const index = data.index
  if (Array.isArray(index)) {
    if (
      (choice !== 'approve' && choice !== 'reject') ||
      !index.length ||
      index.length > OBJECT_LIMIT
    ) {
      throw new PreviewError('invalid_request')
    }
    let previous = -1
    const indices: number[] = []
    for (const i of index) {
      if (typeof i !== 'number' || !Number.isInteger(i) || i <= previous || i >= OBJECT_LIMIT)
        throw new PreviewError('invalid_request')
      indices.push(i)
      previous = i
    }
    return { choice, index: indices[0]!, indices }
  }
  if (
    !choice ||
    typeof index !== 'number' ||
    !Number.isInteger(index) ||
    index < 0 ||
    index >= OBJECT_LIMIT ||
    ((choice === 'apply' || choice === 'cancel') && index !== 0)
  )
    throw new PreviewError('invalid_request')
  return { choice, index }
}

function projectRisks(raw: unknown): Risk[] {
  if (!Array.isArray(raw) || raw.length > risks.length || new Set(raw).size !== raw.length) fail()
  return raw.map((value) => risks.find((r) => r === value) ?? fail())
}

function projectItem(input: unknown): Item {
  const { collection, reference, risks, documents } = record(input)
  if (
    !isCollection(collection) ||
    typeof reference !== 'string' ||
    !/^[a-f0-9]{8}$/.test(reference)
  )
    fail()
  const item: Item = { collection, reference, risks: projectRisks(risks) }
  if (documents !== undefined) {
    if (collection !== 'commandsRoles' && collection !== 'workflows') fail()
    const fields = record(documents)
    const count = (name: string) => {
      const n = fields[name]
      if (typeof n !== 'number' || !Number.isSafeInteger(n) || n < 0) fail()
      return n
    }
    item.documents = {
      localBytes: count('localBytes'),
      remoteBytes: count('remoteBytes'),
      localLines: count('localLines'),
      remoteLines: count('remoteLines'),
      localAt: count('localAt'),
      remoteAt: count('remoteAt'),
    }
  }
  return item
}

export function projectWorkspace(raw: unknown): WorkspaceSummary {
  const value = record(raw)
  if (
    !Array.isArray(value.supported) ||
    value.supported.length > collections.length ||
    new Set(value.supported).size !== value.supported.length
  )
    fail()
  const supported = value.supported.map((key) => (isCollection(key) ? key : fail()))
  const out: WorkspaceSummary = { supported }
  if (value.changes !== undefined) {
    if (
      !Array.isArray(value.changes) ||
      !value.changes.length ||
      value.changes.length > collections.length * directions.length
    )
      fail()
    out.changes = value.changes.map((raw) => {
      const { collection, count, operation, risks } = record(raw)
      const mode = directions.find((m) => m === operation)
      if (
        !isCollection(collection) ||
        !supported.includes(collection) ||
        !mode ||
        typeof count !== 'number' ||
        !Number.isSafeInteger(count) ||
        count < 1
      )
        fail()
      return { collection, count, operation: mode, risks: projectRisks(risks) }
    })
  }
  if (value.restoring !== undefined) {
    if (value.restoring !== true || !out.changes) fail()
    out.restoring = true
  }
  for (const key of ['approvals', 'conflicts'] as const) {
    const list = value[key]
    if (list === undefined) continue
    if (!Array.isArray(list) || list.length > OBJECT_LIMIT || out.changes) fail()
    out[key] = list.map(projectItem)
    if (
      out[key].some(
        (item) => !supported.includes(item.collection) || (key === 'approvals' && item.documents),
      )
    )
      fail()
  }
  for (const key of ['deferred', 'remoteBots'] as const) {
    const count = value[key]
    if (count === undefined) continue
    if (typeof count !== 'number' || !Number.isSafeInteger(count) || count < 0) fail()
    out[key] = count
  }
  if (value.compareTicket !== undefined) {
    if (
      typeof value.compareTicket !== 'string' ||
      !/^[a-f0-9]{32}$/.test(value.compareTicket) ||
      !out.conflicts?.some((item) => item.documents)
    )
      fail()
    out.compareTicket = value.compareTicket
  }
  if (value.botHandles !== undefined) {
    if (
      !Array.isArray(value.botHandles) ||
      !supported.includes('botPersonas') ||
      !out.remoteBots ||
      value.botHandles.length > Math.min(out.remoteBots, OBJECT_LIMIT) ||
      !value.botHandles.every(isBotHandle)
    )
      fail()
    out.botHandles = value.botHandles
  }
  return out
}

interface StoredReview {
  id: string
  domain: ConfigSyncDomain
  itemId: string
  digest: string
  item: Item
}
function textComparison(
  entry: PendingExecutableApproval | SyncConflictCopy,
  local: unknown,
): { documents?: DocumentSummary } {
  if (
    (entry.domain !== 'workflows' && entry.domain !== 'commands-roles') ||
    !('remoteValue' in entry)
  )
    return {}
  const document = (value: unknown) =>
    value && typeof value === 'object' && 'content' in value && typeof value.content === 'string'
      ? value.content
      : null
  const left = document(local)
  const right = document(entry.remoteValue)
  if (left === null || right === null) return {}
  const lines = (text: string) =>
    text ? (text.match(/\n/g)?.length ?? 0) + (text.endsWith('\n') ? 0 : 1) : 0
  return {
    documents: {
      localBytes: Buffer.byteLength(left),
      remoteBytes: Buffer.byteLength(right),
      localLines: lines(left),
      remoteLines: lines(right),
      localAt: entry.localUpdatedAt,
      remoteAt: entry.remoteUpdatedAt,
    },
  }
}
function currentObjects(
  entries: Array<PendingExecutableApproval | SyncConflictCopy>,
  choices: CollectionChoices,
  workspace: WorkspaceSync,
  before: ExportedSyncItems,
): StoredReview[] {
  return entries
    .flatMap((entry, index) => {
      const collection = collectionOf(entry.domain, entry.itemId)
      if (
        !collection ||
        !choices[collection] ||
        entry.domain === 'settings' ||
        isScopeUnavailable(entry.domain, entry.itemId, new Set(before.unavailableScopes))
      )
        return []
      return [
        {
          id: entry.id,
          domain: entry.domain,
          itemId: entry.itemId,
          digest: computeSyncChecksum([entry, before[entry.domain][entry.itemId] ?? null]),
          item: {
            ...textComparison(entry, before[entry.domain][entry.itemId]),
            collection,
            reference:
              entry.domain === 'secrets'
                ? (index + 1).toString().padStart(8, '0')
                : computeSyncChecksum([entry.domain, entry.itemId]).slice(0, 8),
            risks: riskFlags(
              workspace,
              entry.domain,
              entry.itemId,
              'remoteValue' in entry ? entry.remoteValue : undefined,
            ),
          },
        },
      ]
    })
    .slice(0, OBJECT_LIMIT)
}

function riskFlags(
  workspace: WorkspaceSync,
  domain: ConfigSyncDomain,
  itemId: string,
  value?: unknown,
): Risk[] {
  if (domain === 'secrets') return ['credential']
  const requested = [...(workspace.describeHostChange?.(domain, itemId, value) ?? [])]
  if (inspectExecutableCandidate(domain, itemId, value, null)) requested.push('executable')
  return risks.filter((risk) => requested.includes(risk))
}

export class WorkspaceReview {
  readonly summary: WorkspaceSummary
  private approvals: StoredReview[] = []
  private bots: { id: string; digest: string }[] = []
  private conflicts: StoredReview[] = []
  private fingerprint?: string
  private accepted?: string
  constructor(
    private readonly choices: CollectionChoices,
    private readonly workspace: WorkspaceSync,
  ) {
    this.summary = { supported: [...workspace.supported] }
  }

  get pending(): boolean {
    return !!(this.fingerprint || this.approvals.length || this.conflicts.length)
  }

  review(plan: CollectionChangePlan, restoring = false): void {
    const rows = new Map<string, Change>()
    const compare: unknown[] = []
    const add = (
      operation: Direction,
      item: { domain: Exclude<ConfigSyncDomain, 'settings'>; itemId: string; value?: unknown },
    ) => {
      const { domain, itemId, value } = item
      const collection = collectionOf(domain, itemId)
      if (!collection || !this.choices[collection]) throw new PreviewError('operation_restricted')
      const key = collection + ':' + operation
      const row = rows.get(key) ?? { collection, operation, count: 0, risks: [] }
      row.count++
      row.risks = [...new Set([...row.risks, ...riskFlags(this.workspace, domain, itemId, value)])]
      rows.set(key, row)
      compare.push([domain, itemId, operation, value ?? null, plan.before[domain][itemId] ?? null])
    }
    for (const item of plan.incoming.upserts) add('receive', item)
    for (const item of plan.incoming.deletes) add('removeLocal', item)
    for (const item of plan.outgoing.upserts) add('send', item)
    for (const item of plan.outgoing.deletes) add('removeRemote', item)
    if (!rows.size) {
      this.accepted = undefined
      return
    }
    const fingerprint = computeSyncChecksum([this.choices, restoring, plan.generation, compare])
    if (this.accepted === fingerprint) {
      this.accepted = undefined
      return
    }
    this.fingerprint = fingerprint
    this.summary.changes = [...rows.values()]
    if (restoring) this.summary.restoring = true
    throw new PreviewError('operation_restricted')
  }

  accept(): void {
    if (!this.fingerprint) throw new PreviewError('conflict')
    this.accepted = this.fingerprint
    this.fingerprint = undefined
    delete this.summary.changes
    delete this.summary.restoring
  }

  private adapter?: LocalSyncAdapter

  private deviceId?: string

  bind(adapter: LocalSyncAdapter, deviceId?: string): void {
    this.adapter = adapter
    this.deviceId = deviceId
  }

  compare(
    request: CompareRequest,
    conflicts: unknown,
    grants: CollectionChoices,
    check: () => void,
  ) {
    if (!this.deviceId) throw new PreviewError('conflict')
    const choices: CollectionChoices = {}
    for (const key of ['commandsRoles', 'workflows'] as const) {
      if (grants[key] && this.choices[key]) choices[key] = true
    }
    return compareReviewedDocuments(
      request,
      this.conflicts,
      conflicts,
      choices,
      this.workspace,
      this.deviceId,
      check,
    )
  }

  private async readLocal(): Promise<ExportedSyncItems> {
    if (!this.adapter) throw new PreviewError('operation_restricted')
    return exportPortableWorkspace(await this.adapter.readLocalInput(), {
      optionalDomains: optionalChoices(this.choices),
    })
  }

  async refresh(manager: ConfigSyncManager): Promise<void> {
    if (this.fingerprint) return
    const approvals = await manager.listPendingApprovals()
    const conflicts = await manager.listConflicts()
    const before = approvals.length || conflicts.length ? await this.readLocal() : undefined
    this.approvals = before ? currentObjects(approvals, this.choices, this.workspace, before) : []
    this.conflicts = before ? currentObjects(conflicts, this.choices, this.workspace, before) : []
    delete this.summary.approvals
    delete this.summary.conflicts
    delete this.summary.remoteBots
    delete this.summary.botHandles
    this.bots = []
    if (this.approvals.length) this.summary.approvals = this.approvals.map((x) => x.item)
    if (this.conflicts.length) this.summary.conflicts = this.conflicts.map((x) => x.item)
    if (this.choices.botPersonas) {
      const records = await manager.listRemoteBotBackups()
      const visible = records.filter((item) => isBotHandle(item.handle)).slice(0, OBJECT_LIMIT)
      if (records.length) this.summary.remoteBots = records.length
      if (visible.length) {
        this.summary.botHandles = visible.map((item) => item.handle)
        this.bots = visible.map((item) => ({ id: item.id, digest: computeSyncChecksum(item) }))
      }
    }
  }

  async decide(
    manager: ConfigSyncManager,
    decision: ReviewRequest,
    deviceId: string,
    check: () => void,
    owner?: LocalBotOwnerIdentity,
  ): Promise<void> {
    const { index, choice } = decision
    if (choice === 'takeover') {
      const saved = this.bots[index]
      if (!this.choices.botPersonas || !saved) throw new PreviewError('conflict')
      const itemId = 'bot-persona:' + saved.id
      const record = (await manager.listRemoteBotBackups()).find((item) => item.id === saved.id)
      check()
      if (
        !record ||
        computeSyncChecksum(record) !== saved.digest ||
        !(await manager.reviewedRemoteUnchanged('optional', itemId))
      )
        throw new PreviewError('conflict')
      const before = await this.readLocal()
      check()
      if (
        before.unavailableScopes?.includes('optional.botPersonas') ||
        Object.hasOwn(before.optional, itemId)
      )
        throw new PreviewError('conflict')
      await manager.takeoverBotPersona(
        saved.id,
        owner ?? { hostId: null, hostName: null, deviceId },
      )
      check()
      await this.refresh(manager)
      return
    }
    const gate = choice === 'approve' || choice === 'reject'
    if (!gate && choice !== 'local' && choice !== 'remote' && choice !== 'both')
      throw new PreviewError('invalid_request')
    const selected = (decision.indices ?? [index]).map((i) => {
      const entry = (gate ? this.approvals : this.conflicts)[i]
      if (!entry) throw new PreviewError('conflict')
      return entry
    })
    if (
      !selected.length ||
      (!gate && selected.length !== 1) ||
      new Set(selected).size !== selected.length
    )
      throw new PreviewError('invalid_request')
    if (choice !== 'reject') {
      for (const entry of selected) {
        if (!(await manager.reviewedRemoteUnchanged(entry.domain, entry.itemId)))
          throw new PreviewError('conflict')
        check()
      }
    }
    const before = await this.readLocal()
    const conflicts = gate ? [] : await manager.listConflicts()
    const fresh = currentObjects(
      gate ? await manager.listPendingApprovals() : conflicts,
      this.choices,
      this.workspace,
      before,
    )
    check()
    for (const entry of selected) {
      if (!fresh.some((item) => item.id === entry.id && item.digest === entry.digest))
        throw new PreviewError('conflict')
    }
    if (choice === 'approve' || choice === 'reject') {
      const ids = selected.map((entry) => entry.id)
      const applied =
        choice === 'approve'
          ? await manager.approveExecutables(ids)
          : await manager.rejectExecutables(ids)
      if (applied.length !== selected.length) throw new PreviewError('conflict')
    } else {
      const entry = selected[0]!
      if (choice === 'both') {
        const conflict = conflicts.find((item) => item.id === entry.id)
        if (!entry.item.documents || !conflict || !this.workspace.keepBoth)
          throw new PreviewError('conflict')
        await this.workspace.keepBoth(conflict, check)
        check()
      }
      await manager.resolveConflict(entry.id, choice === 'both' ? 'local' : choice)
    }
    check()
    await this.refresh(manager)
  }
}
