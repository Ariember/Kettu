// Build an unpacked desktop for this machine. Publish only complete directories,
// and never replace a previous copy that may be running or hold user files.
import { execFileSync } from 'node:child_process'
import { access, copyFile, mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import process from 'node:process'
import { build } from 'vite'
import { buildNativeHelper } from '../../tools/build/native-helper.mjs'
import { buildHostKernel, rustNotices } from '../host-kernel/build.mjs'
import { copyDevices } from './preview/package-devices.mjs'
import { copyCuaDriver } from './preview/package-cua-driver.mjs'
import { buildScriptHost, buildWithHtmlMarkers } from './preview/package-html.mjs'
import { copyPeers } from './preview/package-peers.mjs'
import { copyInstalledWeb } from './preview/package-web.mjs'
import { buildWebSurface } from './web-surface/build.mjs'

const desktop = import.meta.dirname
const root = resolve(desktop, '../..')
const compatibility = process.argv.includes('--with-node')
const features = compatibility ? 'bundled-host,compat-host' : 'bundled-host'
const target = process.platform + '-' + process.arch
const suffix = process.platform === 'win32' ? '.exe' : ''

function run(command, args) {
  return execFileSync(command, args, {
    cwd: desktop,
    windowsHide: true,
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  })
}

async function exists(file) {
  try {
    await access(file)
    return true
  } catch (error) {
    if (error.code === 'ENOENT') return false
    throw error
  }
}

async function nodeLicense() {
  const provided = process.env.KETTU_NODE_LICENSE
  // Node distributions put the executable under bin/ on macOS and Linux.
  const installed = join(
    dirname(process.execPath),
    process.platform === 'win32' ? '.' : '..',
    'LICENSE',
  )
  const license = provided || ((await exists(installed)) && installed)
  let text
  if (license) {
    text = await readFile(license, 'utf8')
  } else {
    // The Windows MSI can install node.exe without the distribution's LICENSE.
    const url = 'https://raw.githubusercontent.com/nodejs/node/' + process.version + '/LICENSE'
    const response = await globalThis.fetch(url, { signal: globalThis.AbortSignal.timeout(30_000) })
    if (!response.ok) throw new Error('Cannot fetch the Node license. Set KETTU_NODE_LICENSE.')
    text = await response.text()
  }
  if (!text.includes('Node.js contributors') || !text.includes('Permission is hereby granted')) {
    throw new Error('Expected the LICENSE from the matching Node.js distribution')
  }
  return text
}

async function assemble(dir) {
  if (compatibility && process.config.variables.node_shared) {
    throw new Error('Packaging requires a standalone Node.js distribution')
  }
  const host = run('rustc', ['-vV']).match(/^host: (.+)$/m)?.[1]
  // Resolve the locked sources before the offline build and keep these paths for notices.
  const metadata = JSON.parse(
    run('cargo', [
      'metadata',
      '--locked',
      '--format-version=1',
      '--features',
      features,
      '--filter-platform',
      host,
    ]),
  )
  const binary = join(dir, 'Oinas' + suffix)
  const scriptPackages = await buildScriptHost(metadata, host, dir)
  await buildWithHtmlMarkers(metadata, async (config) => {
    execFileSync(
      'cargo',
      ['--config', config, 'build', '--release', '--locked', '--offline', '--features', features],
      { cwd: desktop, windowsHide: true, stdio: 'inherit' },
    )
    await copyFile(join(metadata.target_directory, 'release', 'kettu-desktop' + suffix), binary)
    return binary
  })
  const { version } = JSON.parse(await readFile(join(root, 'package.json'), 'utf8'))
  if (run(binary, ['--version']).trim() !== 'Oinas GPUI ' + version + ' (standalone)') {
    throw new Error('The standalone desktop build does not match the package version')
  }
  const runtime = join(dir, 'runtime')
  await mkdir(runtime)
  buildWebSurface(runtime)
  const dependencies = [...metadata.packages, ...scriptPackages]
  if (compatibility) {
    await Promise.all([
      buildHostKernel(runtime),
      build({
        configFile: join(desktop, 'preview/vite.live.config.mts'),
        mode: 'desktop',
        build: { outDir: runtime },
      }),
    ])
    const kernel = JSON.parse(
      run('cargo', [
        'metadata',
        '--locked',
        '--offline',
        '--format-version=1',
        '--filter-platform',
        host,
        '--manifest-path',
        join(root, 'native/host-kernel/Cargo.toml'),
      ]),
    )
    dependencies.push(...kernel.packages)
    await copyFile(process.execPath, join(runtime, 'node' + suffix))
    await writeFile(join(runtime, 'LICENSE-node'), await nodeLicense())
    await copyPeers(runtime, { root })
    await copyDevices(runtime, { root })
    for (const name of [
      'desktop.cjs',
      'live-host.cjs',
      'kettu-host.node',
      'LICENSE-Pinara',
      'thread-worker.cjs',
      'usage-worker.cjs',
      'session-router.cjs',
      'agy-worker.cjs',
      'cline-host.cjs',
      'agents-cli.cjs',
      'device-worker.cjs',
      'third-party-notices.txt',
    ]) {
      await access(join(runtime, name))
    }
  }
  for (const name of ['LICENSE', 'LICENSE-EXCEPTION']) {
    await copyFile(join(root, name), join(dir, name))
  }
  const packages = new Map(dependencies.map((pkg) => [pkg.id, pkg]))
  await writeFile(join(dir, 'rust-notices.txt'), await rustNotices(packages.values()))
  if (!(await copyCuaDriver(runtime, { root }))) {
    process.stderr.write(
      'Computer use unavailable in this package. Run pnpm fetch:cua-driver before packaging.\n',
    )
  }
  await copyInstalledWeb(runtime)
  await buildNativeHelper(join(root, 'native/browser-host'), runtime)
  await buildNativeHelper(join(root, 'native/mcp-bridge'), runtime)
  if (!compatibility) {
    for (const file of ['node' + suffix, 'kettu-host.node', 'desktop.cjs', 'live-host.cjs']) {
      if (await exists(join(runtime, file)))
        throw new Error('Unexpected desktop host file: ' + file)
    }
  }
  for (const name of [
    'kettu-browser-host' + suffix,
    'kettu-mcp-bridge' + suffix,
    ...(process.platform === 'win32' ? [] : ['kettu-web-surface']),
  ]) {
    await access(join(runtime, name))
  }
}

const dist = join(root, 'dist')
await mkdir(dist, { recursive: true })
const stage = await mkdtemp(join(dist, '.gpui-'))
try {
  await assemble(stage)
  const name = 'Oinas-GPUI-' + target + (compatibility ? '-compat' : '')
  const final = join(dist, name + ((await exists(join(dist, name))) ? '-' + stage.slice(-6) : ''))
  await rename(stage, final)
  process.stdout.write('Packaged ' + join(final, 'Oinas' + suffix) + '\n')
} catch (error) {
  await rm(stage, { recursive: true, force: true, maxRetries: 3 })
  throw error
}
