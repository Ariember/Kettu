// Shared system encryption cipher for GPUI live services (Account, MarketKeys, RemoteHub).
// Windows has no POSIX 0600. Use current-user DPAPI in-process through the Rust host kernel
// (`CryptProtectData`/`CryptUnprotectData`), wire-compatible with .NET `ProtectedData`.
// Never fall back to clear text.
import { hostKernel } from '../../../src/agent-host/native-kernel'
import { NO_SYSTEM_ENCRYPTION } from '../../../src/daemon/key'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { PreviewError } from './protocol'

const DPAPI_ENVELOPE_OVERHEAD_BYTES = 64 * 1024

// MarketKeys encrypts all stored secrets and OAuth states (up to 64 KiB each) in one JSON blob.
// Separate plaintext and ciphertext limits so DPAPI envelope overhead on a max-size plaintext
// never produces a persisted ciphertext that Unprotect later rejects.
export const MAX_DPAPI_PLAINTEXT_BYTES = 16 * 1024 * 1024
export const MAX_DPAPI_CIPHERTEXT_BYTES = MAX_DPAPI_PLAINTEXT_BYTES + DPAPI_ENVELOPE_OVERHEAD_BYTES

export type DpapiMethod = 'Protect' | 'Unprotect'
export type DpapiRunner = (method: DpapiMethod, input: Buffer) => Promise<Buffer>

async function runWindowsDpapi(method: DpapiMethod, input: Buffer): Promise<Buffer> {
  try {
    const kernel = hostKernel()
    return method === 'Protect'
      ? await kernel.dpapiProtect(input)
      : await kernel.dpapiUnprotect(input)
  } catch {
    throw new PreviewError('request_failed')
  }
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
