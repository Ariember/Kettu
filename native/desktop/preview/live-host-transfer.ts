// One user-confirmed transfer at a time. Only this process chooses the private
// staging directory. The GPUI picker never hands us an arbitrary local path.
import { randomUUID } from 'node:crypto'
import { lstat, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { stderr } from 'node:process'
import { sanitizeInboxFilename } from '@shared/remote/inbox'
import type { MuxStream } from '@shared/remote/stream-mux'
import {
  pullRemoteArchiveToPath,
  pullRemoteFileToPath,
  pushLocalFileToRemote,
  type FileTransferOpenStreamFn,
} from '../../../src/remote-host/file-transfer'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError } from './protocol'

// The desktop uses one extra private copy while exchanging files between
// processes. Bound temporary space even for a ZIP with no declared length.
export const MAX_TRANSFER_BYTES = 1024 * 1024 * 1024
const STAGING_PREFIX = 'kettu-gpui-transfer-'
const IDLE_MS = 120_000

export interface FileScope {
  hostId: string
  generation: number
}

type Job =
  | { kind: 'upload'; name: string; size: number; target?: string }
  | { kind: 'download'; path: string; size: number }
  | { kind: 'archive'; path: string }

type Step = 'stage' | 'running' | 'save' | 'done' | 'failed' | 'oversize'

export interface TransferView {
  kind: 'transfer'
  ticket: string
  phase: Step
  bytes: number
  total: number | null
  directory?: string
}

export function checkSize(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0)
    throw new PreviewError('invalid_request')
  if (value > MAX_TRANSFER_BYTES) throw new PreviewError('operation_restricted')
  return value
}

export function fileName(value: unknown): string {
  const name = sanitizeInboxFilename(value)
  if (!name) throw new PreviewError('invalid_path')
  return name
}

function validateDirectory(directory: string): Promise<void> {
  return lstat(directory).then((info) => {
    if (!info.isDirectory() || info.isSymbolicLink()) throw new PreviewError('operation_restricted')
  })
}

// Do not forward local OS error details to a remote peer. In particular the
// low-level transfer helpers can include the staging path in cancel reasons.
function safeStream(stream: MuxStream, job: Job, limit: () => void): MuxStream {
  let received = 0
  return new Proxy(stream, {
    get(target, key) {
      if (key === 'cancel')
        return () => target.cancel({ code: 'unavailable', message: 'Transfer stopped' })
      if (key === 'onData')
        return (accept: (bytes: Uint8Array) => void) =>
          target.onData((chunk) => {
            // Push replies are two small NDJSON acknowledgements. Bound them
            // separately so a peer cannot grow the control buffer indefinitely.
            received += chunk.byteLength
            const budget = job.kind === 'upload' ? 32 * 1024 : MAX_TRANSFER_BYTES + 16 * 1024
            if (received > budget) {
              limit()
              return
            }
            accept(chunk)
          })
      const value: unknown = Reflect.get(target, key, target)
      return typeof value === 'function' ? value.bind(target) : value
    },
  })
}

export class HostTransfer {
  readonly ticket = randomUUID()
  readonly controller = new AbortController()
  private phase: Step
  private total: number | null
  private bytes = 0
  private task: Promise<void> | null = null
  private cleanup: Promise<void> | null = null
  private timer: ReturnType<typeof setTimeout> | null = null
  private readonly file: string

  private constructor(
    private readonly hub: RemoteHub,
    readonly scope: FileScope,
    private readonly job: Job,
    private readonly directory: string,
  ) {
    this.file = path.join(directory, 'payload')
    this.total = job.kind === 'archive' ? null : job.size
    this.phase = job.kind === 'upload' ? 'stage' : 'running'
    this.touch()
  }

  static async prepare(hub: RemoteHub, scope: FileScope, job: Job): Promise<HostTransfer> {
    if (job.kind !== 'archive') checkSize(job.size)
    if (job.kind === 'upload') fileName(job.name)
    if (!hub.client().hostRouteInfo(scope.hostId).supportsDataLane)
      throw new PreviewError('agent_unavailable')
    return new HostTransfer(hub, scope, job, await mkdtemp(path.join(tmpdir(), STAGING_PREFIX)))
  }

  private touch() {
    if (this.timer) clearTimeout(this.timer)
    this.timer = setTimeout(() => {
      this.phase = 'failed'
      void this.dispose().catch(() =>
        stderr.write('Host transfer: unable to remove temporary data.\n'),
      )
    }, IDLE_MS)
    this.timer.unref()
  }

  private assertActive() {
    if (
      this.controller.signal.aborted ||
      this.hub.settingsGeneration(this.scope.hostId) !== this.scope.generation
    )
      throw new PreviewError('session_closed')
  }

  private readonly open: FileTransferOpenStreamFn = async (host, target, meta, options) => {
    this.assertActive()
    if (host !== this.scope.hostId || target.kind !== 'core' || target.service !== 'file-transfer')
      throw new PreviewError('operation_restricted')
    const stream = await this.hub.client().openDataStream(host, target, meta, options)
    if (
      this.hub.settingsGeneration(host) !== this.scope.generation ||
      this.controller.signal.aborted
    ) {
      await stream.cancel({ code: 'unavailable', message: 'Transfer stopped' })
      throw new PreviewError('session_closed')
    }
    return safeStream(stream, this.job, () => this.overLimit())
  }

  private overLimit(): void {
    this.phase = 'oversize'
    this.controller.abort()
  }

  private progress(bytes: number, total: number | null) {
    this.assertActive()
    if (bytes > MAX_TRANSFER_BYTES || (total !== null && total > MAX_TRANSFER_BYTES)) {
      this.overLimit()
      throw new PreviewError('operation_restricted')
    }
    if (this.job.kind !== 'archive' && total !== this.job.size) throw new PreviewError('conflict')
    this.bytes = bytes
    this.total = total
    this.touch()
  }

  private async run() {
    const { hostId } = this.scope
    const { job, file, open } = this
    const { signal } = this.controller
    try {
      await validateDirectory(this.directory)
      this.assertActive()
      if (job.kind === 'upload') {
        const info = await lstat(file)
        if (!info.isFile() || info.isSymbolicLink() || info.nlink !== 1 || info.size !== job.size)
          throw new PreviewError('operation_restricted')
        this.assertActive()
        const done = await pushLocalFileToRemote(
          open,
          hostId,
          {
            localPath: file,
            filename: job.name,
            ...(job.target ? { targetDir: job.target } : {}),
            overwrite: 'rename',
          },
          {
            signal,
            onProgress: ({ bytesSent, totalBytes }) => this.progress(bytesSent, totalBytes),
          },
        )
        this.assertActive()
        if (done.bytesWritten !== job.size) throw new PreviewError('request_failed')
        this.bytes = done.bytesWritten
        this.phase = 'done'
      } else {
        const options = {
          signal,
          onProgress: (p: { bytesReceived: number; totalBytes: number | null }) =>
            this.progress(p.bytesReceived, p.totalBytes),
        }
        const result =
          job.kind === 'archive'
            ? await pullRemoteArchiveToPath(
                open,
                hostId,
                { paths: [job.path], destPath: file },
                options,
              )
            : await pullRemoteFileToPath(open, hostId, { path: job.path, destPath: file }, options)
        this.assertActive()
        this.progress(result.bytesWritten, result.bytesWritten)
        this.phase = 'save'
      }
    } catch {
      if (this.phase !== 'oversize') this.phase = 'failed'
    } finally {
      if (this.phase !== 'save') await this.removeStaging()
    }
  }

  start(upload: boolean) {
    this.assertActive()
    if (this.task || upload !== (this.job.kind === 'upload')) throw new PreviewError('conflict')
    this.phase = 'running'
    this.task = this.run().catch(() => {
      this.phase = 'failed'
      stderr.write('Host transfer: unable to remove temporary data.\n')
    })
  }

  view(): TransferView {
    const { ticket, phase, bytes, total } = this
    return {
      kind: 'transfer',
      ticket,
      phase,
      bytes,
      total,
      ...(phase === 'stage' || phase === 'save' ? { directory: this.directory } : {}),
    }
  }

  private removeStaging() {
    if (this.timer) clearTimeout(this.timer)
    this.timer = null
    this.cleanup ??= rm(this.directory, { recursive: true, force: true, maxRetries: 3 })
    return this.cleanup
  }

  async dispose() {
    this.controller.abort()
    await this.task
    await this.removeStaging()
  }
}
