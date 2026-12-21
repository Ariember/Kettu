// @ts-check
// Copies installed device runtime npm programs (`agent-device`, plus `@expo/serve-sim` on macOS
// Apple Silicon) and verified current-platform helpers from `out/helpers` into a standalone GPUI
// runtime directory. Never downloads components, never mutates dependencies, and degrades with
// explicit warnings when optional helpers or optional macOS simulator streaming are absent.
import { createHash } from 'node:crypto'
import {
  closeSync,
  existsSync,
  openSync,
  readFileSync,
  readSync,
  realpathSync,
  statSync,
} from 'node:fs'
import { chmod, copyFile, mkdir, readdir } from 'node:fs/promises'
import { createRequire } from 'node:module'
import path from 'node:path'
import process from 'node:process'

const PACKAGE_NAME_RE = /^(?:@[a-z0-9][a-z0-9._-]*\/)?[a-z0-9][a-z0-9._-]*$/i
const DEBUG_ARTIFACT_RE = /\.(?:pdb|lib|exp|obj|map)$/i
const SCRCPY_VERSION_RE =
  /^const\s+SCRCPY_VERSION\s*=\s*(['"])([0-9]+\.[0-9]+(?:\.[0-9]+)?(?:-[0-9A-Za-z.-]+)?)\1\s*$/m
const SCRCPY_SHA256_RE = /^const\s+SCRCPY_SHA256\s*=\s*(['"])([0-9a-f]{64})\1\s*$/m
const MAX_SCRCPY_BYTES = 16 * 1024 * 1024

// 64-bit Mach-O little-endian header magic and Darwin CPU types for native iOS helpers.
const MH_MAGIC_64_LE = 0xfeedfacf
const FAT_MAGIC_BE = 0xcafebabe
const FAT_MAGIC_64_BE = 0xcafebabf
const CPU_TYPE_X86_64 = 0x01000007
const CPU_TYPE_ARM64 = 0x0100000c

const DEFAULT_HELPERS_SCRIPT = path.resolve(
  import.meta.dirname,
  '../../../tools/install/device-helpers.mjs',
)

/** @param {string} value */
function normalizeForCompare(value) {
  return process.platform === 'win32' ? value.toLowerCase() : value
}

/**
 * Checks whether `candidateReal` stays strictly inside (or equal to) `parentReal`.
 *
 * @param {string} parentReal
 * @param {string} candidateReal
 * @returns {boolean}
 */
function isInside(parentReal, candidateReal) {
  const rel = path.relative(normalizeForCompare(parentReal), normalizeForCompare(candidateReal))
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel))
}

/**
 * @param {string} parentReal
 * @param {string} candidateReal
 * @param {string} label
 */
function assertInside(parentReal, candidateReal, label) {
  if (!isInside(parentReal, candidateReal)) {
    throw new Error(`Path escapes allowed boundary for ${label}`)
  }
}

/** @param {string} value @param {string} label */
function assertAbsolutePath(value, label) {
  if (typeof value !== 'string' || !path.isAbsolute(value) || value.includes('\0')) {
    throw new Error(`${label} must be an absolute path`)
  }
}

/** @param {string} name */
function assertPackageName(name) {
  if (
    typeof name !== 'string' ||
    name.includes('\0') ||
    name.includes('\\') ||
    name.includes('..') ||
    !PACKAGE_NAME_RE.test(name)
  ) {
    throw new Error(`Invalid package name: ${String(name)}`)
  }
}

/**
 * @param {string} dir
 * @returns {{ name?: unknown, version?: unknown, dependencies?: Record<string, string> }}
 */
function readManifest(dir) {
  const manifestPath = path.join(dir, 'package.json')
  const realManifest = realpathSync(manifestPath)
  assertInside(dir, realManifest, `${dir}/package.json`)
  return JSON.parse(readFileSync(realManifest, 'utf8'))
}

/**
 * Resolves an installed package starting from `fromDir` strictly within `realRoot`.
 * Search paths outside `realRoot` are ignored; symlinks inside `realRoot` that escape fail closed.
 *
 * @param {string} name
 * @param {string} fromDir
 * @param {string} realRoot
 * @returns {{ dir: string, manifest: ReturnType<typeof readManifest> } | null}
 */
function locateInstalledPackage(name, fromDir, realRoot) {
  assertPackageName(name)
  const req = createRequire(path.join(fromDir, 'package.json'))
  const searchDirs = req.resolve.paths(name) ?? []
  const parts = name.split('/')

  for (const searchDir of searchDirs) {
    const resolvedSearch = path.resolve(searchDir)
    if (!isInside(realRoot, resolvedSearch)) continue

    const candidateDir = path.resolve(resolvedSearch, ...parts)
    if (!isInside(realRoot, candidateDir)) {
      throw new Error(`Package path escapes checkout root for ${name}`)
    }
    const manifestCandidate = path.join(candidateDir, 'package.json')
    if (!existsSync(manifestCandidate)) continue

    const realDir = realpathSync(candidateDir)
    assertInside(realRoot, realDir, name)
    if (!statSync(realDir).isDirectory()) continue

    const manifest = readManifest(realDir)
    if (manifest.name !== name) {
      throw new Error(`Package manifest name mismatch for ${name}`)
    }
    return { dir: realDir, manifest }
  }
  return null
}

/**
 * Checks whether a relative file exists as a regular file strictly inside `pkgDir`.
 *
 * @param {string} pkgDir
 * @param {string} relPath
 * @returns {boolean}
 */
function hasPackageFile(pkgDir, relPath) {
  const target = path.resolve(pkgDir, relPath)
  assertInside(pkgDir, target, relPath)
  if (!existsSync(target)) return false
  const realTarget = realpathSync(target)
  assertInside(pkgDir, realTarget, relPath)
  return statSync(realTarget).isFile()
}

/**
 * Verifies the runnable entry points required by `src/device-host`.
 *
 * @param {string} name
 * @param {string} pkgDir
 * @returns {boolean}
 */
function hasProgramEntry(name, pkgDir) {
  if (name === 'agent-device') {
    return (
      hasPackageFile(pkgDir, 'bin/agent-device.mjs') &&
      (hasPackageFile(pkgDir, 'dist/src/internal/bin.js') ||
        hasPackageFile(pkgDir, 'dist/src/bin.js'))
    )
  }
  if (name === '@expo/serve-sim') {
    return hasPackageFile(pkgDir, 'dist/serve-sim.js')
  }
  return true
}

/**
 * Returns the device runtime npm packages for `(platform, arch)`.
 * `@expo/serve-sim` is optional and applies only on macOS Apple Silicon.
 *
 * @param {NodeJS.Platform} [platform]
 * @param {string} [arch]
 * @returns {{ required: string[], optional: string[] }}
 */
export function platformDevicePackages(platform = process.platform, arch = process.arch) {
  return {
    required: ['agent-device'],
    optional: platform === 'darwin' && arch === 'arm64' ? ['@expo/serve-sim'] : [],
  }
}

/**
 * Returns the allowlisted optional helper filenames for `platform`.
 *
 * @param {NodeJS.Platform} [platform]
 * @returns {Array<'scrcpy-server' | 'kettu-ios-device' | 'kettu-ios-usb-capture'>}
 */
export function platformDeviceHelpers(platform = process.platform) {
  if (platform === 'darwin') {
    return ['scrcpy-server', 'kettu-ios-device', 'kettu-ios-usb-capture']
  }
  if (platform === 'win32' || platform === 'linux') {
    return ['scrcpy-server']
  }
  return []
}

/**
 * Parses the pinned `scrcpy-server` version and SHA-256 directly from
 * `tools/install/device-helpers.mjs` without executing or importing it.
 *
 * @param {string} root
 * @returns {{ version: string, sha256: string }}
 */
export function readPinnedScrcpy(root) {
  assertAbsolutePath(root, 'root')
  const realRoot = realpathSync(root)
  if (!statSync(realRoot).isDirectory()) {
    throw new Error('root must be an existing directory')
  }

  const rootScript = path.join(realRoot, 'tools', 'install', 'device-helpers.mjs')
  let scriptPath = DEFAULT_HELPERS_SCRIPT
  if (existsSync(rootScript)) {
    const realScript = realpathSync(rootScript)
    assertInside(realRoot, realScript, 'tools/install/device-helpers.mjs')
    scriptPath = realScript
  }

  const text = readFileSync(scriptPath, 'utf8')
  const version = SCRCPY_VERSION_RE.exec(text)?.[2] ?? null
  const sha256 = SCRCPY_SHA256_RE.exec(text)?.[2] ?? null
  if (!version || !sha256) {
    throw new Error('Could not read pinned scrcpy-server version/SHA-256 from device-helpers.mjs')
  }
  return { version, sha256 }
}

/**
 * @typedef {{
 *   name: string,
 *   dir: string,
 *   version: string,
 *   kind: 'program' | 'dependency',
 * }} ResolvedDevicePackage
 *
 * @typedef {{
 *   available: boolean,
 *   reason: null | 'missing_package' | 'missing_dependency' | 'missing_entry',
 *   warnings: string[],
 *   packages: ResolvedDevicePackage[],
 *   noticePackages: string[],
 * }} DevicePackagesResolution
 */

/**
 * Collects one root program and its transitive `dependencies` atomically.
 *
 * @param {string} rootName
 * @param {string} realRoot
 * @param {Set<string>} globalSeen
 * @returns {{
 *   ok: true,
 *   entries: ResolvedDevicePackage[],
 * } | {
 *   ok: false,
 *   reason: 'missing_package' | 'missing_dependency' | 'missing_entry',
 *   missingName: string,
 * }}
 */
function resolveProgramGraph(rootName, realRoot, globalSeen) {
  const foundRoot = locateInstalledPackage(rootName, realRoot, realRoot)
  if (!foundRoot) return { ok: false, reason: 'missing_package', missingName: rootName }
  if (!hasProgramEntry(rootName, foundRoot.dir)) {
    return { ok: false, reason: 'missing_entry', missingName: rootName }
  }

  /** @type {ResolvedDevicePackage[]} */
  const entries = []
  const localSeen = new Set(globalSeen)

  if (!localSeen.has(rootName)) {
    localSeen.add(rootName)
    entries.push({
      name: rootName,
      dir: foundRoot.dir,
      version: typeof foundRoot.manifest.version === 'string' ? foundRoot.manifest.version : '',
      kind: 'program',
    })
  }

  /**
   * @param {string} fromDir
   * @param {Record<string, string> | undefined} deps
   * @returns {string | null}
   */
  const walkDeps = (fromDir, deps) => {
    for (const depName of Object.keys(deps ?? {})) {
      if (localSeen.has(depName)) continue
      const dep = locateInstalledPackage(depName, fromDir, realRoot)
      if (!dep) return depName
      localSeen.add(depName)
      entries.push({
        name: depName,
        dir: dep.dir,
        version: typeof dep.manifest.version === 'string' ? dep.manifest.version : '',
        kind: 'dependency',
      })
      const missingNested = walkDeps(dep.dir, dep.manifest.dependencies)
      if (missingNested) return missingNested
    }
    return null
  }

  const missingDep = walkDeps(foundRoot.dir, foundRoot.manifest.dependencies)
  if (missingDep) return { ok: false, reason: 'missing_dependency', missingName: missingDep }
  return { ok: true, entries }
}

/**
 * Inspects `root` for `agent-device` (required) and, on macOS Apple Silicon, `@expo/serve-sim`
 * (optional) along with their runtime `dependencies`.
 *
 * @param {{
 *   root: string,
 *   platform?: NodeJS.Platform,
 *   arch?: string,
 * }} options
 * @returns {DevicePackagesResolution}
 */
export function resolveDevicePackages({ root, platform = process.platform, arch = process.arch }) {
  assertAbsolutePath(root, 'root')
  const realRoot = realpathSync(root)
  if (!statSync(realRoot).isDirectory()) {
    throw new Error('root must be an existing directory')
  }

  const { required, optional } = platformDevicePackages(platform, arch)
  /** @type {ResolvedDevicePackage[]} */
  const packages = []
  /** @type {string[]} */
  const noticePackages = []
  /** @type {string[]} */
  const warnings = []
  const seen = new Set()

  for (const name of required) {
    const res = resolveProgramGraph(name, realRoot, seen)
    if (!res.ok) {
      const detail =
        res.reason === 'missing_entry'
          ? `${name} is missing its built runtime entrypoint`
          : res.reason === 'missing_dependency'
            ? `required dependency ${res.missingName} for ${name} is not installed`
            : `${name} is not installed`
      return {
        available: false,
        reason: res.reason,
        warnings: [`Device runtime package unavailable: ${detail}.`],
        packages: [],
        noticePackages: [],
      }
    }
    for (const pkg of res.entries) {
      seen.add(pkg.name)
      packages.push(pkg)
    }
    noticePackages.push(name)
  }

  for (const name of optional) {
    const res = resolveProgramGraph(name, realRoot, seen)
    if (!res.ok) {
      const detail =
        res.reason === 'missing_entry'
          ? `${name} is missing dist/serve-sim.js`
          : res.reason === 'missing_dependency'
            ? `dependency ${res.missingName} for ${name} is not installed`
            : `${name} is not installed`
      warnings.push(
        `Optional device runtime ${name} skipped for ${platform}-${arch} (${detail}); ` +
          'iOS Simulator streaming will be unavailable in this standalone package.',
      )
      continue
    }
    for (const pkg of res.entries) {
      seen.add(pkg.name)
      packages.push(pkg)
    }
    noticePackages.push(name)
  }

  return { available: true, reason: null, warnings, packages, noticePackages }
}

/**
 * Checks whether `filePath` is a plausible macOS Mach-O executable matching `arch`.
 *
 * @param {string} filePath
 * @param {string} arch
 * @returns {boolean}
 */
function isValidDarwinBinary(filePath, arch) {
  const expectedCpu = arch === 'arm64' ? CPU_TYPE_ARM64 : arch === 'x64' ? CPU_TYPE_X86_64 : null
  if (expectedCpu === null) return false

  const header = Buffer.alloc(16)
  const fd = openSync(filePath, 'r')
  let bytesRead
  try {
    bytesRead = readSync(fd, header, 0, header.length, 0)
  } finally {
    closeSync(fd)
  }
  if (bytesRead < 8) return false

  const magicLE = header.readUInt32LE(0)
  if (magicLE === MH_MAGIC_64_LE) {
    return header.readUInt32LE(4) === expectedCpu
  }
  const magicBE = header.readUInt32BE(0)
  if (magicBE === FAT_MAGIC_BE || magicBE === FAT_MAGIC_64_BE) {
    const sliceCount = header.readUInt32BE(4)
    return sliceCount >= 1 && sliceCount <= 16
  }
  return false
}

/**
 * @typedef {{
 *   name: 'scrcpy-server' | 'kettu-ios-device' | 'kettu-ios-usb-capture',
 *   path: string,
 *   kind: 'scrcpy' | 'ios-helper',
 *   version: string | null,
 *   sha256: string | null,
 * }} ResolvedDeviceHelper
 *
 * @typedef {{
 *   name: 'scrcpy-server' | 'kettu-ios-device' | 'kettu-ios-usb-capture',
 *   reason: 'missing' | 'not_file' | 'invalid_hash' | 'invalid_binary',
 *   warning: string,
 * }} SkippedDeviceHelper
 *
 * @typedef {{
 *   helpersDir: string,
 *   scrcpy: { version: string, sha256: string },
 *   verified: ResolvedDeviceHelper[],
 *   skipped: SkippedDeviceHelper[],
 *   warnings: string[],
 * }} DeviceHelpersResolution
 */

/**
 * Verifies pre-built optional device helpers under `helpersDir` (default `<root>/out/helpers`)
 * for `(platform, arch)` without downloading or building anything.
 *
 * @param {{
 *   root: string,
 *   helpersDir?: string,
 *   platform?: NodeJS.Platform,
 *   arch?: string,
 * }} options
 * @returns {DeviceHelpersResolution}
 */
export function resolveDeviceHelpers({
  root,
  helpersDir,
  platform = process.platform,
  arch = process.arch,
}) {
  assertAbsolutePath(root, 'root')
  const realRoot = realpathSync(root)
  if (!statSync(realRoot).isDirectory()) {
    throw new Error('root must be an existing directory')
  }

  const scrcpy = readPinnedScrcpy(realRoot)
  const targetDir = helpersDir ? path.resolve(helpersDir) : path.join(realRoot, 'out', 'helpers')
  if (helpersDir !== undefined) assertAbsolutePath(helpersDir, 'helpersDir')

  const allowed = platformDeviceHelpers(platform)
  /** @type {ResolvedDeviceHelper[]} */
  const verified = []
  /** @type {SkippedDeviceHelper[]} */
  const skipped = []
  /** @type {string[]} */
  const warnings = []

  if (allowed.length === 0) {
    return { helpersDir: targetDir, scrcpy, verified, skipped, warnings }
  }

  if (!existsSync(targetDir)) {
    for (const name of allowed) {
      const warning =
        `Optional device helper ${name} is not present in out/helpers; ` +
        'not packaged (run pnpm fetch:device-helpers to prepare optional device helpers).'
      skipped.push({ name, reason: 'missing', warning })
      warnings.push(warning)
    }
    return { helpersDir: targetDir, scrcpy, verified, skipped, warnings }
  }

  const realHelpersDir = realpathSync(targetDir)
  if (!statSync(realHelpersDir).isDirectory()) {
    throw new Error('helpersDir must be a directory')
  }

  for (const name of allowed) {
    const candidate = path.join(realHelpersDir, name)
    if (!existsSync(candidate)) {
      const warning =
        `Optional device helper ${name} is not present in out/helpers; ` +
        'not packaged (run pnpm fetch:device-helpers to prepare optional device helpers).'
      skipped.push({ name, reason: 'missing', warning })
      warnings.push(warning)
      continue
    }

    const realFile = realpathSync(candidate)
    assertInside(realHelpersDir, realFile, name)
    const stat = statSync(realFile)
    if (!stat.isFile() || stat.size === 0) {
      const warning = `Optional device helper ${name} is not a non-empty regular file; skipped.`
      skipped.push({ name, reason: 'not_file', warning })
      warnings.push(warning)
      continue
    }

    if (name === 'scrcpy-server') {
      if (stat.size > MAX_SCRCPY_BYTES) {
        const warning =
          `Optional device helper scrcpy-server exceeds expected size (${stat.size} bytes) ` +
          `and failed pinned SHA-256 verification for v${scrcpy.version}; skipped.`
        skipped.push({ name, reason: 'invalid_hash', warning })
        warnings.push(warning)
        continue
      }
      const actualSha256 = createHash('sha256').update(readFileSync(realFile)).digest('hex')
      if (actualSha256 !== scrcpy.sha256) {
        const warning =
          `Optional device helper scrcpy-server failed pinned SHA-256 verification ` +
          `(expected v${scrcpy.version}); skipped.`
        skipped.push({ name, reason: 'invalid_hash', warning })
        warnings.push(warning)
        continue
      }
      verified.push({
        name,
        path: realFile,
        kind: 'scrcpy',
        version: scrcpy.version,
        sha256: actualSha256,
      })
      continue
    }

    // macOS own helpers (`kettu-ios-device`, `kettu-ios-usb-capture`).
    const executableOk = process.platform === 'win32' || (stat.mode & 0o111) !== 0
    if (!executableOk || !isValidDarwinBinary(realFile, arch)) {
      const warning = `Optional macOS device helper ${name} is not a valid ${arch} Mach-O executable; skipped.`
      skipped.push({ name, reason: 'invalid_binary', warning })
      warnings.push(warning)
      continue
    }
    verified.push({
      name,
      path: realFile,
      kind: 'ios-helper',
      version: null,
      sha256: null,
    })
  }

  return { helpersDir: realHelpersDir, scrcpy, verified, skipped, warnings }
}

/**
 * Returns third-party `Notice` entries for verified optional device helpers actually shipped.
 * Only `scrcpy-server` is third-party (Apache-2.0); macOS helpers are Kettu's own sources.
 *
 * @param {{
 *   root: string,
 *   helpersDir?: string,
 *   platform?: NodeJS.Platform,
 *   arch?: string,
 * }} options
 * @returns {Array<{
 *   name: string,
 *   version: string,
 *   license: string | null,
 *   files: Array<{ name: string, text: string }>,
 *   lines: string[],
 * }>}
 */
export function deviceHelperNotices(options) {
  const resolved = resolveDeviceHelpers(options)
  const scrcpy = resolved.verified.find((entry) => entry.name === 'scrcpy-server')
  if (!scrcpy) return []
  return [
    {
      name: 'scrcpy-server',
      version: scrcpy.version ?? resolved.scrcpy.version,
      license: 'Apache-2.0',
      files: [],
      lines: [
        'Genymobile scrcpy server (https://github.com/Genymobile/scrcpy)',
        'Licensed under the Apache License, Version 2.0.',
      ],
    },
  ]
}

/**
 * @param {string} srcFile
 * @param {string} destFile
 * @param {string} allowedSrcRoot
 * @param {string} allowedDestRoot
 */
async function copyFileSafe(srcFile, destFile, allowedSrcRoot, allowedDestRoot) {
  const realSrc = realpathSync(srcFile)
  assertInside(allowedSrcRoot, realSrc, srcFile)
  const stat = statSync(realSrc)
  if (!stat.isFile()) {
    throw new Error(`Expected regular file: ${srcFile}`)
  }
  const resolvedDest = path.resolve(destFile)
  assertInside(allowedDestRoot, resolvedDest, destFile)
  await mkdir(path.dirname(resolvedDest), { recursive: true })
  await copyFile(realSrc, resolvedDest)
  if (process.platform !== 'win32' && (stat.mode & 0o111) !== 0) {
    await chmod(resolvedDest, stat.mode & 0o777)
  }
}

/**
 * Recursively copies package files under `srcDir` into `destDir`, verifying every resolved entry
 * stays strictly inside `allowedSrcRoot` and skipping nested `node_modules`, dotfiles, and debug
 * artifacts while preserving runtime files and license/notice files.
 *
 * @param {string} srcDir
 * @param {string} destDir
 * @param {string} allowedSrcRoot
 * @param {string} allowedDestRoot
 */
async function copyPackageTreeSafe(srcDir, destDir, allowedSrcRoot, allowedDestRoot) {
  const realDir = realpathSync(srcDir)
  assertInside(allowedSrcRoot, realDir, srcDir)
  const entries = await readdir(realDir, { withFileTypes: true })
  for (const entry of entries) {
    if (entry.name.startsWith('.') || entry.name === 'node_modules') continue
    const srcPath = path.join(realDir, entry.name)
    const realEntry = realpathSync(srcPath)
    assertInside(allowedSrcRoot, realEntry, entry.name)
    const stat = statSync(realEntry)
    if (stat.isDirectory()) {
      await copyPackageTreeSafe(
        realEntry,
        path.join(destDir, entry.name),
        allowedSrcRoot,
        allowedDestRoot,
      )
    } else if (
      stat.isFile() &&
      !DEBUG_ARTIFACT_RE.test(entry.name) &&
      !entry.name.endsWith('.d.ts')
    ) {
      await copyFileSafe(realEntry, path.join(destDir, entry.name), allowedSrcRoot, allowedDestRoot)
    }
  }
}

/**
 * Copies device runtime npm programs into `<runtimeDir>/node_modules` and verified current-platform
 * optional helpers into `<runtimeDir>/helpers`.
 *
 * @param {string} runtimeDir
 * @param {{
 *   root: string,
 *   helpersDir?: string,
 *   platform?: NodeJS.Platform,
 *   arch?: string,
 *   warn?: (message: string) => void,
 * }} options
 * @returns {Promise<{
 *   packages: string[],
 *   helpers: string[],
 *   missingHelpers: string[],
 *   skippedHelpers: SkippedDeviceHelper[],
 *   warnings: string[],
 * }>}
 */
export async function copyDevices(
  runtimeDir,
  {
    root,
    helpersDir,
    platform = process.platform,
    arch = process.arch,
    warn = (message) => process.stderr.write(`${message}\n`),
  },
) {
  assertAbsolutePath(runtimeDir, 'runtimeDir')
  const realRuntime = realpathSync(runtimeDir)
  if (!statSync(realRuntime).isDirectory()) {
    throw new Error('runtimeDir must be an existing directory')
  }

  const pkgRes = resolveDevicePackages({ root, platform, arch })
  if (!pkgRes.available) {
    throw new Error(pkgRes.warnings[0] ?? 'Required device runtime package is unavailable')
  }

  const helperRes = resolveDeviceHelpers({ root, helpersDir, platform, arch })
  const warnings = [...pkgRes.warnings, ...helperRes.warnings]
  for (const message of warnings) warn(message)

  const nodeModulesDest = path.join(realRuntime, 'node_modules')
  await mkdir(nodeModulesDest, { recursive: true })
  const realNodeModules = realpathSync(nodeModulesDest)
  assertInside(realRuntime, realNodeModules, 'runtime/node_modules')

  for (const pkg of pkgRes.packages) {
    assertPackageName(pkg.name)
    const destDir = path.resolve(realNodeModules, ...pkg.name.split('/'))
    assertInside(realNodeModules, destDir, pkg.name)
    await mkdir(destDir, { recursive: true })
    await copyPackageTreeSafe(pkg.dir, destDir, pkg.dir, destDir)
  }

  /** @type {string[]} */
  const copiedHelpers = []
  if (helperRes.verified.length > 0) {
    const helpersDest = path.join(realRuntime, 'helpers')
    await mkdir(helpersDest, { recursive: true })
    const realHelpersDest = realpathSync(helpersDest)
    assertInside(realRuntime, realHelpersDest, 'runtime/helpers')

    for (const helper of helperRes.verified) {
      const destFile = path.resolve(realHelpersDest, helper.name)
      assertInside(realHelpersDest, destFile, helper.name)
      await copyFileSafe(helper.path, destFile, helperRes.helpersDir, realHelpersDest)
      if (process.platform !== 'win32') {
        // helperPath checks executable permission on POSIX for both scrcpy-server and iOS helpers.
        await chmod(destFile, 0o755)
      }
      copiedHelpers.push(helper.name)
    }
  }

  return {
    packages: pkgRes.packages.map((pkg) => pkg.name),
    helpers: copiedHelpers,
    missingHelpers: helperRes.skipped
      .filter((entry) => entry.reason === 'missing')
      .map((entry) => entry.name),
    skippedHelpers: helperRes.skipped,
    warnings,
  }
}
