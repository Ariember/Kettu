import { chmod, mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { isExecutableFile, isNodeScriptPath } from './executable'

const dirs: string[] = []

afterEach(async () => {
  await Promise.all(dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })))
})

async function makeTempDir(): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'kettu-executable-'))
  dirs.push(dir)
  return dir
}

describe('isNodeScriptPath', () => {
  it('recognizes .cjs, .js, and .mjs case-insensitively across platforms', () => {
    for (const file of [
      '/opt/zcode/zcode.cjs',
      '/opt/cli/entry.mjs',
      '/opt/cli/index.JS',
      'D:\\Apps\\ZCode\\resources\\glm\\zcode.CJS',
      'C:\\tools\\cli.MJS',
      'C:\\tools\\app.js',
    ]) {
      const platform = file.includes('\\') ? 'win32' : 'linux'
      expect(isNodeScriptPath(file, platform), file).toBe(true)
    }
  })

  it('rejects non-script extensions, dotfiles, and directory extensions', () => {
    expect(isNodeScriptPath('/opt/bin/claude', 'linux')).toBe(false)
    expect(isNodeScriptPath('/opt/bin/script.ts', 'darwin')).toBe(false)
    expect(isNodeScriptPath('/opt/bin/zcode.cjs.bak', 'linux')).toBe(false)
    expect(isNodeScriptPath('/opt/bin/.js', 'linux')).toBe(false)
    expect(isNodeScriptPath('/opt/dir.js/tool', 'darwin')).toBe(false)
    expect(isNodeScriptPath('C:\\dir.js\\tool', 'win32')).toBe(false)
    expect(isNodeScriptPath('C:\\tools\\claude.exe', 'win32')).toBe(false)
    expect(isNodeScriptPath('C:\\tools\\.mjs', 'win32')).toBe(false)
  })
})

describe('isExecutableFile', () => {
  it('accepts Windows program extensions and rejects scripts unless allowNodeScripts is enabled', async () => {
    const dir = await makeTempDir()
    const exe = path.join(dir, 'tool.exe')
    const cmd = path.join(dir, 'shim.CMD')
    const cjs = path.join(dir, 'zcode.cjs')
    const mjs = path.join(dir, 'cli.mjs')
    const js = path.join(dir, 'entry.JS')
    const txt = path.join(dir, 'readme.txt')
    const bare = path.join(dir, 'plain')
    const exeDir = path.join(dir, 'folder.exe')
    const cjsDir = path.join(dir, 'folder.cjs')

    await Promise.all([
      writeFile(exe, 'MZ'),
      writeFile(cmd, '@echo off\r\n'),
      writeFile(cjs, 'module.exports = {}\n', { mode: 0o644 }),
      writeFile(mjs, 'export {}\n', { mode: 0o644 }),
      writeFile(js, 'console.log(1)\n', { mode: 0o644 }),
      writeFile(txt, 'text\n', { mode: 0o644 }),
      writeFile(bare, 'bin\n', { mode: 0o644 }),
      mkdir(exeDir),
      mkdir(cjsDir),
    ])

    expect(await isExecutableFile(exe, 'win32')).toBe(true)
    expect(await isExecutableFile(cmd, 'win32')).toBe(true)
    expect(await isExecutableFile(cjs, 'win32')).toBe(false)
    expect(await isExecutableFile(mjs, 'win32')).toBe(false)
    expect(await isExecutableFile(js, 'win32')).toBe(false)
    expect(await isExecutableFile(txt, 'win32')).toBe(false)
    expect(await isExecutableFile(bare, 'win32')).toBe(false)

    // With allowNodeScripts, .cjs/.js/.mjs regular files are accepted on Windows.
    expect(await isExecutableFile(cjs, 'win32', { allowNodeScripts: true })).toBe(true)
    expect(await isExecutableFile(mjs, 'win32', { allowNodeScripts: true })).toBe(true)
    expect(await isExecutableFile(js, 'win32', { allowNodeScripts: true })).toBe(true)
    expect(await isExecutableFile(txt, 'win32', { allowNodeScripts: true })).toBe(false)

    // Directories, missing paths, and NUL-byte paths always return false without throwing.
    expect(await isExecutableFile(exeDir, 'win32')).toBe(false)
    expect(await isExecutableFile(cjsDir, 'win32', { allowNodeScripts: true })).toBe(false)
    expect(await isExecutableFile(path.join(dir, 'missing.exe'), 'win32')).toBe(false)
    expect(
      await isExecutableFile(path.join(dir, 'missing.cjs'), 'win32', { allowNodeScripts: true }),
    ).toBe(false)
    expect(await isExecutableFile(`${exe}\0.exe`, 'win32')).toBe(false)
    expect(await isExecutableFile(`${cjs}\0.cjs`, 'win32', { allowNodeScripts: true })).toBe(false)
  })

  it('handles POSIX executable bits and allows 0644 Node scripts with allowNodeScripts', async () => {
    const dir = await makeTempDir()
    const cjs = path.join(dir, 'zcode.cjs')
    const mjs = path.join(dir, 'cli.mjs')
    const txt = path.join(dir, 'notes.txt')
    const bin = path.join(dir, 'agent-bin')
    const sub = path.join(dir, 'sub.mjs')

    await Promise.all([
      writeFile(cjs, 'module.exports = {}\n', { mode: 0o644 }),
      writeFile(mjs, 'export {}\n', { mode: 0o644 }),
      writeFile(txt, 'plain\n', { mode: 0o644 }),
      writeFile(bin, '#!/bin/sh\n', { mode: 0o755 }),
      mkdir(sub),
    ])

    for (const platform of ['darwin', 'linux'] as const) {
      expect(await isExecutableFile(cjs, platform, { allowNodeScripts: true }), platform).toBe(true)
      expect(await isExecutableFile(mjs, platform, { allowNodeScripts: true }), platform).toBe(true)
      expect(await isExecutableFile(sub, platform, { allowNodeScripts: true }), platform).toBe(
        false,
      )
      expect(
        await isExecutableFile(path.join(dir, 'gone.cjs'), platform, { allowNodeScripts: true }),
        platform,
      ).toBe(false)
    }

    if (process.platform !== 'win32') {
      await chmod(cjs, 0o644)
      await chmod(txt, 0o644)
      await chmod(bin, 0o755)
      expect(await isExecutableFile(bin, process.platform)).toBe(true)
      expect(await isExecutableFile(cjs, process.platform)).toBe(false)
      expect(await isExecutableFile(txt, process.platform)).toBe(false)
      expect(await isExecutableFile(txt, process.platform, { allowNodeScripts: true })).toBe(false)
      expect(await isExecutableFile(cjs, process.platform, { allowNodeScripts: true })).toBe(true)

      const link = path.join(dir, 'link.cjs')
      const broken = path.join(dir, 'broken.cjs')
      await symlink(cjs, link)
      await symlink(path.join(dir, 'does-not-exist.cjs'), broken)
      expect(await isExecutableFile(link, process.platform, { allowNodeScripts: true })).toBe(true)
      expect(await isExecutableFile(broken, process.platform, { allowNodeScripts: true })).toBe(
        false,
      )
    }
  })
})
