// Desktop application updater for Ariember/Kettu native GPUI releases.
// All release endpoints, asset names, SHA-256 verification and installer launches stay on the
// local host. No URL, repository, filesystem path, or raw error string crosses the UI pipe.
import { execFile, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { createReadStream, createWriteStream } from 'node:fs'
import { lstat, mkdir, readdir, rename, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { pipeline } from 'node:stream/promises'
import { promisify } from 'node:util'
import { version as appVersion } from '../../../package.json'
import { writeLog } from '@shared/log/process-log'
import {
  compareReleaseVersions,
  GITHUB_RELEASES_LIST_API_URL,
  normalizeReleaseVersion,
  RELEASES_URL,
  type UpdateChannel,
} from '@shared/updates'
import { proxyFetch, type Fetch } from '../../../src/agent-host/proxy-fetch'
import { applyProxy } from '../../../src/agent-host/shell-env'
import { checkStore } from './live-account'
import { revealLocalPath } from './live-file-actions'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

declare const __KETTU_GPUI_PACKAGED__: boolean
const DEFAULT_PACKAGED =
  typeof __KETTU_GPUI_PACKAGED__ !== 'undefined' && __KETTU_GPUI_PACKAGED__ === true

const execFileAsync = promisify(execFile)

const GITHUB_LATEST_RELEASE_API_URL = `${GITHUB_RELEASES_LIST_API_URL}/latest`
const GITHUB_RELEASES_BETA_API_URL = `${GITHUB_RELEASES_LIST_API_URL}?per_page=10`
const CHECK_TIMEOUT_MS = 15_000
const CHECKSUM_TIMEOUT_MS = 15_000
const DOWNLOAD_TIMEOUT_MS = 10 * 60_000
const STARTUP_CHECK_DELAY_MS = 15_000
const PROGRESS_EMIT_MS = 200
const MAX_API_BYTES = 1024 * 1024
const MAX_CHECKSUMS_BYTES = 128 * 1024
const MAX_INSTALLER_BYTES = 512 * 1024 * 1024
const MAX_REDIRECTS = 5
const SHA256_HEX_RE = /^[0-9a-f]{64}$/i
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308])
const ASSET_REDIRECT_HOSTS = new Set([
  'release-assets.githubusercontent.com',
  'objects.githubusercontent.com',
])
const COMMANDS = new Set(['status', 'check', 'download', 'cancel', 'install', 'reveal'])

export type DesktopUpdatePhase =
  'idle' | 'checking' | 'available' | 'downloading' | 'ready' | 'error'

export type DesktopUpdateErrorCode = 'network' | 'checksum' | 'install'

export interface DesktopUpdateSnapshot {
  action: 'desktopUpdate'
  revision: number
  current: string
  development: boolean
  channel: UpdateChannel
  phase: DesktopUpdatePhase
  mode: 'install' | 'link'
  checked: boolean
  target: string | null
  progress: number | null
  canCheck: boolean
  canDownload: boolean
  canInstall: boolean
  canCancel: boolean
  canReveal: boolean
  errorCode: DesktopUpdateErrorCode | null
  shouldQuit?: boolean
}

export interface DesktopUpdatesOptions {
  profile: string
  settings: Pick<LiveSettings, 'snapshot'>
  onChanged: () => void
  version?: string
  platform?: NodeJS.Platform
  arch?: string
  packaged?: boolean
  fetch?: Fetch
  launchInstaller?: (
    filePath: string,
    platform: NodeJS.Platform,
  ) => Promise<{ shouldQuit: boolean }>
  revealInstaller?: (filePath: string) => Promise<boolean>
}

interface ReleaseAssetRecord {
  name: string
  digest: string | null
}

interface CandidateRelease {
  version: string
  installerName: string | null
  apiDigest: string | null
  hasChecksums: boolean
}

/** Matches `tools/workflow/release.mjs:installerArtifact`. */
export function desktopInstallerAsset(
  platform: NodeJS.Platform,
  arch: string,
  version: string,
): string | null {
  const normalized = normalizeReleaseVersion(version)
  if (!normalized) return null
  switch (`${platform}-${arch}`) {
    case 'win32-x64':
      return `Kettu-${normalized}-x64-setup.exe`
    case 'win32-arm64':
      return `Kettu-${normalized}-arm64-setup.exe`
    case 'darwin-arm64':
      return `Kettu-${normalized}-arm64.dmg`
    case 'darwin-x64':
      return `Kettu-${normalized}-x64.dmg`
    case 'linux-x64':
      return `Kettu-${normalized}-amd64.deb`
    case 'linux-arm64':
      return `Kettu-${normalized}-arm64.deb`
    default:
      return null
  }
}

export function parseSha256ForAsset(checksumsText: string, fileName: string): string | null {
  for (const rawLine of checksumsText.split(/\r?\n/)) {
    const line = rawLine.trim()
    if (!line) continue
    const match = /^(\S+)\s+(.+)$/.exec(line)
    if (!match) continue
    const [, hash, listed] = match
    if (!hash || !listed) continue
    if ((listed === fileName || listed === `*${fileName}`) && SHA256_HEX_RE.test(hash)) {
      return hash.toLowerCase()
    }
  }
  return null
}

function parseApiSha256Digest(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const match = /^sha256:([0-9a-f]{64})$/i.exec(raw.trim())
  return match ? match[1]!.toLowerCase() : null
}

function allowedApiUrl(raw: string): boolean {
  return raw === GITHUB_LATEST_RELEASE_API_URL || raw === GITHUB_RELEASES_BETA_API_URL
}

function allowedDownloadUrl(raw: string, redirected: boolean): boolean {
  const url = URL.parse(raw)
  if (!url || url.protocol !== 'https:' || url.username || url.password || url.port || url.hash) {
    return false
  }
  if (redirected) return ASSET_REDIRECT_HOSTS.has(url.hostname)
  return (
    url.origin === 'https://github.com' &&
    url.pathname.startsWith('/Ariember/Kettu/releases/download/')
  )
}

function releaseAssetUrl(version: string, fileName: string): string {
  return `${RELEASES_URL}/download/v${encodeURIComponent(version)}/${encodeURIComponent(fileName)}`
}

async function readBoundedBytes(response: Response, maxBytes: number): Promise<Buffer> {
  if (!response.body) throw new Error('empty_body')
  const rawLength = response.headers.get('content-length')
  if (rawLength !== null) {
    const declared = Number(rawLength.trim())
    if (Number.isFinite(declared) && declared > maxBytes) {
      await response.body.cancel()
      throw new Error('response_too_large')
    }
  }
  const reader = response.body.getReader()
  const chunks: Uint8Array[] = []
  let size = 0
  while (true) {
    const { done, value } = await reader.read()
    if (done) break
    size += value.byteLength
    if (size > maxBytes) {
      await reader.cancel()
      throw new Error('response_too_large')
    }
    chunks.push(value)
  }
  return Buffer.concat(chunks)
}

function extractReleaseRecord(
  raw: unknown,
  allowPrerelease: boolean,
  platform: NodeJS.Platform,
  arch: string,
): CandidateRelease | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const item = raw as Record<string, unknown>
  if (item.draft === true) return null
  if (!allowPrerelease && item.prerelease === true) return null
  const version = normalizeReleaseVersion(item.tag_name)
  if (!version) return null
  const expectedAsset = desktopInstallerAsset(platform, arch, version)
  const assets: ReleaseAssetRecord[] = Array.isArray(item.assets)
    ? item.assets
        .filter((a): a is Record<string, unknown> => !!a && typeof a === 'object')
        .map((a) => ({
          name: typeof a.name === 'string' ? a.name : '',
          digest: parseApiSha256Digest(a.digest),
        }))
    : []
  const matchedAsset = expectedAsset ? assets.find((a) => a.name === expectedAsset) : undefined
  const hasChecksums = assets.some((a) => a.name === 'sha256sums.txt')
  return {
    version,
    installerName: matchedAsset ? matchedAsset.name : null,
    apiDigest: matchedAsset?.digest ?? null,
    hasChecksums,
  }
}

async function hashFileSha256(filePath: string): Promise<string> {
  const info = await lstat(filePath)
  if (
    !info.isFile() ||
    info.isSymbolicLink() ||
    info.size <= 0 ||
    info.size > MAX_INSTALLER_BYTES
  ) {
    throw new Error('invalid_file')
  }
  const hash = createHash('sha256')
  const stream = createReadStream(filePath)
  for await (const chunk of stream) {
    hash.update(chunk)
  }
  return hash.digest('hex')
}

async function defaultLaunchInstaller(
  filePath: string,
  platform: NodeJS.Platform,
  signal: AbortSignal,
): Promise<{ shouldQuit: boolean }> {
  if (platform === 'win32') {
    const child = spawn(filePath, [], {
      detached: true,
      stdio: 'ignore',
      shell: false,
      windowsHide: false,
    })
    await new Promise<void>((resolve, reject) => {
      child.once('error', reject)
      child.once('spawn', () => resolve())
    })
    child.unref()
    return { shouldQuit: true }
  }
  if (platform === 'darwin') {
    await execFileAsync('/usr/bin/open', [filePath], { signal, timeout: 15_000 })
    return { shouldQuit: false }
  }
  const ok = await revealLocalPath(filePath, false, { signal })
  if (!ok) throw new Error('reveal_failed')
  return { shouldQuit: false }
}

export class DesktopUpdates {
  private readonly updatesDir: string
  private readonly current: string
  private readonly development: boolean
  private readonly platform: NodeJS.Platform
  private readonly arch: string
  private readonly fetchImpl: Fetch
  private readonly launchImpl: (
    filePath: string,
    platform: NodeJS.Platform,
  ) => Promise<{ shouldQuit: boolean }>
  private readonly revealImpl: (filePath: string) => Promise<boolean>
  private readonly shutdown = new AbortController()
  private startupTimer?: ReturnType<typeof setTimeout>
  private activeRequest?: AbortController
  private revision = 1
  private phase: DesktopUpdatePhase = 'idle'
  private checked = false
  private checkedChannel: UpdateChannel | null = null
  private candidate: CandidateRelease | null = null
  private progress: number | null = null
  private errorCode: DesktopUpdateErrorCode | null = null
  private downloaded: { version: string; filePath: string; sha256: string } | null = null
  private closed = false

  constructor(private readonly opts: DesktopUpdatesOptions) {
    this.updatesDir = join(opts.profile, 'desktop-updates')
    this.current = normalizeReleaseVersion(opts.version ?? appVersion) ?? '0.0.0'
    const packaged = opts.packaged ?? DEFAULT_PACKAGED
    this.development = !packaged || this.current === '0.0.0'
    this.platform = opts.platform ?? process.platform
    this.arch = opts.arch ?? process.arch
    const proxyPlatform =
      this.platform === 'win32' || this.platform === 'darwin' ? this.platform : 'linux'
    this.fetchImpl =
      opts.fetch ??
      proxyFetch(
        () => applyProxy(process.env, opts.settings.snapshot().proxy, proxyPlatform),
        proxyPlatform,
      )
    this.launchImpl =
      opts.launchInstaller ??
      ((filePath, plat) => defaultLaunchInstaller(filePath, plat, this.shutdown.signal))
    this.revealImpl =
      opts.revealInstaller ??
      ((filePath) => revealLocalPath(filePath, false, { signal: this.shutdown.signal }))
  }

  start(): void {
    if (this.closed || this.development) return
    if (this.opts.settings.snapshot().updates.automatic === 'off') return
    this.startupTimer = setTimeout(() => {
      this.startupTimer = undefined
      if (this.closed || this.phase !== 'idle') return
      void this.performCheck(false).catch(() => {})
    }, STARTUP_CHECK_DELAY_MS)
    this.startupTimer.unref?.()
  }

  close(): void {
    this.closed = true
    if (this.startupTimer) {
      clearTimeout(this.startupTimer)
      this.startupTimer = undefined
    }
    this.activeRequest?.abort()
    this.activeRequest = undefined
    this.shutdown.abort()
  }

  private channel(): UpdateChannel {
    return this.opts.settings.snapshot().updates.channel === 'beta' ? 'beta' : 'stable'
  }

  private modeFor(candidate: CandidateRelease | null): 'install' | 'link' {
    if (
      !this.development &&
      candidate &&
      candidate.installerName !== null &&
      candidate.hasChecksums
    ) {
      return 'install'
    }
    return 'link'
  }

  private bump(emit = true): void {
    this.revision += 1
    if (emit && !this.closed) this.opts.onChanged()
  }

  snapshot(extra?: { shouldQuit?: boolean }): DesktopUpdateSnapshot {
    const channel = this.channel()
    const target = this.downloaded?.version ?? this.candidate?.version ?? null
    const mode = this.downloaded ? 'install' : this.modeFor(this.candidate)
    const canCheck = this.phase !== 'checking' && this.phase !== 'downloading'
    const canDownload =
      !this.development &&
      mode === 'install' &&
      !!target &&
      (this.phase === 'available' || this.phase === 'error')
    const canInstall =
      !this.development && this.phase === 'ready' && !!this.downloaded && mode === 'install'
    const canCancel = this.phase === 'downloading'
    const canReveal = this.phase === 'ready' && !!this.downloaded
    return {
      action: 'desktopUpdate',
      revision: this.revision,
      current: this.current,
      development: this.development,
      channel,
      phase: this.phase,
      mode,
      checked: this.checked && this.checkedChannel === channel,
      target,
      progress: this.phase === 'downloading' ? this.progress : null,
      canCheck,
      canDownload,
      canInstall,
      canCancel,
      canReveal,
      errorCode: this.phase === 'error' ? this.errorCode : null,
      ...(extra?.shouldQuit ? { shouldQuit: true } : {}),
    }
  }

  async handle(data: Record<string, unknown>): Promise<DesktopUpdateSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const allowedKeys = new Set(['action', 'command', 'revision', 'confirmed'])
    if (Object.keys(data).some((key) => !allowedKeys.has(key))) {
      throw new PreviewError('unexpected_field')
    }
    const command = data.command
    if (typeof command !== 'string' || !COMMANDS.has(command)) {
      throw new PreviewError('invalid_request')
    }
    if (command === 'status') return this.snapshot()
    if (command === 'check') {
      await this.performCheck(true)
      return this.snapshot()
    }
    if (command === 'cancel') {
      if (this.phase === 'downloading' && this.activeRequest) {
        this.activeRequest.abort()
        this.activeRequest = undefined
        this.phase = this.candidate ? 'available' : 'idle'
        this.progress = null
        this.errorCode = null
        this.bump()
      }
      return this.snapshot()
    }

    const rev = data.revision
    if (typeof rev !== 'number' || rev !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (command === 'download') {
      if (data.confirmed !== true) throw new PreviewError('operation_restricted')
      if (this.development || !this.candidate || this.modeFor(this.candidate) !== 'install') {
        throw new PreviewError('operation_restricted')
      }
      if (this.phase !== 'available' && this.phase !== 'error') {
        throw new PreviewError('conflict')
      }
      void this.performDownload(this.candidate).catch(() => {})
      return this.snapshot()
    }
    if (command === 'reveal') {
      if (this.phase !== 'ready' || !this.downloaded) throw new PreviewError('operation_restricted')
      const ok = await this.revealImpl(this.downloaded.filePath)
      if (!ok) throw new PreviewError('request_failed')
      return this.snapshot()
    }
    // command === 'install'
    if (data.confirmed !== true) throw new PreviewError('operation_restricted')
    if (this.development || this.phase !== 'ready' || !this.downloaded) {
      throw new PreviewError('operation_restricted')
    }
    const staged = this.downloaded
    try {
      await checkStore(staged.filePath)
      const actualSha256 = await hashFileSha256(staged.filePath)
      if (actualSha256 !== staged.sha256) {
        this.downloaded = null
        this.phase = 'error'
        this.errorCode = 'checksum'
        this.bump()
        throw new PreviewError('request_failed')
      }
      const { shouldQuit } = await this.launchImpl(staged.filePath, this.platform)
      return this.snapshot({ shouldQuit })
    } catch (error) {
      if (error instanceof PreviewError) throw error
      writeLog('warn', 'desktop-updates', 'installer_launch_failed')
      this.phase = 'error'
      this.errorCode = 'install'
      this.bump()
      throw new PreviewError('request_failed')
    }
  }

  private async fetchApi(url: string, signal: AbortSignal): Promise<unknown> {
    if (!allowedApiUrl(url)) throw new Error('disallowed_api_url')
    const response = await this.fetchImpl(url, {
      headers: {
        Accept: 'application/vnd.github+json',
        'X-GitHub-Api-Version': '2022-11-28',
        'User-Agent': `Kettu/${this.current} (${this.platform}; ${this.arch})`,
      },
      redirect: 'error',
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      signal: AbortSignal.any([signal, AbortSignal.timeout(CHECK_TIMEOUT_MS)]),
    })
    if (!response.ok) {
      await response.body?.cancel()
      throw new Error(`api_status_${response.status}`)
    }
    const bytes = await readBoundedBytes(response, MAX_API_BYTES)
    return JSON.parse(bytes.toString('utf8'))
  }

  private async fetchDownload(
    initialUrl: string,
    signal: AbortSignal,
    timeoutMs: number,
  ): Promise<Response> {
    if (!allowedDownloadUrl(initialUrl, false)) throw new Error('disallowed_download_url')
    let currentUrl = initialUrl
    const visited = new Set<string>([currentUrl])
    const combinedSignal = AbortSignal.any([signal, AbortSignal.timeout(timeoutMs)])
    for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
      const response = await this.fetchImpl(currentUrl, {
        headers: {
          'User-Agent': `Kettu/${this.current} (${this.platform}; ${this.arch})`,
        },
        redirect: 'manual',
        credentials: 'omit',
        referrerPolicy: 'no-referrer',
        signal: combinedSignal,
      })
      if (!REDIRECT_STATUSES.has(response.status)) return response
      const location = response.headers.get('location')
      await response.body?.cancel()
      if (hop === MAX_REDIRECTS || !location) throw new Error('invalid_redirect')
      const resolved = URL.parse(location.trim(), currentUrl)?.href
      if (!resolved || visited.has(resolved) || !allowedDownloadUrl(resolved, true)) {
        throw new Error('disallowed_redirect')
      }
      visited.add(resolved)
      currentUrl = resolved
    }
    throw new Error('too_many_redirects')
  }

  private async performCheck(manual: boolean): Promise<void> {
    if (this.closed || this.phase === 'checking' || this.phase === 'downloading') return
    const channel = this.channel()
    const controller = new AbortController()
    this.activeRequest = controller
    const signal = AbortSignal.any([this.shutdown.signal, controller.signal])
    this.phase = 'checking'
    this.errorCode = null
    this.progress = null
    this.bump()
    try {
      let best: CandidateRelease | null = null
      if (channel === 'beta') {
        const list = await this.fetchApi(GITHUB_RELEASES_BETA_API_URL, signal)
        if (!Array.isArray(list)) throw new Error('invalid_release_list')
        for (const item of list) {
          const parsed = extractReleaseRecord(item, true, this.platform, this.arch)
          if (!parsed) continue
          if (!best || compareReleaseVersions(parsed.version, best.version) > 0) {
            best = parsed
          }
        }
      } else {
        const latest = await this.fetchApi(GITHUB_LATEST_RELEASE_API_URL, signal)
        best = extractReleaseRecord(latest, false, this.platform, this.arch)
      }
      if (signal.aborted || this.closed) return

      this.checked = true
      this.checkedChannel = channel
      const isNewer = best !== null && compareReleaseVersions(best.version, this.current) > 0
      if (!isNewer || !best) {
        this.candidate = null
        this.downloaded = null
        this.phase = 'idle'
        this.bump()
        return
      }

      this.candidate = best
      if (this.downloaded && this.downloaded.version === best.version) {
        this.phase = 'ready'
        this.bump()
        return
      }
      this.downloaded = null
      this.phase = 'available'
      this.bump()

      const auto = this.opts.settings.snapshot().updates.automatic
      if (
        !manual &&
        !this.development &&
        this.modeFor(best) === 'install' &&
        (auto === 'download' || auto === 'restart')
      ) {
        void this.performDownload(best).catch(() => {})
      }
    } catch {
      if (signal.aborted || this.closed) return
      writeLog('warn', 'desktop-updates', 'check_failed')
      this.phase = 'error'
      this.errorCode = 'network'
      this.bump()
    } finally {
      if (this.activeRequest === controller) this.activeRequest = undefined
    }
  }

  private async performDownload(candidate: CandidateRelease): Promise<void> {
    if (
      this.closed ||
      this.development ||
      !candidate.installerName ||
      !candidate.hasChecksums ||
      this.phase === 'downloading'
    ) {
      return
    }
    const controller = new AbortController()
    this.activeRequest = controller
    const signal = AbortSignal.any([this.shutdown.signal, controller.signal])
    this.phase = 'downloading'
    this.progress = 0
    this.errorCode = null
    this.bump()

    const versionDir = join(this.updatesDir, candidate.version)
    const finalPath = join(versionDir, candidate.installerName)
    const partPath = `${finalPath}.part`

    try {
      const sumsResponse = await this.fetchDownload(
        releaseAssetUrl(candidate.version, 'sha256sums.txt'),
        signal,
        CHECKSUM_TIMEOUT_MS,
      )
      if (!sumsResponse.ok) {
        await sumsResponse.body?.cancel()
        throw new Error(`checksums_status_${sumsResponse.status}`)
      }
      const sumsBytes = await readBoundedBytes(sumsResponse, MAX_CHECKSUMS_BYTES)
      const expectedSha256 = parseSha256ForAsset(
        sumsBytes.toString('utf8'),
        candidate.installerName,
      )
      if (!expectedSha256 || (candidate.apiDigest && candidate.apiDigest !== expectedSha256)) {
        this.phase = 'error'
        this.errorCode = 'checksum'
        this.progress = null
        this.bump()
        return
      }

      const dirInfo = await lstat(this.updatesDir).catch((error: NodeJS.ErrnoException) => {
        if (error.code === 'ENOENT') return null
        throw error
      })
      if (dirInfo && (!dirInfo.isDirectory() || dirInfo.isSymbolicLink())) {
        throw new Error('invalid_updates_dir')
      }
      await mkdir(versionDir, { recursive: true })
      await checkStore(finalPath)

      // Reuse already verified installer if present on disk.
      const existingSha = await hashFileSha256(finalPath).catch(() => null)
      if (existingSha === expectedSha256) {
        this.downloaded = {
          version: candidate.version,
          filePath: finalPath,
          sha256: expectedSha256,
        }
        this.phase = 'ready'
        this.progress = null
        this.bump()
        return
      }

      const response = await this.fetchDownload(
        releaseAssetUrl(candidate.version, candidate.installerName),
        signal,
        DOWNLOAD_TIMEOUT_MS,
      )
      if (!response.ok || !response.body) {
        await response.body?.cancel()
        throw new Error(`installer_status_${response.status}`)
      }
      const rawLength = response.headers.get('content-length')
      const totalBytes = rawLength ? Number(rawLength.trim()) : Number.NaN
      if (Number.isFinite(totalBytes) && totalBytes > MAX_INSTALLER_BYTES) {
        await response.body.cancel()
        throw new Error('installer_too_large')
      }

      await checkStore(partPath)
      const hash = createHash('sha256')
      let downloadedBytes = 0
      let lastEmit = Date.now()
      const reader = response.body.getReader()
      const fileStream = createWriteStream(partPath, { mode: 0o600 })

      async function* bodyChunks(
        onChunk: (size: number) => void,
      ): AsyncGenerator<Uint8Array, void, void> {
        while (true) {
          const { done, value } = await reader.read()
          if (done) break
          downloadedBytes += value.byteLength
          if (downloadedBytes > MAX_INSTALLER_BYTES) {
            await reader.cancel()
            throw new Error('installer_too_large')
          }
          hash.update(value)
          onChunk(downloadedBytes)
          yield value
        }
      }

      try {
        await pipeline(
          bodyChunks((bytes) => {
            if (Number.isFinite(totalBytes) && totalBytes > 0) {
              const pct = Math.min(99, Math.floor((bytes / totalBytes) * 100))
              const now = Date.now()
              if (pct !== this.progress && now - lastEmit >= PROGRESS_EMIT_MS) {
                this.progress = pct
                lastEmit = now
                this.bump()
              }
            }
          }),
          fileStream,
          { signal },
        )
      } catch (err) {
        await rm(partPath, { force: true }).catch(() => {})
        throw err
      }

      const actualSha256 = hash.digest('hex')
      if (actualSha256 !== expectedSha256) {
        await rm(partPath, { force: true }).catch(() => {})
        this.phase = 'error'
        this.errorCode = 'checksum'
        this.progress = null
        this.bump()
        return
      }

      await rename(partPath, finalPath)
      await this.pruneOldVersions(candidate.version)
      this.downloaded = {
        version: candidate.version,
        filePath: finalPath,
        sha256: expectedSha256,
      }
      this.phase = 'ready'
      this.progress = null
      this.bump()
    } catch {
      await rm(partPath, { force: true }).catch(() => {})
      if (signal.aborted || this.closed) return
      writeLog('warn', 'desktop-updates', 'download_failed')
      this.phase = 'error'
      this.errorCode = 'network'
      this.progress = null
      this.bump()
    } finally {
      if (this.activeRequest === controller) this.activeRequest = undefined
    }
  }

  private async pruneOldVersions(keepVersion: string): Promise<void> {
    const entries = await readdir(this.updatesDir, { withFileTypes: true }).catch(() => [])
    for (const entry of entries) {
      if (entry.name === keepVersion) continue
      await rm(join(this.updatesDir, entry.name), { recursive: true, force: true }).catch(() => {})
    }
  }
}
