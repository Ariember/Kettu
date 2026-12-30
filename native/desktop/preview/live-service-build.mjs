import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { rmSync, stat as statFile } from 'node:fs'
import { cp, mkdir, mkdtemp, readdir, readFile, rename, stat, writeFile } from 'node:fs/promises'
import { basename, join } from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL, URL } from 'node:url'
import { Worker } from 'node:worker_threads'
import { buildHostKernel, publishHostKernel } from '../../host-kernel/build.mjs'

const preview = fileURLToPath(new URL('.', import.meta.url))
const output = join(preview, '../../../out/desktop-live')
const root = join(preview, '../../..')
const browserHost = 'native/browser-host'
const mcpBridge = 'native/mcp-bridge'
const kernel = 'native/host-kernel'
const cache = join(output, 'dev-bundle')

// Windows keeps loaded DLLs mapped through process.exit. Put only the immutable
// native image outside the per-launch directory, including for worker threads.
async function prepareWindowsKernel(bundle) {
  if (process.platform !== 'win32') return
  const name = basename(await publishHostKernel(join(bundle, 'kettu-host.node'), output))
  await writeFile(join(bundle, 'kettu-host.cjs'), `module.exports = require('../../${name}')\n`)
}

// Read sibling directories concurrently and record links without descending into them.
async function collectFiles(dir, files, recursive = true) {
  const children = []
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const file = join(dir, entry.name)
    if (!entry.isDirectory() || entry.name === 'node_modules') files.push(file)
    else if (recursive) children.push(collectFiles(file, files))
  }
  await Promise.all(children)
}

// One promise for thousands of stat requests. Preserve the sorted order across callbacks.
function fileMetadata(files) {
  return new Promise((resolve, reject) => {
    const results = new Array(files.length)
    let remaining = files.length
    if (!remaining) return resolve(results)
    files.forEach((file, i) => {
      statFile(file, (error, details) => {
        if (error) return reject(error)
        results[i] = details
        if (--remaining === 0) resolve(results)
      })
    })
  })
}

// Development builds bundle the services and lazy workers together. Invalidate
// the whole set on edits, additions, removals or a dependency reinstall.
export async function liveBundleFingerprint(base = root, target = process.env.CARGO_BUILD_TARGET) {
  const hash = createHash('sha256').update(process.version).update(process.execPath).update(base)
  // vite.live.config.mts embeds the selected web directory path at build time.
  let web = 'out/web'
  try {
    await stat(join(base, web))
  } catch (error) {
    if (error.code !== 'ENOENT') throw error
    web = 'out/desktop-web'
  }
  hash.update(JSON.stringify([process.platform, process.arch, target, web]))
  const files = [
    'package.json',
    'pnpm-lock.yaml',
    'tsconfig.json',
    'node_modules',
    'native/desktop/assets/tokens.css',
    'native/bridge/version.json',
    'tools/daemon/install.sh',
    'tools/daemon/uninstall.sh',
  ].map((file) => join(base, file))
  for (const dir of [browserHost, mcpBridge]) {
    files.push(...['build.mjs', 'Cargo.toml', 'Cargo.lock'].map((name) => join(base, dir, name)))
  }
  files.push(
    ...[
      'build.mjs',
      'build.rs',
      'Cargo.toml',
      'Cargo.lock',
      'rust-toolchain.toml',
      'LICENSE-Pinara',
      'core/Cargo.toml',
    ].map((name) => join(base, kernel, name)),
  )
  const directories = [
    'native/desktop/preview',
    join(browserHost, 'src'),
    join(mcpBridge, 'src'),
    join(kernel, 'src'),
    join(kernel, 'core/src'),
    'src',
    'tools/build',
    'patches',
    'packages/plugin-api/template',
  ]
  await Promise.all([
    ...directories.map((dir) => collectFiles(join(base, dir), files)),
    // Plugin authoring embeds the API's top-level files alongside its starter template.
    collectFiles(join(base, 'packages/plugin-api'), files, false),
  ])
  const metadata = await fileMetadata(files.sort())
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
  const builds = await Promise.allSettled(
    crates.map((crate) => buildNativeHelper(join(root, crate), bundle)),
  )
  const failures = builds
    .filter((result) => result.status === 'rejected')
    .map((result) => result.reason)
  if (failures.length === 1) throw failures[0]
  if (failures.length) throw new AggregateError(failures, 'Native helper builds failed')
  await writeFile(join(bundle, 'node.path'), process.execPath)
}

// A cache miss must not keep Vite, its plugin graph and the compiler's heap
// alive in the service. A short-lived worker also dies with a cancelled launch.
async function compileLive(bundle, check) {
  const worker = new Worker(new URL('./live-compile.mjs', import.meta.url), {
    workerData: { bundle, check },
    stdout: true,
    execArgv: [],
  })
  // The parent's stdout belongs exclusively to the desktop protocol.
  worker.stdout.pipe(process.stderr, { end: false })
  const [code] = await once(worker, 'exit')
  if (code !== 0) throw new Error('Desktop host compilation failed')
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
  const key = check ? null : await liveBundleFingerprint()
  const bundle = join(outDir, 'bundle')
  const entry = pathToFileURL(join(bundle, check ? 'live-service.cjs' : 'live-host.cjs')).href
  if (key && (await reuse(outDir, key))) {
    await prepareWindowsKernel(bundle)
    return entry
  }
  const builds = await Promise.allSettled([buildHostKernel(bundle), compileLive(bundle, check)])
  for (const result of builds) {
    if (result.status === 'rejected') throw result.reason
  }
  await buildLiveHelpers(bundle, check)
  if (key && key === (await liveBundleFingerprint())) {
    const next = join(outDir, 'next')
    await cp(bundle, join(next, 'bundle'), { recursive: true })
    await writeFile(join(next, 'manifest.json'), await manifest(next, key))
    await publish(next)
  }
  await prepareWindowsKernel(bundle)
  return entry
}
