// Only the live Windows desktop supplies this port. Neither clipboard contents
// nor the native handle cross the workbench or plugin protocols.
import { setTimeout as delay } from 'node:timers/promises'
import {
  REMOTE_DESKTOP_CLIPBOARD_CHARS,
  type RemoteDesktopOwnClipboard,
} from '@shared/remote-desktop-clipboard'
import { hostKernel, type HostKernel } from '../../../src/agent-host/native-kernel'

// A foreground application may hold the clipboard while it finishes a paste.
// Match the host's one-second contention budget and keep waits off the worker.
const RETRY_MS = 20
const WAIT_MS = 1_000

export function windowsRemoteClipboard(
  access: HostKernel['remoteDesktopClipboard'],
): RemoteDesktopOwnClipboard {
  const request = async (text?: string, signal?: AbortSignal) => {
    const until = performance.now() + WAIT_MS
    do {
      signal?.throwIfAborted()
      const result = await access(text, signal)
      if (result.kind !== 'busy') return result
      await delay(RETRY_MS, undefined, { signal })
    } while (performance.now() < until)
    throw new Error('Another application holds the clipboard')
  }
  return {
    async read(signal) {
      const value = await request(undefined, signal)
      if (value.kind === 'written') throw new Error('Unexpected clipboard read response')
      return value
    },
    async write(text, signal) {
      if (!text || text.includes('\0') || text.length > REMOTE_DESKTOP_CLIPBOARD_CHARS) {
        throw new Error('Invalid remote clipboard text')
      }
      if ((await request(text, signal)).kind !== 'written') {
        throw new Error('Clipboard write failed')
      }
    },
  }
}

export function remoteClipboard(): RemoteDesktopOwnClipboard | undefined {
  if (process.platform !== 'win32') return undefined
  return windowsRemoteClipboard(hostKernel().remoteDesktopClipboard)
}
