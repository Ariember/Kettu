import {
  openZipBuffer,
  zipPages,
  type NativeZipEntry,
  type NativeZipReaderHandle,
} from '../native-zip'

// Use the same archive limits when inspecting a document and when adding workbook parts.
export const OFFICE_ZIP_LIMITS = {
  maxEntries: 10_000,
  maxTotalBytes: 256 * 1024 * 1024,
  maxEntryBytes: 128 * 1024 * 1024,
  maxCdBytes: 16 * 1024 * 1024,
}

export async function withOfficeZip<T>(
  bytes: Uint8Array,
  inspect: (
    reader: NativeZipReaderHandle,
    parts: ReadonlyMap<string, NativeZipEntry>,
  ) => Promise<T>,
): Promise<T> {
  const reader = await openZipBuffer(bytes, OFFICE_ZIP_LIMITS)
  try {
    // Match the document importer: the last directory entry for a part wins.
    const parts = new Map<string, NativeZipEntry>()
    for await (const page of zipPages(reader)) {
      for (const entry of page) parts.set(entry.path, entry)
    }
    return await inspect(reader, parts)
  } finally {
    await reader.close()
  }
}
