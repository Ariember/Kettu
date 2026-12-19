// The connector updater sees only versions of installed offline builds. No
// browser account, profile ID, local path, release URL or error text is sent
// back to GPUI or included in a network request.
import { join } from 'node:path'
import { version } from '../../../package.json'
import type { ExternalExtensionInstance } from '@shared/browser'
import {
  BROWSER_EXTENSION_GITHUB_LATEST_API_URL,
  parseBrowserExtensionReleaseNotes,
  isBrowserExtensionDownloadTarget,
  normalizeExtensionVersion,
} from '@shared/browser-extension-updates'
import { writeLog } from '@shared/log/process-log'
import { applyProxy } from '../../../src/agent-host/shell-env'
import { proxyFetch, type Fetch } from '../../../src/agent-host/proxy-fetch'
import { BrowserExtensionUpdater } from '../../../src/host-services/browser/extension-updates'
import { localFile } from '../../../src/host-services/browser/native-messaging'
import { DOWNLOADS_URL } from '../../../src/host-services/update-sources'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import { revealLocalPath } from './live-file-actions'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

export interface UpdateOptions {
  settings: Pick<LiveSettings, 'snapshot' | 'onCloudDisable'>
  locale(): string
  fetch?: Fetch
  reveal?: (path: string) => Promise<boolean>
}

type Lists = () => ExternalExtensionInstance[]

function allowed(raw: string, mirror: boolean, redirected: boolean): boolean {
  const url = URL.parse(raw)
  if (!url || url.protocol !== 'https:' || url.username || url.password || url.port || url.hash)
    return false
  if (redirected)
    return (
      url.hostname === 'release-assets.githubusercontent.com' ||
      url.hostname === 'objects.githubusercontent.com'
    )
  return (
    raw === BROWSER_EXTENSION_GITHUB_LATEST_API_URL ||
    (url.origin === 'https://github.com' &&
      url.pathname.startsWith('/KettuAI/browser-extension/releases/download/')) ||
    (mirror && url.origin === DOWNLOADS_URL && url.pathname.startsWith('/browser-extension/'))
  )
}

export class BrowserReleases {
  private readonly updater: BrowserExtensionUpdater
  private readonly shutdown = new AbortController()
  private readonly unsubscribe: () => void
  private source = new AbortController()
  private readonly file: string
  private dismissed: string | null = null
  private reviewedVersion?: string
  private readonly known = new Set<string>()
  private revealPath?: string
  private saving: Promise<void> = Promise.resolve()
  private saveFailed = false
  private preferencesUnavailable = false

  constructor(
    private readonly opts: UpdateOptions,
    profile: string,
    private readonly folder: string,
    private readonly instances: Lists,
    changed: () => void,
  ) {
    this.file = join(profile, 'gpui-browser-extension.json')
    const platform =
      process.platform === 'darwin' || process.platform === 'win32' ? process.platform : 'linux'
    const send =
      opts.fetch ??
      proxyFetch(() => applyProxy(process.env, opts.settings.snapshot().proxy, platform), platform)
    this.updater = new BrowserExtensionUpdater({
      appVersion: version,
      platform: process.platform,
      arch: process.arch,
      fetch: async (url, init) => {
        const settings = opts.settings.snapshot()
        if (!allowed(url, settings.cloud.enabled && settings.updates.source === 'auto', false))
          throw new PreviewError('operation_restricted')
        const signal = AbortSignal.any([
          this.source.signal,
          this.shutdown.signal,
          ...(init?.signal ? [init.signal] : []),
        ])
        const options: RequestInit = {
          ...init,
          signal,
          credentials: 'omit',
          referrerPolicy: 'no-referrer',
          redirect: 'manual',
        }
        const response = await send(url, options)
        if (![301, 302, 303, 307, 308].includes(response.status)) return response
        const target = response.headers.get('location')
        await response.body?.cancel()
        if (!url.startsWith('https://github.com/') || !target || !allowed(target, false, true))
          throw new PreviewError('operation_restricted')
        return send(target, { ...options, redirect: 'error' })
      },
      settings: () => opts.settings.snapshot(),
      appState: {
        get: () => ({ dismissedBrowserExtensionUpdate: this.dismissed }),
        update: (patch) => {
          const value = patch.dismissedBrowserExtensionUpdate
          this.saving = this.saving
            .then(async () => {
              await localFile(this.file)
              await localFile(this.file + '.tmp')
              await writeFileAtomic(this.file, JSON.stringify({ dismissed: value }), 0o600)
              this.dismissed = value
              this.saveFailed = false
            })
            .catch(() => {
              this.saveFailed = true
              writeLog('warn', 'browser-extension', 'preferences_unavailable')
            })
            .then(changed)
        },
      },
      listInstances: instances,
      downloadsDir: () => folder,
      revealPath: (path) => {
        this.revealPath = path
      },
      onChanged: changed,
      log: (level) => writeLog(level, 'browser-extension', 'release_source_unavailable'),
    })
    this.unsubscribe = opts.settings.onCloudDisable(() => {
      this.source.abort()
      this.source = new AbortController()
      this.updater.settingsChanged()
    })
  }

  async start() {
    try {
      await this.readPreferences()
      this.preferencesUnavailable = false
    } catch {
      // A broken update preference cannot disable the registered native host.
      // Keep the invalid file intact and pause checks until an explicit retry.
      this.preferencesUnavailable = true
      writeLog('warn', 'browser-extension', 'preferences_unavailable')
      return
    }
    if (!this.shutdown.signal.aborted) this.updater.start()
  }

  private async readPreferences() {
    if (await localFile(this.file)) {
      const saved = await readJsonFile(this.file)
      if (
        saved.kind !== 'ok' ||
        !saved.value ||
        typeof saved.value !== 'object' ||
        !('dismissed' in saved.value)
      )
        throw new PreviewError('request_failed')
      const value = saved.value.dismissed
      this.dismissed = normalizeExtensionVersion(value)
      if (value !== null && !this.dismissed) throw new PreviewError('request_failed')
    } else this.dismissed = null
  }

  async close() {
    this.unsubscribe()
    this.shutdown.abort()
    this.updater.stop()
    await this.saving
  }

  change(event: 'connect' | 'disconnect') {
    if (!this.shutdown.signal.aborted && !this.preferencesUnavailable)
      this.updater.handleConnectionsChanged(event)
  }

  async action(command: string, target: unknown) {
    const s = this.updater.getStatus()
    if (command === 'check') {
      if (!s.hasOfflineExtension) throw new PreviewError('operation_restricted')
      if (this.preferencesUnavailable) await this.start()
      if (this.preferencesUnavailable || this.shutdown.signal.aborted)
        throw new PreviewError('request_failed')
      await this.updater.check({ manual: true })
      return
    }
    if (!s.latest || this.reviewedVersion !== s.latest.version) throw new PreviewError('conflict')
    if (command === 'reveal') {
      if (
        s.download.state !== 'downloaded' ||
        s.download.version !== s.latest.version ||
        !this.updater.revealDownload()
      )
        throw new PreviewError('operation_restricted')
      const path = this.revealPath
      if (
        !path ||
        !(await localFile(path)) ||
        !(await (this.opts.reveal?.(path) ??
          revealLocalPath(path, false, { signal: this.shutdown.signal })))
      )
        throw new PreviewError('request_failed')
      return
    }
    if (command === 'dismiss') {
      if (!s.outdatedInstances.length) throw new PreviewError('conflict')
      this.updater.dismiss(this.reviewedVersion)
      await this.saving
      if (this.saveFailed) throw new PreviewError('request_failed')
      return
    }
    if (
      command !== 'download' ||
      !isBrowserExtensionDownloadTarget(target) ||
      !this.known.has(target) ||
      !s.outdatedInstances.some((i) => i.target === target)
    )
      throw new PreviewError('conflict')
    await localFile(this.folder, true)
    await this.updater.downloadUpdate(target)
  }

  snapshot() {
    const state = this.updater.getStatus()
    const release = state.latest
    this.reviewedVersion = release?.version
    this.known.clear()
    if (!state.hasOfflineExtension && !release) return
    const instances = this.instances()
    const outdated = state.outdatedInstances.map((i) => {
      this.known.add(i.target)
      return { index: instances.findIndex((p) => p.instanceId === i.instanceId), target: i.target }
    })
    const download = state.download
    return {
      checking: state.checking,
      failed: !!state.error || this.preferencesUnavailable || this.saveFailed,
      preferencesError: this.preferencesUnavailable || this.saveFailed,
      offline: state.hasOfflineExtension,
      version: release?.version,
      published: release?.publishedAt ?? undefined,
      dismissed: !!release && release.version === this.dismissed,
      notes: parseBrowserExtensionReleaseNotes(release?.notes, this.opts.locale())
        .slice(0, 8)
        .map((item) =>
          Array.from([item.title, item.text].filter(Boolean).join(' ').replaceAll('\0', ''))
            .slice(0, 500)
            .join(''),
        ),
      outdated,
      download: download.version === release?.version ? download.state : 'idle',
      target: download.version === release?.version ? (download.target ?? undefined) : undefined,
      verified: download.sha256Verified && download.version === release?.version,
      source: download.source ?? undefined,
      hashed: [...this.known]
        .filter(isBrowserExtensionDownloadTarget)
        .filter(
          (t) => !!(release?.assets[t] ?? release?.assets.chrome ?? release?.assets.edge)?.sha256,
        ),
    }
  }
}
