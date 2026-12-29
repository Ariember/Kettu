import {
  ARTIFACT_ID,
  type ArtifactImportFailure,
  type ArtifactImportResult,
} from '@shared/artifacts'

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export interface HostArtifactImportTarget {
  artifactImport(requestId: number, file: string, project: string | null): Promise<void>
}

export interface HostArtifactImportBroker {
  importPath: (
    filePath: string,
    project: string | null,
    options?: { signal?: AbortSignal },
  ) => Promise<NonNullable<ArtifactImportResult>>
  handleHostMessage: (message: unknown) => boolean
  close: () => void
}

const ARTIFACT_IMPORT_TIMEOUT_MS = 30_000
export const IMPORT_FAILURE_SET: ReadonlySet<ArtifactImportFailure> = new Set([
  'no_index',
  'too_large',
  'too_many',
  'bad_name',
  'not_utf8',
  'bad_canvas',
  'unreadable',
  'unavailable',
])

// Host replies can arrive independently of the desktop artifacts pane.
export function createHostArtifactImporter(
  host: HostArtifactImportTarget,
  timeoutMs = ARTIFACT_IMPORT_TIMEOUT_MS,
): HostArtifactImportBroker {
  let nextId = 1
  let closed = false
  const pending = new Map<
    number,
    {
      resolve: (result: NonNullable<ArtifactImportResult>) => void
      timer: ReturnType<typeof setTimeout>
      cleanup?: () => void
    }
  >()

  const settle = (requestId: number, result: NonNullable<ArtifactImportResult>) => {
    const slot = pending.get(requestId)
    if (!slot) return
    pending.delete(requestId)
    clearTimeout(slot.timer)
    slot.cleanup?.()
    slot.resolve(result)
  }

  return {
    importPath(filePath: string, project: string | null, options?: { signal?: AbortSignal }) {
      if (closed || options?.signal?.aborted) {
        return Promise.resolve({ failed: 'unavailable' })
      }
      const requestId = nextId++
      return new Promise<NonNullable<ArtifactImportResult>>((resolve) => {
        const timer = setTimeout(() => settle(requestId, { failed: 'unavailable' }), timeoutMs)
        let cleanup: (() => void) | undefined
        const signal = options?.signal
        if (signal) {
          const onAbort = () => settle(requestId, { failed: 'unavailable' })
          signal.addEventListener('abort', onAbort, { once: true })
          cleanup = () => signal.removeEventListener('abort', onAbort)
        }
        pending.set(requestId, { resolve, timer, cleanup })
        Promise.resolve()
          .then(() => host.artifactImport(requestId, filePath, project))
          .catch(() => {
            settle(requestId, { failed: 'unavailable' })
          })
      })
    },
    handleHostMessage(message: unknown): boolean {
      if (
        !isRecord(message) ||
        message.type !== 'host:artifact-import' ||
        typeof message.requestId !== 'number' ||
        !Number.isSafeInteger(message.requestId)
      ) {
        return false
      }
      if (closed) return true
      const raw = message.result
      if (isRecord(raw) && typeof raw.id === 'string' && ARTIFACT_ID.test(raw.id)) {
        settle(message.requestId, { id: raw.id })
      } else if (
        isRecord(raw) &&
        typeof raw.failed === 'string' &&
        IMPORT_FAILURE_SET.has(raw.failed as ArtifactImportFailure)
      ) {
        settle(message.requestId, { failed: raw.failed as ArtifactImportFailure })
      } else {
        settle(message.requestId, { failed: 'unavailable' })
      }
      return true
    },
    close() {
      closed = true
      for (const [requestId] of [...pending]) {
        settle(requestId, { failed: 'unavailable' })
      }
    },
  }
}
