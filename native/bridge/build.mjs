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

export const BASE_NAME = 'kettu-protocol-bridge'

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

export const RUST_TARGET_MAP = {
  'darwin/arm64': 'aarch64-apple-darwin',
  'darwin/amd64': 'x86_64-apple-darwin',
  'linux/arm64': 'aarch64-unknown-linux-gnu',
  'linux/amd64': 'x86_64-unknown-linux-gnu',
  'windows/arm64': 'aarch64-pc-windows-msvc',
  'windows/amd64': 'x86_64-pc-windows-msvc',
}

/**
 * @param {string} name
 * @returns {boolean}
 */
function isSafeOutputName(name) {
  if (!name || name.trim() !== name) return false
  if (/[\\/\0\r\n]/.test(name) || /^\.{1,2}$/.test(name) || name.includes('..')) return false
  if (name.endsWith('.licenses.txt') || name.endsWith('.meta.json')) return false
  return true
}

/**
 * @param {string[]} args
 * @param {{ platform?: string, arch?: string }} [host]
 */
export function parseArgs(args, host = { platform: process.platform, arch: process.arch }) {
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
  if (!destination || (nameArg !== null && !isSafeOutputName(nameArg))) return null

  const hostPlatform = host.platform ?? process.platform
  const hostArch = host.arch ?? process.arch
  const rawOS = osArg ?? hostPlatform
  const targetOS = /** @type {'darwin' | 'linux' | 'windows' | undefined} */ (
    OS_MAP[/** @type {keyof typeof OS_MAP} */ (rawOS)]
  )
  if (!targetOS) return null

  /** @type {'arm64' | 'amd64' | 'universal'} */
  let targetArch
  if (universal || archArg === 'universal') {
    if (targetOS !== 'darwin') return null
    if (universal && archArg && archArg !== 'universal') return null
    targetArch = 'universal'
  } else if (archArg) {
    const mapped = /** @type {'arm64' | 'amd64' | undefined} */ (
      ARCH_MAP[/** @type {keyof typeof ARCH_MAP} */ (archArg)]
    )
    if (!mapped) return null
    targetArch = mapped
  } else {
    const mapped = /** @type {'arm64' | 'amd64' | undefined} */ (
      ARCH_MAP[/** @type {keyof typeof ARCH_MAP} */ (hostArch)]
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
export function readVersion(moduleDir) {
  const { version } = JSON.parse(readFileSync(path.join(moduleDir, 'version.json'), 'utf8'))
  if (typeof version !== 'string' || !/^\d+\.\d+\.\d+$/.test(version)) {
    throw new Error(`${BASE_NAME}: version.json holds no X.Y.Z version`)
  }
  return version
}

/**
 * Reads `[package].version` from `Cargo.toml` so version drift fails before compiling.
 *
 * @param {string} moduleDir
 * @returns {string}
 */
export function readCargoVersion(moduleDir) {
  const text = readFileSync(path.join(moduleDir, 'Cargo.toml'), 'utf8')
  let inPackage = false
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.replace(/#.*$/, '').trim()
    if (!line) continue
    if (line.startsWith('[')) {
      inPackage = line === '[package]'
      continue
    }
    if (!inPackage) continue
    const match = /^version\s*=\s*"([^"]+)"$/.exec(line)
    if (match) {
      const version = match[1]
      if (!/^\d+\.\d+\.\d+$/.test(version)) {
        throw new Error(`${BASE_NAME}: Cargo.toml holds no X.Y.Z version`)
      }
      return version
    }
  }
  throw new Error(`${BASE_NAME}: Cargo.toml holds no [package] version`)
}

/**
 * @param {string} output
 * @returns {string | null}
 */
export function parseRustcHost(output) {
  const match = /^host:\s*(\S+)\s*$/m.exec(output)
  return match ? match[1] : null
}

/**
 * @param {string} moduleDir
 * @returns {string | null}
 */
function detectRustcHost(moduleDir) {
  const result = spawnSync('rustc', ['-vV'], {
    cwd: moduleDir,
    stdio: ['ignore', 'pipe', 'ignore'],
    encoding: 'utf8',
    shell: false,
    windowsHide: true,
  })
  if (result.error || result.status !== 0) return null
  return parseRustcHost(result.stdout ?? '')
}

/**
 * Checks that a Rust target triple matches the requested OS and architecture.
 *
 * @param {'darwin' | 'linux' | 'windows'} targetOS
 * @param {'arm64' | 'amd64'} targetArch
 * @param {string} triple
 * @returns {boolean}
 */
export function validateRustTarget(targetOS, targetArch, triple) {
  if (!triple || !/^[A-Za-z0-9_.-]+$/.test(triple)) return false
  if (targetArch === 'arm64' && !triple.startsWith('aarch64-')) return false
  if (targetArch === 'amd64' && !triple.startsWith('x86_64-')) return false
  if (targetOS === 'darwin' && !triple.includes('-apple-darwin')) return false
  if (targetOS === 'linux' && !triple.includes('-linux-')) return false
  if (targetOS === 'windows' && !triple.includes('-windows-')) return false
  return true
}

/**
 * Resolves the Cargo `--target` flag(s) and `cargo metadata --filter-platform` triple(s).
 * Passes an explicit target whenever the active rustc host or `CARGO_BUILD_TARGET` does not
 * match the requested platform/architecture (for example, x64 rustup on Windows arm64).
 *
 * @param {{
 *   targetOS: 'darwin' | 'linux' | 'windows'
 *   targetArch: 'arm64' | 'amd64' | 'universal'
 *   env?: Record<string, string | undefined>
 *   hostPlatform?: string
 *   hostArch?: string
 *   rustcHost?: string | null
 * }} options
 * @returns {{ cargoTargets: Array<string | null>, metadataTargets: string[], lipo: boolean }}
 */
export function resolveBuildPlan(options) {
  const {
    targetOS,
    targetArch,
    env = process.env,
    hostPlatform = process.platform,
    hostArch = process.arch,
    rustcHost = null,
  } = options
  const override = env.KETTU_BRIDGE_RUST_TARGET?.trim() || null

  if (targetArch === 'universal') {
    if (targetOS !== 'darwin') {
      throw new Error(`${BASE_NAME}: universal builds are only supported on darwin`)
    }
    if (override) {
      throw new Error(
        `${BASE_NAME}: KETTU_BRIDGE_RUST_TARGET (${override}) cannot be combined with universal darwin builds`,
      )
    }
    return {
      cargoTargets: ['aarch64-apple-darwin', 'x86_64-apple-darwin'],
      metadataTargets: ['aarch64-apple-darwin', 'x86_64-apple-darwin'],
      lipo: true,
    }
  }

  if (override) {
    if (!validateRustTarget(targetOS, targetArch, override)) {
      throw new Error(
        `${BASE_NAME}: KETTU_BRIDGE_RUST_TARGET (${override}) does not match ${targetOS}/${targetArch}`,
      )
    }
    return { cargoTargets: [override], metadataTargets: [override], lipo: false }
  }

  const cargoBuildTarget = env.CARGO_BUILD_TARGET?.trim() || null
  const key = /** @type {keyof typeof RUST_TARGET_MAP} */ (`${targetOS}/${targetArch}`)
  const mapped = RUST_TARGET_MAP[key]
  if (!mapped) {
    throw new Error(`${BASE_NAME}: unsupported target ${targetOS}/${targetArch}`)
  }

  if (rustcHost) {
    if (validateRustTarget(targetOS, targetArch, rustcHost)) {
      const explicit = cargoBuildTarget && cargoBuildTarget !== rustcHost ? rustcHost : null
      return { cargoTargets: [explicit], metadataTargets: [rustcHost], lipo: false }
    }
    return { cargoTargets: [mapped], metadataTargets: [mapped], lipo: false }
  }

  const hostOS = OS_MAP[/** @type {keyof typeof OS_MAP} */ (hostPlatform)]
  const hostArchMapped = ARCH_MAP[/** @type {keyof typeof ARCH_MAP} */ (hostArch)]
  if (
    targetOS === hostOS &&
    targetArch === hostArchMapped &&
    (!cargoBuildTarget || cargoBuildTarget === mapped)
  ) {
    return { cargoTargets: [null], metadataTargets: [mapped], lipo: false }
  }
  return { cargoTargets: [mapped], metadataTargets: [mapped], lipo: false }
}

/**
 * @param {'darwin' | 'linux' | 'windows'} targetOS
 * @param {'arm64' | 'amd64'} targetArch
 * @param {{
 *   env?: Record<string, string | undefined>
 *   hostPlatform?: string
 *   hostArch?: string
 *   rustcHost?: string | null
 * }} [options]
 * @returns {string | null}
 */
export function resolveRustTarget(targetOS, targetArch, options = {}) {
  return resolveBuildPlan({ targetOS, targetArch, ...options }).cargoTargets[0] ?? null
}

/**
 * @param {string} stdout
 * @returns {string | null}
 */
export function parseCargoExecutable(stdout) {
  let executable = null
  for (const line of stdout.split(/\r?\n/)) {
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
      (!Array.isArray(event.target?.kind) || event.target.kind.includes('bin')) &&
      typeof event.executable === 'string' &&
      event.executable.length > 0
    ) {
      executable = event.executable
    }
  }
  return executable
}

/**
 * @param {string} moduleDir
 * @param {'darwin' | 'linux' | 'windows'} targetOS
 * @param {'arm64' | 'amd64'} targetArch
 * @param {string} outFile
 * @param {string | null} rustTarget
 */
function cargoBuild(moduleDir, targetOS, targetArch, outFile, rustTarget) {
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

  const executable = parseCargoExecutable(result.stdout ?? '')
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

/**
 * Atomically publishes the built executable (mode 0755 on Unix) and its license notices (0644),
 * removing staging files on failure so release globs never pick up partial artifacts.
 *
 * @param {{
 *   builtPath: string
 *   destination: string
 *   outputName: string
 *   notices: string
 * }} options
 * @returns {string}
 */
export function writeOutputsAtomically({ builtPath, destination, outputName, notices }) {
  const target = path.join(path.resolve(destination), outputName)
  mkdirSync(path.dirname(target), { recursive: true })
  const suffix = `.${process.pid}.new`
  const freshBin = `${target}${suffix}`
  const noticesTarget = `${target}.licenses.txt`
  const freshNotices = `${noticesTarget}${suffix}`
  try {
    copyFileSync(builtPath, freshBin)
    chmodSync(freshBin, 0o755)
    writeFileSync(freshNotices, notices, { encoding: 'utf8', mode: 0o644 })
    chmodSync(freshNotices, 0o644)
    renameSync(freshNotices, noticesTarget)
    renameSync(freshBin, target)
    return target
  } catch (error) {
    rmSync(freshBin, { force: true })
    rmSync(freshNotices, { force: true })
    throw error
  }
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
  const cargoVersion = readCargoVersion(moduleDir)
  if (cargoVersion !== version) {
    console.error(
      `${BASE_NAME}: version.json (${version}) does not match Cargo.toml (${cargoVersion})`,
    )
    return 1
  }

  let plan
  try {
    plan = resolveBuildPlan({
      targetOS,
      targetArch,
      rustcHost: detectRustcHost(moduleDir),
    })
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error))
    return 1
  }

  const work = mkdtempSync(path.join(tmpdir(), `${BASE_NAME}-`))
  try {
    const built = path.join(work, outputName)
    if (plan.lipo) {
      const arm64Out = path.join(work, `${BASE_NAME}-arm64`)
      const amd64Out = path.join(work, `${BASE_NAME}-amd64`)
      const armStatus = cargoBuild(moduleDir, 'darwin', 'arm64', arm64Out, plan.cargoTargets[0])
      if (armStatus !== 0) return armStatus
      const amdStatus = cargoBuild(moduleDir, 'darwin', 'amd64', amd64Out, plan.cargoTargets[1])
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
      const status = cargoBuild(moduleDir, targetOS, targetArch, built, plan.cargoTargets[0])
      if (status !== 0) return status
    }

    const notices = await bridgeNotices(moduleDir, version, plan.metadataTargets)
    const target = writeOutputsAtomically({
      builtPath: built,
      destination,
      outputName,
      notices,
    })
    console.log(`${outputName} (${targetOS}/${targetArch}) -> ${target}`)
    return 0
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

const isMain =
  import.meta.main ??
  (Boolean(process.argv[1]) && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url))
if (isMain) {
  process.exitCode = await main()
}
