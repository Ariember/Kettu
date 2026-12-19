// The local GPUI host validates an explicitly selected key before SshVault
// writes anything. Failed validation must not invalidate the encrypted vault.
import { constants } from 'node:fs'
import { lstat, open } from 'node:fs/promises'
import {
  isValidSshAgentProvider,
  normalizeSshAgentSocketPath,
  normalizeSshKeyFilePath,
  type SshCredentialMeta,
  type SshCredentialSecret,
  type SshCredentialUpsertInput,
} from '@shared/ssh-vault'
import {
  inspectLocalSshKeyFile,
  inspectSshKeyHeader,
  resolveLocalSshKeyPath,
  SSH_KEY_FILE_MAX_BYTES,
} from '../../../src/host-services/ssh-key-file'
import {
  deriveSshKeyFingerprint,
  parseSshPublicKeyFilter,
} from '../../../src/host-services/ssh-secrets'
import { isSshAgentSocketPath } from '../../../src/host-services/ssh-vault'
import { PreviewError } from './protocol'

const invalid = () => new PreviewError('invalid_request')
const restricted = () => new PreviewError('operation_restricted')

function safe(value: unknown, limit: number): value is string {
  return typeof value === 'string' && value.length <= limit && !/[\p{Cc}\ud800-\udfff]/u.test(value)
}

function password(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (
    typeof value !== 'string' ||
    !value ||
    /[\0\r\n\ud800-\udfff]/u.test(value) ||
    Buffer.byteLength(value) > 4096
  )
    throw invalid()
  return value
}

function selectedPath(value: unknown): string {
  if (!safe(value, 4096)) throw invalid()
  const normalized = normalizeSshKeyFilePath(value)
  const resolved = resolveLocalSshKeyPath(normalized)
  if (
    !resolved ||
    /^[/\\]{2}/u.test(resolved) ||
    (process.platform === 'win32' && resolved.slice(2).includes(':'))
  )
    throw invalid()
  return resolved
}

async function localFile(file: string) {
  const entry = await lstat(file).catch(() => null)
  if (
    !entry ||
    !entry.isFile() ||
    entry.isSymbolicLink() ||
    entry.nlink !== 1 ||
    entry.size < 1 ||
    entry.size > SSH_KEY_FILE_MAX_BYTES
  )
    throw invalid()
  return entry
}

async function importManagedKey(raw: unknown) {
  const path = selectedPath(raw)
  const entry = await localFile(path)
  const file = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0)).catch(() => null)
  if (!file) throw invalid()
  try {
    const opened = await file.stat()
    if (
      !opened.isFile() ||
      opened.nlink !== 1 ||
      opened.ino !== entry.ino ||
      opened.dev !== entry.dev ||
      opened.size !== entry.size
    )
      throw invalid()
    const buffer = Buffer.alloc(entry.size + 1)
    try {
      const read = await file.read(buffer, 0, buffer.length, 0)
      if (read.bytesRead !== entry.size) throw invalid()
      return buffer.toString('utf8', 0, read.bytesRead)
    } finally {
      buffer.fill(0)
    }
  } catch {
    throw invalid()
  } finally {
    await file.close()
  }
}

export async function inspectSelectedKey(raw: unknown) {
  const file = selectedPath(raw)
  await localFile(file)
  const check = await inspectLocalSshKeyFile(file)
  if (check.status !== 'valid') throw invalid()
  // Only header metadata is safe to return to GPUI.
  return { format: check.format, encrypted: check.encrypted === true }
}

export async function credentialInput(
  data: Record<string, unknown>,
  existing: SshCredentialMeta | undefined,
  saved: SshCredentialSecret | undefined,
  encrypted: boolean,
): Promise<SshCredentialUpsertInput> {
  if (!safe(data.name, 80) || !data.name.trim() || /PRIVATE KEY/i.test(data.name)) throw invalid()
  const name = data.name.trim()
  const allowed = (...keys: string[]) => {
    const known = new Set([
      'action',
      'expectedRevision',
      'confirmed',
      'id',
      'name',
      'authType',
      ...keys,
    ])
    if (Object.keys(data).some((key) => !known.has(key))) throw new PreviewError('unexpected_field')
  }
  const base = { ...(existing ? { id: existing.id } : {}), name }
  const { authType } = data
  const same = existing?.authType === authType
  switch (authType) {
    case 'managed_password': {
      allowed('password')
      if (!encrypted) throw restricted()
      const secret = password(data.password)
      if ((!secret && (!same || !saved?.password)) || name === secret || name === saved?.password)
        throw invalid()
      return { ...base, authType, ...(secret ? { password: secret } : {}) }
    }
    case 'managed_key': {
      allowed('privateKey', 'keyFilePath', 'passphrase')
      if (!encrypted) throw restricted()
      if (data.privateKey !== undefined && data.keyFilePath !== undefined) throw invalid()
      const passphrase = password(data.passphrase)
      if (passphrase === name || saved?.passphrase === name) throw invalid()
      const key =
        data.keyFilePath !== undefined ? await importManagedKey(data.keyFilePath) : data.privateKey
      if (key === undefined && same && saved?.privateKey && !passphrase)
        return { ...base, authType }
      if (
        typeof key !== 'string' ||
        Buffer.byteLength(key) > SSH_KEY_FILE_MAX_BYTES ||
        key.includes('\0') ||
        inspectSshKeyHeader(Buffer.from(key).subarray(0, 2048)).status !== 'valid'
      )
        throw invalid()
      const privateKey = key.trim()
      try {
        deriveSshKeyFingerprint(privateKey, passphrase)
      } catch {
        throw invalid()
      }
      return { ...base, authType, privateKey, ...(passphrase ? { passphrase } : {}) }
    }
    case 'key_file': {
      allowed('keyFilePath', 'passphrase', 'clearPassphrase')
      if (
        data.clearPassphrase !== undefined &&
        (data.clearPassphrase !== true || data.passphrase !== undefined)
      )
        throw invalid()
      const keep = same && data.keyFilePath === undefined
      const passphrase =
        password(data.passphrase) ?? (keep && !data.clearPassphrase ? saved?.passphrase : undefined)
      if (passphrase && !encrypted) throw restricted()
      if (passphrase === name) throw invalid()
      const keyFilePath = selectedPath(keep ? existing?.keyFilePath : data.keyFilePath)
      await inspectSelectedKey(keyFilePath)
      return { ...base, authType, keyFilePath, ...(passphrase ? { passphrase } : {}) }
    }
    case 'ssh_agent': {
      allowed('agentProvider', 'agentSocketPath', 'agentPublicKey')
      const agentProvider = data.agentProvider === undefined ? 'system' : data.agentProvider
      if (!isValidSshAgentProvider(agentProvider)) throw invalid()
      const rawSocket =
        data.agentSocketPath === undefined && same && existing?.agentProvider === agentProvider
          ? (existing.agentSocketPath ?? '')
          : data.agentSocketPath
      if (rawSocket !== undefined && !safe(rawSocket, 4096)) throw invalid()
      const agentSocketPath = normalizeSshAgentSocketPath(rawSocket ?? '')
      if (
        (agentProvider === 'system' && agentSocketPath) ||
        ((agentProvider === 'custom' || agentSocketPath) && !isSshAgentSocketPath(agentSocketPath))
      )
        throw invalid()
      const filter =
        data.agentPublicKey === undefined && same ? existing?.agentPublicKey : data.agentPublicKey
      if (filter !== undefined && !safe(filter, 16384)) throw invalid()
      let agentPublicKey: string | undefined
      if (filter?.trim()) {
        try {
          agentPublicKey = parseSshPublicKeyFilter(filter).normalized
        } catch {
          throw invalid()
        }
      }
      return {
        ...base,
        authType,
        agentProvider,
        ...(agentSocketPath ? { agentSocketPath } : {}),
        ...(agentPublicKey ? { agentPublicKey } : {}),
      }
    }
    default:
      throw invalid()
  }
}
