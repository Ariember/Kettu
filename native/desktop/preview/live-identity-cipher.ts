// Shared system encryption cipher for GPUI live services (Account, MarketKeys, RemoteHub).
// Windows has no POSIX 0600. Use current-user DPAPI, with the input on a private
// pipe, never in the command line or environment. Never fall back to clear text.
import { execFile } from 'node:child_process'
import { join } from 'node:path'
import { NO_SYSTEM_ENCRYPTION } from '../../../src/daemon/key'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { PreviewError } from './protocol'

const system32 = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32')
const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/
const DPAPI_TIMEOUT_MS = 45_000
const DPAPI_ENVELOPE_OVERHEAD_BYTES = 64 * 1024
const MAX_DPAPI_STDOUT_BYTES = 24 * 1024 * 1024

// MarketKeys encrypts all stored secrets and OAuth states (up to 64 KiB each) in one JSON blob.
// Separate plaintext and ciphertext limits so DPAPI envelope overhead on a max-size plaintext
// never produces a persisted ciphertext that Unprotect later rejects.
export const MAX_DPAPI_PLAINTEXT_BYTES = 16 * 1024 * 1024
export const MAX_DPAPI_CIPHERTEXT_BYTES = MAX_DPAPI_PLAINTEXT_BYTES + DPAPI_ENVELOPE_OVERHEAD_BYTES

export type DpapiMethod = 'Protect' | 'Unprotect'
export type DpapiRunner = (method: DpapiMethod, input: Buffer) => Promise<Buffer>

function runWindowsDpapi(method: DpapiMethod, input: Buffer): Promise<Buffer> {
  const script = [
    "$ErrorActionPreference = 'Stop'",
    "$ProgressPreference = 'SilentlyContinue'",
    'Add-Type -AssemblyName System.Security',
    '$bytes = [Convert]::FromBase64String([Console]::In.ReadToEnd().Trim())',
    `$result = [System.Security.Cryptography.ProtectedData]::${method}($bytes, $null, 'CurrentUser')`,
    '[Console]::Out.Write([Convert]::ToBase64String($result))',
  ].join('; ')
  return new Promise((resolve, reject) => {
    let settled = false
    const failed = (): void => {
      if (settled) return
      settled = true
      reject(new PreviewError('request_failed'))
    }
    const child = execFile(
      join(system32, 'WindowsPowerShell', 'v1.0', 'powershell.exe'),
      ['-NoProfile', '-NonInteractive', '-Command', script],
      { windowsHide: true, timeout: DPAPI_TIMEOUT_MS, maxBuffer: MAX_DPAPI_STDOUT_BYTES },
      (error, output) => {
        if (settled) return
        if (error || typeof output !== 'string') return failed()
        const trimmed = output.trim()
        if (method === 'Protect' && trimmed.length === 0) return failed()
        if (trimmed.length > 0 && (trimmed.length % 4 !== 0 || !BASE64_RE.test(trimmed))) {
          return failed()
        }
        settled = true
        resolve(Buffer.from(trimmed, 'base64'))
      },
    )
    child.on('error', failed)
    if (!child.stdin) {
      failed()
      return
    }
    child.stdin.on('error', failed).end(input.toString('base64'))
  })
}

export function createWindowsDpapiCipher(runner: DpapiRunner = runWindowsDpapi): IdentityCipher {
  const invoke = async (method: DpapiMethod, input: Buffer): Promise<Buffer> => {
    const maxInput = method === 'Protect' ? MAX_DPAPI_PLAINTEXT_BYTES : MAX_DPAPI_CIPHERTEXT_BYTES
    const maxOutput = method === 'Protect' ? MAX_DPAPI_CIPHERTEXT_BYTES : MAX_DPAPI_PLAINTEXT_BYTES
    if (input.length > maxInput || (method === 'Unprotect' && input.length === 0)) {
      throw new PreviewError('request_failed')
    }
    try {
      const output = await runner(method, input)
      if (!Buffer.isBuffer(output) || output.length > maxOutput) {
        throw new PreviewError('request_failed')
      }
      if (method === 'Protect' && output.length === 0) {
        throw new PreviewError('request_failed')
      }
      return output
    } catch {
      throw new PreviewError('request_failed')
    }
  }
  return {
    available: async () => true,
    plainText: () => false,
    encrypt: (value) => invoke('Protect', Buffer.from(value, 'utf8')),
    decrypt: async (value) => ({
      result: (await invoke('Unprotect', value)).toString('utf8'),
      shouldReEncrypt: false,
    }),
  }
}

export const liveIdentityCipher: IdentityCipher =
  process.platform === 'win32' ? createWindowsDpapiCipher() : NO_SYSTEM_ENCRYPTION
