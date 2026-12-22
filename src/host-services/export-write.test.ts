import { execFile } from 'node:child_process'
import {
  chmod,
  link,
  lstat,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  readlink,
  realpath,
  rm,
  stat,
  symlink,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { promisify } from 'node:util'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { copyExportFileAtomic, streamExportFileAtomic, writeExportFileAtomic } from './export-write'

declare const __KETTU_KERNEL_FILE__: string

const execFileAsync = promisify(execFile)

describe('export-write atomic file replacement', () => {
  let dir: string

  beforeEach(async () => {
    dir = await realpath(await mkdtemp(path.join(tmpdir(), 'kettu-export-write-')))
  })

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true })
  })

  it('writes new UTF-8, empty, and sliced Uint8Array files without leaving temp files', async () => {
    const mdFile = path.join(dir, 'notes.md')
    await writeExportFileAtomic(mdFile, '# Title\n\nBody\n')
    expect(await readFile(mdFile, 'utf8')).toBe('# Title\n\nBody\n')

    const emptyFile = path.join(dir, 'empty.md')
    await writeExportFileAtomic(emptyFile, '')
    expect(await readFile(emptyFile, 'utf8')).toBe('')

    const backing = new Uint8Array([0, 1, 2, 0x50, 0x4b, 0x03, 0x04, 9, 9])
    const slice = backing.subarray(3, 7)
    const zipFile = path.join(dir, 'bot.zip')
    await writeExportFileAtomic(zipFile, slice)
    expect(new Uint8Array(await readFile(zipFile))).toEqual(
      new Uint8Array([0x50, 0x4b, 0x03, 0x04]),
    )

    expect((await readdir(dir)).sort()).toEqual(['bot.zip', 'empty.md', 'notes.md'])
  })

  it('overwrites an existing file atomically without touching a pre-existing .tmp sibling', async () => {
    const target = path.join(dir, 'notes.md')
    const userTmp = path.join(dir, 'notes.md.tmp')
    await writeFile(target, 'original', 'utf8')
    await writeFile(userTmp, 'user-owned-tmp', 'utf8')

    await writeExportFileAtomic(target, 'replacement')

    expect(await readFile(target, 'utf8')).toBe('replacement')
    expect(await readFile(userTmp, 'utf8')).toBe('user-owned-tmp')
    expect((await readdir(dir)).sort()).toEqual(['notes.md', 'notes.md.tmp'])
  })

  it('replaces hard-linked targets atomically while leaving sibling hard links intact', async () => {
    const target = path.join(dir, 'notes.md')
    const peer = path.join(dir, 'notes-hardlink.md')
    await writeFile(target, 'original', 'utf8')
    await link(target, peer)

    const beforeStat = await stat(target)
    expect(beforeStat.nlink).toBe(2)

    await writeExportFileAtomic(target, 'new-export')

    expect(await readFile(target, 'utf8')).toBe('new-export')
    expect(await readFile(peer, 'utf8')).toBe('original')
    expect((await stat(peer)).ino).toBe(beforeStat.ino)
    expect((await stat(peer)).nlink).toBe(1)
    expect((await stat(target)).nlink).toBe(1)
    expect((await readdir(dir)).sort()).toEqual(['notes-hardlink.md', 'notes.md'])
  })

  it.skipIf(process.platform === 'win32')(
    'follows symlinks to stage beside the real target and replaces dangling symlinks',
    async () => {
      const linkDir = path.join(dir, 'links')
      const realDir = path.join(dir, 'real')
      await mkdir(linkDir)
      await mkdir(realDir)

      const realFile = path.join(realDir, 'actual.md')
      const symFile = path.join(linkDir, 'notes.md')
      await writeFile(realFile, 'original-real', 'utf8')
      await symlink(realFile, symFile)

      await writeExportFileAtomic(symFile, 'updated-real')

      expect((await lstat(symFile)).isSymbolicLink()).toBe(true)
      expect(await readlink(symFile)).toBe(realFile)
      expect(await readFile(realFile, 'utf8')).toBe('updated-real')
      expect(await readFile(symFile, 'utf8')).toBe('updated-real')
      expect(await readdir(realDir)).toEqual(['actual.md'])
      expect(await readdir(linkDir)).toEqual(['notes.md'])

      // Dangling symlink is atomically replaced by a regular file.
      const dangling = path.join(linkDir, 'dangling.md')
      await symlink(path.join(realDir, 'missing.md'), dangling)
      await writeExportFileAtomic(dangling, 'from-dangling')
      expect((await lstat(dangling)).isFile()).toBe(true)
      expect(await readFile(dangling, 'utf8')).toBe('from-dangling')
    },
  )

  it('rejects directory targets with EISDIR without leaving temp files', async () => {
    const folder = path.join(dir, 'notes.md')
    await mkdir(folder)

    await expect(writeExportFileAtomic(folder, 'body')).rejects.toMatchObject({ code: 'EISDIR' })
    expect(await readdir(dir)).toEqual(['notes.md'])
  })

  it.skipIf(process.platform === 'win32')('preserves POSIX file mode on replacement', async () => {
    const target = path.join(dir, 'private.md')
    await writeFile(target, 'secret', { encoding: 'utf8', mode: 0o600 })
    await chmod(target, 0o600)

    await writeExportFileAtomic(target, 'updated-secret')
    expect((await stat(target)).mode & 0o777).toBe(0o600)
    expect(await readFile(target, 'utf8')).toBe('updated-secret')
    expect(await readdir(dir)).toEqual(['private.md'])
  })

  it('writes files with long multi-byte UTF-8 names without ENAMETOOLONG on the temp file', async () => {
    // 38 * 6 + 3 = 231 UTF-8 bytes; appending a long suffix directly to the basename would exceed 255 bytes.
    const longName = `${'\u4f1a\u8bdd'.repeat(38)}.md`
    const target = path.join(dir, longName)
    await writeFile(target, 'original', 'utf8')

    await writeExportFileAtomic(target, 'updated-long')

    expect(await readFile(target, 'utf8')).toBe('updated-long')
    expect(await readdir(dir)).toEqual([longName])
  })

  it('keeps concurrent overwrites valid without leftover temp files', async () => {
    const target = path.join(dir, 'concurrent.md')
    await writeFile(target, 'initial', 'utf8')

    const payloadA = 'A'.repeat(32_768)
    const payloadB = 'B'.repeat(32_768)
    await Promise.all([
      writeExportFileAtomic(target, payloadA),
      writeExportFileAtomic(target, payloadB),
    ])

    const finalContent = await readFile(target, 'utf8')
    expect([payloadA, payloadB]).toContain(finalContent)
    expect(await readdir(dir)).toEqual(['concurrent.md'])
  })

  it('copyExportFileAtomic copies large files, rejects missing/directory sources, and supports self-copy', async () => {
    const source = path.join(dir, 'source.bin')
    const target = path.join(dir, 'target.bin')
    const missing = path.join(dir, 'missing.bin')
    const srcDir = path.join(dir, 'src-dir')
    await mkdir(srcDir)
    await writeFile(target, 'original-target', 'utf8')

    await expect(copyExportFileAtomic(missing, target)).rejects.toMatchObject({ code: 'ENOENT' })
    expect(await readFile(target, 'utf8')).toBe('original-target')

    await expect(copyExportFileAtomic(srcDir, target)).rejects.toMatchObject({ code: 'EISDIR' })
    expect(await readFile(target, 'utf8')).toBe('original-target')

    // Multi-chunk copy larger than the 256 KiB native copy buffer.
    const payload = Buffer.alloc(600 * 1024)
    for (let i = 0; i < payload.length; i++) payload[i] = i % 251
    await writeFile(source, payload)

    await copyExportFileAtomic(source, target)
    expect(Buffer.compare(await readFile(target), payload)).toBe(0)

    // Copying a file onto itself succeeds without truncating its own source data.
    await copyExportFileAtomic(target, target)
    expect(Buffer.compare(await readFile(target), payload)).toBe(0)
    expect((await readdir(dir)).sort()).toEqual(['source.bin', 'src-dir', 'target.bin'])
  })

  it('streamExportFileAtomic commits multi-chunk slices and cleans up temp when producer throws', async () => {
    const target = path.join(dir, 'stream.bin')
    await writeFile(target, 'original-stream', 'utf8')

    await expect(
      streamExportFileAtomic(target, async (writeChunk) => {
        await writeChunk(Buffer.from('part-1'))
        throw new Error('upstream stream aborted')
      }),
    ).rejects.toThrow('upstream stream aborted')

    expect(await readFile(target, 'utf8')).toBe('original-stream')
    expect(await readdir(dir)).toEqual(['stream.bin'])

    const backing = new Uint8Array([9, 65, 66, 67, 9])
    await streamExportFileAtomic(target, async (writeChunk) => {
      await writeChunk(Buffer.from('head-'))
      await writeChunk(new Uint8Array(0))
      await writeChunk(backing.subarray(1, 4))
    })
    expect(await readFile(target, 'utf8')).toBe('head-ABC')
    expect(await readdir(dir)).toEqual(['stream.bin'])
  })

  it('does not publish queued writes when their producer throws before draining', async () => {
    const target = path.join(dir, 'interrupted.bin')
    await writeFile(target, 'original')
    await expect(
      streamExportFileAtomic(target, async (writeChunk) => {
        void writeChunk(Buffer.from('queued'))
        void writeChunk(Buffer.from('uncommitted'))
        throw new Error('interrupted producer')
      }),
    ).rejects.toThrow('interrupted producer')
    expect(await readFile(target, 'utf8')).toBe('original')
    expect(await readdir(dir)).toEqual(['interrupted.bin'])
  })

  it('commits concurrently submitted chunks in producer order', async () => {
    const target = path.join(dir, 'ordered.bin')
    const chunks = Array.from({ length: 96 }, (_, index) => Buffer.alloc(257 + index, index))
    await streamExportFileAtomic(target, async (writeChunk) => {
      await Promise.all(chunks.map(writeChunk))
    })
    expect(await readFile(target)).toEqual(Buffer.concat(chunks))
    expect(await readdir(dir)).toEqual(['ordered.bin'])
  })

  it('cleans up immediately if the producer stalls after cancellation', async () => {
    const target = path.join(dir, 'blocked.bin')
    const controller = new AbortController()
    await writeFile(target, 'before')
    await expect(
      streamExportFileAtomic(
        target,
        async (writeChunk) => {
          await writeChunk(Buffer.from('partial'))
          controller.abort(new Error('export cancelled'))
          await new Promise<void>(() => {})
        },
        { signal: controller.signal },
      ),
    ).rejects.toThrow('export cancelled')
    expect(await readFile(target, 'utf8')).toBe('before')
    expect(await readdir(dir)).toEqual(['blocked.bin'])
  })

  it('cancels writes, copies, and streams via AbortSignal without leaving temp files', async () => {
    const source = path.join(dir, 'source.txt')
    const target = path.join(dir, 'cancel.txt')
    await writeFile(source, 'source-body', 'utf8')
    await writeFile(target, 'original', 'utf8')

    const preAborted = new AbortController()
    preAborted.abort(new Error('cancelled before start'))

    await expect(
      writeExportFileAtomic(target, 'new-body', { signal: preAborted.signal }),
    ).rejects.toThrow('cancelled before start')
    await expect(
      copyExportFileAtomic(source, target, { signal: preAborted.signal }),
    ).rejects.toThrow('cancelled before start')
    await expect(
      streamExportFileAtomic(
        target,
        async (writeChunk) => {
          await writeChunk(Buffer.from('never'))
        },
        { signal: preAborted.signal },
      ),
    ).rejects.toThrow('cancelled before start')

    const midStream = new AbortController()
    await expect(
      streamExportFileAtomic(
        target,
        async (writeChunk) => {
          await writeChunk(Buffer.from('partial-'))
          midStream.abort(new Error('user cancelled export'))
          await writeChunk(Buffer.from('tail'))
        },
        { signal: midStream.signal },
      ),
    ).rejects.toThrow('user cancelled export')

    expect(await readFile(target, 'utf8')).toBe('original')
    expect((await readdir(dir)).sort()).toEqual(['cancel.txt', 'source.txt'])
  })

  it.skipIf(process.platform === 'win32')(
    'writes directly to special targets such as /dev/null',
    async () => {
      await writeExportFileAtomic('/dev/null', 'discarded')
      await streamExportFileAtomic('/dev/null', async (writeChunk) => {
        await writeChunk(Buffer.from('chunk-1'))
        await writeChunk(Buffer.from('chunk-2'))
      })
    },
  )

  it.skipIf(process.platform === 'win32')(
    'reproduces issue #7527 under real kernel RLIMIT_FSIZE (EFBIG) without truncating existing Markdown',
    async () => {
      const target = path.join(dir, 'notes.md')
      await writeFile(target, 'original', 'utf8')

      const kernelPath =
        typeof __KETTU_KERNEL_FILE__ === 'string'
          ? __KETTU_KERNEL_FILE__
          : path.resolve(import.meta.dirname, '../agent-host/kettu-host.node')
      const script = [
        "import { createRequire } from 'node:module'",
        "process.on('SIGXFSZ', () => {})",
        'const kernel = createRequire(import.meta.url)(process.argv[1])',
        'try {',
        "  await kernel.writeExportFileAtomic(process.argv[2], Buffer.from('a'.repeat(16384), 'utf8'))",
        '  console.log(JSON.stringify({ ok: true }))',
        '} catch (error) {',
        "  console.log(JSON.stringify({ ok: false, code: error?.code ?? '' }))",
        '}',
      ].join('\n')

      // `ulimit -f 4` caps file size at 4096 bytes on macOS (1024B blocks) and 2048 bytes on Linux dash (512B blocks).
      const { stdout } = await execFileAsync('/bin/sh', [
        '-c',
        'ulimit -f 4 && exec "$0" --input-type=module -e "$1" "$2" "$3"',
        process.execPath,
        script,
        kernelPath,
        target,
      ])

      expect(JSON.parse(stdout.trim())).toEqual({ ok: false, code: 'EFBIG' })
      expect(await readFile(target, 'utf8')).toBe('original')
      expect(await readdir(dir)).toEqual(['notes.md'])
    },
  )
})
