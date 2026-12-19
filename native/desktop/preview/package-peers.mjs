// @ts-check
// Copies `node-datachannel`, its runtime dependencies (such as `detect-libc`), and the current
// platform's installed `@node-datachannel/*` optional prebuilt addon(s) into a standalone GPUI
// runtime directory. Never downloads, installs, or copies the full `node_modules` tree, and
// degrades with an explicit warning when optional P2P components are absent.
import { existsSync, readFileSync, realpathSync, statSync } from 'node:fs'
import { copyFile, mkdir, readdir } from 'node:fs/promises'
import { createRequire } from 'node:module'
import path from 'node:path'
import process from 'node:process'

const PACKAGE_NAME_RE = /^(?:@[a-z0-9][a-z0-9._-]*\/)?[a-z0-9][a-z0-9._-]*$/i
const LICENSE_FILE_RE = /^(?:licen[cs]e|copying|notice)(?:[-._].*)?$/i
const DEBUG_ARTIFACT_RE = /\.(?:pdb|lib|exp|obj|map)$/i
const SKIP_DEP_DIR_NAMES = new Set(['node_modules', 'test', 'tests', 'benchmark', 'examples'])

/**
 * Returns the `@node-datachannel/*` optional prebuilt addon package name(s) used on `(platform, arch)`.
 * Linux lists both gnu and musl variants because `node-datachannel` picks between them via `detect-libc`.
 *
 * @param {NodeJS.Platform} [platform]
 * @param {string} [arch]
 * @returns {string[]}
 */
export function platformPeerAddons(platform = process.platform, arch = process.arch) {
  if (platform === 'linux') {
    if (arch === 'x64')
      return ['@node-datachannel/linux-x64-gnu', '@node-datachannel/linux-x64-musl']
    if (arch === 'arm64') {
      return ['@node-datachannel/linux-arm64-gnu', '@node-datachannel/linux-arm64-musl']
    }
    return []
  }
  if (platform === 'darwin') {
    if (arch === 'arm64') return ['@node-datachannel/darwin-arm64']
    if (arch === 'x64') return ['@node-datachannel/darwin-x64']
    return []
  }
  if (platform === 'win32') {
    if (arch === 'x64') return ['@node-datachannel/win32-x64-msvc']
    if (arch === 'arm64') return ['@node-datachannel/win32-arm64-msvc']
    return []
  }
  if (platform === 'android' && arch === 'arm64') {
    return ['@node-datachannel/android-arm64']
  }
  return []
}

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
 * @returns {{ name?: unknown, version?: unknown, main?: unknown, dependencies?: Record<string, string>, optionalDependencies?: Record<string, string> }}
 */
function readManifest(dir) {
  const manifestPath = path.join(dir, 'package.json')
  const realManifest = realpathSync(manifestPath)
  assertInside(dir, realManifest, `${dir}/package.json`)
  return JSON.parse(readFileSync(realManifest, 'utf8'))
}

/**
 * Resolves an installed package starting from `fromDir` strictly within `realRoot`.
 * Search paths outside `realRoot` are ignored; symlinks inside `realRoot` that escape `realRoot` fail closed.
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
 * Verifies a prebuilt addon directory contains its native `.node` binary strictly inside `addonDir`.
 *
 * @param {string} addonDir
 * @param {ReturnType<typeof readManifest>} manifest
 * @returns {boolean}
 */
function hasAddonBinary(addonDir, manifest) {
  const mainEntry =
    typeof manifest.main === 'string' && manifest.main.trim()
      ? manifest.main.trim()
      : 'node_datachannel.node'
  if (mainEntry.includes('\0') || path.isAbsolute(mainEntry)) {
    throw new Error(`Invalid addon entry point in ${addonDir}`)
  }
  const binaryPath = path.resolve(addonDir, mainEntry)
  assertInside(addonDir, binaryPath, mainEntry)
  if (!existsSync(binaryPath)) return false
  const realBinary = realpathSync(binaryPath)
  assertInside(addonDir, realBinary, mainEntry)
  return statSync(realBinary).isFile()
}

/**
 * @typedef {{ name: string, dir: string, version: string, kind: 'loader' | 'dependency' | 'addon' }} ResolvedPeerPackage
 * @typedef {{
 *   available: boolean,
 *   reason: null | 'unsupported_platform' | 'missing_package' | 'missing_dependency' | 'missing_addon',
 *   warning: string | null,
 *   packages: ResolvedPeerPackage[],
 * }} PeerResolution
 */

/**
 * Inspects `root` (resolving pnpm symlinks via `realpathSync`) for `node-datachannel`,
 * its runtime `dependencies` (including `detect-libc`), and the current platform's available
 * `@node-datachannel/*` optional prebuilt addon(s).
 *
 * @param {{
 *   root: string,
 *   platform?: NodeJS.Platform,
 *   arch?: string,
 * }} options
 * @returns {PeerResolution}
 */
export function resolvePeerPackages({ root, platform = process.platform, arch = process.arch }) {
  if (typeof root !== 'string' || !path.isAbsolute(root) || root.includes('\0')) {
    throw new Error('root must be an absolute path')
  }
  const realRoot = realpathSync(root)
  if (!statSync(realRoot).isDirectory()) {
    throw new Error('root must be an existing directory')
  }

  const targetAddons = platformPeerAddons(platform, arch)
  if (targetAddons.length === 0) {
    return {
      available: false,
      reason: 'unsupported_platform',
      warning:
        `Peer-to-peer WebRTC unavailable in standalone package: no prebuilt node-datachannel ` +
        `addon is defined for ${platform}-${arch}; direct and SSH connections remain available.`,
      packages: [],
    }
  }

  const datachannel = locateInstalledPackage('node-datachannel', realRoot, realRoot)
  if (!datachannel) {
    return {
      available: false,
      reason: 'missing_package',
      warning:
        'Peer-to-peer WebRTC unavailable in standalone package: node-datachannel is not installed; ' +
        'direct and SSH connections remain available.',
      packages: [],
    }
  }

  /** @type {ResolvedPeerPackage[]} */
  const packages = [
    {
      name: 'node-datachannel',
      dir: datachannel.dir,
      version: typeof datachannel.manifest.version === 'string' ? datachannel.manifest.version : '',
      kind: 'loader',
    },
  ]
  const seen = new Set(['node-datachannel'])

  /** @param {string} fromDir @param {Record<string, string> | undefined} deps */
  const collectDeps = (fromDir, deps) => {
    for (const depName of Object.keys(deps ?? {})) {
      if (seen.has(depName)) continue
      const found = locateInstalledPackage(depName, fromDir, realRoot)
      if (!found) return depName
      seen.add(depName)
      packages.push({
        name: depName,
        dir: found.dir,
        version: typeof found.manifest.version === 'string' ? found.manifest.version : '',
        kind: 'dependency',
      })
      const missingNested = collectDeps(found.dir, found.manifest.dependencies)
      if (missingNested) return missingNested
    }
    return null
  }

  const missingDep = collectDeps(datachannel.dir, datachannel.manifest.dependencies)
  if (missingDep) {
    return {
      available: false,
      reason: 'missing_dependency',
      warning:
        `Peer-to-peer WebRTC unavailable in standalone package: required dependency ` +
        `${missingDep} for node-datachannel is not installed; direct and SSH connections remain available.`,
      packages: [],
    }
  }

  const declaredOptional = new Set(Object.keys(datachannel.manifest.optionalDependencies ?? {}))
  const candidateAddons = targetAddons.filter((name) => declaredOptional.has(name))
  /** @type {ResolvedPeerPackage[]} */
  const foundAddons = []
  for (const addonName of candidateAddons) {
    const addon = locateInstalledPackage(addonName, datachannel.dir, realRoot)
    if (!addon) continue
    if (!hasAddonBinary(addon.dir, addon.manifest)) continue
    foundAddons.push({
      name: addonName,
      dir: addon.dir,
      version: typeof addon.manifest.version === 'string' ? addon.manifest.version : '',
      kind: 'addon',
    })
  }

  if (foundAddons.length === 0) {
    return {
      available: false,
      reason: 'missing_addon',
      warning:
        `Peer-to-peer WebRTC unavailable in standalone package: no prebuilt addon ` +
        `(${targetAddons.join(', ')}) is installed for ${platform}-${arch}; ` +
        `direct and SSH connections remain available.`,
      packages: [],
    }
  }

  packages.push(...foundAddons)
  return { available: true, reason: null, warning: null, packages }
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
  if (!statSync(realSrc).isFile()) {
    throw new Error(`Expected regular file: ${srcFile}`)
  }
  const resolvedDest = path.resolve(destFile)
  assertInside(allowedDestRoot, resolvedDest, destFile)
  await mkdir(path.dirname(resolvedDest), { recursive: true })
  await copyFile(realSrc, resolvedDest)
}

/**
 * Copies root license and notice files (e.g. `LICENSE`, `NOTICE`) from `pkgDir` to `destDir`.
 *
 * @param {string} pkgDir
 * @param {string} destDir
 * @param {string} allowedDestRoot
 */
async function copyLicenseFiles(pkgDir, destDir, allowedDestRoot) {
  const entries = await readdir(pkgDir, { withFileTypes: true })
  for (const entry of entries) {
    if (!LICENSE_FILE_RE.test(entry.name)) continue
    const src = path.join(pkgDir, entry.name)
    const realSrc = realpathSync(src)
    assertInside(pkgDir, realSrc, entry.name)
    if (!statSync(realSrc).isFile()) continue
    await copyFileSafe(realSrc, path.join(destDir, entry.name), pkgDir, allowedDestRoot)
  }
}

/**
 * Recursively copies runtime files under `srcDir` into `destDir`, verifying every entry stays
 * inside `allowedSrcRoot` and never copying nested `node_modules` or symlinks.
 *
 * @param {string} srcDir
 * @param {string} destDir
 * @param {string} allowedSrcRoot
 * @param {string} allowedDestRoot
 * @param {(relPath: string, name: string) => boolean} includeFile
 * @param {string} [relPrefix]
 */
async function copyTreeSafe(
  srcDir,
  destDir,
  allowedSrcRoot,
  allowedDestRoot,
  includeFile,
  relPrefix = '',
) {
  const realDir = realpathSync(srcDir)
  assertInside(allowedSrcRoot, realDir, srcDir)
  const entries = await readdir(realDir, { withFileTypes: true })
  for (const entry of entries) {
    if (entry.name.startsWith('.') || entry.name === 'node_modules') continue
    const srcPath = path.join(realDir, entry.name)
    const realEntry = realpathSync(srcPath)
    assertInside(allowedSrcRoot, realEntry, entry.name)
    const relPath = relPrefix ? `${relPrefix}/${entry.name}` : entry.name
    const stat = statSync(realEntry)
    if (stat.isDirectory()) {
      if (SKIP_DEP_DIR_NAMES.has(entry.name)) continue
      await copyTreeSafe(
        realEntry,
        path.join(destDir, entry.name),
        allowedSrcRoot,
        allowedDestRoot,
        includeFile,
        relPath,
      )
    } else if (stat.isFile() && includeFile(relPath, entry.name)) {
      await copyFileSafe(realEntry, path.join(destDir, entry.name), allowedSrcRoot, allowedDestRoot)
    }
  }
}

/**
 * Copies one resolved peer package into `nodeModulesDest/<pkg.name>`.
 *
 * @param {ResolvedPeerPackage} pkg
 * @param {string} nodeModulesDest
 */
async function copySinglePeerPackage(pkg, nodeModulesDest) {
  assertPackageName(pkg.name)
  const destDir = path.resolve(nodeModulesDest, ...pkg.name.split('/'))
  assertInside(nodeModulesDest, destDir, pkg.name)
  await mkdir(destDir, { recursive: true })

  await copyFileSafe(
    path.join(pkg.dir, 'package.json'),
    path.join(destDir, 'package.json'),
    pkg.dir,
    destDir,
  )
  await copyLicenseFiles(pkg.dir, destDir, destDir)

  if (pkg.kind === 'loader') {
    for (const sub of ['dist/cjs', 'dist/esm']) {
      const subSrc = path.join(pkg.dir, sub)
      if (!existsSync(subSrc)) {
        throw new Error(`Missing runtime build directory ${sub} in ${pkg.name}`)
      }
      await copyTreeSafe(
        subSrc,
        path.join(destDir, sub),
        pkg.dir,
        destDir,
        (_rel, name) => !DEBUG_ARTIFACT_RE.test(name) && !name.endsWith('.d.ts'),
      )
    }
    return
  }

  if (pkg.kind === 'addon') {
    const manifest = readManifest(pkg.dir)
    const mainEntry =
      typeof manifest.main === 'string' && manifest.main.trim()
        ? manifest.main.trim()
        : 'node_datachannel.node'
    await copyFileSafe(
      path.join(pkg.dir, mainEntry),
      path.join(destDir, mainEntry),
      pkg.dir,
      destDir,
    )
    const entries = await readdir(pkg.dir, { withFileTypes: true })
    for (const entry of entries) {
      if (!entry.name.endsWith('.node') || entry.name === mainEntry) continue
      await copyFileSafe(
        path.join(pkg.dir, entry.name),
        path.join(destDir, entry.name),
        pkg.dir,
        destDir,
      )
    }
    return
  }

  // Runtime JS dependency (e.g. `detect-libc`): copy runtime files without sourcemaps, types, or docs.
  await copyTreeSafe(
    pkg.dir,
    destDir,
    pkg.dir,
    destDir,
    (_rel, name) =>
      name !== 'package.json' &&
      !LICENSE_FILE_RE.test(name) &&
      !DEBUG_ARTIFACT_RE.test(name) &&
      !name.endsWith('.d.ts') &&
      !name.endsWith('.md') &&
      !name.endsWith('.test.js'),
  )
}

/**
 * Copies `node-datachannel`, its runtime dependencies, and this platform's installed
 * `@node-datachannel/*` optional addon(s) into `<runtimeDir>/node_modules`.
 * When optional components are absent, logs a clear P2P-unavailable warning and returns
 * `{ copied: false, ... }` without throwing or disturbing direct/SSH packaging.
 *
 * @param {string} runtimeDir
 * @param {{
 *   root: string,
 *   platform?: NodeJS.Platform,
 *   arch?: string,
 *   warn?: (message: string) => void,
 * }} options
 * @returns {Promise<{
 *   copied: boolean,
 *   reason: PeerResolution['reason'],
 *   warning: string | null,
 *   packages: string[],
 * }>}
 */
export async function copyPeers(
  runtimeDir,
  {
    root,
    platform = process.platform,
    arch = process.arch,
    warn = (message) => process.stderr.write(`${message}\n`),
  },
) {
  if (typeof runtimeDir !== 'string' || !path.isAbsolute(runtimeDir) || runtimeDir.includes('\0')) {
    throw new Error('runtimeDir must be an absolute path')
  }
  const realRuntime = realpathSync(runtimeDir)
  if (!statSync(realRuntime).isDirectory()) {
    throw new Error('runtimeDir must be an existing directory')
  }

  const resolved = resolvePeerPackages({ root, platform, arch })
  if (!resolved.available) {
    if (resolved.warning) warn(resolved.warning)
    return {
      copied: false,
      reason: resolved.reason,
      warning: resolved.warning,
      packages: [],
    }
  }

  const nodeModulesDest = path.join(realRuntime, 'node_modules')
  await mkdir(nodeModulesDest, { recursive: true })
  const realNodeModules = realpathSync(nodeModulesDest)
  assertInside(realRuntime, realNodeModules, 'runtime/node_modules')

  for (const pkg of resolved.packages) {
    await copySinglePeerPackage(pkg, realNodeModules)
  }

  return {
    copied: true,
    reason: null,
    warning: null,
    packages: resolved.packages.map((pkg) => pkg.name),
  }
}
