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
  type SshDraftLogin,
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
  return {
    format: check.format,
    encrypted: check.encrypted === true,
    ...(check.algorithm ? { algorithm: check.algorithm } : {}),
  }
}

export async function validateDraftLogin(
  raw: unknown,
  existingCredIds: ReadonlySet<string>,
): Promise<SshDraftLogin> {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) throw invalid()
  const data = raw as Record<string, unknown>
  if (data.kind === 'saved') {
    const allowed = new Set(['kind', 'credentialId'])
    if (Object.keys(data).some((key) => !allowed.has(key))) {
      throw new PreviewError('unexpected_field')
    }
    if (!safe(data.credentialId, 128) || !data.credentialId.trim()) throw invalid()
    if (!existingCredIds.has(data.credentialId)) throw new PreviewError('not_found')
    return { kind: 'saved', credentialId: data.credentialId }
  }
  if (data.kind !== 'typed') throw invalid()
  const checkKeys = (...keys: string[]) => {
    const allowed = new Set(['kind', 'authType', ...keys])
    if (Object.keys(data).some((key) => !allowed.has(key))) {
      throw new PreviewError('unexpected_field')
    }
  }
  switch (data.authType) {
    case 'managed_password': {
      checkKeys('password')
      const secret = password(data.password)
      if (!secret) throw invalid()
      return { kind: 'typed', authType: 'managed_password', password: secret }
    }
    case 'managed_key': {
      checkKeys('privateKey', 'keyFilePath', 'passphrase')
      if (data.privateKey !== undefined && data.keyFilePath !== undefined) throw invalid()
      const passphrase = password(data.passphrase)
      const key =
        data.keyFilePath !== undefined ? await importManagedKey(data.keyFilePath) : data.privateKey
      if (
        typeof key !== 'string' ||
        Buffer.byteLength(key) > SSH_KEY_FILE_MAX_BYTES ||
        key.includes('\0') ||
        inspectSshKeyHeader(Buffer.from(key).subarray(0, 2048)).status !== 'valid'
      ) {
        throw invalid()
      }
      const privateKey = key.trim()
      try {
        deriveSshKeyFingerprint(privateKey, passphrase)
      } catch {
        throw invalid()
      }
      return {
        kind: 'typed',
        authType: 'managed_key',
        privateKey,
        ...(passphrase ? { passphrase } : {}),
      }
    }
    case 'key_file': {
      checkKeys('keyFilePath', 'passphrase')
      const keyFilePath = selectedPath(data.keyFilePath)
      await inspectSelectedKey(keyFilePath)
      const passphrase = password(data.passphrase)
      return {
        kind: 'typed',
        authType: 'key_file',
        keyFilePath,
        ...(passphrase ? { passphrase } : {}),
      }
    }
    case 'ssh_agent': {
      checkKeys('agentProvider', 'agentSocketPath', 'agentPublicKey')
      const agentProvider = data.agentProvider === undefined ? 'system' : data.agentProvider
      if (!isValidSshAgentProvider(agentProvider)) throw invalid()
      const rawSocket = data.agentSocketPath
      if (rawSocket !== undefined && !safe(rawSocket, 4096)) throw invalid()
      const agentSocketPath = normalizeSshAgentSocketPath(rawSocket ?? '')
      if (
        (agentProvider === 'system' && agentSocketPath) ||
        ((agentProvider === 'custom' || agentSocketPath) && !isSshAgentSocketPath(agentSocketPath))
      ) {
        throw invalid()
      }
      const filter = data.agentPublicKey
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
        kind: 'typed',
        authType: 'ssh_agent',
        agentProvider,
        ...(agentSocketPath ? { agentSocketPath } : {}),
        ...(agentPublicKey ? { agentPublicKey } : {}),
      }
    }
    default:
      throw invalid()
  }
}

export async function validateInlineLogin(
  raw: unknown,
  existing: SshCredentialMeta | undefined,
  saved: SshCredentialSecret | undefined,
  encrypted: boolean,
): Promise<{ mode: 'create' | 'update'; input: SshCredentialUpsertInput }> {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) throw invalid()
  const data = raw as Record<string, unknown>
  const mode = data.mode
  if (mode !== 'create' && mode !== 'update') throw invalid()
  if (mode === 'update' && (!existing || data.id !== existing.id)) {
    throw new PreviewError('not_found')
  }
  if (mode === 'create' && data.id !== undefined) throw invalid()
  const { mode: _ignored, ...credFields } = data
  void _ignored
  const input = await credentialInput(
    credFields,
    mode === 'update' ? existing : undefined,
    mode === 'update' ? saved : undefined,
    encrypted,
  )
  return { mode, input }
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
      allowed('privateKey', 'keyFilePath', 'passphrase', 'clearPassphrase')
      if (!encrypted) throw restricted()
      if (data.privateKey !== undefined && data.keyFilePath !== undefined) throw invalid()
      if (
        data.clearPassphrase !== undefined &&
        (data.clearPassphrase !== true || data.passphrase !== undefined)
      ) {
        throw invalid()
      }
      const passphrase = password(data.passphrase)
      if (passphrase === name || saved?.passphrase === name) throw invalid()
      const key =
        data.keyFilePath !== undefined ? await importManagedKey(data.keyFilePath) : data.privateKey
      if (key === undefined && same && saved?.privateKey) {
        if (data.clearPassphrase === true) {
          try {
            deriveSshKeyFingerprint(saved.privateKey, undefined)
          } catch {
            throw invalid()
          }
          return { ...base, authType, privateKey: saved.privateKey }
        }
        if (passphrase !== undefined) {
          try {
            deriveSshKeyFingerprint(saved.privateKey, passphrase)
          } catch {
            throw invalid()
          }
          return { ...base, authType, privateKey: saved.privateKey, passphrase }
        }
        return { ...base, authType }
      }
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
      const clearPassphrase = data.clearPassphrase === true
      const passphrase =
        password(data.passphrase) ?? (keep && !clearPassphrase ? saved?.passphrase : undefined)
      if (passphrase && !encrypted) throw restricted()
      if (passphrase === name) throw invalid()
      const keyFilePath = selectedPath(keep ? existing?.keyFilePath : data.keyFilePath)
      await inspectSelectedKey(keyFilePath)
      return {
        ...base,
        authType,
        keyFilePath,
        ...(passphrase ? { passphrase } : {}),
        ...(clearPassphrase ? { clearPassphrase: true } : {}),
      }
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
