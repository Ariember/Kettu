// Transparent three-format codec for `entries` rows in threads.db:
// 1. Binary zstd in `entries.json_zstd` (with `entries.json = ''`), enabled only when opted in.
// 2. Legacy gzip+base64 (`KTGZ:` prefix) in `entries.json` for entries without stored blob refs.
// 3. Plaintext UTF-8 JSON in `entries.json`.

import type { SqliteOutputValue } from '../native-sqlite'
import {
  constants as zlibConstants,
  gunzipSync,
  gzipSync,
  zstdCompressSync,
  zstdDecompressSync,
} from 'node:zlib'
import { mapRefs } from './model'

/**
 * Minimum payload size (SQLite's 4 KB page size) before eligible settled tool, thought, and agent
 * entries are compressed.
 */
export const COMPRESS_ENTRY_MIN_CHARS = 4 * 1024
export const ENTRY_GZIP_PREFIX = 'KTGZ:'
export const ENTRY_ZSTD_LEVEL = 3
/** Compression is adopted only when the encoded size saves at least 15% over plaintext. */
export const ENTRY_COMPRESS_MAX_RATIO = 0.85

export type EntryStorageFormat = 'legacy' | 'zstd'
export type StoredEntryFormat = 'zstd' | 'ktgz' | 'plain'

export interface EntryCodecOptions {
  /** Storage format for newly encoded `entries` rows. Defaults to `'legacy'`. */
  format?: EntryStorageFormat
  /** Compression level for zstd when `format === 'zstd'`. Defaults to 3. */
  zstdLevel?: number
}

export interface EncodedEntryColumns {
  json: string
  jsonZstd: Uint8Array<ArrayBuffer> | null
}

export function isRefWithStoredBlob(ref: Record<string, unknown>): boolean {
  if (typeof ref.blob === 'string' && ref.blob !== '') return true
  if (ref.kind === 'attachment' && typeof ref.attachment === 'object' && ref.attachment !== null) {
    const blob = (ref.attachment as { blob?: unknown }).blob
    if (typeof blob === 'string' && blob !== '') return true
  }
  return false
}

export function hasStoredBlobRef(entry: Record<string, unknown>): boolean {
  let found = false
  mapRefs(entry, (ref) => {
    if (!found && isRefWithStoredBlob(ref)) found = true
    return ref
  })
  return found
}

export function isCompressibleEntry(entry: Record<string, unknown>): boolean {
  if (entry.kind === 'tool') return true
  if (entry.kind === 'agent' || entry.kind === 'thought') return entry.streaming === false
  return false
}

/**
 * Encodes an entry using the legacy TEXT-only format (`KTGZ:` gzip+base64 for >= 4 KB settled
 * tool/thought/agent rows without stored blob refs, plaintext otherwise). Also used for tables
 * without a `json_zstd` column such as `set_aside`.
 */
export function encodeLegacyEntryJson(
  entry: Record<string, unknown>,
  json: string,
  knownHasStoredBlob?: boolean,
): string {
  if (
    !isCompressibleEntry(entry) ||
    json.length < COMPRESS_ENTRY_MIN_CHARS ||
    (knownHasStoredBlob ?? hasStoredBlobRef(entry))
  ) {
    return json
  }
  const raw = Buffer.from(json, 'utf8')
  const compressed = gzipSync(raw, { level: 3 })
  const encoded = `${ENTRY_GZIP_PREFIX}${compressed.toString('base64')}`
  return encoded.length < json.length * ENTRY_COMPRESS_MAX_RATIO ? encoded : json
}

/**
 * Encodes an `entries` row according to `options.format`:
 * - `'legacy'` (default): delegates to `encodeLegacyEntryJson` and leaves `jsonZstd = null`.
 * - `'zstd'`: compresses settled tool/thought/agent rows >= 4 KB (including entries with stored
 *   blob refs) into `jsonZstd` with `json = ''` when compression saves at least 15%, otherwise
 *   stores plaintext JSON.
 */
export function encodeStoredEntry(
  entry: Record<string, unknown>,
  json: string,
  options?: EntryCodecOptions & { knownHasStoredBlob?: boolean },
): EncodedEntryColumns {
  if ((options?.format ?? 'legacy') !== 'zstd') {
    return {
      json: encodeLegacyEntryJson(entry, json, options?.knownHasStoredBlob),
      jsonZstd: null,
    }
  }
  if (!isCompressibleEntry(entry)) {
    return { json, jsonZstd: null }
  }
  const raw = Buffer.from(json, 'utf8')
  if (raw.byteLength < COMPRESS_ENTRY_MIN_CHARS) {
    return { json, jsonZstd: null }
  }
  const level = options?.zstdLevel ?? ENTRY_ZSTD_LEVEL
  const compressed = zstdCompressSync(raw, {
    params: { [zlibConstants.ZSTD_c_compressionLevel]: level },
  })
  if (compressed.byteLength <= raw.byteLength * ENTRY_COMPRESS_MAX_RATIO) {
    return {
      json: '',
      jsonZstd: new Uint8Array(compressed),
    }
  }
  return { json, jsonZstd: null }
}

/** Identifies which on-disk encoding a row uses, or null when malformed. */
export function detectStoredEntryFormat(
  json: SqliteOutputValue | undefined,
  jsonZstd?: SqliteOutputValue | Uint8Array | undefined,
): StoredEntryFormat | null {
  if (jsonZstd !== null && jsonZstd !== undefined) {
    return jsonZstd instanceof Uint8Array && jsonZstd.byteLength > 0 ? 'zstd' : null
  }
  if (typeof json !== 'string') return null
  return json.startsWith(ENTRY_GZIP_PREFIX) ? 'ktgz' : 'plain'
}

/** Decodes a legacy TEXT-only column (`KTGZ:` or plaintext JSON). */
export function decodeStoredEntryJson(value: SqliteOutputValue | undefined): string | null {
  if (typeof value !== 'string') return null
  if (!value.startsWith(ENTRY_GZIP_PREFIX)) return value
  try {
    return gunzipSync(Buffer.from(value.slice(ENTRY_GZIP_PREFIX.length), 'base64')).toString('utf8')
  } catch {
    return null
  }
}

/**
 * Decodes an `entries` row across all three supported formats:
 * 1. `json_zstd` non-null BLOB -> zstd decompress to UTF-8 JSON string.
 * 2. `json` with `KTGZ:` prefix -> base64 decode + gunzip to UTF-8 JSON string.
 * 3. Plaintext UTF-8 JSON string.
 * Returns null if the row payload is corrupt or unreadable.
 */
export function decodeStoredEntryRow(
  json: SqliteOutputValue | undefined,
  jsonZstd?: SqliteOutputValue | Uint8Array | undefined,
): string | null {
  if (jsonZstd !== null && jsonZstd !== undefined) {
    if (!(jsonZstd instanceof Uint8Array) || jsonZstd.byteLength === 0) return null
    try {
      return zstdDecompressSync(jsonZstd).toString('utf8')
    } catch {
      return null
    }
  }
  return decodeStoredEntryJson(json)
}

/** Returns the stored payload size in bytes for either `json_zstd` or `json`. */
export function storedEntryByteLength(
  json: SqliteOutputValue | undefined,
  jsonZstd?: SqliteOutputValue | Uint8Array | undefined,
): number {
  if (jsonZstd instanceof Uint8Array && jsonZstd.byteLength > 0) return jsonZstd.byteLength
  return typeof json === 'string' ? Buffer.byteLength(json, 'utf8') : 0
}

/** Schema v20 migration: nullable binary zstd column on `entries` plus `blob_refs` index table. */
export const STORAGE_V2_MIGRATION = `
  ALTER TABLE entries ADD COLUMN json_zstd BLOB;
  CREATE TABLE IF NOT EXISTS blob_refs (
    session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
    hash       TEXT NOT NULL,
    mime       TEXT NOT NULL,
    size       INTEGER NOT NULL,
    PRIMARY KEY (session_id, hash)
  ) STRICT, WITHOUT ROWID;
  CREATE INDEX IF NOT EXISTS blob_refs_by_hash ON blob_refs (hash);
`
