// Fault injection for Data Lane. Chunks, digests and publication still go through
// the native writer. A second handle lets tests fail sync, stat and close in order.
import { open } from 'node:fs/promises'
import { openTransferPartWriter } from '../native-transfer'

export interface TransferWriteHandle {
  write(
    buffer: Uint8Array,
    offset?: number,
    length?: number,
    position?: number | null,
  ): Promise<{ bytesWritten: number }>
  sync(): Promise<void>
  stat(): Promise<{ size: number }>
  close(): Promise<void>
}

/** Writes all bytes of `data`, looping across short writes and failing on zero progress or invalid counts. */
export async function writeAll(
  handle: Pick<TransferWriteHandle, 'write'>,
  data: Uint8Array,
  startOffset?: number,
  signal?: AbortSignal,
): Promise<number> {
  if (startOffset !== undefined && (!Number.isSafeInteger(startOffset) || startOffset < 0)) {
    throw new RangeError(`Invalid write start offset: ${startOffset}`)
  }
  let written = 0
  while (written < data.byteLength) {
    signal?.throwIfAborted()
    const remaining = data.byteLength - written
    const slice = written === 0 ? data : data.subarray(written)
    const result =
      startOffset !== undefined
        ? await handle.write(slice, 0, remaining, startOffset + written)
        : await handle.write(slice, 0, remaining)
    const bytesWritten = result?.bytesWritten
    if (!Number.isInteger(bytesWritten) || bytesWritten <= 0 || bytesWritten > remaining) {
      throw new Error(
        bytesWritten === 0
          ? `Short write made no progress (${written} of ${data.byteLength} bytes written)`
          : `Invalid bytesWritten (${bytesWritten}) while writing ${remaining} remaining bytes`,
      )
    }
    written += bytesWritten
  }
  return written
}

export function withPartHandle(
  wrap: (handle: TransferWriteHandle, partPath: string) => TransferWriteHandle,
): typeof openTransferPartWriter {
  return async (options) => {
    const writer = await openTransferPartWriter(options)
    const raw = await open(writer.partPath, 'r+').catch(async (error) => {
      await writer.abort()
      throw error
    })
    let written = 0
    const handle = wrap(
      {
        async write(data, offset = 0, length = data.length - offset) {
          const before = writer.bytesWritten
          const total = await writer.writeChunk(data.subarray(offset, offset + length))
          return { bytesWritten: total - before }
        },
        sync: () => raw.sync(),
        stat: () => raw.stat(),
        close: () => raw.close(),
      },
      writer.partPath,
    )
    return {
      ...writer,
      get bytesWritten() {
        return written
      },
      async writeChunk(data) {
        written += await writeAll(handle, data, written)
        return written
      },
      async finish(sync) {
        await handle.sync()
        const { size } = await handle.stat()
        if (size !== written) {
          throw new Error(
            `Persisted file size mismatch: expected ${written} bytes on disk, found ${size}`,
          )
        }
        await handle.close()
        return writer.finish(sync)
      },
      async abort() {
        await raw.close()
        await writer.abort()
      },
    }
  }
}
