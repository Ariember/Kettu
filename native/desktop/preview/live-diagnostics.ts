// The journal contains operational metadata only. Explicitly selected, redacted
// session attachments are confined to a temporary, local-only report.
import { randomUUID } from 'node:crypto'
import { constants } from 'node:fs'
import { lstat, mkdir, open, readdir, rename, unlink } from 'node:fs/promises'
import inspector from 'node:inspector'
import { join } from 'node:path'
import { openInspector } from '@shared/log/debug-inspector'
import { LOG_LIMITS } from '@shared/log/process-log'
import {
  localReportExtras,
  reportText,
  reportWindowImage,
  type ReportSources,
} from './live-report-extras'
import type { ReportAccess } from './live-account'
import { reportListing, zipReport, type ReportContent } from '@shared/log/report-bundle'
import {
  REPORT_ID,
  REPORT_SUBMIT_FAILURES,
  rangeBounds,
  RECORDING_MAX_MS,
  REPORT_DESCRIPTION_MAX,
  type ReportRange,
  type ReportRangeName,
} from '@shared/report'
import type { SettingsFile } from '@shared/settings'
import { version } from '../../../package.json'
import { nodeSystemNameForRun } from '../../../src/host-services/system-name'
import { services, type ServiceName } from './live-protocol'
import { PreviewError } from './protocol'

const DAY_MS = 24 * 60 * 60 * 1000
const LOG_BYTES = 1024 * 1024
const MAX_ARCHIVE_BYTES = 8 * LOG_BYTES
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

// Validate again when reading a journal. A local file edited since the last
// launch is data, never an arbitrary string to echo into a report.
function parseEntry(line: string): JournalEntry {
  const raw: unknown = JSON.parse(line)
  if (!raw || typeof raw !== 'object') throw new PreviewError('request_failed')
  const { at, service, ok, action, ms } = raw as Record<string, unknown>
  if (
    typeof at !== 'number' ||
    !Number.isSafeInteger(at) ||
    typeof service !== 'string' ||
    !SERVICE_NAMES.has(service) ||
    typeof ok !== 'boolean'
  ) {
    throw new PreviewError('request_failed')
  }
  return {
    at,
    service,
    ok,
    ...(typeof action === 'string' && ACTIONS.has(action) ? { action } : {}),
    ...(typeof ms === 'number' && Number.isSafeInteger(ms) && ms >= 0 ? { ms } : {}),
  }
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

interface Prepared {
  id: number
  files: Map<string, string>
  zip: Uint8Array
  expires: number
  access: ReportAccess | null
  system: string
  description: string
  approval?: string
}

export type ProblemReportPackageResult =
  | { kind: 'sent'; reportId: string }
  | { kind: 'save_required'; zipBase64: string; size: number; fallbackReason?: string }
  | { kind: 'failed'; reason: 'too_large' | 'rate_limited' | 'failed' }

export class LiveDiagnostics {
  private readonly folder: string
  private verboseUntil = 0
  private recording: { from: number; to: number } | null = null
  private recorded: ReportRange | null = null
  private expiry?: ReturnType<typeof setTimeout>
  private flushTimer?: ReturnType<typeof setTimeout>
  private readonly queue = new Map<string, string[]>()
  private operation: Promise<void> = Promise.resolve()
  private failed = false
  private initialized = false
  private debugFailed = false
  private port: number | null = null
  private prepared?: Prepared
  private sources?: ReportSources
  private generation = 0
  private notify?: (autoReport: boolean) => void
  private disposed = false

  constructor(
    profile: string,
    private readonly settings: () => SettingsFile,
    private readonly now: () => number = Date.now,
  ) {
    this.folder = join(profile, 'logs')
  }

  get journalState(): 'available' | 'recording' | 'unavailable' {
    if (!this.initialized || this.disposed || this.failed) return 'unavailable'
    return this.recording ? 'recording' : 'available'
  }

  // Coordinate the storage page with log rotation, recordings and report
  // preparation. The host verifies the profile lock before calling this hook.
  withRotatedLogs<T>(profile: string, operation: () => Promise<T>): Promise<T> {
    return this.serialize(async () => {
      if (this.journalState !== 'available' || join(profile, 'logs') !== this.folder)
        throw new PreviewError('operation_restricted')
      await this.directory()
      await this.flush()
      return operation()
    })
  }

  bindReportSources(sources: ReportSources) {
    this.sources = sources
  }

  listen(fn: (autoReport: boolean) => void): () => void {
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
      // Diagnostics must not block opening an existing profile. The Settings
      // page exposes failure and never reports a successful recording.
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
    if (this.verboseUntil > at || (this.recording && at < this.recording.to)) {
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
        this.notify?.(false)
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
    const next = Math.min(
      this.recording?.to ?? Infinity,
      this.verboseUntil || Infinity,
      (Math.floor(now / DAY_MS) + 1) * DAY_MS,
    )
    this.expiry = setTimeout(
      () => {
        void this.serialize(async () => {
          await this.expire()
          await this.directory()
          await this.prune(false)
          this.schedule()
        }).catch(() => {
          this.failed = true
          this.notify?.(false)
        })
      },
      Math.max(1, next - now),
    )
    this.expiry.unref()
  }

  private async expire(): Promise<void> {
    const now = this.now()
    const auto = this.recording !== null && this.recording.to <= now
    const detailed = this.verboseUntil !== 0 && this.verboseUntil <= now
    if (auto) {
      this.recorded = { kind: 'span', ...this.recording! }
      this.recording = null
    }
    if (detailed) {
      this.verboseUntil = 0
      await removeOwned(join(this.folder, ENABLED))
    }
    if (this.prepared && this.prepared.expires <= now) this.prepared = undefined
    if (auto || detailed) this.notify?.(auto)
  }

  private async collectBundle(
    requested: ReportRange,
    verbose: boolean,
    description: string,
    extras: { titles: boolean; messages: boolean; screenshot?: Uint8Array },
    context?: { sessionId: string; error?: string | null },
  ): Promise<{
    files: Map<string, string>
    payload: Map<string, ReportContent>
    zip: Uint8Array
    system: string
    summary: string
  }> {
    const { from, to } = rangeBounds(requested, this.now())
    await this.flush()
    const settings = this.settings()
    const files = new Map<string, string>()
    const system = reportText(await nodeSystemNameForRun())
    const summary = reportText(description.trim().slice(0, REPORT_DESCRIPTION_MAX))
    files.set('description.txt', summary + '\n')
    const pretty = (data: unknown) => JSON.stringify(data, null, 2) + '\n'
    files.set(
      'about.json',
      pretty({
        version,
        system,
        runtime: 'GPUI',
        from,
        to,
      }),
    )
    files.set(
      'settings.json',
      pretty({
        language: settings.general.language,
        theme: settings.appearance.theme,
        zoom: settings.appearance.zoom,
        terminalSize: settings.terminal.fontSize,
        autoFixMaxFailures: settings.git.autoFixMaxFailures,
        proxyMode: settings.proxy.mode,
        autoUpdateSafeExtensions: settings.updates.autoUpdateSafeExtensions,
      }),
    )
    if (context) {
      files.set(
        'context.json',
        pretty({
          sessionId: reportText(context.sessionId),
          ...(context.error ? { error: reportText(context.error) } : {}),
        }),
      )
    }
    localReportExtras(files, this.sources, { ...extras, from, to })
    for (const name of (await readdir(this.folder)).sort()) {
      const match = RECORDS.exec(name)
      if (!match || (match[1] && !verbose)) continue
      const day = Date.parse(match[2])
      if (day > to || day + DAY_MS < from) continue
      const body = await readOwned(join(this.folder, name))
      const lines = (body ?? '')
        .split('\n')
        .filter(Boolean)
        .map(parseEntry)
        .filter((row) => row.at >= from && row.at <= to)
      if (lines.length)
        files.set('logs/' + name, lines.map((line) => JSON.stringify(line)).join('\n') + '\n')
    }
    const payload = new Map<string, ReportContent>(files)
    if (extras.screenshot) payload.set('screenshot.png', extras.screenshot)
    const zip = await zipReport(payload)
    return { files, payload, zip, system, summary }
  }

  private async prepare(
    range: ReportRangeName | 'recording',
    verbose: boolean,
    description: string,
    extras: { titles: boolean; messages: boolean; screenshot?: Uint8Array },
    reportAccess?: () => Promise<ReportAccess | null>,
  ) {
    const requested = range === 'recording' ? this.recorded : { kind: range }
    if (!requested) throw new PreviewError('invalid_request')
    const { files, payload, zip, system, summary } = await this.collectBundle(
      requested,
      verbose,
      description,
      extras,
    )
    if (zip.length > MAX_ARCHIVE_BYTES) throw new PreviewError('request_failed')
    const id = ++this.generation
    const localOnly = extras.titles || extras.messages || !!extras.screenshot
    const access = localOnly ? null : ((await reportAccess?.()) ?? null)
    if (this.disposed) throw new PreviewError('operation_restricted')
    const approval = access ? randomUUID() : undefined
    this.prepared = {
      id,
      files,
      zip,
      expires: this.now() + 60 * 60 * 1000,
      access,
      description: summary,
      approval,
      system,
    }
    return {
      id,
      files: reportListing(payload),
      size: zip.length,
      localOnly,
      canSubmit: Boolean(access),
      ...(approval ? { approval } : {}),
    }
  }

  /**
   * Packages a session `problem_report` entry (1-hour non-verbose bundle, no private extras)
   * without disturbing any open Settings report editor. Submits directly when cloud access is
   * available; falls back to returning the ZIP archive for local save when unsigned-in or offline.
   */
  submitOrPackageProblemReport(input: {
    description: string
    sessionId: string
    error?: string | null
    reportAccess?: () => Promise<ReportAccess | null>
  }): Promise<ProblemReportPackageResult> {
    return this.serialize(async () => {
      if (this.disposed) throw new PreviewError('operation_restricted')
      if (this.failed) throw new PreviewError('request_failed')
      const description = input.description.trim()
      if (!description) throw new PreviewError('invalid_request')
      await this.directory()
      await this.expire()
      const { zip, system, summary } = await this.collectBundle(
        { kind: 'hour' },
        false,
        description,
        { titles: false, messages: false },
        { sessionId: input.sessionId, error: input.error },
      )
      if (zip.length > MAX_ARCHIVE_BYTES) {
        return { kind: 'failed', reason: 'too_large' }
      }
      let upload: ReportAccess | null = null
      if (input.reportAccess) {
        try {
          upload = (await input.reportAccess()) ?? null
        } catch {
          upload = null
        }
      }
      if (this.disposed) throw new PreviewError('operation_restricted')
      if (!upload) {
        return {
          kind: 'save_required',
          zipBase64: Buffer.from(zip).toString('base64'),
          size: zip.length,
          fallbackReason: 'signed_out',
        }
      }
      const result = await upload({
        bundle: new Uint8Array(zip),
        description: summary,
        platform: system,
        version,
      })
      if (this.disposed) throw new PreviewError('operation_restricted')
      if (result.ok && REPORT_ID.test(result.id)) {
        return { kind: 'sent', reportId: result.id }
      }
      if (
        !result.ok &&
        (result.reason === 'network' ||
          result.reason === 'signed_out' ||
          result.reason === 'unauthorized')
      ) {
        return {
          kind: 'save_required',
          zipBase64: Buffer.from(zip).toString('base64'),
          size: zip.length,
          fallbackReason: result.reason,
        }
      }
      const reason =
        !result.ok && (result.reason === 'too_large' || result.reason === 'rate_limited')
          ? result.reason
          : 'failed'
      return { kind: 'failed', reason }
    })
  }

  handle(
    data: Record<string, unknown>,
    reportAccess?: () => Promise<ReportAccess | null>,
  ): Promise<unknown> {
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
        case 'start':
          check()
          if (this.recording) throw new PreviewError('invalid_request')
          this.recording = { from: this.now(), to: this.now() + RECORDING_MAX_MS }
          this.recorded = null
          break
        case 'stop':
          check()
          if (!this.recording) throw new PreviewError('invalid_request')
          this.recorded = { kind: 'span', from: this.recording.from, to: this.now() }
          this.recording = null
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
          if (this.recording) throw new PreviewError('operation_restricted')
          await this.flush()
          await this.prune(true)
          this.prepared = undefined
          break
        case 'prepareDebug':
          check()
          if (this.port || this.recording) throw new PreviewError('operation_restricted')
          await removeOwned(join(this.folder, NEXT_DEBUG))
          await writeOwned(join(this.folder, NEXT_DEBUG), String(this.now() + 60_000))
          break
        case 'prepare':
          check('range', 'verbose', 'description', 'titles', 'messages', 'screenshot', 'confirmed')
          if (
            data.range !== 'hour' &&
            data.range !== 'today' &&
            data.range !== 'twoDays' &&
            data.range !== 'recording'
          ) {
            throw new PreviewError('invalid_request')
          }
          if (
            typeof data.verbose !== 'boolean' ||
            typeof data.description !== 'string' ||
            !data.description.trim() ||
            (data.titles !== undefined && typeof data.titles !== 'boolean') ||
            (data.messages !== undefined && typeof data.messages !== 'boolean') ||
            (data.confirmed !== undefined && typeof data.confirmed !== 'boolean') ||
            data.description.length > REPORT_DESCRIPTION_MAX
          )
            throw new PreviewError('invalid_request')
          return this.prepare(
            data.range,
            data.verbose,
            data.description,
            {
              titles: data.titles === true,
              messages: data.messages === true,
              ...(data.screenshot !== undefined && {
                screenshot: reportWindowImage(data.screenshot),
              }),
            },
            reportAccess,
          )
        case 'submit': {
          check('id', 'approval', 'confirmed')
          const report = this.prepared
          if (!report || data.id !== report.id) throw new PreviewError('not_found')
          if (data.confirmed !== undefined && typeof data.confirmed !== 'boolean')
            throw new PreviewError('invalid_request')
          if (!report.access || (data.approval !== undefined && data.approval !== report.approval))
            throw new PreviewError('operation_restricted')
          const submit = report.access
          report.access = null
          report.approval = undefined
          const result = await submit({
            bundle: new Uint8Array(report.zip),
            description: report.description,
            platform: report.system,
            version,
          })
          if (this.disposed || this.prepared !== report)
            throw new PreviewError('operation_restricted')
          if (result.ok && REPORT_ID.test(result.id)) return { submitted: result.id }
          return {
            failed:
              !result.ok && REPORT_SUBMIT_FAILURES.includes(result.reason)
                ? result.reason
                : 'failed',
          }
        }
        case 'preview':
        case 'archive':
        case 'drop': {
          const report = this.prepared
          if (!report || data.id !== report.id) throw new PreviewError('not_found')
          if (command === 'preview') {
            check('id', 'file', 'offset')
            const text = typeof data.file === 'string' ? report.files.get(data.file) : undefined
            const offset = data.offset
            if (
              text === undefined ||
              typeof offset !== 'number' ||
              !Number.isSafeInteger(offset) ||
              offset < 0 ||
              offset % 4096 !== 0 ||
              offset > text.length
            )
              throw new PreviewError('invalid_request')
            // A boundary in the middle of a surrogate pair belongs to the
            // following page, so every decoded GPUI frame is valid UTF-8.
            const boundary = (n: number) => {
              const ch = text.charCodeAt(n)
              return ch >= 0xdc00 && ch <= 0xdfff ? n - 1 : n
            }
            const end = boundary(offset + 4096)
            return {
              text: text.slice(boundary(offset), end),
              more: end < text.length,
              ...(report.approval && { approval: report.approval }),
            }
          }
          check('id')
          if (command === 'archive') return { zip: Buffer.from(report.zip).toString('base64') }
          this.prepared = undefined
          break
        }
        default:
          throw new PreviewError('invalid_request')
      }
      this.schedule()
      return {
        failed: false,
        folder: this.folder,
        verboseUntil: this.verboseUntil,
        recordingUntil: this.recording?.to ?? 0,
        recorded: !!this.recorded,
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
    this.prepared = undefined
    this.sources = undefined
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
