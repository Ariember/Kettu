// Atomic file writes for user-chosen export and Save As destinations: stage into an exclusive
// temporary file beside the resolved target in the Rust host kernel, sync and close before
// renaming into place, and clean up the temporary file on any failure or cancellation so an
// existing file is never truncated or half-written.

import {
  createExportWriteCancel,
  nativeCopyExportFileAtomic,
  nativeOpenExportStream,
  nativeWriteExportFileAtomic,
  type NativeExportStreamHandle,
  type NativeExportWriteCancel,
} from './native-export-write'

export type {
  NativeExportStreamHandle,
  NativeExportWriteCancel,
  NativeExportWriteKernel,
} from './native-export-write'

export interface ExportFileHandle {
  write(
    buffer: Uint8Array,
    offset: number,
    length: number,
    position: number | null,
  ): Promise<{ bytesWritten: number }>
  chmod(mode: number): Promise<void>
  sync(): Promise<void>
  close(): Promise<void>
}

export interface ExportReadHandle {
  read(
    buffer: Uint8Array,
    offset: number,
    length: number,
    position: number | null,
  ): Promise<{ bytesRead: number }>
  close(): Promise<void>
}

export interface ExportWriteOptions {
  /** Optional cancellation signal. Aborting closes handles and removes the staged temporary file. */
  signal?: AbortSignal
}

function toBuffer(data: string | Uint8Array): Buffer {
  if (typeof data === 'string') return Buffer.from(data, 'utf8')
  return Buffer.isBuffer(data) ? data : Buffer.from(data.buffer, data.byteOffset, data.byteLength)
}

function createAbortError(signal: AbortSignal): unknown {
  if (signal.reason !== undefined) return signal.reason
  const error = new Error('The operation was aborted') as NodeJS.ErrnoException
  error.name = 'AbortError'
  error.code = 'ABORT_ERR'
  return error
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw createAbortError(signal)
}

async function runWithSignal<T>(
  signal: AbortSignal | undefined,
  runDirect: () => Promise<T>,
  runCancellable: (cancel: NativeExportWriteCancel) => Promise<T>,
): Promise<T> {
  if (!signal) return runDirect()
  throwIfAborted(signal)
  const cancel = createExportWriteCancel()
  const onAbort = (): void => {
    cancel.cancel()
  }
  signal.addEventListener('abort', onAbort, { once: true })
  try {
    return await runCancellable(cancel)
  } catch (error) {
    if (signal.aborted && (error as NodeJS.ErrnoException | undefined)?.code === 'ABORT_ERR') {
      throw createAbortError(signal)
    }
    throw error
  } finally {
    signal.removeEventListener('abort', onAbort)
  }
}

/**
 * Streams chunks into an exclusive temporary file in the resolved target directory, fsyncs and
 * closes it, then atomically renames it over the destination. Always replaces via rename (even for
 * hard-linked targets, leaving sibling hard links intact) and fails closed on rename errors such as
 * EXDEV after cleaning up the temporary file, so an existing destination is never truncated.
 */
export async function streamExportFileAtomic(
  targetPath: string,
  write: (writeChunk: (chunk: Uint8Array) => Promise<void>) => Promise<void>,
  options?: ExportWriteOptions,
): Promise<void> {
  const signal = options?.signal
  throwIfAborted(signal)

  const cancel = signal ? createExportWriteCancel() : null
  const interrupted = Promise.withResolvers<never>()
  let stream: NativeExportStreamHandle | null = null
  const onAbort = (): void => {
    cancel?.cancel()
    // Opening a stream already observes the same native cancellation flag.
    if (stream && signal) interrupted.reject(createAbortError(signal))
  }
  signal?.addEventListener('abort', onAbort, { once: true })

  let committed = false
  try {
    const active = cancel
      ? await cancel.openStream(targetPath)
      : await nativeOpenExportStream(targetPath)
    stream = active
    throwIfAborted(signal)
    // Separate libuv tasks may acquire the native mutex out of order. Serialize
    // submissions and wait for every accepted chunk before publishing the file.
    let pending = Promise.resolve()
    const produce = async (): Promise<void> => {
      let accepting = true
      try {
        await write((chunk) => {
          if (!accepting) return Promise.reject(new Error('Export producer has already finished'))
          pending = pending.then(() => {
            throwIfAborted(signal)
            return active.writeChunk(toBuffer(chunk))
          })
          // A producer may enqueue writes without awaiting each one. Observe
          // failures immediately, even if it stalls or throws before draining.
          void pending.catch(interrupted.reject)
          return pending
        })
      } finally {
        accepting = false
      }
      await pending
    }
    await Promise.race([produce(), interrupted.promise])
    throwIfAborted(signal)
    await active.commit()
    committed = true
  } catch (error) {
    if (signal?.aborted && (error as NodeJS.ErrnoException | undefined)?.code === 'ABORT_ERR') {
      throw createAbortError(signal)
    }
    throw error
  } finally {
    if (signal) signal.removeEventListener('abort', onAbort)
    if (stream && !committed) {
      await stream.abort()
    }
  }
}

/** Atomically writes UTF-8 text or binary bytes to a user-chosen export path. */
export async function writeExportFileAtomic(
  targetPath: string,
  data: string | Uint8Array,
  options?: ExportWriteOptions,
): Promise<void> {
  const bytes = toBuffer(data)
  await runWithSignal(
    options?.signal,
    () => nativeWriteExportFileAtomic(targetPath, bytes),
    (cancel) => cancel.writeFile(targetPath, bytes),
  )
}

/** Atomically copies `sourcePath` to a user-chosen export path without truncating an existing file on failure. */
export async function copyExportFileAtomic(
  sourcePath: string,
  targetPath: string,
  options?: ExportWriteOptions,
): Promise<void> {
  await runWithSignal(
    options?.signal,
    () => nativeCopyExportFileAtomic(sourcePath, targetPath),
    (cancel) => cancel.copyFile(sourcePath, targetPath),
  )
}
