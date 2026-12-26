import { createHash } from 'node:crypto'
import { rmSync } from 'node:fs'
import { cp, mkdir, mkdtemp, readdir, readFile, rename, stat, writeFile } from 'node:fs/promises'
import { basename, join } from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL, URL } from 'node:url'
import { buildHostKernel, publishHostKernel } from '../../host-kernel/build.mjs'

const preview = fileURLToPath(new URL('.', import.meta.url))
const output = join(preview, '../../../out/desktop-live')
const root = join(preview, '../../..')
const browserHost = join(root, 'native/browser-host')
const mcpBridge = join(root, 'native/mcp-bridge')
const kernel = join(root, 'native/host-kernel')
const cache = join(output, 'dev-bundle')

// Windows keeps loaded DLLs mapped through process.exit. Put only the immutable
// native image outside the per-launch directory, including for worker threads.
async function prepareWindowsKernel(bundle) {
  if (process.platform !== 'win32') return
  const name = basename(await publishHostKernel(join(bundle, 'kettu-host.node'), output))
  await writeFile(join(bundle, 'kettu-host.cjs'), `module.exports = require('../../${name}')\n`)
}

// Development builds bundle the services and lazy workers together. Invalidate
// the whole set on edits, additions, removals or a dependency reinstall.
async function fingerprint() {
  const hash = createHash('sha256').update(process.version).update(process.execPath).update(root)
  const files = ['package.json', 'pnpm-lock.yaml', 'tsconfig.json', 'node_modules'].map((file) =>
    join(root, file),
  )
  for (const dir of [browserHost, mcpBridge]) {
    files.push(...['build.mjs', 'Cargo.toml', 'Cargo.lock'].map((name) => join(dir, name)))
  }
  files.push(
    ...[
      'build.mjs',
      'build.rs',
      'Cargo.toml',
      'Cargo.lock',
      'rust-toolchain.toml',
      'LICENSE-Pinara',
    ].map((name) => join(kernel, name)),
  )
  for (const dir of [
    preview,
    join(browserHost, 'src'),
    join(mcpBridge, 'src'),
    join(kernel, 'src'),
    join(root, 'src'),
    join(root, 'tools/build'),
    join(root, 'patches'),
  ]) {
    const entries = await readdir(dir, { recursive: true, withFileTypes: true })
    for (const entry of entries) {
      if (!entry.isDirectory()) files.push(join(entry.parentPath, entry.name))
    }
  }
  const metadata = await Promise.all(files.sort().map((file) => stat(file)))
  metadata.forEach(({ mtimeMs, ctimeMs, size }, i) => {
    hash.update(JSON.stringify([files[i], mtimeMs, ctimeMs, size]))
  })
  return hash.digest('hex')
}

// A cleaned or truncated worker must cause a rebuild, even if the source is unchanged.
async function manifest(dir, key) {
  const bundle = join(dir, 'bundle')
  const names = await readdir(bundle, { recursive: true })
  const files = await Promise.all(
    names.sort().map(async (name) => [name, (await stat(join(bundle, name))).size]),
  )
  return JSON.stringify({ key, files })
}

// Claim the previous build by rename. Every running host owns its directory,
// so another launch can neither replace its worker files nor import a partial build.
async function reuse(outDir, key) {
  const previous = join(outDir, 'previous')
  try {
    await rename(cache, previous)
    const saved = await readFile(join(previous, 'manifest.json'), 'utf8')
    if (saved !== (await manifest(previous, key))) return false
    await cp(join(previous, 'bundle'), join(outDir, 'bundle'), { recursive: true })
  } catch (error) {
    if (error.code !== 'ENOENT') throw error
    return false
  }
  await publish(previous)
  return true
}

async function publish(dir) {
  try {
    await rename(dir, cache)
  } catch (error) {
    // Another launcher may have published its own complete build in the meantime.
    if (!['EEXIST', 'ENOTEMPTY', 'EPERM'].includes(error.code)) throw error
    if (!(await stat(cache)).isDirectory()) throw error
  }
}

export async function buildLiveHelpers(bundle, check = false) {
  const { buildNativeHelper } = await import('../../../tools/build/native-helper.mjs')
  const crates = check ? [mcpBridge] : [mcpBridge, browserHost]
  // A failed launcher can exit and remove its directory as soon as we return.
  const builds = await Promise.allSettled(crates.map((crate) => buildNativeHelper(crate, bundle)))
  const failures = builds
    .filter((result) => result.status === 'rejected')
    .map((result) => result.reason)
  if (failures.length === 1) throw failures[0]
  if (failures.length) throw new AggregateError(failures, 'Native helper builds failed')
  await writeFile(join(bundle, 'node.path'), process.execPath)
}

export async function buildLiveBundle(check = false) {
  // A second launcher must not overwrite the first host's lazy workers, even before locking.
  await mkdir(output, { recursive: true })
  const outDir = await mkdtemp(join(output, 'run-'))
  process.once('exit', () => {
    try {
      rmSync(outDir, { recursive: true, force: true })
    } catch {
      process.stderr.write('Live bundle cleanup failed.\n')
    }
  })
  const key = check ? null : await fingerprint()
  const bundle = join(outDir, 'bundle')
  const entry = pathToFileURL(join(bundle, check ? 'live-service.cjs' : 'live-host.cjs')).href
  if (key && (await reuse(outDir, key))) {
    await prepareWindowsKernel(bundle)
    return entry
  }
  const { build } = await import('vite')
  await Promise.all([
    buildHostKernel(bundle),
    build({
      configFile: join(preview, 'vite.live.config.mts'),
      mode: check ? 'service-check' : 'production',
      logLevel: 'silent',
      build: { outDir: bundle },
    }),
  ])
  await buildLiveHelpers(bundle, check)
  if (key && key === (await fingerprint())) {
    const next = join(outDir, 'next')
    await cp(bundle, join(next, 'bundle'), { recursive: true })
    await writeFile(join(next, 'manifest.json'), await manifest(next, key))
    await publish(next)
  }
  await prepareWindowsKernel(bundle)
  return entry
}
