// This grant is local to one account and this installation. Neither the grant
// nor conflict resolutions participate in the portable settings collection.
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { parseSyncPreferences, type SyncPreferences } from './live-sync-options'
import { PreviewError } from './protocol'

export async function readLocalGrant(
  file: string,
  cipher: IdentityCipher,
  accountId: string,
): Promise<unknown> {
  const raw = await readJsonFile(file)
  if (raw.kind === 'missing') return
  if (
    raw.kind !== 'ok' ||
    !raw.value ||
    typeof raw.value !== 'object' ||
    !('sealed' in raw.value) ||
    typeof raw.value.sealed !== 'string' ||
    !raw.value.sealed ||
    raw.value.sealed.length > 16384 ||
    cipher.plainText()
  )
    throw new PreviewError('request_failed')
  const { result } = await cipher.decrypt(Buffer.from(raw.value.sealed, 'base64'))
  const parsed: unknown = JSON.parse(result)
  if (
    !parsed ||
    typeof parsed !== 'object' ||
    !('accountId' in parsed) ||
    parsed.accountId !== accountId ||
    !('version' in parsed) ||
    parsed.version !== 1 ||
    !('preferences' in parsed)
  )
    throw new PreviewError('request_failed')
  return parsed.preferences
}

export async function readSyncPreferences(
  file: string,
  cipher: IdentityCipher,
  accountId: string,
): Promise<SyncPreferences | undefined> {
  const value = await readLocalGrant(file, cipher, accountId)
  return value === undefined ? undefined : parseSyncPreferences(value)
}

export async function saveLocalGrant(
  file: string,
  cipher: IdentityCipher,
  accountId: string,
  preferences: unknown,
  check: () => Promise<void>,
): Promise<void> {
  if (cipher.plainText()) throw new PreviewError('operation_restricted')
  const sealed = await cipher.encrypt(JSON.stringify({ version: 1, accountId, preferences }))
  if (cipher.plainText() || !sealed.length) throw new PreviewError('operation_restricted')
  await check()
  await writeFileAtomic(file, JSON.stringify({ sealed: sealed.toString('base64') }), 0o600)
}

export async function saveSyncPreferences(
  file: string,
  cipher: IdentityCipher,
  accountId: string,
  preferences: SyncPreferences,
  check: () => Promise<void>,
): Promise<void> {
  return saveLocalGrant(file, cipher, accountId, preferences, check)
}
