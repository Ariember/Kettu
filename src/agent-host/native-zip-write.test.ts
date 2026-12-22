import JSZip from 'jszip'
import { describe, expect, it } from 'vitest'
import { openZipBuffer, readZipEntry, type NativeZipEntry } from './native-zip'
import { NativeZipWriteError, writeZipBuffer } from './native-zip-write'

describe('writeZipBuffer', () => {
  it('writes portable ZIP32 archives with DEFLATE, STORE, directories, empty files, and UTF-8 paths', async () => {
    const repeated = Buffer.from(
      'Kettu native ZIP writer round-trip payload!\n'.repeat(120),
      'utf8',
    )
    const binary = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x00, 0xff, 0x10, 0x20])
    const mtimeMs = Date.UTC(2026, 5, 15, 14, 30, 20)

    const archive = await writeZipBuffer(
      [
        { path: 'assets/', data: Buffer.alloc(0), kind: 'directory', mtimeMs },
        { path: 'assets/说明.txt', data: repeated, compression: 'deflate', mode: 0o644, mtimeMs },
        { path: 'assets/raw.bin', data: binary, compression: 'store', mode: 0o100755, mtimeMs },
        { path: 'empty.css', data: Buffer.alloc(0), compression: 'deflate' },
      ],
      { compression: 'deflate', level: 6 },
    )

    // Verify with the native reader (openZipBuffer + paginated entries + readZipEntry CRC check).
    const reader = await openZipBuffer(archive)
    try {
      const entries: NativeZipEntry[] = []
      for (let offset = 0; ;) {
        const page = reader.entries(offset)
        if (page.length === 0) break
        entries.push(...page)
        offset += page.length
      }
      expect(entries.map((entry) => [entry.path, entry.kind])).toEqual([
        ['assets/', 'directory'],
        ['assets/说明.txt', 'file'],
        ['assets/raw.bin', 'file'],
        ['empty.css', 'file'],
      ])
      expect(entries[2]!.mode & 0o777).toBe(0o755)
      expect(await readZipEntry(reader, entries[1]!, repeated.byteLength)).toEqual(repeated)
      expect(await readZipEntry(reader, entries[2]!, binary.byteLength)).toEqual(binary)
      expect(await readZipEntry(reader, entries[3]!, 0)).toEqual(Buffer.alloc(0))
    } finally {
      await reader.close()
    }

    // Verify compatibility with an independent ZIP reader with CRC-32 validation enabled.
    const parsed = await JSZip.loadAsync(archive, { checkCRC32: true })
    expect(parsed.files['assets/']?.dir).toBe(true)
    expect(await parsed.file('assets/说明.txt')!.async('nodebuffer')).toEqual(repeated)
    expect(await parsed.file('assets/raw.bin')!.async('nodebuffer')).toEqual(binary)
    expect(await parsed.file('empty.css')!.async('nodebuffer')).toEqual(Buffer.alloc(0))
  })

  it('rejects unsafe paths and duplicate names before exporting an archive', async () => {
    for (const path of ['../data', 'x/../data', '/absolute', 'C:/data', 'x\\data', 'a//b']) {
      await expect(writeZipBuffer([{ path, data: 'x' }])).rejects.toMatchObject({
        code: 'INVALID_ARG',
      })
    }
    await expect(
      writeZipBuffer([
        { path: 'a', data: 'x' },
        { path: 'a', data: 'y' },
      ]),
    ).rejects.toMatchObject({ code: 'INVALID_ARG' })
  })

  it('enforces entry count, input/output byte limits, and argument validation', async () => {
    await expect(
      writeZipBuffer(
        [
          { path: 'a.txt', data: 'a' },
          { path: 'b.txt', data: 'b' },
        ],
        { maxEntries: 1 },
      ),
    ).rejects.toMatchObject({ name: 'NativeZipWriteError', code: 'TOO_MANY_ENTRIES' })

    await expect(
      writeZipBuffer([{ path: 'big.bin', data: Buffer.alloc(64, 1) }], { maxTotalBytes: 32 }),
    ).rejects.toMatchObject({ name: 'NativeZipWriteError', code: 'TOO_LARGE' })

    await expect(
      writeZipBuffer([{ path: 'big.bin', data: Buffer.alloc(64, 1), compression: 'store' }], {
        maxOutputBytes: 80,
      }),
    ).rejects.toMatchObject({ name: 'NativeZipWriteError', code: 'TOO_LARGE' })

    await expect(writeZipBuffer([{ path: '', data: 'x' }])).rejects.toBeInstanceOf(
      NativeZipWriteError,
    )
    await expect(
      writeZipBuffer([{ path: 'dir/', data: 'non-empty', kind: 'directory' }]),
    ).rejects.toMatchObject({ name: 'NativeZipWriteError', code: 'INVALID_ARG' })
    await expect(
      writeZipBuffer([{ path: 'link', data: 'target', mode: 0o120777 }]),
    ).rejects.toMatchObject({ name: 'NativeZipWriteError', code: 'INVALID_ARG' })
  })
})
