// Privileged preferences bypass the ordinary SettingsTools patch surface.
// Only the local workbench's trusted private pipe can invoke these actions.
import { access, lstat } from 'node:fs/promises'
import { constants } from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import type { HostToMain } from '@shared/host-control'
import type { SettingsFile } from '@shared/settings'
import { isStopShortcut, type ComputerHold } from '@shared/computer-use'
import type { AgentHost, ComputerHostOptions } from '../../../src/agent-host/host'
import {
  assertSafeScratchRootOnDisk,
  mergeSettings,
  validateSettingsPatch,
  withAllowedComputerApp,
} from '../../../src/host-services/settings-schema'
import type { LiveSettings } from './live-settings'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'
import { verifyInstalledDriver } from './package-cua-driver.mjs'
import { BrowserSites } from './live-browser-sites'

function only(data: Record<string, unknown>, allowed: string[]): void {
  if (Object.keys(data).some((key) => !allowed.includes(key)))
    throw new PreviewError('unexpected_field')
}

export function desktopDefaults(current: SettingsFile) {
  const { agentPasswords, documentProjectFiles, scratchRoot } = current.general
  const { off, disabledGroups, disabledTools } = current.mcp.kettu
  const builtin =
    off.length || disabledGroups?.length || disabledTools?.length
      ? { off, disabledGroups, disabledTools }
      : undefined
  return {
    agentPasswords,
    documentProjectFiles,
    scratchRoot,
    computerUse: current.computerUse,
    builtin,
  }
}

export function restoreDesktopPreferences(current: SettingsFile, raw: unknown): SettingsFile {
  try {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new Error()
    const data = raw as Record<string, unknown>
    only(data, ['agentPasswords', 'documentProjectFiles', 'scratchRoot', 'computerUse', 'builtin'])
    const { computerUse, builtin, ...general } = data
    if (builtin !== undefined) {
      if (!builtin || typeof builtin !== 'object' || Array.isArray(builtin)) throw new Error()
      only(builtin as Record<string, unknown>, ['off', 'disabledGroups', 'disabledTools'])
    }
    return mergeSettings(
      current,
      validateSettingsPatch({
        general,
        computerUse,
        ...(builtin !== undefined && { mcp: { kettu: builtin } }),
      }),
    )
  } catch {
    throw new PreviewError('host_start_failed')
  }
}

export function desktopDriver(
  entry = process.argv[1] || '',
  platform = process.platform,
): ComputerHostOptions {
  const runtime = dirname(resolve(entry))
  const resources =
    basename(entry) === 'run-live.mjs' ? resolve(runtime, '../../../resources') : runtime
  return {
    driverPath: join(
      resources,
      'cua-driver',
      platform === 'win32' ? 'cua-driver.exe' : 'cua-driver',
    ),
    selfPid: process.ppid,
    selfIds: ['sh.kettu.app', 'kettu', 'kettu.exe', 'kettu-desktop', 'kettu-desktop.exe'],
  }
}

async function available(path: string): Promise<boolean> {
  try {
    const [dir, file] = await Promise.all([lstat(dirname(path)), lstat(path)])
    if (!dir.isDirectory() || dir.isSymbolicLink() || !file.isFile() || file.isSymbolicLink())
      return false
    await access(path, constants.X_OK)
    return true
  } catch (error) {
    if (['ENOENT', 'EACCES', 'ENOTDIR'].includes((error as NodeJS.ErrnoException).code ?? ''))
      return false
    throw new PreviewError('request_failed')
  }
}

export class LocalComputer {
  private hold: ComputerHold | null = null
  private listener?: (event: Record<string, unknown>) => void
  private host?: Pick<AgentHost, 'computerControl'> & {
    sessions: Pick<AgentHost['sessions'], 'computerRefusal'>
  }
  private driverAvailable = false
  private invalid = false
  private epoch = 1
  private writes = Promise.resolve()
  private closed = false

  constructor(
    private readonly settings: LiveSettings,
    readonly options = desktopDriver(),
  ) {}

  async prepare(): Promise<boolean> {
    try {
      this.driverAvailable =
        (await verifyInstalledDriver(dirname(this.options.driverPath))) &&
        (await available(this.options.driverPath))
      this.invalid = false
    } catch {
      // Surface incomplete, linked or changed installations separately from a missing driver.
      this.driverAvailable = false
      this.invalid = true
    }
    return this.driverAvailable
  }

  driverStatus() {
    return { driver: this.driverAvailable, driverInvalid: this.invalid }
  }

  bind(host: NonNullable<LocalComputer['host']>): void {
    this.host = host
  }

  invalidate(): void {
    this.epoch += 1
  }

  generation(sessionId: string): number | undefined {
    if (
      this.closed ||
      !this.host ||
      !this.driverAvailable ||
      !this.settings.snapshot().computerUse.enabled ||
      this.host.sessions.computerRefusal(sessionId) !== null
    )
      return undefined
    return this.epoch
  }

  listen(listener: (event: Record<string, unknown>) => void): () => void {
    this.listener = listener
    if (this.hold) listener({ event: 'computerHold', held: true })
    return () => {
      if (this.listener === listener) this.listener = undefined
    }
  }

  handle(message: HostToMain): boolean {
    if (this.closed) return false
    if (message.type === 'host:computer-hold') {
      this.hold = message.hold
      this.listener?.({ event: 'computerHold', held: !!this.hold })
      return true
    }
    if (message.type === 'host:computer-app-allow') {
      // Another permission change may revoke the generation while this write
      // waits for earlier settings updates. Never restore that grant later.
      const epoch = this.epoch
      const app = { id: message.app.id, name: message.app.name }
      this.writes = this.writes
        .then(async () => {
          await this.settings.mutate((current) => {
            if (
              this.closed ||
              !this.host ||
              !this.driverAvailable ||
              epoch !== this.epoch ||
              !current.computerUse.enabled
            ) {
              throw new PreviewError('operation_restricted')
            }
            const next = withAllowedComputerApp(current, app)
            if (!next.computerUse.allowedApps.some((item) => item.id === app.id))
              throw new PreviewError('operation_restricted')
            return next
          })
          this.listener?.({ event: 'computerAppsChanged' })
        })
        .catch(() => this.listener?.({ event: 'computerAppError' }))
      return true
    }
    return false
  }

  async canApprove(sessionId: string, epoch: number): Promise<boolean> {
    if (this.generation(sessionId) !== epoch) return false
    if (!(await this.prepare())) {
      this.driverAvailable = false
      this.invalidate()
      return false
    }
    return this.generation(sessionId) === epoch
  }

  stop() {
    if (!this.host || this.closed) throw new PreviewError('operation_restricted')
    this.invalidate()
    if (this.hold) this.host.computerControl(this.hold.sessionId, 'stop')
    return { stopped: true }
  }

  async close(): Promise<void> {
    this.closed = true
    this.listener = undefined
    await this.writes
    this.host = undefined
  }
}

export class DesktopPreferences {
  private challenge?: { sequence: number; ids: string[]; expires: number }
  private sequence = 0
  private readonly browserSites: BrowserSites
  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: LiveSettings,
    private readonly computer?: LocalComputer,
  ) {
    this.browserSites = new BrowserSites(ctx.profile)
  }

  private async snapshot() {
    const current = await this.settings.readTrustedSnapshot()
    const { enabled, allowRemoteAgentAutomation, allowedApps, pauseOnUse, stopShortcut } =
      current.computerUse
    const driver = this.computer?.driverStatus() ?? { driver: false, driverInvalid: false }
    const sessionType =
      process.platform === 'linux'
        ? process.env.WAYLAND_DISPLAY || process.env.XDG_SESSION_TYPE === 'wayland'
          ? 'wayland'
          : process.env.DISPLAY || process.env.XDG_SESSION_TYPE === 'x11'
            ? 'x11'
            : null
        : null
    return {
      ...driver,
      sessionType,
      enabled,
      allowRemoteAgentAutomation,
      pauseOnUse,
      stopShortcut,
      allowedApps: allowedApps.map(({ id, name }) => ({ id, name })),
      agentPasswords: current.general.agentPasswords,
      documentProjectFiles: current.general.documentProjectFiles,
      artifactsBuiltinMcp: !current.mcp.kettu.disabledGroups?.includes('artifacts'),
    }
  }

  private async folders() {
    const current = await this.settings.readTrustedSnapshot()
    return { profile: this.ctx.profile, scratchRoot: current.general.scratchRoot }
  }

  private async ids() {
    const all = await this.ctx.port.request('sessions.list', {})
    return all.map((entry) => entry.id).sort()
  }

  async handle(data: Record<string, unknown>): Promise<unknown> {
    switch (data.action) {
      case 'browserSites':
      case 'removeBrowserSite':
        return this.browserSites.handle(data)
      case 'desktopPermissions':
        only(data, ['action'])
        return this.snapshot()
      case 'setDesktopPermission': {
        only(data, ['action', 'field', 'value', 'confirmed'])
        const { field, value } = data
        if (typeof field !== 'string') throw new PreviewError('invalid_request')
        if (field === 'stopShortcut') {
          if (!isStopShortcut(value)) throw new PreviewError('invalid_request')
        } else if (
          typeof value !== 'boolean' ||
          ![
            'enabled',
            'allowRemoteAgentAutomation',
            'pauseOnUse',
            'agentPasswords',
            'documentProjectFiles',
          ].includes(field)
        ) {
          throw new PreviewError('invalid_request')
        }
        if (
          value === true &&
          (field === 'allowRemoteAgentAutomation' || field === 'agentPasswords') &&
          data.confirmed !== true
        ) {
          throw new PreviewError('operation_restricted')
        }
        if (field === 'enabled' || field === 'allowRemoteAgentAutomation')
          this.computer?.invalidate()
        const section =
          field === 'agentPasswords' || field === 'documentProjectFiles' ? 'general' : 'computerUse'
        await this.settings.mutate((current) =>
          mergeSettings(current, validateSettingsPatch({ [section]: { [field]: value } })),
        )
        return this.snapshot()
      }
      case 'forgetComputerApp': {
        only(data, ['action', 'id'])
        if (typeof data.id !== 'string' || !data.id) throw new PreviewError('invalid_request')
        this.computer?.invalidate()
        await this.settings.mutate((current) => {
          const previous = current.computerUse.allowedApps
          const remaining = previous.filter((app) => app.id !== data.id)
          if (previous.length === remaining.length) throw new PreviewError('not_found')
          return mergeSettings(
            current,
            validateSettingsPatch({ computerUse: { allowedApps: remaining } }),
          )
        })
        return this.snapshot()
      }
      case 'desktopFolders':
        only(data, ['action'])
        return this.folders()
      case 'setScratchRoot': {
        only(data, ['action', 'path'])
        const path = data.path
        if (path !== null && (typeof path !== 'string' || path.length > 4096))
          throw new PreviewError('invalid_request')
        try {
          await assertSafeScratchRootOnDisk(path)
          if (path && !(await lstat(path)).isDirectory()) throw new PreviewError('invalid_request')
        } catch {
          throw new PreviewError('invalid_request')
        }
        await this.settings.mutate((current) =>
          mergeSettings(current, validateSettingsPatch({ general: { scratchRoot: path } })),
        )
        return this.folders()
      }
      case 'reviewRemoveSessions': {
        only(data, ['action'])
        this.challenge = undefined
        const ids = await this.ids()
        const sequence = ++this.sequence
        if (ids.length) this.challenge = { sequence, ids, expires: Date.now() + 60_000 }
        return { sequence, count: ids.length }
      }
      case 'confirmRemoveSessions': {
        only(data, ['action', 'sequence', 'count', 'confirmed'])
        const review = this.challenge
        this.challenge = undefined
        if (
          !review ||
          Date.now() > review.expires ||
          data.sequence !== review.sequence ||
          data.count !== review.ids.length ||
          data.confirmed !== true
        )
          throw new PreviewError('operation_restricted')
        const ids = await this.ids()
        if (ids.length !== review.ids.length || ids.some((id, i) => id !== review.ids[i]))
          throw new PreviewError('conflict')
        await this.ctx.port.request('sessions.removeAll', undefined)
        return { removed: ids.length }
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }
}
