// Builds native/bridge (`kettu-protocol-bridge`) into a destination directory.
// Usage:
//   node native/bridge/build.mjs <destination directory> [--os <darwin|linux|windows>] [--arch <arm64|x64|universal>] [--universal] [--name <filename>]

import { spawnSync } from 'node:child_process'
import console from 'node:console'
import {
  chmodSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { rustNotices } from '../host-kernel/build.mjs'

const BASE_NAME = 'kettu-protocol-bridge'

const OS_MAP = {
  darwin: 'darwin',
  mac: 'darwin',
  linux: 'linux',
  win32: 'windows',
  windows: 'windows',
}

const ARCH_MAP = {
  arm64: 'arm64',
  aarch64: 'arm64',
  x64: 'amd64',
  amd64: 'amd64',
}

const RUST_TARGET_MAP = {
  'darwin/arm64': 'aarch64-apple-darwin',
  'darwin/amd64': 'x86_64-apple-darwin',
  'linux/arm64': 'aarch64-unknown-linux-gnu',
  'linux/amd64': 'x86_64-unknown-linux-gnu',
  'windows/arm64': 'aarch64-pc-windows-msvc',
  'windows/amd64': 'x86_64-pc-windows-msvc',
}

/**
 * @param {string[]} args
 */
function parseArgs(args) {
  let destination = null
  let osArg = null
  let archArg = null
  let nameArg = null
  let universal = false

  for (let i = 0; i < args.length; i++) {
    const arg = args[i]
    if (arg === '--universal') {
      universal = true
    } else if (arg === '--os') {
      osArg = args[++i] ?? null
      if (!osArg) return null
    } else if (arg === '--arch') {
      archArg = args[++i] ?? null
      if (!archArg) return null
    } else if (arg === '--name') {
      nameArg = args[++i] ?? null
      if (!nameArg) return null
    } else if (arg.startsWith('-')) {
      return null
    } else if (!destination) {
      destination = arg
    } else {
      return null
    }
  }
  if (!destination || (nameArg && (/[\\/]/.test(nameArg) || /^\.{1,2}$/.test(nameArg)))) return null

  const rawOS = osArg ?? process.platform
  const targetOS = /** @type {'darwin' | 'linux' | 'windows' | undefined} */ (
    OS_MAP[/** @type {keyof typeof OS_MAP} */ (rawOS)]
  )
  if (!targetOS) return null

  /** @type {'arm64' | 'amd64' | 'universal'} */
  let targetArch
  if (universal || archArg === 'universal') {
    if (targetOS !== 'darwin') return null
    targetArch = 'universal'
  } else if (archArg) {
    const mapped = /** @type {'arm64' | 'amd64' | undefined} */ (
      ARCH_MAP[/** @type {keyof typeof ARCH_MAP} */ (archArg)]
    )
    if (!mapped) return null
    targetArch = mapped
  } else if (targetOS === 'darwin' && process.platform === 'darwin') {
    targetArch = 'universal'
  } else {
    const mapped = /** @type {'arm64' | 'amd64' | undefined} */ (
      ARCH_MAP[/** @type {keyof typeof ARCH_MAP} */ (process.arch)]
    )
    if (!mapped) return null
    targetArch = mapped
  }

  const defaultName = targetOS === 'windows' ? `${BASE_NAME}.exe` : BASE_NAME
  return {
    destination,
    targetOS,
    targetArch,
    outputName: nameArg ?? defaultName,
  }
}

/**
 * The bridge's own version, which releases pin apart from the app's.
 *
 * @param {string} moduleDir
 * @returns {string}
 */
function readVersion(moduleDir) {
  const { version } = JSON.parse(readFileSync(path.join(moduleDir, 'version.json'), 'utf8'))
  if (typeof version !== 'string' || !/^\d+\.\d+\.\d+$/.test(version)) {
    throw new Error(`${BASE_NAME}: version.json holds no X.Y.Z version`)
  }
  return version
}

/**
 * @param {'darwin' | 'linux' | 'windows'} targetOS
 * @param {'arm64' | 'amd64'} targetArch
 * @returns {string | null}
 */
function resolveRustTarget(targetOS, targetArch) {
  const override = process.env.KETTU_BRIDGE_RUST_TARGET?.trim()
  if (override) return override

  const hostOS = OS_MAP[/** @type {keyof typeof OS_MAP} */ (process.platform)]
  const hostArch = ARCH_MAP[/** @type {keyof typeof ARCH_MAP} */ (process.arch)]
  if (targetOS === hostOS && targetArch === hostArch) {
    return null
  }

  const key = /** @type {keyof typeof RUST_TARGET_MAP} */ (`${targetOS}/${targetArch}`)
  return RUST_TARGET_MAP[key] ?? null
}

/**
 * @param {string} moduleDir
 * @param {'darwin' | 'linux' | 'windows'} targetOS
 * @param {'arm64' | 'amd64'} targetArch
 * @param {string} outFile
 * @param {string | null} [explicitTarget]
 */
function cargoBuild(moduleDir, targetOS, targetArch, outFile, explicitTarget) {
  const rustTarget =
    explicitTarget !== undefined ? explicitTarget : resolveRustTarget(targetOS, targetArch)
  const cargoArgs = [
    'build',
    '--release',
    '--locked',
    '--bin',
    BASE_NAME,
    '--message-format=json-render-diagnostics',
  ]
  if (rustTarget) {
    cargoArgs.push('--target', rustTarget)
  }

  const result = spawnSync('cargo', cargoArgs, {
    cwd: moduleDir,
    stdio: ['ignore', 'pipe', 'inherit'],
    encoding: 'utf8',
    shell: false,
    windowsHide: true,
    maxBuffer: 64 * 1024 * 1024,
  })
  if (result.error) {
    if (/** @type {NodeJS.ErrnoException} */ (result.error).code === 'ENOENT') {
      console.error(`cargo was not found on PATH; install Rust to build ${BASE_NAME}`)
    } else {
      console.error(`running cargo failed: ${result.error.message}`)
    }
    return 1
  }
  if (result.status !== 0) {
    console.error(`${BASE_NAME}: cargo build failed for ${targetOS}/${targetArch}`)
    return result.status ?? 1
  }

  let executable = null
  for (const line of (result.stdout ?? '').split('\n')) {
    const trimmed = line.trim()
    if (!trimmed) continue
    let event
    try {
      event = JSON.parse(trimmed)
    } catch {
      continue
    }
    if (
      event.reason === 'compiler-artifact' &&
      event.target?.name === BASE_NAME &&
      typeof event.executable === 'string' &&
      event.executable.length > 0
    ) {
      executable = event.executable
    }
  }
  if (!executable) {
    console.error(`${BASE_NAME}: cargo did not report a built executable`)
    return 1
  }

  copyFileSync(executable, outFile)
  return 0
}

/**
 * Collect notices from the same locked graph used for the shipped binary.
 * @param {string} moduleDir
 * @param {string} version
 * @param {string[]} targets
 */
async function bridgeNotices(moduleDir, version, targets) {
  const crates = new Map()
  for (const target of targets) {
    const metadata = spawnSync(
      'cargo',
      ['metadata', '--locked', '--format-version=1', '--filter-platform', target],
      {
        cwd: moduleDir,
        windowsHide: true,
        encoding: 'utf8',
        maxBuffer: 32 * 1024 * 1024,
        stdio: ['ignore', 'pipe', 'inherit'],
      },
    )
    if (metadata.error) throw metadata.error
    if (metadata.status !== 0) throw new Error('Cannot read protocol bridge dependencies')
    const { packages, resolve } = JSON.parse(metadata.stdout)
    for (const pkg of packages) crates.set(pkg.id, pkg)
    if (crates.get(resolve.root)?.version !== version) {
      throw new Error('Bridge version.json does not match Cargo.toml')
    }
  }
  const attribution = readFileSync(path.join(moduleDir, 'LICENSES.txt'), 'utf8')
  return attribution.trim() + '\n\n' + (await rustNotices(crates.values()))
}

async function main() {
  const parsed = parseArgs(process.argv.slice(2))
  if (!parsed) {
    console.error(
      'usage: node native/bridge/build.mjs <destination directory> [--os <darwin|linux|windows>] [--arch <arm64|x64|universal>] [--universal] [--name <filename>]',
    )
    return 2
  }

  const { destination, targetOS, targetArch, outputName } = parsed
  const moduleDir = path.dirname(fileURLToPath(import.meta.url))
  const version = readVersion(moduleDir)

  const work = mkdtempSync(path.join(tmpdir(), `${BASE_NAME}-`))
  try {
    const built = path.join(work, outputName)
    if (targetArch === 'universal') {
      const arm64Out = path.join(work, `${BASE_NAME}-arm64`)
      const amd64Out = path.join(work, `${BASE_NAME}-amd64`)
      const armStatus = cargoBuild(moduleDir, 'darwin', 'arm64', arm64Out, 'aarch64-apple-darwin')
      if (armStatus !== 0) return armStatus
      const amdStatus = cargoBuild(moduleDir, 'darwin', 'amd64', amd64Out, 'x86_64-apple-darwin')
      if (amdStatus !== 0) return amdStatus

      const lipo = spawnSync('lipo', ['-create', '-output', built, arm64Out, amd64Out], {
        stdio: 'inherit',
        shell: false,
      })
      if (lipo.error) {
        if (/** @type {NodeJS.ErrnoException} */ (lipo.error).code === 'ENOENT') {
          console.error(`${BASE_NAME}: lipo is required to assemble a universal macOS binary`)
        } else {
          console.error(`${BASE_NAME}: running lipo failed: ${lipo.error.message}`)
        }
        return 1
      }
      if (lipo.status !== 0) {
        console.error(`${BASE_NAME}: lipo failed`)
        return lipo.status ?? 1
      }
    } else {
      const status = cargoBuild(moduleDir, targetOS, targetArch, built)
      if (status !== 0) return status
    }

    const targets =
      targetArch === 'universal'
        ? ['aarch64-apple-darwin', 'x86_64-apple-darwin']
        : [resolveRustTarget(targetOS, targetArch) ?? RUST_TARGET_MAP[`${targetOS}/${targetArch}`]]
    const notices = await bridgeNotices(moduleDir, version, targets)
    const target = path.join(path.resolve(destination), outputName)
    mkdirSync(path.dirname(target), { recursive: true })
    // Write to a sibling temp file and rename so an in-use binary is never overwritten in place.
    const fresh = `${target}.new`
    copyFileSync(built, fresh)
    chmodSync(fresh, 0o755)
    writeFileSync(`${target}.licenses.txt`, notices)
    renameSync(fresh, target)
    console.log(`${outputName} (${targetOS}/${targetArch}) -> ${target}`)
    return 0
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

process.exitCode = await main()
