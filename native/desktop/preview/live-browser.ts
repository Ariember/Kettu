// Local-only management for the Browser settings page. The renderer may
// select a reviewed profile by position, never an IPC address, path or ID.
import { join, isAbsolute } from 'node:path'
import { filterRemainingInstalledBrowsers } from '@shared/browser'
import { version } from '../../../package.json'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import {
  detectDesktopBrowsers,
  type AutoConnectEnv,
} from '../../../src/host-services/browser/autoconnect-port'
import { BrowserConnectionTest } from '../../../src/host-services/browser/connection-test'
import {
  ExtensionServer,
  type ExtensionConnection,
} from '../../../src/host-services/browser/extension-server'
import {
  currentNativeHostEnv,
  connectDescriptorPath,
  localFile,
  registeredBrowsers,
  registerNativeMessagingHosts,
  stableNativeHostDir,
  type NativeHostEnv,
} from '../../../src/host-services/browser/native-messaging'
import { PreviewError } from './protocol'
import {
  ExternalBrowserHost,
  LiveSessionBrowserService,
  getExternalBrowserHost,
  registerExternalBrowserHost,
  unregisterExternalBrowserHost,
} from './live-browser-external'
import { BrowserReleases, type UpdateOptions } from './live-browser-updates'

export {
  ExternalBrowserHost,
  LiveSessionBrowserService,
  getExternalBrowserHost,
  registerExternalBrowserHost,
  unregisterExternalBrowserHost,
}

type Command =
  | 'status'
  | 'register'
  | 'test'
  | 'disconnect'
  | 'prefer'
  | 'ping'
  | 'check'
  | 'download'
  | 'dismiss'
  | 'reveal'

interface ConnectorOptions {
  profile: string
  binary: string
  changed(): void
  env?: NativeHostEnv
  transport?: 'tcp' | 'unix'
  programs?: string[]
  releases?: UpdateOptions
}

function request(data: Record<string, unknown>): Command {
  const keys = Object.keys(data)
  const command = data.command
  if (Object.hasOwn(data, 'command') && data.action === 'browserConnection') {
    if (
      keys.includes('revision') &&
      typeof data.revision === 'number' &&
      Number.isSafeInteger(data.revision) &&
      data.revision > 0
    ) {
      if (
        keys.length === 3 &&
        (command === 'check' || command === 'dismiss' || command === 'reveal')
      )
        return command
      if (
        keys.length === 4 &&
        command === 'download' &&
        keys.includes('target') &&
        (data.target === 'edge' || data.target === 'chrome')
      )
        return command
    }
    if (
      keys.length === 2 &&
      (command === 'status' || command === 'disconnect' || command === 'test')
    )
      return command
    if (
      keys.length === 3 &&
      command === 'register' &&
      Object.hasOwn(data, 'confirmed') &&
      data.confirmed === true
    )
      return command
    if (
      keys.length === 4 &&
      (command === 'ping' || command === 'prefer') &&
      keys.includes('index') &&
      keys.includes('revision') &&
      typeof data.index === 'number' &&
      Number.isSafeInteger(data.index) &&
      data.index >= 0 &&
      typeof data.revision === 'number' &&
      Number.isSafeInteger(data.revision) &&
      data.revision > 0
    )
      return command
  }
  throw new PreviewError('invalid_request')
}

const display = (text: string, limit = 80) =>
  Array.from(text)
    .filter((c) => c >= ' ' && c !== '\x7f' && !/[\u0080-\u009f\u202a-\u202e\u2066-\u2069]/.test(c))
    .slice(0, limit)
    .join('')
    .trim()

export class BrowserConnections {
  private readonly env: NativeHostEnv
  private readonly auto: AutoConnectEnv
  private readonly file: string
  private readonly probe: BrowserConnectionTest
  private readonly server: ExtensionServer
  private readonly sharedHost?: ExternalBrowserHost
  private readonly unsubscribeShared?: () => void
  private readonly releases?: BrowserReleases
  private closed = false
  private revision = 0
  private reviewed: ExtensionConnection[] = []
  private registrations: string[] = []
  private issue?: 'occupied' | 'registration' | 'profile'
  private readonly ready: Promise<void>
  private pending?: Promise<unknown>

  constructor(private readonly opts: ConnectorOptions) {
    if (!isAbsolute(opts.profile) || !isAbsolute(opts.binary))
      throw new PreviewError('operation_restricted')
    this.file = join(opts.profile, 'gpui-browser-connector.json')
    const env = (this.env = opts.env ?? currentNativeHostEnv())
    this.auto = {
      platform: env.platform,
      home: env.home,
      localAppData: env.localAppData,
      configHome: env.xdgConfigHome,
      programFiles:
        opts.programs ??
        [process.env.ProgramFiles, process.env['ProgramFiles(x86)']].filter(
          (p): p is string => !!p && isAbsolute(p),
        ),
    }
    const changed = () => {
      if (!this.closed) this.opts.changed()
    }
    this.probe = new BrowserConnectionTest(this.auto, changed)
    const shared = getExternalBrowserHost(opts.profile)
    if (shared) {
      this.sharedHost = shared
      this.server = shared.extensionServer
      this.unsubscribeShared = shared.subscribeConnectionEvents((event) => {
        if (event === 'connect' || event === 'disconnect') this.releases?.change(event)
        changed()
      })
    } else {
      this.server = new ExtensionServer({
        env,
        appVersion: version,
        transport: opts.transport,
        events: {
          onConnect: () => {
            this.releases?.change('connect')
            changed()
          },
          onDisconnect: () => {
            this.releases?.change('disconnect')
            changed()
          },
          onUserAction: (_, action) => {
            if (action === 'renameProfile') changed()
          },
        },
      })
    }
    if (opts.releases) {
      this.releases = new BrowserReleases(
        opts.releases,
        opts.profile,
        join(env.home, 'Downloads'),
        () =>
          this.server.listConnections().map((c) => ({
            instanceId: c.instanceId,
            profileName: c.profileName,
            browserId: c.browserId,
            browserName: c.browserName,
            browserVersion: c.browserVersion,
            extensionVersion: c.extensionVersion,
            extensionId: c.extensionId,
            activeTabs: 0,
            isDefault: this.server.getDefaultInstanceId() === c.instanceId,
          })),
        changed,
      )
    }
    this.ready = this.resume().catch(() => {
      this.issue = 'profile'
    })
  }

  private async resume() {
    await this.releases?.start()
    if (!(await localFile(this.file))) return
    const saved = await readJsonFile(this.file)
    if (
      saved.kind !== 'ok' ||
      !saved.value ||
      typeof saved.value !== 'object' ||
      !('enabled' in saved.value) ||
      saved.value.enabled !== true
    ) {
      this.issue = 'profile'
      return
    }
    this.registrations = await registeredBrowsers(this.opts.binary, this.env)
    if (this.registrations.length > 0 && !this.closed) await this.listen(false)
  }

  private async listen(register: boolean) {
    if (this.closed) return
    let startedHere = false
    try {
      await localFile(stableNativeHostDir(this.env), true)
      await localFile(connectDescriptorPath(this.env))
      if (!this.server.isListening) {
        await this.server.start()
        startedHere = true
      }
      if (this.closed) return
      if (register) {
        if (!(await localFile(this.opts.binary))) throw new Error('Missing native messaging helper')
        const result = await registerNativeMessagingHosts({
          sourceBinaryPath: this.opts.binary,
          env: this.env,
          registerAllIfMissing: true,
        })
        if (!result.hostPath || !result.registeredBrowsers.length || result.error)
          throw new Error('Registration failed')
        this.registrations = result.registeredBrowsers
        this.sharedHost?.setNativeHostRegistrations(result.hostPath, result.registeredBrowsers)
        await localFile(this.file)
        await localFile(this.file + '.tmp')
        await writeFileAtomic(this.file, JSON.stringify({ enabled: true }), 0o600)
      }
      this.issue = undefined
    } catch (error) {
      this.issue =
        (error as NodeJS.ErrnoException)?.code === 'EADDRINUSE' ? 'occupied' : 'registration'
      if (startedHere || !this.sharedHost) {
        await this.server.close()
      }
    }
  }

  async close() {
    this.closed = true
    this.reviewed = []
    this.unsubscribeShared?.()
    this.probe.close()
    await this.releases?.close()
    await this.ready
    await this.pending
    if (!this.sharedHost) {
      await this.server.close()
    }
  }

  async handle(data: Record<string, unknown>) {
    if (this.closed) throw new PreviewError('operation_restricted')
    const command = request(data)
    if (this.pending) throw new PreviewError('session_busy')
    const task = this.run(command, data)
    this.pending = task.then(
      () => {},
      () => {},
    )
    try {
      return await task
    } finally {
      this.pending = undefined
    }
  }

  private async run(command: Command, data: Record<string, unknown>) {
    await this.ready
    if (this.closed) throw new PreviewError('operation_restricted')
    let ping: { index: number; latency?: number } | undefined
    if (
      command === 'check' ||
      command === 'download' ||
      command === 'dismiss' ||
      command === 'reveal'
    ) {
      if (!this.releases) throw new PreviewError('operation_restricted')
      if (this.revision !== data.revision) throw new PreviewError('conflict')
      await this.releases.action(command, data.target)
    }
    if (command === 'register') await this.listen(true)
    if (command === 'disconnect') {
      this.probe.disconnect()
      this.sharedHost?.disconnectDirect()
    }
    if (command === 'test') await this.probe.test()
    if (command === 'prefer' || command === 'ping') {
      const index = Number(data.index)
      const profile = this.reviewed[index]
      if (
        !profile ||
        data.revision !== this.revision ||
        this.server.getConnection(profile.instanceId) !== profile
      )
        throw new PreviewError('conflict')
      if (command === 'prefer') {
        if (!this.server.setDefaultInstanceId(profile.instanceId))
          throw new PreviewError('conflict')
      } else {
        ping = { index }
        try {
          ping.latency = Math.max(0, await profile.ping())
        } catch {
          /* A failed ping has no latency and renders a specific error. */
        }
        if (this.server.listConnections()[index] !== profile) throw new PreviewError('conflict')
      }
    }
    const [installed, direct] = await Promise.all([
      detectDesktopBrowsers(this.auto),
      this.probe.status(),
    ])
    if (this.closed) throw new PreviewError('operation_restricted')
    const connections = this.server.listConnections()
    const preferred = this.server.getDefaultInstanceId()
    const remaining = new Set(filterRemainingInstalledBrowsers(installed, connections, true))
    const profiles = connections.map((c) => ({
      browser: display(c.browserName) || 'Chromium',
      name: display(c.profileName) || 'Default',
      extension: display(c.extensionVersion, 40),
      preferred: preferred === c.instanceId,
    }))
    this.reviewed = connections
    return {
      action: 'browserConnection',
      revision: ++this.revision,
      registered: this.server.isListening,
      updates: this.releases?.snapshot(),
      ...(this.issue && { issue: this.issue }),
      direct,
      profiles,
      ...(ping && { ping }),
      installed: installed
        .filter((b) => b.installed)
        .map((b) => ({
          name: b.name,
          ready: b.devToolsActivePortFound,
          registered: this.server.isListening && this.registrations.includes(b.name),
          represented: !remaining.has(b),
        })),
    }
  }
}
