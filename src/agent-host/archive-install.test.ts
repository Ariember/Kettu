import {
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  readlink,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { crc32, deflateRawSync, gzipSync } from 'node:zlib'
import JSZip from 'jszip'
import { afterEach, describe, expect, it } from 'vitest'
import { extractArchive, extractSingleTarGzEntry, normalizeArchiveEntry } from './archive-install'

const dirs: string[] = []

async function tempDir(): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'kettu-archive-install-'))
  dirs.push(dir)
  return dir
}

/** Sets every central directory entry's external file attributes in a zip buffer. */
function withExternalFileAttributes(zipBuffer: Buffer, attributes: number): Buffer {
  const buf = Buffer.from(zipBuffer)
  const eocdOffset = buf.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]))
  if (eocdOffset < 0) throw new Error('missing end of central directory record')
  const cdOffset = buf.readUInt32LE(eocdOffset + 16)
  const cdSize = buf.readUInt32LE(eocdOffset + 12)
  let offset = cdOffset
  while (offset < cdOffset + cdSize) {
    if (buf.readUInt32LE(offset) !== 0x02014b50) {
      throw new Error(`unexpected central directory signature at ${offset}`)
    }
    buf.writeUInt32LE(attributes, offset + 38)
    const nameLen = buf.readUInt16LE(offset + 28)
    const extraLen = buf.readUInt16LE(offset + 30)
    const commentLen = buf.readUInt16LE(offset + 32)
    offset += 46 + nameLen + extraLen + commentLen
  }
  return buf
}

interface TestTarEntry {
  name: string
  type?: '0' | '1' | '2' | '5' | 'L' | 'K' | 'x' | 'g'
  content?: Buffer | string
  mode?: number
  linkname?: string
}

function buildTarHeader(
  name: string,
  type: string,
  size: number,
  mode: number,
  linkname?: string,
): Buffer {
  const header = Buffer.alloc(512, 0)
  Buffer.from(name, 'utf8').copy(header, 0, 0, 100)
  header.write(`${mode.toString(8).padStart(7, '0')}\0`, 100, 8, 'ascii')
  header.write('0000000\0', 108, 8, 'ascii')
  header.write('0000000\0', 116, 8, 'ascii')
  header.write(`${size.toString(8).padStart(11, '0')}\0`, 124, 12, 'ascii')
  header.write('00000000000\0', 136, 12, 'ascii')
  header.fill(0x20, 148, 156)
  header[156] = type.charCodeAt(0)
  if (linkname) {
    Buffer.from(linkname, 'utf8').copy(header, 157, 0, 100)
  }
  header.write('ustar\0', 257, 6, 'ascii')
  header.write('00', 263, 2, 'ascii')
  let sum = 0
  for (let i = 0; i < 512; i++) sum += header[i]!
  header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'ascii')
  return header
}

function appendTarBlock(blocks: Buffer[], data: Buffer): void {
  if (data.length === 0) return
  blocks.push(data)
  const pad = (512 - (data.length % 512)) % 512
  if (pad > 0) blocks.push(Buffer.alloc(pad, 0))
}

/** Builds a raw POSIX tar buffer without path sanitization so security tests can craft malicious entries. */
function buildTar(entries: readonly TestTarEntry[]): Buffer {
  const blocks: Buffer[] = []
  for (const entry of entries) {
    const type = entry.type ?? '0'
    const data =
      type === '0' || type === 'L' || type === 'K' || type === 'x' || type === 'g'
        ? Buffer.isBuffer(entry.content)
          ? entry.content
          : Buffer.from(entry.content ?? '', 'utf8')
        : Buffer.alloc(0)
    const nameBytes = Buffer.from(entry.name, 'utf8')
    if (nameBytes.length > 100) {
      const meta = Buffer.concat([nameBytes, Buffer.from([0])])
      blocks.push(buildTarHeader('././@LongLink', 'L', meta.length, 0o644))
      appendTarBlock(blocks, meta)
    }
    if (entry.linkname && Buffer.byteLength(entry.linkname, 'utf8') > 100) {
      const meta = Buffer.concat([Buffer.from(entry.linkname, 'utf8'), Buffer.from([0])])
      blocks.push(buildTarHeader('././@LongLink', 'K', meta.length, 0o644))
      appendTarBlock(blocks, meta)
    }
    const mode = entry.mode ?? (type === '5' ? 0o755 : 0o644)
    blocks.push(buildTarHeader(entry.name, type, data.length, mode, entry.linkname))
    appendTarBlock(blocks, data)
  }
  blocks.push(Buffer.alloc(1024, 0))
  return Buffer.concat(blocks)
}

function buildPaxRecord(key: string, value: string): Buffer {
  const body = ` ${key}=${value}\n`
  let len = Buffer.byteLength(body, 'utf8') + 1
  for (;;) {
    const full = `${len}${body}`
    const actual = Buffer.byteLength(full, 'utf8')
    if (actual === len) return Buffer.from(full, 'utf8')
    len = actual
  }
}

// Deterministic bzip2-compressed tar fixtures so tests run cross-platform without system `bzip2`.
const VALID_BZ2 = Buffer.from(
  'QlpoOTFBWSZTWXRU3PkAAFPfgcqQaAP/gAAHRgF+555wABAoiDAA2AYDRkNBhANANNAAGA0ZDQYQDQDTQAAkkIp5qnoaT1Gyh5QaeKepoybamRszb827rGkMDVcnJ8RJFjuEX8kWxGNwje61yVKIpIYEUfb0b+Gtg+clCUr3zoddoOvY0GIYFaLmQKtDCBcfrLHOdArsKGqHxgoNxYkbHwnfa/JsE1Km9yYI1KhhnOEYq9HNLMeNT6/y81qac10XfMdF+/P+lANoeDFSrBl3aMuqiiE+FjGqMVQiUpMSiVr0Quwu5IpwoSDoqbny',
  'base64',
)
const TRAVERSAL_BZ2 = Buffer.from(
  'QlpoOTFBWSZTWctfN4kAABrdgMmAQAP9gAAIdiHe0AgIIABUZiaPUaNDaj0TEHkEokNAaeoAGgEaTX4SVEBli6cuqoegKC7KzF6jPEmUQycgwTWJbkGi7uipT38U8yNAZH40BOFKsLuSKcKEhlr5vEg=',
  'base64',
)
const HARDLINK_BZ2 = Buffer.from(
  'QlpoOTFBWSZTWcu3hVYAAE1bgMmAQAH3gAJAbq3ewAiIIAB0EqamQAAAA0PUEpINGgPUAA0AueOPgZpBGAijxRwLQjiQEYAwnmXKtoI0QGGJAML2uSK2lmFg6qKURAuOk87zXtr9XtXyR7Pj5RBfRVdcYAfi7kinChIZdvCqwA==',
  'base64',
)
const BOMB_BZ2 = Buffer.from(
  'QlpoOTFBWSZTWZ60ZqAAAi/fgOiAQAFdgBAAAEBwI54ACAggAEhkp+qGajEeoABJU0NGQNDTT1PU+4mmRsgAK9TFnyeQAYht6IlMAY0RClD0iEY8IAAeiQACwPva30ZoM7vkjRAAH4u5IpwoSE9aM1AA',
  'base64',
)

interface TestZipEntry {
  name: string
  content?: Buffer | string
  unixMode?: number
  deflate?: boolean
  compressionMethod?: number
  flags?: number
  crcOverride?: number
  declaredUncompressedSize?: number
  trailingData?: Buffer
}

/** Builds a raw ZIP buffer preserving exact filenames and Unix mode bits (including `..` and symlinks). */
function buildRawZip(entries: readonly TestZipEntry[], options?: { zip64?: boolean }): Buffer {
  const zip64 = options?.zip64 === true
  const localParts: Buffer[] = []
  const centralParts: Buffer[] = []
  let offset = 0

  for (const entry of entries) {
    const nameBuf = Buffer.from(entry.name, 'utf8')
    const rawData = Buffer.isBuffer(entry.content)
      ? entry.content
      : Buffer.from(entry.content ?? '', 'utf8')
    const method = entry.compressionMethod ?? (entry.deflate ? 8 : 0)
    const data = entry.deflate ? deflateRawSync(rawData) : rawData
    const payload = entry.trailingData ? Buffer.concat([data, entry.trailingData]) : data
    const crc = (entry.crcOverride ?? crc32(rawData)) >>> 0
    const declaredUncomp = entry.declaredUncompressedSize ?? rawData.length
    const unixMode = entry.unixMode ?? (entry.name.endsWith('/') ? 0o040755 : 0o100644)
    const externalAttrs = (unixMode << 16) >>> 0
    const flags = entry.flags ?? 0x0800
    const versionNeeded = zip64 ? 45 : 20

    const localExtra = zip64 ? Buffer.alloc(20) : Buffer.alloc(0)
    if (zip64) {
      localExtra.writeUInt16LE(0x0001, 0)
      localExtra.writeUInt16LE(16, 2)
      localExtra.writeBigUInt64LE(BigInt(declaredUncomp), 4)
      localExtra.writeBigUInt64LE(BigInt(payload.length), 12)
    }

    const local = Buffer.alloc(30)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(versionNeeded, 4)
    local.writeUInt16LE(flags, 6)
    local.writeUInt16LE(method, 8)
    local.writeUInt32LE(crc, 14)
    local.writeUInt32LE(zip64 ? 0xffffffff : payload.length, 18)
    local.writeUInt32LE(zip64 ? 0xffffffff : declaredUncomp, 22)
    local.writeUInt16LE(nameBuf.length, 26)
    local.writeUInt16LE(localExtra.length, 28)
    localParts.push(local, nameBuf, localExtra, payload)

    const cdExtra = zip64 ? Buffer.alloc(28) : Buffer.alloc(0)
    if (zip64) {
      cdExtra.writeUInt16LE(0x0001, 0)
      cdExtra.writeUInt16LE(24, 2)
      cdExtra.writeBigUInt64LE(BigInt(declaredUncomp), 4)
      cdExtra.writeBigUInt64LE(BigInt(payload.length), 12)
      cdExtra.writeBigUInt64LE(BigInt(offset), 20)
    }

    const cd = Buffer.alloc(46)
    cd.writeUInt32LE(0x02014b50, 0)
    cd.writeUInt16LE((3 << 8) | versionNeeded, 4) // Unix made-by
    cd.writeUInt16LE(versionNeeded, 6)
    cd.writeUInt16LE(flags, 8)
    cd.writeUInt16LE(method, 10)
    cd.writeUInt32LE(crc, 16)
    cd.writeUInt32LE(zip64 ? 0xffffffff : payload.length, 20)
    cd.writeUInt32LE(zip64 ? 0xffffffff : declaredUncomp, 24)
    cd.writeUInt16LE(nameBuf.length, 28)
    cd.writeUInt16LE(cdExtra.length, 30)
    cd.writeUInt16LE(0, 32)
    cd.writeUInt32LE(externalAttrs, 38)
    cd.writeUInt32LE(zip64 ? 0xffffffff : offset, 42)
    centralParts.push(cd, nameBuf, cdExtra)

    offset += local.length + nameBuf.length + localExtra.length + payload.length
  }

  const cdBuf = Buffer.concat(centralParts)
  if (zip64) {
    const z64EocdOffset = offset + cdBuf.length
    const z64Eocd = Buffer.alloc(56)
    z64Eocd.writeUInt32LE(0x06064b50, 0)
    z64Eocd.writeBigUInt64LE(44n, 4)
    z64Eocd.writeUInt16LE(45, 12)
    z64Eocd.writeUInt16LE(45, 14)
    z64Eocd.writeUInt32LE(0, 16)
    z64Eocd.writeUInt32LE(0, 20)
    z64Eocd.writeBigUInt64LE(BigInt(entries.length), 24)
    z64Eocd.writeBigUInt64LE(BigInt(entries.length), 32)
    z64Eocd.writeBigUInt64LE(BigInt(cdBuf.length), 40)
    z64Eocd.writeBigUInt64LE(BigInt(offset), 48)

    const z64Locator = Buffer.alloc(20)
    z64Locator.writeUInt32LE(0x07064b50, 0)
    z64Locator.writeUInt32LE(0, 4)
    z64Locator.writeBigUInt64LE(BigInt(z64EocdOffset), 8)
    z64Locator.writeUInt32LE(1, 16)

    const eocd = Buffer.alloc(22)
    eocd.writeUInt32LE(0x06054b50, 0)
    eocd.writeUInt16LE(0xffff, 8)
    eocd.writeUInt16LE(0xffff, 10)
    eocd.writeUInt32LE(0xffffffff, 12)
    eocd.writeUInt32LE(0xffffffff, 16)
    eocd.writeUInt16LE(0, 20)

    return Buffer.concat([...localParts, cdBuf, z64Eocd, z64Locator, eocd])
  }

  const eocd = Buffer.alloc(22)
  eocd.writeUInt32LE(0x06054b50, 0)
  eocd.writeUInt16LE(entries.length, 8)
  eocd.writeUInt16LE(entries.length, 10)
  eocd.writeUInt32LE(cdBuf.length, 12)
  eocd.writeUInt32LE(offset, 16)
  eocd.writeUInt16LE(0, 20)

  return Buffer.concat([...localParts, cdBuf, eocd])
}

afterEach(async () => {
  while (dirs.length > 0) {
    const dir = dirs.pop()!
    await rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 })
  }
})

describe('normalizeArchiveEntry', () => {
  it('reclassifies file entries with a trailing separator as directories', () => {
    expect(
      normalizeArchiveEntry({
        path: 'dist-package/node_modules/',
        type: 'file',
        mode: 0o644,
      }),
    ).toEqual({
      path: 'dist-package/node_modules',
      type: 'directory',
      mode: 0o755,
    })

    expect(
      normalizeArchiveEntry({
        path: 'dist-package\\node_modules\\',
        type: 'file',
        mode: 0o750,
      }),
    ).toEqual({
      path: 'dist-package\\node_modules',
      type: 'directory',
      mode: 0o750,
    })
  })

  it('leaves regular files, directories, and symlinks unchanged', () => {
    const file = { path: 'dist-package/cursor-agent.cmd', type: 'file' as const, mode: 0o644 }
    const dir = { path: 'dist-package/', type: 'directory' as const, mode: 0o755 }
    const symlink = { path: 'dist-package/link/', type: 'symlink' as const, mode: 0o777 }

    expect(normalizeArchiveEntry(file)).toBe(file)
    expect(normalizeArchiveEntry(dir)).toBe(dir)
    expect(normalizeArchiveEntry(symlink)).toBe(symlink)
  })
})

describe('extractArchive', () => {
  it('extracts zip directory entries that have zero external file attributes', async () => {
    const zip = new JSZip()
    zip.file('dist-package/node_modules/', null, { dir: true })
    zip.file('dist-package/node_modules/empty-dir/', null, { dir: true })
    zip.file('dist-package/node_modules/pkg/index.js', 'module.exports = 1\n')
    zip.file('dist-package/cursor-agent.cmd', '@echo off\r\n')
    const raw = await zip.generateAsync({ type: 'nodebuffer' })

    const dir = await tempDir()
    const archive = path.join(dir, 'agent-cli-package.zip')
    const out = path.join(dir, 'out')
    await writeFile(archive, withExternalFileAttributes(raw, 0))

    await extractArchive(archive, out)

    expect((await stat(path.join(out, 'dist-package', 'node_modules'))).isDirectory()).toBe(true)
    expect(
      (await stat(path.join(out, 'dist-package', 'node_modules', 'empty-dir'))).isDirectory(),
    ).toBe(true)
    expect(
      await readFile(path.join(out, 'dist-package', 'node_modules', 'pkg', 'index.js'), 'utf8'),
    ).toBe('module.exports = 1\n')
    expect(await readFile(path.join(out, 'dist-package', 'cursor-agent.cmd'), 'utf8')).toBe(
      '@echo off\r\n',
    )
  })

  it('extracts zip directory entries with extra DOS attribute bits set', async () => {
    const zip = new JSZip()
    zip.file('dist-package/node_modules/', null, { dir: true })
    zip.file('dist-package/node_modules/pkg/index.js', 'ok\n')
    const raw = await zip.generateAsync({ type: 'nodebuffer' })

    const dir = await tempDir()
    const archive = path.join(dir, 'dos-attrs.zip')
    const out = path.join(dir, 'out')
    // DOS directory (0x10) + archive (0x20) = 0x30.
    await writeFile(archive, withExternalFileAttributes(raw, 0x30))

    await extractArchive(archive, out)

    expect((await stat(path.join(out, 'dist-package', 'node_modules'))).isDirectory()).toBe(true)
    expect(
      await readFile(path.join(out, 'dist-package', 'node_modules', 'pkg', 'index.js'), 'utf8'),
    ).toBe('ok\n')
  })

  it('rejects Zip Slip and Tar Slip traversal, absolute, drive, backslash, hardlink, and collision entries leaving zero outside files', async () => {
    const dir = await tempDir()
    const out = path.join(dir, 'nested', 'out')
    const outsideTarget = path.join(dir, 'outside-target.txt')

    const maliciousPaths = [
      '../../outside-target.txt',
      'a/../../../outside-target.txt',
      '/tmp/kettu-abs-escape.txt',
      'C:\\Windows\\evil.exe',
      'C:/Windows/evil.exe',
      'sub\\..\\..\\outside-target.txt',
      'sub\\nested.txt',
    ]

    for (const [idx, badPath] of maliciousPaths.entries()) {
      const zipFile = path.join(dir, `bad-${idx}.zip`)
      await writeFile(zipFile, buildRawZip([{ name: badPath, content: 'pwn' }]))
      await expect(extractArchive(zipFile, out), `zip:${badPath}`).rejects.toThrow()

      const tgzFile = path.join(dir, `bad-${idx}.tar.gz`)
      await writeFile(tgzFile, gzipSync(buildTar([{ name: badPath, content: 'pwn' }])))
      await expect(extractArchive(tgzFile, out), `tgz:${badPath}`).rejects.toThrow()
    }

    // Hardlink in tar.gz is rejected.
    const hardlinkTgz = path.join(dir, 'hardlink.tar.gz')
    await writeFile(
      hardlinkTgz,
      gzipSync(
        buildTar([
          { name: 'good.txt', content: 'ok' },
          { name: 'link.txt', type: '1', linkname: '/etc/passwd' },
        ]),
      ),
    )
    await expect(extractArchive(hardlinkTgz, path.join(dir, 'hl-out'))).rejects.toThrow(/hardlink/i)

    // Case-insensitive collisions are rejected on case-insensitive platforms in both zip and tar.gz.
    const collisionZip = path.join(dir, 'collision.zip')
    await writeFile(
      collisionZip,
      buildRawZip([
        { name: 'Bin/agent', content: 'a' },
        { name: 'bin/agent', content: 'b' },
      ]),
    )
    const collisionTgz = path.join(dir, 'collision.tar.gz')
    await writeFile(
      collisionTgz,
      gzipSync(
        buildTar([
          { name: 'Bin/agent', content: 'a' },
          { name: 'bin/agent', content: 'b' },
        ]),
      ),
    )
    for (const platform of ['darwin', 'win32'] as const) {
      await expect(
        extractArchive(collisionZip, path.join(dir, `col-zip-${platform}`), { platform }),
      ).rejects.toThrow(/conflicting|duplicate/i)
      await expect(
        extractArchive(collisionTgz, path.join(dir, `col-tgz-${platform}`), { platform }),
      ).rejects.toThrow(/conflicting|duplicate/i)
    }

    // Traversal directory entry in zip is rejected even though JSZip strips `..` on directories.
    const dirSlipZip = path.join(dir, 'dir-slip.zip')
    await writeFile(dirSlipZip, buildRawZip([{ name: '../../outside-dir/', unixMode: 0o040755 }]))
    await expect(extractArchive(dirSlipZip, out)).rejects.toThrow()

    await expect(stat(outsideTarget)).rejects.toThrow()
    await expect(stat(path.join(dir, 'outside-dir'))).rejects.toThrow()
  })

  it('rejects escaping, absolute, chained, and parent-traversal symlinks in both zip and tar.gz', async () => {
    const dir = await tempDir()
    const outsideTarget = path.join(dir, 'outside-pwn.txt')

    // 1. Direct relative escaping symlink + write through it (tar.gz & zip).
    const tgzEscape = path.join(dir, 'sym-escape.tar.gz')
    await writeFile(
      tgzEscape,
      gzipSync(
        buildTar([
          { name: 'escape', type: '2', linkname: '../..' },
          { name: 'escape/outside-pwn.txt', content: 'pwn' },
        ]),
      ),
    )
    await expect(extractArchive(tgzEscape, path.join(dir, 'nest', 'out1'))).rejects.toThrow(
      /escapes|traverses/i,
    )

    const zipEscape = path.join(dir, 'sym-escape.zip')
    await writeFile(
      zipEscape,
      buildRawZip([{ name: 'escape', content: '../../outside-pwn.txt', unixMode: 0o120777 }]),
    )
    await expect(extractArchive(zipEscape, path.join(dir, 'nest', 'out2'))).rejects.toThrow(
      /escapes/i,
    )

    // 2. Absolute symlink target is rejected.
    const tgzAbsSym = path.join(dir, 'sym-abs.tar.gz')
    await writeFile(
      tgzAbsSym,
      gzipSync(buildTar([{ name: 'bin/agent', type: '2', linkname: '/etc/passwd' }])),
    )
    await expect(extractArchive(tgzAbsSym, path.join(dir, 'nest', 'out3'))).rejects.toThrow(
      /absolute/i,
    )

    // 3. Chained symlink that looks lexical-inside but resolves outside via a prior relative symlink.
    const tgzChain = path.join(dir, 'sym-chain.tar.gz')
    await writeFile(
      tgzChain,
      gzipSync(
        buildTar([
          { name: 'a/b/c/sub', type: '2', linkname: '../..' },
          { name: 'a/b/c/escape', type: '2', linkname: 'sub/../../outside-pwn.txt' },
        ]),
      ),
    )
    await expect(extractArchive(tgzChain, path.join(dir, 'nest', 'out4'))).rejects.toThrow(
      /escapes/i,
    )

    // 4. Writing a file through an otherwise intra-archive relative symlink parent is rejected.
    const tgzParentSym = path.join(dir, 'sym-parent.tar.gz')
    await writeFile(
      tgzParentSym,
      gzipSync(
        buildTar([
          { name: 'real/', type: '5' },
          { name: 'alias', type: '2', linkname: 'real' },
          { name: 'alias/file.txt', content: 'blocked' },
        ]),
      ),
    )
    await expect(extractArchive(tgzParentSym, path.join(dir, 'nest', 'out5'))).rejects.toThrow(
      /non-directory|symlink/i,
    )

    await expect(stat(outsideTarget)).rejects.toThrow()
  })

  it('rejects archives exceeding entry-count or total decompressed byte limits', async () => {
    const dir = await tempDir()

    const manyZip = path.join(dir, 'many.zip')
    await writeFile(
      manyZip,
      buildRawZip([
        { name: 'a.txt', content: '1' },
        { name: 'b.txt', content: '2' },
        { name: 'c.txt', content: '3' },
      ]),
    )
    await expect(
      extractArchive(manyZip, path.join(dir, 'many-zip-out'), { maxEntries: 2 }),
    ).rejects.toThrow(/entry count/i)

    const manyTgz = path.join(dir, 'many.tar.gz')
    await writeFile(
      manyTgz,
      gzipSync(
        buildTar([
          { name: 'a.txt', content: '1' },
          { name: 'b.txt', content: '2' },
          { name: 'c.txt', content: '3' },
        ]),
      ),
    )
    await expect(
      extractArchive(manyTgz, path.join(dir, 'many-tgz-out'), { maxEntries: 2 }),
    ).rejects.toThrow(/entry count/i)

    const bigZip = path.join(dir, 'big.zip')
    const zip = new JSZip()
    zip.file('bomb.bin', Buffer.alloc(64 * 1024, 0x41))
    await writeFile(bigZip, await zip.generateAsync({ type: 'nodebuffer', compression: 'DEFLATE' }))
    await expect(
      extractArchive(bigZip, path.join(dir, 'big-zip-out'), { maxTotalBytes: 4096 }),
    ).rejects.toThrow(/size limit/i)

    const bigTgz = path.join(dir, 'big.tar.gz')
    await writeFile(
      bigTgz,
      gzipSync(buildTar([{ name: 'bomb.bin', content: Buffer.alloc(64 * 1024, 0x42) }])),
    )
    await expect(
      extractArchive(bigTgz, path.join(dir, 'big-tgz-out'), { maxTotalBytes: 4096 }),
    ).rejects.toThrow(/size limit/i)
  })

  it('preserves valid nested archives, executable mode bits, and intra-archive relative symlinks', async () => {
    const dir = await tempDir()

    const validTgz = path.join(dir, 'valid.tar.gz')
    await writeFile(
      validTgz,
      gzipSync(
        buildTar([
          { name: './', type: '5' },
          { name: './libexec/agent-bin', content: '#!/bin/sh\necho ok\n', mode: 0o755 },
          { name: './lib/libdemo.so.1', content: 'so-bytes', mode: 0o644 },
          { name: './lib/libdemo.so', type: '2', linkname: 'libdemo.so.1' },
          { name: './bin/agent', type: '2', linkname: '../libexec/agent-bin' },
        ]),
      ),
    )
    const tgzOut = path.join(dir, 'valid-tgz-out')
    await extractArchive(validTgz, tgzOut)

    expect(await readFile(path.join(tgzOut, 'libexec', 'agent-bin'), 'utf8')).toContain('echo ok')
    expect((await lstat(path.join(tgzOut, 'bin', 'agent'))).isSymbolicLink()).toBe(true)
    expect(await readlink(path.join(tgzOut, 'bin', 'agent'))).toBe(
      process.platform === 'win32' ? '..\\libexec\\agent-bin' : '../libexec/agent-bin',
    )
    expect(await readFile(path.join(tgzOut, 'bin', 'agent'), 'utf8')).toContain('echo ok')
    expect(await readFile(path.join(tgzOut, 'lib', 'libdemo.so'), 'utf8')).toBe('so-bytes')
    if (process.platform !== 'win32') {
      expect((await stat(path.join(tgzOut, 'libexec', 'agent-bin'))).mode & 0o777).toBe(0o755)
      expect((await stat(path.join(tgzOut, 'lib', 'libdemo.so.1'))).mode & 0o777).toBe(0o644)
    }

    const validZip = path.join(dir, 'valid.zip')
    await writeFile(
      validZip,
      buildRawZip([
        { name: 'libexec/agent-bin', content: '#!/bin/sh\necho zip\n', unixMode: 0o100755 },
        { name: 'bin/agent', content: '../libexec/agent-bin', unixMode: 0o120777 },
      ]),
    )
    const zipOut = path.join(dir, 'valid-zip-out')
    await extractArchive(validZip, zipOut)

    expect((await lstat(path.join(zipOut, 'bin', 'agent'))).isSymbolicLink()).toBe(true)
    expect(await readFile(path.join(zipOut, 'bin', 'agent'), 'utf8')).toContain('echo zip')
    if (process.platform !== 'win32') {
      expect((await stat(path.join(zipOut, 'libexec', 'agent-bin'))).mode & 0o777).toBe(0o755)
    }
  })

  it('validates NFC/NFD and trailing dot/space collisions, colons, segment byte lengths, Windows names, and symlink targets whole-archive', async () => {
    const dir = await tempDir()

    const expectRejectedClean = async (
      label: string,
      entries: readonly {
        name: string
        content?: string
        type?: '0' | '2' | '5'
        linkname?: string
      }[],
      platform: 'linux' | 'darwin' | 'win32',
    ) => {
      const zipEntries: TestZipEntry[] = entries.map((e) =>
        e.type === '2'
          ? { name: e.name, content: e.linkname ?? '', unixMode: 0o120777 }
          : e.type === '5'
            ? { name: e.name.endsWith('/') ? e.name : `${e.name}/`, unixMode: 0o040755 }
            : { name: e.name, content: e.content ?? 'x' },
      )
      const zipFile = path.join(dir, `${label}-${platform}.zip`)
      const zipOut = path.join(dir, `${label}-${platform}-zip-out`)
      await writeFile(zipFile, buildRawZip(zipEntries))
      await expect(
        extractArchive(zipFile, zipOut, { platform }),
        `zip:${label}:${platform}`,
      ).rejects.toThrow()
      await expect(stat(zipOut), `zip-clean:${label}:${platform}`).rejects.toThrow()

      const tgzFile = path.join(dir, `${label}-${platform}.tar.gz`)
      const tgzOut = path.join(dir, `${label}-${platform}-tgz-out`)
      await writeFile(tgzFile, gzipSync(buildTar(entries)))
      await expect(
        extractArchive(tgzFile, tgzOut, { platform }),
        `tgz:${label}:${platform}`,
      ).rejects.toThrow()
      await expect(stat(tgzOut), `tgz-clean:${label}:${platform}`).rejects.toThrow()
    }

    // NFC/NFD collisions and trailing dot/space collisions are rejected on every platform with zero leftovers.
    for (const platform of ['linux', 'darwin', 'win32'] as const) {
      await expectRejectedClean(
        'nfc-nfd',
        [
          { name: 'good.txt', content: 'ok' },
          { name: 'caf\u00e9.txt', content: 'nfc' },
          { name: 'cafe\u0301.txt', content: 'nfd' },
        ],
        platform,
      )
      await expectRejectedClean(
        'trailing-dot-pair',
        [
          { name: 'good.txt', content: 'ok' },
          { name: 'foo.', content: 'a' },
          { name: 'foo', content: 'b' },
        ],
        platform,
      )
      await expectRejectedClean(
        'trailing-space-pair',
        [
          { name: 'good.txt', content: 'ok' },
          { name: 'bar ', content: 'a' },
          { name: 'bar', content: 'b' },
        ],
        platform,
      )
      // Colons anywhere in a segment (NTFS ADS / cross-platform) are rejected everywhere.
      await expectRejectedClean(
        'colon',
        [
          { name: 'good.txt', content: 'ok' },
          { name: 'foo:bar.txt', content: 'ads' },
        ],
        platform,
      )
      // Segments exceeding 255 UTF-8 bytes are rejected everywhere without leaving earlier files.
      await expectRejectedClean(
        'overlong-seg',
        [
          { name: 'good.txt', content: 'ok' },
          { name: `${'\u6f22'.repeat(100)}.txt`, content: 'too-long' },
        ],
        platform,
      )
      // Symlink targets with colons or overlong segments are rejected too.
      await expectRejectedClean(
        'sym-colon',
        [
          { name: 'good.txt', content: 'ok' },
          { name: 'link', type: '2', linkname: 'foo:bar.txt' },
        ],
        platform,
      )
      await expectRejectedClean(
        'sym-overlong',
        [
          { name: 'good.txt', content: 'ok' },
          { name: 'link', type: '2', linkname: `${'\u6f22'.repeat(100)}.txt` },
        ],
        platform,
      )
    }

    // Windows reserved names, forbidden characters, and trailing dots/spaces are rejected on win32.
    for (const [idx, badName] of [
      'CON.txt',
      'nul',
      'aux .txt',
      'CONIN$',
      'CLOCK$.md',
      'COM\u00b9.txt',
      'COM1/data.txt',
      'bad<name>.txt',
      'what?.txt',
      'trailing.',
      'trailing ',
    ].entries()) {
      await expectRejectedClean(
        `win-bad-${idx}`,
        [
          { name: 'good.txt', content: 'ok' },
          { name: badName, content: 'bad' },
        ],
        'win32',
      )
    }
    await expectRejectedClean(
      'win-sym-reserved',
      [
        { name: 'good.txt', content: 'ok' },
        { name: 'bin/link', type: '2', linkname: '../CON.txt' },
      ],
      'win32',
    )

    // Pre-existing empty output directory (like installArchive's partial dir) is left spotless on mid-stream error.
    const preExistingOut = path.join(dir, 'pre-existing-empty')
    await mkdir(preExistingOut)
    const midFailTgz = path.join(dir, 'mid-fail.tar.gz')
    await writeFile(
      midFailTgz,
      gzipSync(
        buildTar([
          { name: 'good.txt', content: 'ok' },
          { name: 'CON.txt', content: 'bad' },
        ]),
      ),
    )
    await expect(extractArchive(midFailTgz, preExistingOut, { platform: 'win32' })).rejects.toThrow(
      /reserved/i,
    )
    expect(await readdir(preExistingOut)).toEqual([])

    // Valid non-ASCII entries succeed.
    const validUtf8Zip = path.join(dir, 'utf8-ok.zip')
    await writeFile(
      validUtf8Zip,
      buildRawZip([
        { name: '\u8bf4\u660e.txt', content: 'cn' },
        { name: 'caf\u00e9.txt', content: 'nfc' },
      ]),
    )
    const utf8Out = path.join(dir, 'utf8-out')
    await extractArchive(validUtf8Zip, utf8Out, { platform: 'win32' })
    expect(await readFile(path.join(utf8Out, '\u8bf4\u660e.txt'), 'utf8')).toBe('cn')
    expect(await readFile(path.join(utf8Out, 'caf\u00e9.txt'), 'utf8')).toBe('nfc')

    // Linux allows distinct-case entries without false rejection. Test through
    // extractSingleTarGzEntry on every host OS, and full disk extraction on Linux.
    const linuxCaseTgz = path.join(dir, 'linux-case.tar.gz')
    await writeFile(
      linuxCaseTgz,
      gzipSync(
        buildTar([
          { name: 'Bin/agent', content: 'upper' },
          { name: 'bin/agent', content: 'lower' },
        ]),
      ),
    )
    const stagedLinux = path.join(dir, 'staged-agent')
    await expect(
      extractSingleTarGzEntry(linuxCaseTgz, stagedLinux, 'agent', { platform: 'linux' }),
    ).resolves.toBe(true)
    expect(await readFile(stagedLinux, 'utf8')).toBe('upper')
    for (const ciPlatform of ['darwin', 'win32'] as const) {
      await expect(
        extractSingleTarGzEntry(linuxCaseTgz, path.join(dir, `staged-${ciPlatform}`), 'agent', {
          platform: ciPlatform,
        }),
      ).rejects.toThrow(/conflicting|duplicate/i)
    }
    if (process.platform === 'linux') {
      const linuxCaseZip = path.join(dir, 'linux-case.zip')
      await writeFile(
        linuxCaseZip,
        buildRawZip([
          { name: 'Bin/agent', content: 'upper' },
          { name: 'bin/agent', content: 'lower' },
        ]),
      )
      const linuxOut = path.join(dir, 'linux-case-out')
      await extractArchive(linuxCaseZip, linuxOut, { platform: 'linux' })
      expect(await readFile(path.join(linuxOut, 'Bin', 'agent'), 'utf8')).toBe('upper')
      expect(await readFile(path.join(linuxOut, 'bin', 'agent'), 'utf8')).toBe('lower')
    }
  })

  it('only rolls back newly extracted files in an existing directory', async () => {
    const dir = await tempDir()
    const out = path.join(dir, 'install')
    const existing = path.join(out, 'bin', 'existing')
    await mkdir(path.dirname(existing), { recursive: true })
    await writeFile(existing, 'preserved')
    const entries = [
      { name: 'bin/other', content: 'new' },
      { name: 'bin/existing', content: 'replacement' },
    ]
    const archives = [
      ['tar.gz', gzipSync(buildTar(entries))],
      ['zip', buildRawZip(entries)],
    ] as const
    for (const [ext, bytes] of archives) {
      const file = path.join(dir, `archive.${ext}`)
      await writeFile(file, bytes)
      await expect(extractArchive(file, out)).rejects.toMatchObject({ code: 'EEXIST' })
      expect(await readdir(path.dirname(existing))).toEqual(['existing'])
      expect(await readFile(existing, 'utf8')).toBe('preserved')
    }
  })

  it('extracts valid .tar.bz2 archives and rejects traversal, hardlinks, bombs, and corruption', async () => {
    const dir = await tempDir()
    const outsideTarget = path.join(dir, 'outside-bz2.txt')

    const validBz2 = path.join(dir, 'valid.tar.bz2')
    const validOut = path.join(dir, 'valid-bz2-out')
    await writeFile(validBz2, VALID_BZ2)
    await extractArchive(validBz2, validOut)

    expect(await readFile(path.join(validOut, 'libexec', 'agent-bin'), 'utf8')).toContain(
      'echo bz2',
    )
    expect((await lstat(path.join(validOut, 'bin', 'agent'))).isSymbolicLink()).toBe(true)
    expect(await readlink(path.join(validOut, 'bin', 'agent'))).toBe(
      process.platform === 'win32' ? '..\\libexec\\agent-bin' : '../libexec/agent-bin',
    )
    expect(await readFile(path.join(validOut, 'bin', 'agent'), 'utf8')).toContain('echo bz2')
    expect(await readFile(path.join(validOut, 'lib', 'libdemo.so'), 'utf8')).toBe('bz2-so-bytes')
    if (process.platform !== 'win32') {
      expect((await stat(path.join(validOut, 'libexec', 'agent-bin'))).mode & 0o777).toBe(0o755)
      expect((await stat(path.join(validOut, 'lib', 'libdemo.so.1'))).mode & 0o777).toBe(0o644)
    }

    const traversalBz2 = path.join(dir, 'traversal.tar.bz2')
    await writeFile(traversalBz2, TRAVERSAL_BZ2)
    await expect(extractArchive(traversalBz2, path.join(dir, 'nest', 'out'))).rejects.toThrow()
    await expect(stat(outsideTarget)).rejects.toThrow()

    const hardlinkBz2 = path.join(dir, 'hardlink.tar.bz2')
    await writeFile(hardlinkBz2, HARDLINK_BZ2)
    await expect(extractArchive(hardlinkBz2, path.join(dir, 'hl-bz2-out'))).rejects.toThrow(
      /hardlink/i,
    )

    const bombBz2 = path.join(dir, 'bomb.tar.bz2')
    await writeFile(bombBz2, BOMB_BZ2)
    await expect(
      extractArchive(bombBz2, path.join(dir, 'bomb-bz2-out'), { maxTotalBytes: 4096 }),
    ).rejects.toThrow(/size limit/i)

    const corruptBz2 = Buffer.from(VALID_BZ2)
    corruptBz2[Math.floor(corruptBz2.length / 2)]! ^= 0xff
    const corruptBz2File = path.join(dir, 'corrupt.tar.bz2')
    await writeFile(corruptBz2File, corruptBz2)
    await expect(
      extractArchive(corruptBz2File, path.join(dir, 'corrupt-bz2-out')),
    ).rejects.toThrow()
  })

  it('leaves an existing staging file intact when exclusive creation fails', async () => {
    const dir = await tempDir()
    const file = path.join(dir, 'release.tar.gz')
    const staged = path.join(dir, 'agent')
    await writeFile(file, gzipSync(buildTar([{ name: 'agent', content: 'next' }])))
    await writeFile(staged, 'original')
    await expect(extractSingleTarGzEntry(file, staged, 'agent')).rejects.toMatchObject({
      code: 'EEXIST',
    })
    expect(await readFile(staged, 'utf8')).toBe('original')
  })

  it('extracts uncompressed .tar archives with PAX and GNU LongName/LongLink headers', async () => {
    const dir = await tempDir()
    const longDir = 'segment/'.repeat(15)
    const gnuLongFile = `${longDir}gnu-target.txt`
    const paxLongFile = `${longDir}pax-target.txt`
    const gnuLinkName = `${longDir}gnu-link`

    const rawTar = buildTar([
      { name: '././@LongLink', type: 'L', content: `${gnuLongFile}\0` },
      { name: 'truncated', type: '0', content: 'gnu-body', mode: 0o644 },
      { name: '././@LongLink', type: 'L', content: `${gnuLinkName}\0` },
      { name: '././@LongLink', type: 'K', content: 'gnu-target.txt\0' },
      { name: 'truncated-link', type: '2', linkname: 'short' },
      { name: 'PaxHeader', type: 'x', content: buildPaxRecord('path', paxLongFile) },
      { name: 'short', type: '0', content: 'pax-body', mode: 0o755 },
    ])

    const tarFile = path.join(dir, 'extended.tar')
    const out = path.join(dir, 'extended-out')
    await writeFile(tarFile, rawTar)
    await extractArchive(tarFile, out)

    expect(await readFile(path.join(out, ...gnuLongFile.split('/')), 'utf8')).toBe('gnu-body')
    expect(await readFile(path.join(out, ...gnuLinkName.split('/')), 'utf8')).toBe('gnu-body')
    expect(await readFile(path.join(out, ...paxLongFile.split('/')), 'utf8')).toBe('pax-body')
  })

  it('rejects corrupted, truncated, bad-checksum, malformed-PAX, and unknown archives', async () => {
    const dir = await tempDir()

    const badChecksumTar = buildTar([{ name: 'good.txt', content: 'ok' }])
    badChecksumTar[0]! ^= 0x01
    const badChecksumFile = path.join(dir, 'bad-checksum.tar.gz')
    await writeFile(badChecksumFile, gzipSync(badChecksumTar))
    await expect(extractArchive(badChecksumFile, path.join(dir, 'out-checksum'))).rejects.toThrow(
      /checksum/i,
    )

    const validGz = gzipSync(buildTar([{ name: 'good.txt', content: 'hello' }]))
    const truncGzFile = path.join(dir, 'truncated.tar.gz')
    await writeFile(truncGzFile, validGz.subarray(0, validGz.length - 6))
    await expect(extractArchive(truncGzFile, path.join(dir, 'out-trunc-gz'))).rejects.toThrow()

    const validTar = buildTar([{ name: 'good.txt', content: 'hello world' }])
    const truncTarFile = path.join(dir, 'truncated-entry.tar.gz')
    await writeFile(truncTarFile, gzipSync(validTar.subarray(0, 516)))
    await expect(extractArchive(truncTarFile, path.join(dir, 'out-trunc-tar'))).rejects.toThrow()

    const badPaxTar = buildTar([
      { name: 'PaxHeader', type: 'x', content: '999 path=broken\n' },
      { name: 'a.txt', content: 'ok' },
    ])
    const badPaxFile = path.join(dir, 'bad-pax.tar.gz')
    await writeFile(badPaxFile, gzipSync(badPaxTar))
    await expect(extractArchive(badPaxFile, path.join(dir, 'out-bad-pax'))).rejects.toThrow(/PAX/i)

    const garbageFile = path.join(dir, 'garbage.bin')
    await writeFile(garbageFile, Buffer.from('not an archive at all'))
    await expect(extractArchive(garbageFile, path.join(dir, 'out-garbage'))).rejects.toThrow(
      /unsupported|corrupted/i,
    )
  })

  it('extracts ZIP64 store and deflate archives with permissions and symlinks, and enforces ZIP64 bounds', async () => {
    const dir = await tempDir()
    const payload = Buffer.alloc(128 * 1024, 0x6b)

    const validZip64 = path.join(dir, 'valid-zip64.zip')
    await writeFile(
      validZip64,
      buildRawZip(
        [
          { name: 'libexec/', unixMode: 0o040755 },
          { name: 'libexec/agent-bin', content: payload, unixMode: 0o100755, deflate: true },
          { name: 'readme.txt', content: 'zip64-stored\n', unixMode: 0o100644 },
          { name: 'bin/agent', content: '../libexec/agent-bin', unixMode: 0o120777 },
        ],
        { zip64: true },
      ),
    )

    const out = path.join(dir, 'zip64-out')
    await extractArchive(validZip64, out)

    expect(await readFile(path.join(out, 'libexec', 'agent-bin'))).toEqual(payload)
    expect(await readFile(path.join(out, 'readme.txt'), 'utf8')).toBe('zip64-stored\n')
    expect((await lstat(path.join(out, 'bin', 'agent'))).isSymbolicLink()).toBe(true)
    expect(await readFile(path.join(out, 'bin', 'agent'))).toEqual(payload)
    if (process.platform !== 'win32') {
      expect((await stat(path.join(out, 'libexec', 'agent-bin'))).mode & 0o777).toBe(0o755)
    }

    const slipZip64 = path.join(dir, 'slip-zip64.zip')
    await writeFile(
      slipZip64,
      buildRawZip([{ name: '../../outside-zip64.txt', content: 'pwn', deflate: true }], {
        zip64: true,
      }),
    )
    await expect(extractArchive(slipZip64, path.join(dir, 'nest', 'zip64-slip'))).rejects.toThrow()
    await expect(stat(path.join(dir, 'outside-zip64.txt'))).rejects.toThrow()

    await expect(
      extractArchive(validZip64, path.join(dir, 'zip64-limit-out'), { maxTotalBytes: 4096 }),
    ).rejects.toThrow(/size limit/i)
  })

  it('validates every page of the ZIP directory before creating output', async () => {
    const dir = await tempDir()
    const archive = path.join(dir, 'paged.zip')
    const output = path.join(dir, 'target')
    const firstPage = Array.from({ length: 256 }, (_, i) => ({
      name: `part-${i}.txt`,
      content: 'part',
    }))
    await writeFile(
      archive,
      buildRawZip([...firstPage, { name: '../outside.txt', content: 'outside' }]),
    )
    await expect(extractArchive(archive, output)).rejects.toThrow()
    await expect(stat(output)).rejects.toMatchObject({ code: 'ENOENT' })
    await expect(stat(path.join(dir, 'outside.txt'))).rejects.toMatchObject({ code: 'ENOENT' })
  })

  it('rejects bytes beyond the end of a ZIP deflate stream even when the output has a valid CRC', async () => {
    const dir = await tempDir()
    const archive = path.join(dir, 'trailing.zip')
    await writeFile(
      archive,
      buildRawZip([
        {
          name: 'content',
          content: 'complete',
          deflate: true,
          trailingData: Buffer.from([1, 2, 3]),
        },
      ]),
    )
    await expect(extractArchive(archive, path.join(dir, 'target'))).rejects.toThrow(
      /compressed size mismatch/i,
    )
  })

  it('rejects ZIP CRC-32 mismatches, forged deflate sizes, unsupported methods, encryption, and truncation', async () => {
    const dir = await tempDir()

    const badCrcStore = path.join(dir, 'bad-crc-store.zip')
    await writeFile(
      badCrcStore,
      buildRawZip([{ name: 'a.txt', content: 'hello', crcOverride: 0xdeadbeef }]),
    )
    await expect(extractArchive(badCrcStore, path.join(dir, 'out-crc-store'))).rejects.toThrow(
      /CRC-32/i,
    )

    const badCrcDeflate = path.join(dir, 'bad-crc-deflate.zip')
    await writeFile(
      badCrcDeflate,
      buildRawZip([{ name: 'a.txt', content: 'hello', deflate: true, crcOverride: 0xdeadbeef }]),
    )
    await expect(extractArchive(badCrcDeflate, path.join(dir, 'out-crc-deflate'))).rejects.toThrow(
      /CRC-32/i,
    )

    const forgedDeflate = path.join(dir, 'forged-size.zip')
    await writeFile(
      forgedDeflate,
      buildRawZip([
        {
          name: 'bomb.bin',
          content: Buffer.alloc(32 * 1024, 0x41),
          deflate: true,
          declaredUncompressedSize: 16,
        },
      ]),
    )
    await expect(
      extractArchive(forgedDeflate, path.join(dir, 'out-forged'), { maxTotalBytes: 4096 }),
    ).rejects.toThrow(/size|declared/i)

    const unsupportedMethod = path.join(dir, 'bad-method.zip')
    await writeFile(
      unsupportedMethod,
      buildRawZip([{ name: 'a.txt', content: 'hello', compressionMethod: 99 }]),
    )
    await expect(extractArchive(unsupportedMethod, path.join(dir, 'out-method'))).rejects.toThrow(
      /compression method/i,
    )

    const encryptedZip = path.join(dir, 'encrypted.zip')
    await writeFile(
      encryptedZip,
      buildRawZip([{ name: 'secret.txt', content: 'hello', flags: 0x0801 }]),
    )
    await expect(extractArchive(encryptedZip, path.join(dir, 'out-enc'))).rejects.toThrow(
      /encrypted/i,
    )

    const validZip = buildRawZip([{ name: 'a.txt', content: 'hello world', deflate: true }])
    const truncatedZip = path.join(dir, 'truncated.zip')
    await writeFile(truncatedZip, validZip.subarray(0, validZip.length - 10))
    await expect(extractArchive(truncatedZip, path.join(dir, 'out-trunc'))).rejects.toThrow()
  })
})
