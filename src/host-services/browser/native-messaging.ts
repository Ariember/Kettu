// Based on https://github.com/KettuAI/Kettu/blob/40236dba9/src/main/browser/native-messaging.ts (AGPL-3.0-only).
// Cross-platform Native Messaging host binary sync and manifest registration for sh.kettu.browser.
// Uses only async fs/child_process APIs so the Electron main process is never blocked.

import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { chmod, copyFile, lstat, mkdir, readFile, rename, stat, writeFile } from 'node:fs/promises'
import { homedir } from 'node:os'
import { dirname, join } from 'node:path'
import { promisify } from 'node:util'
import {
  NATIVE_MESSAGING_HOST_NAME,
  OFFICIAL_BROWSER_EXTENSION_IDS,
  browserHostFile,
} from '@shared/browser-host'
import type { Platform } from '@shared/platform'

const execFileAsync = promisify(execFile)
const EXTENSION_ID_RE = /^[a-p]{32}$/

export interface NativeHostEnv {
  platform: Platform
  home: string
  localAppData: string | null
  xdgDataHome: string | null
  xdgConfigHome: string | null
}

export function currentNativeHostEnv(): NativeHostEnv {
  return {
    platform: process.platform as Platform,
    home: homedir(),
    localAppData: process.env.LOCALAPPDATA ?? process.env.APPDATA ?? null,
    xdgDataHome: process.env.XDG_DATA_HOME ?? null,
    xdgConfigHome: process.env.XDG_CONFIG_HOME ?? null,
  }
}

/** Stable user-local directory where Kettu copies kettu-browser-host so updates never break manifests. */
export function stableNativeHostDir(env: NativeHostEnv): string {
  if (env.platform === 'darwin') {
    return join(env.home, 'Library', 'Application Support', 'Kettu', 'native-host')
  }
  if (env.platform === 'win32') {
    const base = env.localAppData ?? join(env.home, 'AppData', 'Local')
    return join(base, 'Kettu', 'native-host')
  }
  const data =
    env.xdgDataHome && env.xdgDataHome.startsWith('/')
      ? env.xdgDataHome
      : join(env.home, '.local', 'share')
  return join(data, 'kettu', 'native-host')
}

export function stableNativeHostBinaryPath(env: NativeHostEnv): string {
  return join(stableNativeHostDir(env), browserHostFile(env.platform))
}

export function connectDescriptorPath(env: NativeHostEnv): string {
  return join(stableNativeHostDir(env), 'browser-host.txt')
}

export function defaultUnixSocketPath(env: NativeHostEnv): string {
  return join(env.home, '.kettu', 'browser.sock')
}

export interface BrowserManifestTarget {
  browserId: string
  browserName: string
  /** Browser profile parent directory used to detect whether the browser is installed/used. */
  probeDir: string
  /** Target manifest JSON path on macOS/Linux, or stable manifest file on Windows. */
  manifestPath: string
  /** Windows HKCU registry key when platform === 'win32'. */
  registryKey?: string
}

export function nativeMessagingTargets(env: NativeHostEnv): BrowserManifestTarget[] {
  const fileName = `${NATIVE_MESSAGING_HOST_NAME}.json`
  if (env.platform === 'darwin') {
    const appSupport = join(env.home, 'Library', 'Application Support')
    const specs: Array<[string, string, string]> = [
      ['chrome', 'Google Chrome', join(appSupport, 'Google', 'Chrome')],
      ['chrome-beta', 'Google Chrome Beta', join(appSupport, 'Google', 'Chrome Beta')],
      ['chrome-canary', 'Google Chrome Canary', join(appSupport, 'Google', 'Chrome Canary')],
      ['edge', 'Microsoft Edge', join(appSupport, 'Microsoft Edge')],
      ['brave', 'Brave', join(appSupport, 'BraveSoftware', 'Brave-Browser')],
      ['arc', 'Arc', join(appSupport, 'Arc', 'User Data')],
      ['dia', 'Dia', join(appSupport, 'Dia', 'User Data')],
      ['vivaldi', 'Vivaldi', join(appSupport, 'Vivaldi')],
      ['chromium', 'Chromium', join(appSupport, 'Chromium')],
    ]
    return specs.map(([browserId, browserName, base]) => ({
      browserId,
      browserName,
      probeDir: base,
      manifestPath: join(base, 'NativeMessagingHosts', fileName),
    }))
  }

  if (env.platform === 'linux') {
    const cfg =
      env.xdgConfigHome && env.xdgConfigHome.startsWith('/')
        ? env.xdgConfigHome
        : join(env.home, '.config')
    const specs: Array<[string, string, string]> = [
      ['chrome', 'Google Chrome', join(cfg, 'google-chrome')],
      ['chrome-beta', 'Google Chrome Beta', join(cfg, 'google-chrome-beta')],
      ['edge', 'Microsoft Edge', join(cfg, 'microsoft-edge')],
      ['brave', 'Brave', join(cfg, 'BraveSoftware', 'Brave-Browser')],
      ['vivaldi', 'Vivaldi', join(cfg, 'vivaldi')],
      ['chromium', 'Chromium', join(cfg, 'chromium')],
    ]
    return specs.map(([browserId, browserName, base]) => ({
      browserId,
      browserName,
      probeDir: base,
      manifestPath: join(base, 'NativeMessagingHosts', fileName),
    }))
  }

  // Windows: a single manifest file in the stable host dir referenced by per-browser HKCU keys.
  const local = env.localAppData ?? join(env.home, 'AppData', 'Local')
  const manifestPath = join(stableNativeHostDir(env), fileName)
  return [
    {
      browserId: 'chrome',
      browserName: 'Google Chrome',
      probeDir: join(local, 'Google', 'Chrome', 'User Data'),
      manifestPath,
      registryKey: `HKCU\\Software\\Google\\Chrome\\NativeMessagingHosts\\${NATIVE_MESSAGING_HOST_NAME}`,
    },
    {
      browserId: 'edge',
      browserName: 'Microsoft Edge',
      probeDir: join(local, 'Microsoft', 'Edge', 'User Data'),
      manifestPath,
      registryKey: `HKCU\\Software\\Microsoft\\Edge\\NativeMessagingHosts\\${NATIVE_MESSAGING_HOST_NAME}`,
    },
    {
      browserId: 'brave',
      browserName: 'Brave',
      probeDir: join(local, 'BraveSoftware', 'Brave-Browser', 'User Data'),
      manifestPath,
      registryKey: `HKCU\\Software\\BraveSoftware\\Brave-Browser\\NativeMessagingHosts\\${NATIVE_MESSAGING_HOST_NAME}`,
    },
    {
      browserId: 'vivaldi',
      browserName: 'Vivaldi',
      probeDir: join(local, 'Vivaldi', 'User Data'),
      manifestPath,
      registryKey: `HKCU\\Software\\Vivaldi\\NativeMessagingHosts\\${NATIVE_MESSAGING_HOST_NAME}`,
    },
  ]
}

export function sanitizeExtensionIds(ids?: readonly string[]): string[] {
  const seen = new Set<string>()
  const result: string[] = []
  for (const raw of [...OFFICIAL_BROWSER_EXTENSION_IDS, ...(ids ?? [])]) {
    const clean = raw.trim().toLowerCase()
    if (EXTENSION_ID_RE.test(clean) && !seen.has(clean)) {
      seen.add(clean)
      result.push(clean)
    }
  }
  return result
}

export function buildNativeMessagingManifest(
  hostBinaryPath: string,
  extensionIds?: readonly string[],
): string {
  const ids = sanitizeExtensionIds(extensionIds)
  const manifest = {
    name: NATIVE_MESSAGING_HOST_NAME,
    description: 'Kettu desktop browser connector',
    path: hostBinaryPath,
    type: 'stdio',
    allowed_origins: ids.map((id) => `chrome-extension://${id}/`),
  }
  return `${JSON.stringify(manifest, null, 2)}\n`
}

async function fileSha256(path: string): Promise<string | null> {
  try {
    const data = await readFile(path)
    return createHash('sha256').update(data).digest('hex')
  } catch {
    return null
  }
}

export async function localFile(path: string, directory = false): Promise<boolean> {
  const info = await lstat(path).catch((e: NodeJS.ErrnoException) => {
    if (e.code === 'ENOENT') return undefined
    throw e
  })
  if (!info) return false
  if (
    info.isSymbolicLink() ||
    (directory ? !info.isDirectory() : !info.isFile() || info.nlink !== 1)
  )
    throw new Error('Unsafe connector path')
  return true
}

// Never claim a previous installation is still usable merely because the
// GPUI profile remembers opting in. Check the helper and its manifest.
export async function registeredBrowsers(source: string, env: NativeHostEnv): Promise<string[]> {
  const destination = stableNativeHostBinaryPath(env)
  if (!(await localFile(destination)) || !(await localFile(source))) return []
  const hash = await fileSha256(source)
  if (!hash || (await fileSha256(destination)) !== hash) return []
  const expected = buildNativeMessagingManifest(destination)
  const ready: string[] = []
  for (const target of nativeMessagingTargets(env)) {
    if (!(await localFile(target.manifestPath))) continue
    if ((await readFile(target.manifestPath, 'utf8')) !== expected) continue
    if (target.registryKey) {
      const match = await execFileAsync('reg.exe', ['query', target.registryKey, '/ve'], {
        windowsHide: true,
        timeout: 5000,
      })
        .then((result) =>
          result.stdout.split(/\r?\n/).some((line) => line.trim().endsWith(target.manifestPath)),
        )
        .catch(() => false)
      if (!match) continue
    }
    ready.push(target.browserName)
  }
  return ready
}

async function dirExists(path: string): Promise<boolean> {
  try {
    return (await stat(path)).isDirectory()
  } catch {
    return false
  }
}

/**
 * Copies the packaged `kettu-browser-host` binary into the stable user directory when missing or
 * changed (verified by SHA-256). Returns the installed binary path, or `null` if source is absent.
 */
export async function syncNativeHostBinary(
  sourceBinaryPath: string,
  env: NativeHostEnv = currentNativeHostEnv(),
): Promise<string | null> {
  const srcHash = await fileSha256(sourceBinaryPath)
  if (!srcHash) return null

  const destDir = stableNativeHostDir(env)
  const destPath = stableNativeHostBinaryPath(env)
  await localFile(destDir, true)
  await localFile(destPath)
  await mkdir(destDir, { recursive: true, mode: 0o700 })

  const dstHash = await fileSha256(destPath)
  if (dstHash !== srcHash) {
    const tmp = `${destPath}.tmp-${process.pid}-${Date.now()}`
    await copyFile(sourceBinaryPath, tmp)
    if (env.platform !== 'win32') {
      await chmod(tmp, 0o755)
    }
    await rename(tmp, destPath)
  } else if (env.platform !== 'win32') {
    await chmod(destPath, 0o755)
  }
  return destPath
}

export interface NativeHostRegistrationResult {
  hostPath: string | null
  registeredBrowsers: string[]
  error: string | null
}

/**
 * Syncs `kettu-browser-host` and registers the `sh.kettu.browser` Native Messaging host manifest
 * for installed Chromium browsers (always registering Google Chrome as baseline on macOS/Linux).
 */
export async function registerNativeMessagingHosts(options: {
  sourceBinaryPath: string
  extraExtensionIds?: readonly string[]
  env?: NativeHostEnv
  /** When true, register every browser target whose profile folder exists (plus Chrome). */
  registerAllIfMissing?: boolean
}): Promise<NativeHostRegistrationResult> {
  const env = options.env ?? currentNativeHostEnv()
  const hostPath = await syncNativeHostBinary(options.sourceBinaryPath, env)
  if (!hostPath) {
    return {
      hostPath: null,
      registeredBrowsers: [],
      error: `Native host helper binary not found at ${options.sourceBinaryPath}`,
    }
  }

  const content = buildNativeMessagingManifest(hostPath, options.extraExtensionIds)
  const targets = nativeMessagingTargets(env)
  const registeredBrowsers: string[] = []

  if (env.platform === 'win32') {
    const manifestPath = targets[0]?.manifestPath
    if (manifestPath) {
      await localFile(manifestPath)
      await mkdir(dirname(manifestPath), { recursive: true })
      const existing = await readFile(manifestPath, 'utf8').catch(() => null)
      if (existing !== content) {
        await writeFile(manifestPath, content, 'utf8')
      }
      for (const target of targets) {
        if (!target.registryKey) continue
        const installed =
          target.browserId === 'chrome' ||
          target.browserId === 'edge' ||
          (await dirExists(target.probeDir))
        if (!installed) continue
        try {
          await execFileAsync(
            'reg.exe',
            ['add', target.registryKey, '/ve', '/t', 'REG_SZ', '/d', manifestPath, '/f'],
            { windowsHide: true, timeout: 5000 },
          )
          registeredBrowsers.push(target.browserName)
        } catch {
          // Skip unavailable registry roots cleanly.
        }
      }
    }
    return { hostPath, registeredBrowsers, error: null }
  }

  for (const target of targets) {
    const present = await dirExists(target.probeDir)
    if (!present && !(options.registerAllIfMissing && target.browserId === 'chrome')) continue
    try {
      await localFile(dirname(target.manifestPath), true)
      await localFile(target.manifestPath)
      await mkdir(dirname(target.manifestPath), { recursive: true })
      const existing = await readFile(target.manifestPath, 'utf8').catch(() => null)
      if (existing !== content) {
        await writeFile(target.manifestPath, content, { encoding: 'utf8', mode: 0o644 })
      }
      registeredBrowsers.push(target.browserName)
    } catch {
      // Non-fatal: continue registering remaining browsers.
    }
  }

  return { hostPath, registeredBrowsers, error: null }
}
