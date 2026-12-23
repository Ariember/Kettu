// A trust decision is only about a key the local vault already saw for this
// server. The client cannot supply a public key payload, name another endpoint,
// override a known_hosts path or bypass a changed-key warning.
import { serverSignInMode, type ManagedSshServer, type SshTestResult } from '@shared/ssh-vault'
import { formatKnownHostsHostPattern } from '../../../src/host-services/ssh-known-hosts'
import { formatHostKeyFingerprint } from '../../../src/host-services/ssh-secrets'

const ALGORITHM = /^[A-Za-z0-9._@+-]{1,128}$/
const FINGERPRINT = /^SHA256:[a-zA-Z0-9+/]{43}$/

export interface KeyReview {
  algorithm: string
  fingerprint: string
  expected: string | null
}

export function isValidHostKeyDigest(algorithm: unknown, fingerprint: unknown): boolean {
  return (
    typeof algorithm === 'string' &&
    ALGORITHM.test(algorithm) &&
    typeof fingerprint === 'string' &&
    FINGERPRINT.test(fingerprint)
  )
}

export function currentServerResult(
  server: ManagedSshServer | undefined,
  result: SshTestResult,
): boolean {
  return (
    !!server &&
    server.id === result.serverId &&
    server.alias === result.alias &&
    server.host === result.host &&
    server.port === result.port &&
    server.username === result.username
  )
}

/** Only a validated public digest and the location category leave the vault.
 * Never return the known_hosts filename or the public key payload. */
export function trustedKey(server: ManagedSshServer) {
  const key = server.hostKey
  if (!key || !ALGORITHM.test(key.algorithm) || !FINGERPRINT.test(key.fingerprint)) return null
  const source = key.trustSource ?? 'vault'
  if (source !== 'user_known_hosts' && source !== 'kettu_known_hosts' && source !== 'vault')
    return null
  return { algorithm: key.algorithm, fingerprint: key.fingerprint, source }
}

export function keyReview(server: ManagedSshServer): KeyReview | null {
  const check = server.lastCheck
  if (!check || (check.status !== 'new_host_key' && check.status !== 'host_key_changed'))
    return null
  const key = check.offeredKey
  if (!key || !ALGORITHM.test(key.algorithm) || !FINGERPRINT.test(key.fingerprint)) return null
  const previous = check.expectedKey?.fingerprint ?? server.hostKey?.fingerprint ?? null
  if (check.status === 'host_key_changed' && !previous) return null
  if (previous && (!FINGERPRINT.test(previous) || previous === key.fingerprint)) return null
  if (serverSignInMode(server) === 'ssh_config') {
    const host = formatKnownHostsHostPattern(server.host, server.port)
    const payload = key.publicKeyBase64
    if (key.hostPattern !== undefined && key.hostPattern.toLowerCase() !== host) return null
    if (!payload || payload.length > 16384 || !/^[a-zA-Z0-9+/]+={0,2}$/.test(payload)) return null
    const bytes = Buffer.from(payload, 'base64')
    if (
      bytes.length <= 4 + key.algorithm.length ||
      bytes.readUInt32BE(0) !== key.algorithm.length ||
      !bytes.subarray(4, 4 + key.algorithm.length).equals(Buffer.from(key.algorithm)) ||
      formatHostKeyFingerprint(bytes) !== key.fingerprint
    )
      return null
  }
  return { algorithm: key.algorithm, fingerprint: key.fingerprint, expected: previous }
}
