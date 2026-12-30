// Windows keeps a running executable mapped. Leave Cargo's output free to relink.
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { copyFile, mkdir, mkdtemp, readdir, rm, rmdir, stat, utimes } from 'node:fs/promises'
import { basename, dirname, join, resolve } from 'node:path'
import process from 'node:process'
import { scriptHostName } from './package-html.mjs'

const source = resolve(process.argv[2])
const runs = join(dirname(source), 'kettu-runs')
const name = basename(source)

function runnerAlive(pid) {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    if (error.code === 'ESRCH') return false
    throw error
  }
}

async function cleanOldRuns() {
  // GPUI can restart via PowerShell after the original process exits. Keep the
  // image through that handoff, even if another launch begins immediately.
  const cutoff = Date.now() - 60_000
  for (const entry of await readdir(runs, { withFileTypes: true })) {
    const match = /^run-(\d+)-[a-zA-Z0-9]{6}$/.exec(entry.name)
    if (!entry.isDirectory() || !match) continue
    const dir = join(runs, entry.name)
    try {
      if (runnerAlive(Number(match[1])) || (await stat(dir)).mtimeMs >= cutoff) continue
      await rm(join(dir, name), { force: true })
      await rm(join(dir, scriptHostName), { force: true })
      await rmdir(dir)
    } catch (error) {
      // Another runner may have cleaned it or a restarted window still owns the image.
      if (!['ENOENT', 'EBUSY', 'EPERM'].includes(error.code)) process.emitWarning(error)
    }
  }
}

await mkdir(runs, { recursive: true })
await cleanOldRuns()
const dir = await mkdtemp(join(runs, `run-${process.pid}-`))
const image = join(dir, name)
await copyFile(source, image)
await copyFile(join(dirname(source), scriptHostName), join(dir, scriptHostName))
const child = spawn(image, process.argv.slice(3), { stdio: 'inherit' })
const [status] = await once(child, 'exit')
process.exitCode = status ?? 1
const now = new Date()
await utimes(dir, now, now)
