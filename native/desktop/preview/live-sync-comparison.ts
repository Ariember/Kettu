// A comparison is a separate read of a displayed text conflict. Routine sync
// state, notifications and diagnostics never include the preview text.
import { redactLogText } from '@shared/log/process-log'
import { isScopeUnavailable } from '../../../src/host-services/sync/manager'
import { computeSyncChecksum } from '../../../src/host-services/sync/merge'
import {
  exportPortableWorkspace,
  MAX_WORKFLOW_SYNC_BYTES,
  scanForSensitiveLeaks,
} from '../../../src/host-services/sync/provider'
import type { CollectionChoices } from './live-sync-domains'
import type { WorkspaceSync } from './live-sync-workspace'
import { PreviewError } from './protocol'

const MAX_CONFLICTS = 32
const MAX_PREVIEW_BYTES = 1024
const MAX_PREVIEW_LINES = 24
type Ref = { index: number; reference: string }
type Snippet = { text: string; truncated: boolean } | null
type Preview = Ref & { detectedAt: number; local: Snippet; remote: Snippet }
export interface CompareRequest {
  action: 'syncCompare'
  revision: number
  ticket: string
  entries: Ref[]
}
export interface CompareResponse {
  action: 'syncCompare'
  revision: number
  items: Preview[]
}

function object(raw: unknown): raw is Record<string, unknown> {
  return !!raw && typeof raw === 'object' && !Array.isArray(raw)
}

export function comparisonRequest(raw: unknown): CompareRequest | undefined {
  if (!object(raw) || !Object.hasOwn(raw, 'action') || raw.action !== 'syncCompare') return
  const { revision, ticket, entries } = raw
  if (
    Object.keys(raw).length !== 4 ||
    !['revision', 'ticket', 'entries'].every((k) => Object.hasOwn(raw, k)) ||
    typeof revision !== 'number' ||
    !Number.isSafeInteger(revision) ||
    revision <= 0 ||
    typeof ticket !== 'string' ||
    !/^[a-f0-9]{32}$/.test(ticket) ||
    !Array.isArray(entries) ||
    !entries.length ||
    entries.length > MAX_CONFLICTS
  )
    throw new PreviewError('invalid_request')
  let previous = -1
  const checked: Ref[] = []
  for (const e of entries) {
    if (
      !object(e) ||
      Object.keys(e).length !== 2 ||
      !Object.hasOwn(e, 'index') ||
      !Object.hasOwn(e, 'reference') ||
      typeof e.index !== 'number' ||
      !Number.isInteger(e.index) ||
      e.index <= previous ||
      e.index >= MAX_CONFLICTS ||
      typeof e.reference !== 'string' ||
      !/^[a-f0-9]{8}$/.test(e.reference)
    )
      throw new PreviewError('invalid_request')
    previous = e.index
    checked.push({ index: e.index, reference: e.reference })
  }
  return { action: 'syncCompare', ticket, revision, entries: checked }
}

// Check the whole bounded side before truncating. In particular a clipped
// private-key block, URL or credential must never become an innocent prefix.
const credentials =
  /token|api[ _-]?key|bearer|passw(?:or)?d|secret|private[ _-]?key|passphrase|credential|authori[sz]ation|\bauth\b|oauth|cookie|KTSK-|BEGIN [A-Z ]{0,36}KEY|ssh-(?:rsa|ed25519)|[a-z0-9+_=-]{32}|密钥|口令|密码|令牌/iu
const locations =
  /[a-z]{2,12}:\/\/|[a-z]:[\\/]|(?:^|\s)(?:~?\/|\\\\)|[\w.+-]{1,64}@[\w.-]{1,255}\.\w{1,24}|(?:^|[\\/])\.env\b/imu
function safeText(content: string): boolean {
  if (
    Buffer.byteLength(content) > MAX_WORKFLOW_SYNC_BYTES ||
    /[\p{Cf}\p{Cs}]/u.test(content) ||
    credentials.test(content) ||
    locations.test(content)
  )
    return false
  for (const c of content) {
    if (c !== '\t' && c !== '\n' && c !== '\r' && /\p{Cc}/u.test(c)) return false
  }
  return !scanForSensitiveLeaks(content).length && redactLogText(content) === content
}

function snippet(content: string): Snippet {
  if (!safeText(content)) return null
  const normalized = content.replace(/\r\n?/g, '\n').replaceAll('\t', '  ')
  let bytes = 0,
    lines = 1,
    end = 0
  for (const c of normalized) {
    if (
      (c === '\n' && ++lines > MAX_PREVIEW_LINES) ||
      (bytes += Buffer.byteLength(c)) > MAX_PREVIEW_BYTES
    )
      break
    end += c.length
  }
  return { text: normalized.slice(0, end), truncated: end !== normalized.length }
}

function validateSnippet(raw: unknown): Snippet {
  if (raw === null) return null
  if (
    !object(raw) ||
    typeof raw.text !== 'string' ||
    typeof raw.truncated !== 'boolean' ||
    Buffer.byteLength(raw.text) > MAX_PREVIEW_BYTES ||
    raw.text.split('\n').length > MAX_PREVIEW_LINES ||
    !safeText(raw.text)
  )
    throw new PreviewError('request_failed')
  return { text: raw.text, truncated: raw.truncated }
}

export function projectComparison(raw: unknown, req: CompareRequest): CompareResponse {
  if (
    !object(raw) ||
    raw.action !== req.action ||
    raw.revision !== req.revision ||
    !Array.isArray(raw.items) ||
    raw.items.length !== req.entries.length
  )
    throw new PreviewError('request_failed')
  const items = raw.items.map((item, i) => {
    const expected = req.entries[i]!
    if (
      !object(item) ||
      item.index !== expected.index ||
      item.reference !== expected.reference ||
      typeof item.detectedAt !== 'number' ||
      !Number.isSafeInteger(item.detectedAt) ||
      item.detectedAt < 0
    )
      throw new PreviewError('request_failed')
    return {
      ...expected,
      detectedAt: item.detectedAt,
      local: validateSnippet(item.local),
      remote: validateSnippet(item.remote),
    }
  })
  return { action: req.action, revision: req.revision, items }
}

function stale(): never {
  throw new PreviewError('conflict')
}

interface Reviewed {
  id: string
  domain: string
  itemId: string
  digest: string
  item: { collection: string; reference: string; documents?: unknown }
}

function content(domain: 'commands-roles' | 'workflows', itemId: string, value: unknown): string {
  if (
    !object(value) ||
    typeof value.id !== 'string' ||
    !value.id ||
    typeof value.content !== 'string' ||
    (domain === 'workflows'
      ? value.id !== itemId || (value.kind !== undefined && value.kind !== 'workflow')
      : (value.kind !== 'command' && value.kind !== 'role') ||
        value.kind + ':' + value.id !== itemId)
  )
    stale()
  return value.content
}

export async function compareReviewedDocuments(
  request: CompareRequest,
  displayed: readonly Reviewed[],
  conflicts: unknown,
  choices: CollectionChoices,
  workspace: WorkspaceSync,
  deviceId: string,
  check: () => void,
): Promise<CompareResponse> {
  check()
  if (!Array.isArray(conflicts)) stale()
  const selected: CollectionChoices = {}
  const documents = request.entries.map(({ index, reference }) => {
    const row = displayed[index]
    if (
      !row ||
      row.item.reference !== reference ||
      !row.item.documents ||
      (row.domain !== 'commands-roles' && row.domain !== 'workflows')
    )
      stale()
    const domain = row.domain
    const key = domain === 'commands-roles' ? 'commandsRoles' : 'workflows'
    if (row.item.collection !== key || !choices[key] || !workspace.supported.includes(key)) stale()
    selected[key] = true
    return { row, domain, index, reference } as const
  })
  // A comparison does not need the broader adapter for the rest of the
  // workspace. In particular this never opens the credential store.
  const reader = workspace.create(selected, deviceId, check)
  const before = exportPortableWorkspace(await reader.readLocalInput())
  check()
  const unavailable = new Set(before.unavailableScopes)
  const items = documents.map(({ row, domain, index, reference }) => {
    if (isScopeUnavailable(domain, row.itemId, unavailable)) stale()
    const matching = conflicts.filter((c) => object(c) && c.id === row.id)
    const entry: unknown = matching[0]
    const local = before[domain][row.itemId]
    if (
      matching.length !== 1 ||
      !object(entry) ||
      entry.domain !== domain ||
      entry.itemId !== row.itemId ||
      entry.resolved !== false ||
      entry.encryptedValues !== undefined ||
      typeof entry.detectedAt !== 'number' ||
      !Number.isSafeInteger(entry.detectedAt) ||
      entry.detectedAt < 0 ||
      computeSyncChecksum([entry, local ?? null]) !== row.digest
    )
      stale()
    return {
      index,
      reference,
      detectedAt: entry.detectedAt,
      local: snippet(content(domain, row.itemId, local)),
      remote: snippet(content(domain, row.itemId, entry.remoteValue)),
    }
  })
  check()
  return { action: request.action, revision: request.revision, items }
}
