// @ts-check
// Build the daemon's Rust kernel against AlmaLinux 8 and load it with the pinned Node release.
// This keeps install.sh's glibc 2.28 baseline on both Linux architectures.
//
//   node tools/daemon/build-kernel-linux.mjs [--arch x64|arm64] [--image almalinux:8]
//     [--node <folder>] [--node-out <folder>] [--out <kettu-host.node>]

import { execFile, spawn } from 'node:child_process'
import { existsSync } from 'node:fs'
import { copyFile, cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs, promisify } from 'node:util'
import { downloadNode } from './package.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const run = promisify(execFile)

export const DEFAULT_IMAGE = 'almalinux:8'
export const MAX_GLIBC_VERSION = /** @type {const} */ ([2, 28])
export const MAX_GLIBCXX_VERSION = /** @type {const} */ ([3, 4, 25])

/**
 * Maps a Node.js CPU architecture to Docker's `--platform` string for Linux.
 *
 * @param {string} arch
 * @returns {string}
 */
export function dockerPlatformForArch(arch) {
  if (arch === 'x64') return 'linux/amd64'
  if (arch === 'arm64') return 'linux/arm64'
  throw new Error(`Unsupported Linux architecture for the Rust kernel: ${arch}`)
}

/**
 * Compares two dot-separated numeric version tuples.
 *
 * @param {readonly number[]} a
 * @param {readonly number[]} b
 * @returns {number}
 */
export function compareVersionTuples(a, b) {
  const len = Math.max(a.length, b.length)
  for (let i = 0; i < len; i++) {
    const diff = (a[i] ?? 0) - (b[i] ?? 0)
    if (diff !== 0) return diff
  }
  return 0
}

/**
 * Extracts unique `GLIBC_*` and `GLIBCXX_*` symbol version strings from `readelf --version-info`.
 *
 * @param {string} readelfOutput
 * @returns {{ glibc: string[]; glibcxx: string[] }}
 */
export function parseElfSymbolVersions(readelfOutput) {
  /** @type {Set<string>} */
  const glibc = new Set()
  /** @type {Set<string>} */
  const glibcxx = new Set()
  const re = /\b(GLIBC|GLIBCXX)_(\d+(?:\.\d+)+)\b/g
  let match
  while ((match = re.exec(readelfOutput)) !== null) {
    const family = match[1]
    const version = match[2]
    if (!version) continue
    if (family === 'GLIBC') glibc.add(version)
    else if (family === 'GLIBCXX') glibcxx.add(version)
  }
  const sortVersions = (/** @type {Set<string>} */ values) =>
    [...values].sort((a, b) =>
      compareVersionTuples(a.split('.').map(Number), b.split('.').map(Number)),
    )
  return { glibc: sortVersions(glibc), glibcxx: sortVersions(glibcxx) }
}

/**
 * Verifies that every `GLIBC_*` and `GLIBCXX_*` version referenced by the ELF addon stays within
 * the daemon's minimum Linux ABI ceiling (`GLIBC_2.28`, `GLIBCXX_3.4.25`).
 *
 * @param {string} readelfOutput
 * @param {{ maxGlibc?: readonly number[]; maxGlibcxx?: readonly number[] }} [limits]
 * @returns {{ maxGlibc: string; maxGlibcxx: string | null }}
 */
export function verifyElfSymbolVersions(readelfOutput, limits = {}) {
  const maxGlibcLimit = limits.maxGlibc ?? MAX_GLIBC_VERSION
  const maxGlibcxxLimit = limits.maxGlibcxx ?? MAX_GLIBCXX_VERSION
  const { glibc, glibcxx } = parseElfSymbolVersions(readelfOutput)
  if (glibc.length === 0) {
    throw new Error(
      'Could not find any GLIBC symbol versions in readelf output for kettu-host.node',
    )
  }
  const badGlibc = glibc.filter(
    (version) => compareVersionTuples(version.split('.').map(Number), maxGlibcLimit) > 0,
  )
  const badGlibcxx = glibcxx.filter(
    (version) => compareVersionTuples(version.split('.').map(Number), maxGlibcxxLimit) > 0,
  )
  if (badGlibc.length > 0 || badGlibcxx.length > 0) {
    const problems = [
      ...badGlibc.map((v) => `GLIBC_${v} (max GLIBC_${maxGlibcLimit.join('.')})`),
      ...badGlibcxx.map((v) => `GLIBCXX_${v} (max GLIBCXX_${maxGlibcxxLimit.join('.')})`),
    ]
    throw new Error(
      `kettu-host.node requires incompatible Linux symbol versions: ${problems.join(', ')}`,
    )
  }
  return {
    maxGlibc: glibc[glibc.length - 1] ?? '',
    maxGlibcxx: glibcxx.length > 0 ? (glibcxx[glibcxx.length - 1] ?? null) : null,
  }
}

/**
 * Runs a subprocess with inherited stdio and rejects on non-zero exit.
 *
 * @param {string} file
 * @param {string[]} args
 * @returns {Promise<void>}
 */
function runInherit(file, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(file, args, { stdio: 'inherit' })
    child.once('error', reject)
    child.once('exit', (code, signal) => {
      if (code === 0) resolve()
      else reject(new Error(`${file} exited with ${signal ? `signal ${signal}` : `code ${code}`}`))
    })
  })
}

/**
 * Build with the crate's pinned toolchain and vendored dependencies. The container
 * never needs the checkout, the runner's Cargo home or any registry credentials.
 *
 * @param {{
 *   root?: string,
 *   arch?: string,
 *   image?: string,
 *   node?: string | null,
 *   nodeOut?: string | null,
 *   out?: string | null,
 * }} [options]
 */
export async function buildLinuxKernel({
  root = ROOT,
  arch = process.arch,
  image = DEFAULT_IMAGE,
  node = null,
  nodeOut = null,
  out = null,
} = {}) {
  const dockerPlatform = dockerPlatformForArch(arch)
  if (process.platform !== 'linux' || arch !== process.arch) {
    throw new Error('Build the daemon kernel on a Linux runner of the target architecture')
  }
  const crate = path.join(root, 'native', 'host-kernel')
  const { stdout } = await run('rustc', ['--print', 'sysroot'], { cwd: crate })
  const targetPath = out ?? path.join(root, 'out', 'daemon', 'kettu-host.node')

  const stage = await mkdtemp(path.join(os.tmpdir(), 'kettu-kernel-linux-'))
  try {
    let nodeDir = node
    if (!nodeDir) {
      const nodeParent = nodeOut ? path.dirname(path.resolve(nodeOut)) : stage
      await mkdir(nodeParent, { recursive: true })
      const downloaded = await downloadNode('linux', arch, stage)
      if (nodeOut) {
        const resolvedOut = path.resolve(nodeOut)
        await cp(downloaded, resolvedOut, { recursive: true, force: false, errorOnExist: true })
        nodeDir = resolvedOut
      } else {
        nodeDir = downloaded
      }
    }
    if (!existsSync(path.join(nodeDir, 'bin', 'node'))) {
      throw new Error(`Node.js binary is missing in ${nodeDir}`)
    }
    const srcStage = path.join(stage, 'src')
    const outStage = path.join(stage, 'out')
    await mkdir(path.join(srcStage, '.cargo'), { recursive: true })
    await mkdir(outStage, { recursive: true })
    for (const file of [
      'Cargo.toml',
      'Cargo.lock',
      'rust-toolchain.toml',
      'build.rs',
      'build.mjs',
      'LICENSE-Pinara',
      'src',
    ]) {
      await cp(path.join(crate, file), path.join(srcStage, file), { recursive: true })
    }
    const vendor = await run('cargo', ['vendor', '--locked', 'vendor'], { cwd: srcStage })
    await writeFile(path.join(srcStage, '.cargo', 'config.toml'), vendor.stdout)

    const containerScript = [
      'set -euo pipefail',
      'dnf install -y --setopt=install_weak_deps=False gcc gcc-c++ make binutils',
      'export PATH="/rust/bin:/node/bin:$PATH" CARGO_TARGET_DIR=/tmp/target CARGO_NET_OFFLINE=true',
      'cd /src',
      `node --input-type=module -e "import { buildHostKernel } from './build.mjs'; await buildHostKernel('/out')"`,
      'readelf --version-info --wide /out/kettu-host.node > /out/version-info.txt',
      `node -e "const kernel = require('/out/kettu-host.node'); for (const name of ['spawnPty', 'NativeSqliteDatabase', 'openWatch', 'spawnSsh']) if (typeof kernel[name] !== 'function') throw new Error(name + ' missing')"`,
      'chown "$HOST_UID:$HOST_GID" /out/*',
    ].join('\n')

    const uid = typeof process.getuid === 'function' ? String(process.getuid()) : ''
    const gid = typeof process.getgid === 'function' ? String(process.getgid()) : ''
    const dockerArgs = [
      'run',
      '--rm',
      '--platform',
      dockerPlatform,
      '-v',
      `${srcStage}:/src:ro`,
      '-v',
      `${stdout.trim()}:/rust:ro`,
      '-v',
      `${path.resolve(nodeDir)}:/node:ro`,
      '-v',
      `${outStage}:/out`,
      ...(uid && gid ? ['-e', `HOST_UID=${uid}`, '-e', `HOST_GID=${gid}`] : []),
      image,
      'bash',
      '-euo',
      'pipefail',
      '-c',
      containerScript,
    ]
    await runInherit('docker', dockerArgs)

    const versionInfo = await readFile(path.join(outStage, 'version-info.txt'), 'utf8')
    const verified = verifyElfSymbolVersions(versionInfo)
    await mkdir(path.dirname(targetPath), { recursive: true })
    await copyFile(path.join(outStage, 'kettu-host.node'), targetPath)
    return { targetPath, nodeDir, ...verified }
  } finally {
    await rm(stage, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { values } = parseArgs({
    options: {
      arch: { type: 'string' },
      image: { type: 'string' },
      node: { type: 'string' },
      'node-out': { type: 'string' },
      out: { type: 'string' },
    },
  })
  const result = await buildLinuxKernel({
    arch: values.arch ?? process.arch,
    image: values.image ?? DEFAULT_IMAGE,
    node: values.node ? path.resolve(values.node) : null,
    nodeOut: values['node-out'] ? path.resolve(values['node-out']) : null,
    out: values.out ? path.resolve(values.out) : null,
  })
  console.log(
    `Built Linux kettu-host.node at ${result.targetPath} (max GLIBC_${result.maxGlibc}${result.maxGlibcxx ? `, max GLIBCXX_${result.maxGlibcxx}` : ''})`,
  )
}
