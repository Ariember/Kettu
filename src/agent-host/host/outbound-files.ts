// Scoped handles for outbound reply files lent to a channel sender for the lifetime of one send.
// The raw bytes remain in the agent host and handles are revoked as soon as the callback settles.

import { randomBytes } from 'node:crypto'
import type { ChannelFileKind } from '@shared/bot-reply-files'

export interface OutboundFile {
  name: string
  mimeType: string
  kind: ChannelFileKind
  bytes: Uint8Array
}

export interface OutboundFileRef {
  handle: string
  name: string
  size: number
  mimeType: string
  kind: ChannelFileKind
}

export class OutboundFiles {
  private readonly lent = new Map<string, { ownerId: string; file: OutboundFile }>()

  /** Runs `use` with scoped handles for each file and revokes them once `use` settles. */
  async lend<T>(
    ownerId: string,
    files: readonly OutboundFile[],
    use: (refs: OutboundFileRef[]) => Promise<T>,
  ): Promise<T> {
    const refs = files.map((file): OutboundFileRef => {
      const handle = `pf_${randomBytes(24).toString('base64url')}`
      this.lent.set(handle, { ownerId, file })
      return {
        handle,
        name: file.name,
        size: file.bytes.byteLength,
        mimeType: file.mimeType,
        kind: file.kind,
      }
    })
    try {
      return await use(refs)
    } finally {
      for (const ref of refs) this.lent.delete(ref.handle)
    }
  }

  /** Returns the file behind a handle for its owner, or null when unknown or revoked. */
  read(ownerId: string, handle: unknown): OutboundFile | null {
    const held = typeof handle === 'string' ? this.lent.get(handle) : undefined
    return held?.ownerId === ownerId ? held.file : null
  }
}
