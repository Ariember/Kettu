import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import type { HostEvent } from '@shared/agent-host'
import { FILE_READ_LIMIT, type FileList } from '@shared/files'
import { redactLogText } from '@shared/log/process-log'
import { REDACTED } from '@shared/log/redact'
import { portErrorCode } from '@shared/port-rpc'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'
import { workingPath } from './working'

// Use the same narrow path vocabulary as the changes pane. Never translate an
// ambiguous name from a listing into a different writable path.
function safePath(value: unknown): value is string {
  return workingPath(value) && !value.includes('\\') && !/[\u202a-\u202e\u2066-\u2069]/u.test(value)
}

function relative(value: unknown): string {
  if (!safePath(value)) throw new PreviewError('invalid_path')
  return value
}

function fields(data: Record<string, unknown>, ...keys: string[]): void {
  if (
    Object.keys(data).length !== keys.length + 2 ||
    !['action', 'project', ...keys].every((key) => Object.hasOwn(data, key))
  )
    throw new PreviewError('invalid_request')
}

// The host enforces the canonical root, including symlink targets. Omit unsafe
// names altogether, since redacting a file name can alias another file.
function listing(list: FileList) {
  let truncated = list.truncated
  let remaining = 4 * 1024 * 1024
  function keep(paths: string[] = []) {
    return paths.filter((path) => {
      if (path.length > remaining || !safePath(path)) {
        truncated = true
        return false
      }
      remaining -= path.length
      return true
    })
  }
  return {
    paths: keep(list.paths),
    folders: keep(list.folders),
    ignored: keep(list.ignored),
    ignoredFolders: keep(list.ignoredFolders),
    externalSymlinks: keep(list.externalSymlinks),
    truncated,
  }
}

const sensitiveFile =
  /(?:^|\/)(?:\.env(?:\..*)?|\.npmrc|\.netrc|\.pypirc|\.git-credentials|\.ssh\/.*|\.aws\/credentials|id_(?:rsa|dsa|ecdsa|ed25519)|credentials\.json|[^/]+\.(?:pem|key|p12|pfx))$/i

function checkedText(value: unknown): string {
  if (typeof value !== 'string' || /[\0\p{Cs}]/u.test(value))
    throw new PreviewError('invalid_request')
  if (Buffer.byteLength(value) > FILE_READ_LIMIT) throw new PreviewError('text_too_long')
  if (value.includes(REDACTED) || redactLogText(value) !== value)
    throw new PreviewError('operation_restricted')
  return value
}

interface Confirmation {
  projectPath: string
  path: string
  nonce: string
  expires: number
}

export class FilesService {
  private readonly confirmations = new Map<number, Confirmation>()
  private readonly watches = new Map<string, number>()

  constructor(private readonly ctx: ServiceContext) {}

  private async read(projectPath: string, path: string) {
    if (sensitiveFile.test(path)) throw new PreviewError('operation_restricted')
    const file = await this.ctx.port.request('files.read', { projectPath, path, asText: true })
    if (file.path !== path) throw new PreviewError('invalid_path')
    if (file.kind === 'media') throw new PreviewError('operation_restricted')
    const { size } = file
    if (file.kind === 'binary') return { kind: 'binary' as const, size }
    if (file.kind === 'too-large' || size > FILE_READ_LIMIT)
      return { kind: 'too-large' as const, size }
    const text = redactLogText(file.text)
    const redacted = text !== file.text || text.includes(REDACTED)
    const editable = file.editable && !redacted
    return {
      kind: 'text' as const,
      size,
      text,
      redacted,
      version: editable ? file.version : null,
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (!data || typeof data !== 'object' || Array.isArray(data) || !token)
      throw new PreviewError('invalid_request')
    const body = data as Record<string, unknown>
    const { port } = this.ctx
    try {
      const projectPath = this.ctx.project(body.project)
      switch (body.action) {
        case 'list': {
          fields(body)
          if (!this.watches.has(projectPath)) {
            await port.request('files.watch', { projectPath })
          }
          this.watches.set(projectPath, id)
          return listing(await port.request('files.list', { projectPath }))
        }
        case 'folder': {
          fields(body, 'path')
          const path = relative(body.path)
          const list = await port.request('files.listFolder', { projectPath, path })
          return listing({ ...list, paths: list.files })
        }
        case 'read':
          fields(body, 'path')
          return await this.read(projectPath, relative(body.path))
        case 'write': {
          fields(body, 'path', 'version', 'text')
          const path = relative(body.path)
          const { version } = body
          if (typeof version !== 'string' || !/^[a-f0-9]{64}$/.test(version))
            throw new PreviewError('invalid_request')
          const text = checkedText(body.text)
          // A caller cannot turn a read-only or masked preview into a writable
          // one by guessing its version. The host checks it again under lock.
          const current = await this.read(projectPath, path)
          if (current.kind !== 'text' || !current.version)
            throw new PreviewError('operation_restricted')
          if (current.version !== version) throw new PreviewError('conflict')
          const saved = await port.request('files.write', { projectPath, path, version, text })
          return { size: saved.size, version: saved.version }
        }
        case 'create': {
          fields(body, 'path', 'kind')
          const path = relative(body.path)
          const { kind } = body
          if (kind !== 'file' && kind !== 'folder') throw new PreviewError('invalid_request')
          await port.request('files.create', { projectPath, path, kind })
          return null
        }
        case 'rename': {
          fields(body, 'from', 'to')
          const from = relative(body.from)
          const to = relative(body.to)
          if (from === to || to.startsWith(from + '/')) throw new PreviewError('invalid_path')
          await port.request('files.rename', { projectPath, from, to })
          return null
        }
        case 'prepareDelete': {
          fields(body, 'path')
          const path = relative(body.path)
          const nonce = randomUUID()
          this.confirmations.set(id, { projectPath, path, nonce, expires: Date.now() + 60_000 })
          return { nonce }
        }
        case 'delete': {
          fields(body, 'path', 'nonce', 'permanently')
          const path = relative(body.path)
          const prompt = this.confirmations.get(id)
          this.confirmations.delete(id)
          if (
            !prompt ||
            prompt.projectPath !== projectPath ||
            prompt.path !== path ||
            prompt.nonce !== body.nonce ||
            prompt.expires <= Date.now() ||
            body.permanently !== true
          )
            throw new PreviewError('operation_restricted')
          // The host does not support moving items to the trash. Only the
          // explicitly labelled permanent action may reach this operation.
          await port.request('files.delete', { projectPath, paths: [path], permanently: true })
          return null
        }
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      if (portErrorCode(error) === 'conflict') throw new PreviewError('conflict')
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (event.type !== 'files.changed') return
    // A path can name a different entry by the time the prompt is accepted.
    for (const [id, prompt] of this.confirmations) {
      if (prompt.projectPath === event.projectPath) this.confirmations.delete(id)
    }
    const id = this.watches.get(event.projectPath)
    if (id !== undefined) this.ctx.emit(id, { event: 'changed', project: event.projectPath })
  }

  async close(): Promise<void> {
    this.confirmations.clear()
    const projects = [...this.watches.keys()]
    this.watches.clear()
    try {
      await Promise.all(
        projects.map((projectPath) => this.ctx.port.request('files.unwatch', { projectPath })),
      )
    } catch {
      throw new PreviewError('cleanup_failed')
    }
  }
}
