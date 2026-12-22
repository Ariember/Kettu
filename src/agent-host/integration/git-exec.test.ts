import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { createExec } from '../git/exec'
import { findWindowsExecutable } from '../git/executable'
import { runSystemCommand } from '../native-exec'

function isPidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM'
  }
}

// Both processes exit by themselves if the test runner is interrupted.
// The child signals readiness only after it has actually started.
const PROCESS_TREE_SCRIPT = `
const { spawn } = require('node:child_process')
const { renameSync, writeFileSync } = require('node:fs')
const [, , pidsFile, mode] = process.argv
setTimeout(() => process.exit(0), 60_000)
if (mode === 'child') {
  writeFileSync(pidsFile + '.tmp', JSON.stringify({ parentPid: process.ppid, childPid: process.pid }))
  renameSync(pidsFile + '.tmp', pidsFile)
} else {
  spawn(process.execPath, [__filename, pidsFile, 'child'], { stdio: 'ignore', windowsHide: true })
}
`

describe('native host command execution', () => {
  it('requires absolute system tools and reports failures without echoing arguments', async () => {
    const limits = { timeoutMs: 5_000, env: { ...process.env, NODE_OPTIONS: undefined } }
    await expect(runSystemCommand('git', ['status'], limits)).rejects.toThrow(/absolute path/)
    await expect(
      runSystemCommand(process.execPath, ['-e', 'process.stdout.write("🦊")'], limits),
    ).resolves.toEqual({ stdout: '🦊', stderr: '' })
    await expect(
      runSystemCommand(
        process.execPath,
        ['-e', 'process.stderr.write("unsupported");process.exitCode=1', 'private-argument'],
        limits,
      ),
    ).rejects.toMatchObject({ code: 1, stderr: 'unsupported', message: 'System command failed' })
  })

  it.runIf(process.platform === 'win32')(
    'restricts Windows lookup to native executables on absolute PATH entries',
    async () => {
      const dir = await mkdtemp(join(tmpdir(), 'kettu-git-path-'))
      try {
        const env = { Path: `.;relative; "${dir}"`, PathExt: '.BAT;.CMD;.EXE;.COM' }
        await writeFile(join(dir, 'git.cmd'), '')
        await expect(findWindowsExecutable('git', env)).resolves.toBeNull()
        await writeFile(join(dir, 'git.exe'), '')
        await expect(findWindowsExecutable('git', env)).resolves.toBe(join(dir, 'git.exe'))
        await writeFile(join(dir, 'git.com'), '')
        await expect(findWindowsExecutable('git', env)).resolves.toBe(join(dir, 'git.com'))
        await expect(findWindowsExecutable('git', { ...env, PathExt: '' })).resolves.toBeNull()
        await expect(findWindowsExecutable(join(dir, 'git.exe'), { PATHEXT: '' })).resolves.toBe(
          join(dir, 'git.exe'),
        )
      } finally {
        await rm(dir, { recursive: true, force: true })
      }
    },
  )

  it('enforces the two output limits separately and times out a live process', async () => {
    const runner = createExec(() => process.env)
    const run = (script: string, timeoutMs = 5000) =>
      runner.exec(process.execPath, ['-e', script], {
        timeoutMs,
        queueTimeoutMs: 5000,
        maxBuffer: 4,
        env: { NODE_OPTIONS: undefined },
      })
    try {
      await expect(
        run('process.stdout.write("abcd");process.stderr.write("1234")'),
      ).resolves.toMatchObject({
        code: 0,
        failure: null,
        stdout: 'abcd',
        stderr: '1234',
      })
      await expect(run('process.stderr.write("0123456789")')).resolves.toMatchObject({
        code: null,
        failure: 'max-buffer',
        stderr: '0123',
      })
      await expect(run('setTimeout(() => {}, 15000)', 100)).resolves.toMatchObject({
        code: null,
        failure: 'timeout',
      })
    } finally {
      await runner.killAll()
    }
  })

  it('killAll() terminates parent and child processes and reports disposed (#6923)', async () => {
    const dir = await mkdtemp(join(tmpdir(), 'kettu-git-killall-'))
    const scriptPath = join(dir, 'tree.cjs')
    const pidsFile = join(dir, 'pids.json')
    const runner = createExec(() => process.env)
    try {
      await writeFile(scriptPath, PROCESS_TREE_SCRIPT, 'utf8')
      const running = runner.exec(process.execPath, [scriptPath, pidsFile], {
        cwd: dir,
        timeoutMs: 30_000,
        env: { NODE_OPTIONS: undefined },
      })
      const { parentPid, childPid } = await vi.waitFor(
        async () =>
          JSON.parse(await readFile(pidsFile, 'utf8')) as { parentPid: number; childPid: number },
        { timeout: 10_000, interval: 25 },
      )
      expect(Number.isInteger(parentPid) && parentPid > 0).toBe(true)
      expect(Number.isInteger(childPid) && childPid > 0).toBe(true)
      expect(parentPid).not.toBe(process.pid)
      expect(childPid).not.toBe(process.pid)
      expect(childPid).not.toBe(parentPid)
      expect(isPidAlive(parentPid)).toBe(true)
      expect(isPidAlive(childPid)).toBe(true)

      await runner.killAll()
      const result = await running

      expect(result.code).toBeNull()
      expect(result.failure).toBe('killed')
      expect(result.message).toBe('The git service was disposed')

      await vi.waitFor(
        () => {
          expect(isPidAlive(parentPid)).toBe(false)
          expect(isPidAlive(childPid)).toBe(false)
        },
        { timeout: 5_000, interval: 25 },
      )
    } finally {
      await runner.killAll()
      await rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
    }
  }, 15_000)
})
