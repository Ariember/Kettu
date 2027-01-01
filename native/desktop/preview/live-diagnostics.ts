// The journal contains operational metadata only: service names, outcomes and,
// while detailed records are on, action names and timing.
import { constants } from 'node:fs'
import { lstat, mkdir, open, readdir, rename, unlink } from 'node:fs/promises'
import inspector from 'node:inspector'
import { join } from 'node:path'
import { openInspector } from '@shared/log/debug-inspector'
import { LOG_LIMITS } from '@shared/log/process-log'
import { services, type ServiceName } from './live-protocol'
import { PreviewError } from './protocol'

const DAY_MS = 24 * 60 * 60 * 1000
const LOG_BYTES = 1024 * 1024
const RECORDS = /^(verbose-)?gpui-(\d{4}-\d{2}-\d{2})(\.1)?\.log$/
const ENABLED = 'detailed-until.json'
const NEXT_DEBUG = 'debug-once.json'
const DEBUG_PORTS = 'debug-ports.json'
const SERVICE_NAMES = new Set<string>([...services, 'desktop'])

const ACTIONS = new Set([
  'get',
  'patch',
  'open',
  'list',
  'add',
  'remove',
  'create',
  'delete',
  'save',
  'start',
  'stop',
  'load',
  'refresh',
  'sync',
  'status',
  'check',
  'install',
  'diagnostics',
  'gitTools',
  'agentCheckUpdates',
  'activate',
  'close',
  'read',
  'update',
  'write',
  'resize',
  'restart',
  'select',
  'send',
  'restore',
  'search',
])

interface JournalEntry {
  at: number
  service: string
  ok: boolean
  action?: string
  ms?: number
}

function matches(record: Record<string, unknown>, keys: string[]): boolean {
  return Object.keys(record).every((key) => keys.includes(key))
}

async function regular(path: string) {
  const entry = await lstat(path).catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return null
    throw error
  })
  if (entry && (!entry.isFile() || entry.isSymbolicLink() || entry.nlink !== 1)) {
    throw new PreviewError('operation_restricted')
  }
  return entry
}

async function removeOwned(path: string): Promise<void> {
  if (await regular(path)) await unlink(path)
}

async function readOwned(path: string): Promise<string | null> {
  const entry = await regular(path)
  if (!entry) return null
  const file = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0))
  try {
    const opened = await file.stat()
    if (
      opened.ino !== entry.ino ||
      opened.dev !== entry.dev ||
      opened.nlink !== 1 ||
      opened.size > LOG_BYTES + 128 * 1024
    )
      throw new PreviewError('operation_restricted')
    return await file.readFile('utf8')
  } finally {
    await file.close()
  }
}

async function writeOwned(path: string, body: string, append = false): Promise<void> {
  const prev = await regular(path)
  if (prev && !append) throw new PreviewError('operation_restricted')
  const flags =
    constants.O_WRONLY |
    (constants.O_NOFOLLOW ?? 0) |
    (prev ? constants.O_APPEND : constants.O_CREAT | constants.O_EXCL)
  const file = await open(path, flags, 0o600)
  try {
    const opened = await file.stat()
    if (
      opened.nlink !== 1 ||
      !opened.isFile() ||
      (prev && (opened.ino !== prev.ino || opened.dev !== prev.dev))
    ) {
      throw new PreviewError('operation_restricted')
    }
    await file.writeFile(body, 'utf8')
  } finally {
    await file.close()
  }
}

export class LiveDiagnostics {
  private readonly folder: string
  private verboseUntil = 0
  private expiry?: ReturnType<typeof setTimeout>
  private flushTimer?: ReturnType<typeof setTimeout>
  private readonly queue = new Map<string, string[]>()
  private operation: Promise<void> = Promise.resolve()
  private failed = false
  private initialized = false
  private debugFailed = false
  private port: number | null = null
  private notify?: () => void
  private disposed = false

  constructor(
    profile: string,
    private readonly now: () => number = Date.now,
  ) {
    this.folder = join(profile, 'logs')
  }

  get journalState(): 'available' | 'unavailable' {
    if (!this.initialized || this.disposed || this.failed) return 'unavailable'
    return 'available'
  }

  // Coordinate the storage page with log rotation. The host verifies the
  // profile lock before calling this hook.
  withRotatedLogs<T>(profile: string, operation: () => Promise<T>): Promise<T> {
    return this.serialize(async () => {
      if (this.journalState !== 'available' || join(profile, 'logs') !== this.folder)
        throw new PreviewError('operation_restricted')
      await this.directory()
      await this.flush()
      return operation()
    })
  }

  listen(fn: () => void): () => void {
    this.notify = fn
    return () => {
      if (this.notify === fn) this.notify = undefined
    }
  }

  private serialize<T>(fn: () => Promise<T>): Promise<T> {
    const result = this.operation.then(fn)
    this.operation = result.then(
      () => undefined,
      () => undefined,
    )
    return result
  }

  private async directory(): Promise<void> {
    await mkdir(this.folder, { recursive: true, mode: 0o700 })
    const dir = await lstat(this.folder)
    if (!dir.isDirectory() || dir.isSymbolicLink()) throw new PreviewError('operation_restricted')
  }

  async start(debug: boolean): Promise<void> {
    try {
      await this.directory()
      const detailed = Number(await readOwned(join(this.folder, ENABLED)))
      const now = this.now()
      if (Number.isSafeInteger(detailed) && detailed > now && detailed <= now + DAY_MS) {
        this.verboseUntil = detailed
      } else {
        await removeOwned(join(this.folder, ENABLED))
      }
      await this.prune(false)
      const marker = join(this.folder, NEXT_DEBUG)
      const expires = Number(await readOwned(marker))
      await removeOwned(marker)
      await removeOwned(join(this.folder, DEBUG_PORTS))
      if (debug) {
        if (Number.isSafeInteger(expires) && expires > now && expires <= now + 60_000) {
          try {
            const address = openInspector()
            const endpoint = new URL(address)
            if (endpoint.hostname !== '127.0.0.1') throw new PreviewError('operation_restricted')
            await writeOwned(
              join(this.folder, DEBUG_PORTS),
              JSON.stringify({ inspectors: { 'gpui-live': address } }) + '\n',
            )
            this.port = Number(endpoint.port)
          } catch {
            if (inspector.url()) inspector.close()
            this.debugFailed = true
          }
        } else this.debugFailed = true
      }
      this.failed = false
      this.initialized = true
      this.record('desktop', 'start', true, 0)
      this.schedule()
    } catch {
      // Logs must not block opening an existing profile. The Settings page
      // exposes the failure.
      this.failed = true
      if (debug) this.debugFailed = true
    }
  }

  record(service: ServiceName | 'desktop', action: unknown, ok: boolean, elapsed: number): void {
    if (this.disposed || this.failed || !SERVICE_NAMES.has(service)) return
    const at = this.now()
    const day = new Date(at).toISOString().slice(0, 10)
    const entry: JournalEntry = { at, service, ok }
    const queue = (name: string, record: JournalEntry) => {
      const lines = this.queue.get(name) ?? []
      lines.push(JSON.stringify(record) + '\n')
      this.queue.set(name, lines)
      if (lines.length >= LOG_LIMITS.linesPerMinute) this.scheduleFlush(0)
    }
    queue('gpui-' + day + '.log', entry)
    if (this.verboseUntil > at) {
      queue('verbose-gpui-' + day + '.log', {
        ...entry,
        ms: Math.max(0, Math.round(elapsed)),
        ...(typeof action === 'string' && ACTIONS.has(action) ? { action } : {}),
      })
    }
    if (!this.flushTimer) this.scheduleFlush(1000)
  }

  private scheduleFlush(delay: number): void {
    clearTimeout(this.flushTimer)
    this.flushTimer = setTimeout(() => {
      void this.serialize(() => this.flush()).catch(() => {
        this.failed = true
        this.notify?.()
      })
    }, delay)
    this.flushTimer.unref()
  }

  private async flush(): Promise<void> {
    clearTimeout(this.flushTimer)
    this.flushTimer = undefined
    if (!this.queue.size) return
    try {
      await this.directory()
      // Keep unwritten batches queued if the directory becomes temporarily
      // inaccessible. New records appended during a write retain their timer.
      for (const [name, lines] of [...this.queue]) {
        const target = join(this.folder, name)
        let pending = lines.length
        while (pending > 0) {
          const count = Math.min(pending, 600)
          const body = lines.slice(0, count).join('')
          const existing = await regular(target)
          if (existing && existing.size + Buffer.byteLength(body) > LOG_BYTES) {
            const previous = target.slice(0, -4) + '.1.log'
            await removeOwned(previous)
            await rename(target, previous)
          }
          await writeOwned(target, body, true)
          lines.splice(0, count)
          pending -= count
        }
        if (!lines.length) this.queue.delete(name)
      }
    } catch (error) {
      this.failed = true
      throw error
    }
  }

  private async prune(verboseOnly: boolean): Promise<void> {
    for (const name of await readdir(this.folder)) {
      const match = RECORDS.exec(name)
      if (!match || (verboseOnly && !match[1])) continue
      const until =
        Date.parse(match[2]) + DAY_MS + (match[1] ? LOG_LIMITS.verboseAgeMs : LOG_LIMITS.maxAgeMs)
      if (verboseOnly || until <= this.now()) await removeOwned(join(this.folder, name))
    }
  }

  private schedule(): void {
    clearTimeout(this.expiry)
    if (this.disposed) return
    const now = this.now()
    const next = Math.min(this.verboseUntil || Infinity, (Math.floor(now / DAY_MS) + 1) * DAY_MS)
    this.expiry = setTimeout(
      () => {
        void this.serialize(async () => {
          await this.expire()
          await this.directory()
          await this.prune(false)
          this.schedule()
        }).catch(() => {
          this.failed = true
          this.notify?.()
        })
      },
      Math.max(1, next - now),
    )
    this.expiry.unref()
  }

  private async expire(): Promise<void> {
    if (this.verboseUntil === 0 || this.verboseUntil > this.now()) return
    this.verboseUntil = 0
    await removeOwned(join(this.folder, ENABLED))
    this.notify?.()
  }

  handle(data: Record<string, unknown>): Promise<unknown> {
    return this.serialize(async () => {
      if (this.disposed) throw new PreviewError('operation_restricted')
      const { command } = data
      const check = (...extra: string[]) => {
        if (!matches(data, ['action', 'command', ...extra]))
          throw new PreviewError('unexpected_field')
      }
      if (command === 'status' && this.failed) {
        check()
        // A retry never starts an inspector, even if startup originally
        // requested one. A running inspector is left untouched.
        if (!this.initialized) await this.start(false)
        else {
          try {
            await this.directory()
            await this.prune(false)
            await this.flush()
            this.failed = false
          } catch {
            this.failed = true
          }
        }
        if (this.failed) return { failed: true, debugFailed: this.debugFailed }
      }
      if (this.failed) throw new PreviewError('request_failed')
      await this.directory()
      await this.expire()
      switch (command) {
        case 'status':
          check()
          break
        case 'details': {
          check('enabled')
          if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
          const file = join(this.folder, ENABLED)
          await removeOwned(file)
          this.verboseUntil = 0
          if (data.enabled) {
            const until = this.now() + DAY_MS
            await writeOwned(file, String(until))
            this.verboseUntil = until
          }
          break
        }
        case 'delete':
          check()
          await this.flush()
          await this.prune(true)
          break
        case 'prepareDebug':
          check()
          if (this.port) throw new PreviewError('operation_restricted')
          await removeOwned(join(this.folder, NEXT_DEBUG))
          await writeOwned(join(this.folder, NEXT_DEBUG), String(this.now() + 60_000))
          break
        default:
          throw new PreviewError('invalid_request')
      }
      this.schedule()
      return {
        failed: false,
        folder: this.folder,
        verboseUntil: this.verboseUntil,
        inspectorPort: this.port,
        debugFailed: this.debugFailed,
      }
    })
  }

  async close(): Promise<void> {
    if (this.disposed) return
    this.record('desktop', 'close', true, 0)
    this.disposed = true
    clearTimeout(this.expiry)
    clearTimeout(this.flushTimer)
    this.notify = undefined
    if (this.port) inspector.close()
    await this.serialize(async () => {
      if (this.port) {
        await this.directory()
        await removeOwned(join(this.folder, DEBUG_PORTS))
      }
      if (!this.failed) await this.flush()
    })
  }
}
