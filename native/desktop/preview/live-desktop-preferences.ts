// Privileged preferences bypass the ordinary SettingsTools patch surface.
// Only the local workbench's trusted private pipe can invoke these actions.
import { execFile } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { access, lstat } from 'node:fs/promises'
import { constants } from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import { promisify } from 'node:util'
import type { HostToMain } from '@shared/host-control'
import { DEFAULT_EXTERNAL_MCP_SETTINGS } from '@shared/external-mcp'
import type { FileAccessStatus } from '@shared/file-access'
import type { SettingsFile } from '@shared/settings'
import {
  isStopShortcut,
  sameComputerAppGrant,
  type ComputerApp,
  type ComputerHold,
  type ComputerPermission,
  type ComputerPermissionKind,
} from '@shared/computer-use'
import { projectComputerHoldEvent, type LocalComputerControlAction } from './live-computer-control'
import { ComputerDriver, probePermissions } from '../../../src/agent-host/computer/driver'
import { probeFullDiskAccess } from '../../../src/agent-host/file-access/probe'
import type { AgentHost } from '../../../src/agent-host/host'
import type { ComputerHostOptions } from '../../../src/agent-host/host/options'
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
import { addAppBlock, removeAppBlock } from './live-blocked-apps'
import { BrowserSites } from './live-browser-sites'
import { BroughtSites } from './live-desktop-preferences-brought'

import { createRedactor } from '@shared/log/redact'

const redactComputerLog = createRedactor()
function permissionDriver(path: string) {
  return {
    path,
    log(level: 'info' | 'warn' | 'error', message: string) {
      process.stderr.write('[computer ' + level + '] ' + redactComputerLog(message) + '\n')
    },
  }
}

const execFileAsync = promisify(execFile)

const MAC_PRIVACY_PANES: Readonly<Record<ComputerPermissionKind, string>> = {
  accessibility: 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility',
  'screen-recording':
    'x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture',
}

export const DESKTOP_PREFERENCE_ACTIONS = new Set([
  'desktopPermissions',
  'setDesktopPermission',
  'requestComputerPermission',
  'browserSites',
  'removeBrowserSite',
  'broughtSites',
  'removeBroughtSite',
  'forgetComputerApp',
  'blockComputerApp',
  'unblockComputerApp',
  'desktopFolders',
  'setScratchRoot',
  'reviewRemoveSessions',
  'confirmRemoveSessions',
])

export function isDesktopPreferenceAction(action: unknown): boolean {
  return typeof action === 'string' && DESKTOP_PREFERENCE_ACTIONS.has(action)
}

export interface DesktopPreferencesOptions {
  platform?: NodeJS.Platform
  probeMacPermissions?: () => Promise<{ accessibility: boolean; screenRecording: boolean } | null>
  probeFullDiskAccess?: () => Promise<FileAccessStatus>
  requestMacPermission?: (kind: ComputerPermissionKind) => Promise<void>
}

function only(data: Record<string, unknown>, allowed: string[]): void {
  if (Object.keys(data).some((key) => !allowed.includes(key)))
    throw new PreviewError('unexpected_field')
}

export function desktopDefaults(current: SettingsFile) {
  const { agentPasswords, documentProjectFiles, scratchRoot } = current.general
  const { off, disabledGroups, disabledTools, external } = current.mcp.kettu
  const customExternal =
    external &&
    (external.enabled !== DEFAULT_EXTERNAL_MCP_SETTINGS.enabled ||
      external.httpEnabled !== DEFAULT_EXTERNAL_MCP_SETTINGS.httpEnabled ||
      external.port !== DEFAULT_EXTERNAL_MCP_SETTINGS.port)
      ? external
      : undefined
  const builtin =
    off.length || disabledGroups?.length || disabledTools?.length || customExternal
      ? { off, disabledGroups, disabledTools, external: customExternal }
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
      only(builtin as Record<string, unknown>, [
        'off',
        'disabledGroups',
        'disabledTools',
        'external',
      ])
    }
    return mergeSettings(
      current,
      validateSettingsPatch({
        general,
        ...(computerUse !== undefined && { computerUse }),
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
    selfIds: [
      'sh.kettu.app',
      'sh.kettu.gpui',
      'oinas',
      'oinas.exe',
      'kettu',
      'kettu.exe',
      'kettu-desktop',
      'kettu-desktop.exe',
    ],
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

  currentHold(): ComputerHold | null {
    return this.hold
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
    if (this.hold) listener({ ...projectComputerHoldEvent(this.hold) })
    return () => {
      if (this.listener === listener) this.listener = undefined
    }
  }

  handle(message: HostToMain): boolean {
    if (this.closed) return false
    if (message.type === 'host:computer-hold') {
      this.hold = message.hold
      this.listener?.({ ...projectComputerHoldEvent(this.hold) })
      return true
    }
    if (message.type === 'host:computer-app-allow') {
      // Another permission change may revoke the generation while this write
      // waits for earlier settings updates. Never restore that grant later.
      const epoch = this.epoch
      const app = { ...message.app }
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
            if (!next.computerUse.allowedApps.some((item) => sameComputerAppGrant(item, app)))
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

  control(sessionId: string, action: LocalComputerControlAction): void {
    if (!this.host || this.closed || this.hold?.sessionId !== sessionId) {
      throw new PreviewError('operation_restricted')
    }
    this.host.computerControl(sessionId, action)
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
  private readonly appTokens = new Map<string, ComputerApp>()
  private readonly browserSites: BrowserSites
  private readonly broughtSites: BroughtSites
  private readonly platform: NodeJS.Platform
  private readonly probeMacPermissionsOverride?: DesktopPreferencesOptions['probeMacPermissions']
  private readonly probeFullDiskAccessOverride?: DesktopPreferencesOptions['probeFullDiskAccess']
  private readonly requestMacPermissionOverride?: DesktopPreferencesOptions['requestMacPermission']

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: LiveSettings,
    private readonly computer?: LocalComputer,
    options?: DesktopPreferencesOptions,
  ) {
    this.browserSites = new BrowserSites(ctx.profile)
    this.broughtSites = new BroughtSites(ctx.profile)
    this.platform = options?.platform ?? process.platform
    this.probeMacPermissionsOverride = options?.probeMacPermissions
    this.probeFullDiskAccessOverride = options?.probeFullDiskAccess
    this.requestMacPermissionOverride = options?.requestMacPermission
  }

  private async macFullDiskAccess(): Promise<FileAccessStatus | null> {
    if (this.platform !== 'darwin') {
      return null
    }
    try {
      const status = this.probeFullDiskAccessOverride
        ? await this.probeFullDiskAccessOverride()
        : await probeFullDiskAccess({ platform: this.platform })
      return status === 'granted' || status === 'denied' ? status : 'unknown'
    } catch {
      return 'unknown'
    }
  }

  private async macPermissions(): Promise<{
    accessibility: ComputerPermission | null
    screenRecording: ComputerPermission | null
  }> {
    if (this.platform !== 'darwin') {
      return { accessibility: null, screenRecording: null }
    }
    const probe = this.probeMacPermissionsOverride
      ? this.probeMacPermissionsOverride
      : async () => {
          if (!this.computer?.driverStatus().driver) return null
          return probePermissions(permissionDriver(this.computer.options.driverPath))
        }
    try {
      const checked = await probe()
      if (!checked) return { accessibility: 'unknown', screenRecording: 'unknown' }
      return {
        accessibility: checked.accessibility ? 'granted' : 'not-determined',
        screenRecording: checked.screenRecording ? 'granted' : 'not-determined',
      }
    } catch {
      return { accessibility: 'unknown', screenRecording: 'unknown' }
    }
  }

  private async requestMacPermission(kind: ComputerPermissionKind): Promise<void> {
    if (this.platform !== 'darwin') return
    if (this.requestMacPermissionOverride) {
      await this.requestMacPermissionOverride(kind)
      return
    }
    if (this.computer?.driverStatus().driver) {
      const driver = new ComputerDriver(permissionDriver(this.computer.options.driverPath))
      try {
        const result = await driver.call('check_permissions', { prompt: true })
        const found = result.structuredContent as Record<string, unknown> | undefined
        const granted =
          kind === 'accessibility'
            ? found?.accessibility === true
            : found?.screen_recording === true
        if (!result.isError && granted) return
      } catch {
        // Fall through to opening the exact macOS System Settings privacy pane.
      } finally {
        await driver.stop().catch(() => {})
      }
    }
    await execFileAsync('/usr/bin/open', [MAC_PRIVACY_PANES[kind]])
  }

  private async snapshot() {
    const [current, mac, fullDiskAccess] = await Promise.all([
      this.settings.readTrustedSnapshot(),
      this.macPermissions(),
      this.macFullDiskAccess(),
    ])
    const { enabled, allowRemoteAgentAutomation, allowedApps, pauseOnUse, stopShortcut } =
      current.computerUse
    const driver = this.computer?.driverStatus() ?? { driver: false, driverInvalid: false }
    const sessionType =
      this.platform === 'linux'
        ? process.env.WAYLAND_DISPLAY || process.env.XDG_SESSION_TYPE === 'wayland'
          ? 'wayland'
          : process.env.DISPLAY || process.env.XDG_SESSION_TYPE === 'x11'
            ? 'x11'
            : null
        : null
    this.appTokens.clear()
    return {
      ...driver,
      fullDiskAccess,
      accessibility: mac.accessibility,
      screenRecording: mac.screenRecording,
      sessionType,
      enabled,
      allowRemoteAgentAutomation,
      pauseOnUse,
      stopShortcut,
      allowedApps: allowedApps.map((app) => {
        const { id, name } = app
        if (!app.installRoot && !app.publisher) return { id, name }
        // A basename alone cannot distinguish grants for different installations.
        const item = randomBytes(16).toString('hex')
        this.appTokens.set(item, app)
        return { id, name, item }
      }),
      blockedApps: current.computerUse.blockedApps.map(({ id, name }) => ({ id, name })),
      agentPasswords: current.general.agentPasswords,
      documentProjectFiles: current.general.documentProjectFiles,
      artifactsBuiltinMcp: !current.mcp.kettu.disabledGroups?.includes('artifacts'),
    }
  }

  private async folders() {
    const current = await this.settings.readTrustedSnapshot()
    return {
      profile: this.ctx.profile,
      scratchRoot: current.general.scratchRoot,
      scratchSessionSubdirs: current.general.scratchSessionSubdirs,
    }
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
      case 'broughtSites':
      case 'removeBroughtSite':
        return this.broughtSites.handle(data)
      case 'desktopPermissions':
        only(data, ['action'])
        return this.snapshot()
      case 'requestComputerPermission': {
        only(data, ['action', 'kind'])
        const kind = data.kind
        if (kind !== 'accessibility' && kind !== 'screen-recording') {
          throw new PreviewError('invalid_request')
        }
        await this.requestMacPermission(kind)
        return this.snapshot()
      }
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
      case 'blockComputerApp':
      case 'unblockComputerApp': {
        const add = data.action === 'blockComputerApp'
        only(data, add ? ['action', 'id', 'name'] : ['action', 'id'])
        this.computer?.invalidate()
        await this.settings.mutate((current) => {
          const apps = current.computerUse.blockedApps
          const blockedApps = add
            ? addAppBlock(apps, data.id, data.name)
            : removeAppBlock(apps, data.id)
          return mergeSettings(current, validateSettingsPatch({ computerUse: { blockedApps } }))
        })
        return this.snapshot()
      }
      case 'forgetComputerApp': {
        only(data, ['action', 'id', 'item'])
        if (typeof data.id !== 'string' || !data.id) throw new PreviewError('invalid_request')
        const target =
          data.item === undefined
            ? { id: data.id }
            : typeof data.item === 'string'
              ? this.appTokens.get(data.item)
              : undefined
        if (!target || target.id !== data.id) throw new PreviewError('operation_restricted')
        this.computer?.invalidate()
        await this.settings.mutate((current) => {
          const previous = current.computerUse.allowedApps
          const remaining = previous.filter((app) => !sameComputerAppGrant(app, target))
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
        await this.settings.mutate(async (current) => {
          try {
            await assertSafeScratchRootOnDisk(path, {
              directMode: !current.general.scratchSessionSubdirs,
              userDataPath: this.ctx.profile,
            })
            if (path && !(await lstat(path)).isDirectory())
              throw new PreviewError('invalid_request')
            return mergeSettings(
              current,
              validateSettingsPatch({
                general: {
                  scratchRoot: path,
                  ...(path === null ? { scratchSessionSubdirs: true } : {}),
                },
              }),
            )
          } catch {
            throw new PreviewError('invalid_request')
          }
        })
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
