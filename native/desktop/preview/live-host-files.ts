// Settings-only access to the paired computer's existing fs.* owner APIs.
// Neither an RPC name nor a path supplied by GPUI is passed to the peer. Each
// operation resolves a row from the last list this dialog actually received.
import { Buffer } from 'node:buffer'
import path from 'node:path'
import { stderr } from 'node:process'
import { FILE_READ_LIMIT, type HostFsEntry, type HostFsRootsResult } from '@shared/files'
import { redactLogText } from '@shared/log/process-log'
import { REDACTED } from '@shared/log/redact'
import { checkedText, sensitiveFile } from './live-files'
import {
  HostTransfer,
  checkSize,
  fileName,
  type FileScope,
  type TransferView,
} from './live-host-transfer'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError, toSafeErrorCode } from './protocol'

const LIMIT = 2000
const MAX_PATH = 4096
type Request = Record<string, unknown>
type Scope = FileScope & { page: number }
type Entry = Omit<HostFsEntry, 'path' | 'targetKind'> & { protected: boolean }
interface Listing {
  kind: 'directory'
  revision: number
  roots: string[]
  folder: string
  parent: boolean
  entries: Entry[]
  truncated: boolean
  skipped: number
  hidden: boolean
  writable: boolean
}

interface Preview {
  kind: 'preview'
  index: number
  preview: number
  format: 'text' | 'binary' | 'too-large'
  text?: string
  redacted?: boolean
  editable?: boolean
}

type View = Listing | Preview | TransferView | { kind: 'closed' | 'released' | 'changed' }
export type HostFilesView = Scope & View

interface Directory {
  roots: HostFsRootsResult
  path: string
  parent: string | null
  rows: HostFsEntry[]
  view: Listing
}

function invalid(): never {
  throw new PreviewError('invalid_request')
}
function restricted(): never {
  throw new PreviewError('operation_restricted')
}
function conflict(): never {
  throw new PreviewError('conflict')
}

function fields(data: Request, ...extra: string[]) {
  const allowed = ['action', 'hostId', 'generation', 'page', 'op', ...extra]
  if (Object.keys(data).some((key) => !allowed.includes(key)))
    throw new PreviewError('unexpected_field')
}
function confirmed(data: Request, ...extra: string[]) {
  fields(data, 'confirmed', ...extra)
  if (data.confirmed !== true) restricted()
}
function integer(value: unknown, min = 1): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < min) invalid()
  return value
}
function same(scope: Scope | null, other: Scope) {
  return (
    scope?.hostId === other.hostId &&
    scope.generation === other.generation &&
    scope.page === other.page
  )
}

function plain(value: unknown, bytes: number): value is string {
  return (
    typeof value === 'string' &&
    !!value &&
    Buffer.byteLength(value) <= bytes &&
    value.trim() === value &&
    !/[\p{Cc}\p{Cs}\u202a-\u202e\u2066-\u2069\u200e\u200f]/u.test(value) &&
    !redactLogText(value).includes(REDACTED)
  )
}
function paths(roots: HostFsRootsResult) {
  return roots.sep === '\\' ? path.win32 : path.posix
}
function location(roots: HostFsRootsResult, value: string): boolean {
  if (!plain(value, MAX_PATH)) return false
  const p = paths(roots)
  if (roots.sep === '\\' && !/^[a-z]:\\/i.test(value)) return false
  return p.isAbsolute(value) && p.normalize(value) === value
}
function sensitive(value: string): boolean {
  const normalized = value.replaceAll('\\', '/')
  return (
    sensitiveFile.test(normalized) ||
    /(?:^|\/)(?:\.ssh|\.gnupg|\.aws|\.azure|\.kube|\.config\/gcloud)(?:\/|$)/i.test(normalized)
  )
}
function child(roots: HostFsRootsResult, folder: string, name: unknown) {
  if (!plain(name, 255) || /[\\/]/.test(name) || name === '.' || name === '..') return null
  if (roots.sep === '\\' && (/[<>:"|?*]/.test(name) || name.endsWith('.'))) return null
  const result = paths(roots).join(folder, name)
  return location(roots, result) && paths(roots).dirname(result) === folder ? result : null
}
function checkedName(roots: HostFsRootsResult, folder: string, value: unknown) {
  const result = child(roots, folder, fileName(value))
  if (!result || sensitive(result)) restricted()
  return result
}
function validateRoots(roots: HostFsRootsResult) {
  if (
    !roots ||
    (roots.sep !== '/' && roots.sep !== '\\') ||
    !location(roots, roots.home) ||
    !Array.isArray(roots.roots) ||
    roots.roots.length > 64 ||
    !roots.roots.some((r) => r.path === roots.home && r.kind === 'home') ||
    roots.roots.some((r) => !location(roots, r.path) || !plain(r.label, 128))
  )
    invalid()
}

function validEntry(row: HostFsEntry, roots: HostFsRootsResult, folder: string) {
  return (
    !!row &&
    child(roots, folder, row.name) === row.path &&
    typeof row.path === 'string' &&
    ['file', 'dir', 'symlink'].includes(row.kind) &&
    Number.isSafeInteger(row.size) &&
    row.size >= 0 &&
    Number.isFinite(row.mtimeMs) &&
    typeof row.hidden === 'boolean' &&
    typeof row.readable === 'boolean' &&
    typeof row.writable === 'boolean'
  )
}
function projected(row: HostFsEntry): Entry {
  const { name, kind, size, mtimeMs, hidden, readable, writable } = row
  return {
    name,
    kind,
    size,
    mtimeMs,
    hidden,
    readable,
    writable,
    protected: sensitive(row.path) || kind === 'symlink',
  }
}

export class HostFiles {
  private closed = false
  private busy = false
  private epoch = 0
  private sequence = 0
  private current: Scope | null = null
  private directory: Directory | null = null
  private preview: { entry: HostFsEntry; version: string; id: number } | null = null
  private transfer: HostTransfer | null = null
  private unsubscribe: (() => void) | null = null
  constructor(private readonly hub: RemoteHub) {}

  private active(scope: Scope) {
    if (
      this.closed ||
      !same(this.current, scope) ||
      this.hub.settingsGeneration(scope.hostId) !== scope.generation
    )
      throw new PreviewError('session_closed')
  }
  private port(scope: Scope) {
    this.active(scope)
    return this.hub.port(scope.hostId)
  }
  private async clear() {
    this.epoch++
    this.current = null
    this.directory = null
    this.preview = null
    const transfer = this.transfer
    this.transfer = null
    await transfer?.dispose()
  }
  private watch() {
    this.unsubscribe ??= this.hub.subscribe((event) => {
      const scope = this.current
      if (!scope || event.type === 'event' || event.type === 'pairing') return
      if (
        (event.type === 'closed' && event.hostId === scope.hostId) ||
        this.hub.settingsGeneration(scope.hostId) !== scope.generation
      ) {
        void this.clear().catch(() =>
          stderr.write('Host files: failed to release temporary data.\n'),
        )
      }
    })
  }
  async close() {
    this.closed = true
    this.unsubscribe?.()
    this.unsubscribe = null
    await this.clear()
  }
  private async load(
    scope: Scope,
    roots: HostFsRootsResult,
    folder: string,
    hidden: boolean,
  ): Promise<Listing> {
    if (!location(roots, folder) || sensitive(folder)) restricted()
    const stat = await this.port(scope).request('fs.stat', { path: folder })
    if (stat.path !== folder || stat.kind !== 'dir' || !stat.readable) restricted()
    const contents = await this.port(scope).request('fs.listDir', {
      path: folder,
      includeHidden: hidden,
      limit: LIMIT,
    })
    this.active(scope)
    const parent = paths(roots).dirname(folder)
    if (
      contents.path !== folder ||
      contents.parent !== (parent === folder ? null : parent) ||
      !Array.isArray(contents.entries) ||
      contents.entries.length > LIMIT ||
      typeof contents.truncated !== 'boolean'
    )
      invalid()
    const seen = new Set<string>()
    const rows = contents.entries.filter((row) => {
      if (
        !validEntry(row, roots, folder) ||
        seen.has(row.path) ||
        (!hidden && (row.hidden || row.name.startsWith('.')))
      )
        return false
      seen.add(row.path)
      return true
    })
    const view: Listing = {
      kind: 'directory',
      revision: ++this.sequence,
      roots: roots.roots.map((root) => root.label),
      folder,
      parent: contents.parent !== null,
      hidden,
      entries: rows.map(projected),
      writable: stat.writable === true,
      truncated: contents.truncated,
      skipped: contents.entries.length - rows.length,
    }
    this.directory = { roots, path: folder, parent: contents.parent, rows, view }
    this.preview = null
    return view
  }
  private listing(data: Request) {
    if (!this.directory || integer(data.revision) !== this.directory.view.revision) conflict()
    return this.directory
  }
  private async row(scope: Scope, data: Request, read = true) {
    const entry = this.listing(data).rows[integer(data.index, 0)]
    if (!entry || entry.kind === 'symlink' || sensitive(entry.path) || (read && !entry.readable))
      restricted()
    const fresh = await this.port(scope).request('fs.stat', { path: entry.path })
    this.active(scope)
    if (
      fresh.path !== entry.path ||
      fresh.kind !== entry.kind ||
      fresh.size !== entry.size ||
      fresh.name !== entry.name ||
      fresh.mtimeMs !== entry.mtimeMs
    )
      conflict()
    if (read && !fresh.readable) restricted()
    return entry
  }
  private async inspect(scope: Scope, data: Request): Promise<Preview> {
    fields(data, 'revision', 'index')
    const entry = await this.row(scope, data)
    if (entry.kind !== 'file') restricted()
    this.preview = null
    const common = {
      kind: 'preview' as const,
      index: integer(data.index, 0),
      preview: ++this.sequence,
    }
    if (entry.size > FILE_READ_LIMIT) return { ...common, format: 'too-large' }
    const file = await this.port(scope).request('fs.read', { path: entry.path, asText: true })
    this.active(scope)
    if (file.path !== entry.path) conflict()
    if (file.kind === 'media' || file.kind === 'binary') return { ...common, format: 'binary' }
    if (file.kind === 'too-large' || file.size > FILE_READ_LIMIT)
      return { ...common, format: 'too-large' }
    if (
      file.kind !== 'text' ||
      typeof file.text !== 'string' ||
      file.size !== entry.size ||
      Buffer.byteLength(file.text) > FILE_READ_LIMIT ||
      !/^[a-f0-9]{64}$/i.test(file.version)
    )
      conflict()
    const text = redactLogText(file.text)
    const redacted = text !== file.text || text.includes(REDACTED)
    const editable = entry.writable && file.editable === true && !redacted
    if (editable) this.preview = { entry, version: file.version, id: common.preview }
    return { ...common, format: 'text', text, redacted, editable }
  }
  private async change(scope: Scope, data: Request): Promise<View> {
    const dir = this.listing(data)
    if (data.op === 'mkdir') {
      confirmed(data, 'revision', 'name')
      if (!dir.view.writable) restricted()
      const target = checkedName(dir.roots, dir.path, data.name)
      const current = await this.port(scope).request('fs.stat', { path: dir.path })
      if (current.path !== dir.path || current.kind !== 'dir' || !current.writable) restricted()
      await this.port(scope).request('fs.mkdir', { path: target })
    } else if (data.op === 'save') {
      confirmed(data, 'revision', 'index', 'preview', 'text')
      const text = checkedText(data.text)
      const shown = this.preview
      if (!shown || shown.id !== integer(data.preview)) conflict()
      const entry = await this.row(scope, data)
      if (entry !== shown.entry || !entry.writable) restricted()
      await this.port(scope).request('fs.write', { path: entry.path, version: shown.version, text })
    } else {
      const rename = data.op === 'rename'
      confirmed(data, 'revision', 'index', ...(rename ? ['name'] : []))
      if (!dir.view.writable) restricted()
      const entry = await this.row(scope, data, false)
      if (rename) {
        const to = checkedName(dir.roots, dir.path, data.name)
        if (entry.path === to) invalid()
        await this.port(scope).request('fs.rename', { from: entry.path, to })
      } else {
        await this.port(scope).request('fs.delete', { paths: [entry.path] })
      }
    }
    this.active(scope)
    this.preview = null
    // Keep the old revision usable only to refresh. A failed refresh must
    // never allow another change based on pre-mutation rows.
    dir.rows = []
    dir.view = { ...dir.view, writable: false }
    return { kind: 'changed' }
  }
  private async upload(scope: Scope, data: Request) {
    confirmed(data, 'name', 'bytes', 'revision')
    const name = fileName(data.name)
    if (!plain(name, 255) || sensitive(name)) restricted()
    const size = checkSize(data.bytes)
    let target: string | undefined
    if (data.revision !== undefined) {
      const dir = this.listing(data)
      if (!dir.view.writable) restricted()
      checkedName(dir.roots, dir.path, name)
      target = dir.path
      const stat = await this.port(scope).request('fs.stat', { path: target })
      if (stat.path !== target || stat.kind !== 'dir' || !stat.writable) restricted()
    }
    this.active(scope)
    return HostTransfer.prepare(this.hub, scope, {
      kind: 'upload',
      name,
      size,
      ...(target ? { target } : {}),
    })
  }
  private async download(scope: Scope, data: Request) {
    confirmed(data, 'revision', 'index')
    const dir = this.listing(data)
    if (data.index !== undefined) {
      const entry = await this.row(scope, data)
      if (entry.kind === 'file')
        return HostTransfer.prepare(this.hub, scope, {
          kind: 'download',
          path: entry.path,
          size: entry.size,
        })
      return HostTransfer.prepare(this.hub, scope, { kind: 'archive', path: entry.path })
    }
    const stat = await this.port(scope).request('fs.stat', { path: dir.path })
    this.active(scope)
    if (stat.path !== dir.path || stat.kind !== 'dir' || !stat.readable) restricted()
    return HostTransfer.prepare(this.hub, scope, { kind: 'archive', path: dir.path })
  }

  private async dispatch(scope: Scope, data: Request): Promise<View> {
    if (this.transfer) {
      const transfer = this.transfer
      if (transfer.ticket !== data.ticket) conflict()
      switch (data.op) {
        case 'start':
          confirmed(data, 'ticket')
          transfer.start(true)
          return transfer.view()
        case 'status':
          fields(data, 'ticket')
          return transfer.view()
        case 'release':
          fields(data, 'ticket')
          await transfer.dispose()
          if (this.transfer === transfer) this.transfer = null
          return { kind: 'released' }
        default:
          invalid()
      }
    }
    switch (data.op) {
      case 'open': {
        fields(data)
        const roots = await this.port(scope).request('fs.roots', undefined)
        validateRoots(roots)
        return this.load(scope, roots, roots.home, false)
      }
      case 'list': {
        fields(data, 'revision', 'navigation', 'index', 'hidden')
        const dir = this.listing(data)
        if (typeof data.hidden !== 'boolean') invalid()
        let target: string
        switch (data.navigation) {
          case 'child': {
            const entry = await this.row(scope, data)
            if (entry.kind !== 'dir') restricted()
            target = entry.path
            break
          }
          case 'parent':
            target = dir.parent ?? invalid()
            break
          case 'root':
            target = dir.roots.roots[integer(data.index, 0)]?.path ?? invalid()
            break
          case 'refresh':
            target = dir.path
            break
          default:
            invalid()
        }
        return this.load(scope, dir.roots, target, data.hidden)
      }
      case 'inspect':
        return this.inspect(scope, data)
      case 'save':
      case 'mkdir':
      case 'rename':
      case 'trash':
        return this.change(scope, data)
      case 'prepare':
      case 'download': {
        const transfer = await (data.op === 'prepare'
          ? this.upload(scope, data)
          : this.download(scope, data))
        try {
          this.active(scope)
        } catch (error) {
          await transfer.dispose()
          throw error
        }
        this.transfer = transfer
        if (data.op === 'download') transfer.start(false)
        return transfer.view()
      }
      default:
        invalid()
    }
  }

  async handle(data: Request, shown: ReadonlySet<string>): Promise<HostFilesView> {
    if (this.closed) throw new PreviewError('session_closed')
    const { hostId } = data
    if (data.action !== 'hostFiles' || !plain(hostId, 256) || !shown.has(hostId)) restricted()
    const scope: Scope = { hostId, generation: integer(data.generation), page: integer(data.page) }
    if (data.op === 'dismiss') {
      fields(data)
      if (same(this.current, scope)) await this.clear()
      return { ...scope, kind: 'closed' }
    }
    if (this.busy) throw new PreviewError('session_busy')
    this.busy = true
    try {
      if (this.hub.settingsGeneration(hostId) !== scope.generation)
        throw new PreviewError('session_closed')
      if (!same(this.current, scope)) {
        if (data.op !== 'open' && !(data.op === 'prepare' && data.revision === undefined))
          conflict()
        await this.clear()
        if (this.closed) throw new PreviewError('session_closed')
        this.current = scope
        this.watch()
      }
      const start = this.epoch
      const view = await this.dispatch(scope, data)
      this.active(scope)
      if (start !== this.epoch) conflict()
      return { ...scope, ...view }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.busy = false
    }
  }
}
