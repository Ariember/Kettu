// Each service translates a small set of validated UI actions. No host method name,
// session key, filesystem root or account object is accepted directly from the wire.
import { execFile } from 'node:child_process'
import { join } from 'node:path'
import { promisify } from 'node:util'
import { platform as localPlatform } from 'node:process'
import { version as PACKAGE_VERSION } from '../../../package.json'
import type { HostEvent } from '@shared/agent-host'
import type { AgentId } from '@shared/agents'
import type { Locale } from '@shared/locale'
import type { SessionView, ThreadEntry } from '@shared/thread'
import type { AgentHost } from '../../../src/agent-host/host'
import { createStorageCleanupService } from '../../../src/host-services/storage-cleanup'
import { hasNetwork, type AutoSyncEnvironment } from '../../../src/host-services/sync/auto-sync'
import { AccountService } from './live-account'
import { LiveSyncRelay } from './live-sync-relay'
import { LiveArtifactSharing, isArtifactSharingAction } from './live-artifact-sharing'
import { AttachmentsService } from './live-attachments'
import { CommandsService } from './live-commands'
import type { LiveDeviceHost } from './live-device-host'
import type { LiveDiagnostics } from './live-diagnostics'
import type { LocalComputer } from './live-desktop-preferences'
import { HostingService } from './live-hosting'
import { acceptDirect, type DirectResume } from './live-loopback'
import { parseHostingPresenceRequest } from './live-hosting-notifications'
import { MigrationService } from './live-migration'
import type { LiveMarketCalls } from './live-market-calls'
import type { LiveMcpInstall } from './live-mcp-install'
import type { LiveNative } from './live-native'
import { LiveProviderBridgeService } from './live-provider-bridge'
import { ProjectsService, type ProjectDirectory } from './live-projects'
import {
  parseHostsDesktopResume,
  type GitResume,
  type HostsDesktopResume,
  type Resume,
} from './live-sidecar'
import { parseViewerResume, VIEWER_TTL_MS, type ViewerResume } from './live-viewer-resume'
import type { LiveResponse, ServiceName, ServiceRequest } from './live-protocol'
import { RecoveryService } from './live-recovery'
import { RemindersService } from './live-reminders'
import { RemoteHub, type RemoteTerminalPort } from './live-remote-hub'
import type { LiveRemoteTunnelsOptions } from './live-remote-tunnels'
import type { ReviewServiceOptions } from './live-review'
import { SessionsService } from './live-sessions'
import { SettingsService, type LiveSettings } from './live-settings'
import { LiveSessionBrowserService, getExternalBrowserHost } from './live-browser-external'
import { SshService, type LiveSsh } from './live-ssh'
import type { TerminalService } from './live-terminal'
import type { LiveTerminalBinding, TerminalAgentService } from './live-terminal-binding'
import { ALLOWED_REMOTE_SERVICES } from './live-protocol'
import { ComputerControlService } from './live-computer-control'
import type { RemoteMarketAdmin } from './live-market-servers'
import { PreviewError, toSafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export interface DesktopRuntime {
  gitWriter?: Pick<
    import('../../../src/agent-host/host').AgentHost,
    'writeGitCommitMessage' | 'writeGitPullRequestDraft'
  >
  remoteClipboard?: import('@shared/remote-desktop-clipboard').RemoteDesktopOwnClipboard
  onHostAccount?(
    id: string | null,
    market: import('@shared/market-publish').MarketAccount | null,
  ): void
  onWebhookChange?(): void
  profile: string
  settings: LiveSettings
  agentsReady(): Promise<void>
  hostId?(): Promise<string | null> | string | null
  flushSyncedChanges?(): void
  hostReady?(): boolean
  autoSync?: AutoSyncEnvironment & { folders?: readonly string[] }
  bringToFront?(): void
  onShowWindow?(listener: () => void): () => void
  onSystemResume?(listener: () => void): () => void
  onSyncedDataChanged?(listener: () => void): () => void
  watchAgentOptions?(agent: AgentId, project: string | null, changed: () => void): () => void
  remoteHub?: RemoteHub
  tunnelsOptions?: LiveRemoteTunnelsOptions
  remoteCalls?: import('./live-remote-calls').LiveRemoteCalls
  marketCalls?: LiveMarketCalls
  mcpInstaller?: LiveMcpInstall
  terminalBinding?: LiveTerminalBinding
  diagnostics?: LiveDiagnostics
  mediaGrants?: Pick<import('./live-thread-media').LiveMediaGrantStore, 'resolve'>
  rebuildSearchIndex?: () => Promise<void>
  configSync?: ReturnType<AgentHost['localConfigSync']>
  computer?: LocalComputer
  artifactRuntime?: import('./live-artifacts').ArtifactsServiceOptions['runtimeRequest']
  artifactImporter?: import('./live-artifacts').ArtifactsServiceOptions['importPath']
  decisionRenderer?: import('./live-genui-render').LiveDecisionRenderBridge
  publishingHost?: import('../../../src/host-services/sharing').SharingHost
  deviceHost?: LiveDeviceHost
  hostingHost?: Pick<AgentHost, 'connect'>
  hostingNotifications?: import('./live-hosting-notifications').HostingNotificationFeed
  syncNetwork?: HostingService['syncNetwork']
  syncRelaySecrets?: HostingService['syncRelaySecrets']
  syncMarketSecrets?: import('./live-credentials').LiveCredentials['syncSecrets']
  setAgentEnv?: import('./live-credentials').LiveCredentials['setAgentEnv']
  prepareAgentRemove?: (agentId: AgentId, release: boolean) => Promise<void>
  syncCloudflare?: LiveArtifactSharing['syncCloudflare']
  webRoot?: string
  browserHost?: string
  native?: LiveNative
  ssh?: LiveSsh
  grantUploadPath?: import('./live-files').UploadPathGranter
  editors?: import('./live-editors').LiveEditors
}

interface Bindings {
  port: HostRequester
  avatarSource?: { targetHostId: string; localPort: import('./live-bot-avatar').BotAvatarPort }
  sessionDirectory: import('./live-sessions').SessionDirectory
  limitContext?(): import('./live-limit-notice').LimitContext
  onLimitContextChange?(listener: () => void): () => void
  projectDirectory?: ProjectDirectory
  projectBusy?: (path: string) => boolean
  projectForPin: ProjectDirectory['forPin']
  restoredProject(session: string): Promise<import('@shared/agent-host').Project | undefined>
  listed(session: string): boolean
  activeOptions(id: number, epoch: number): import('./replica').ActiveOptions | undefined
  draftOptions(
    id: number,
    preview?: number,
  ): Pick<import('./live-agents').LiveAgents, 'draftSettings'> | undefined
  project(path: unknown): string
  workspace(id: number, path: unknown): string
  terminalWorkspace?(id: number, path: unknown): string
  boundSession?(id: number): string | null | undefined
  session(id: number): string
  reviewEntry?(id: number, anchor: string): ThreadEntry | undefined
  recoverySession?(id: number): SessionView | undefined
  paintedLinkMatch?(id: number, matchText: (text: string) => boolean): boolean
  turnTools?(id: number, anchor: string): { sessionId: string; toolIds: string[] } | undefined
  rewindTarget?(id: number, anchor: string): { sessionId: string; entry: ThreadEntry } | undefined
  terminalRow?(sessionId: string): number | undefined
  replyCommand?(id: number, anchor: string, command: string): boolean
}

export interface ServiceContext extends Bindings {
  remoteWorkspace?: boolean
  nativeTerminals?: boolean
  profile: string
  locale(): Locale
  cloud(): boolean
  marketplaceCatalog?(): boolean
  emit(id: number, data: unknown): void
  emitBinary?(id: 0, data: unknown, payload: Uint8Array): void
}

export interface Service {
  handle(id: number, token: number, data: unknown): Promise<unknown>
  receive?(event: HostEvent): void
  close?(): Promise<void>
}

// Account, sync and host event callbacks need their service synchronously.
type SynchronousService = 'account' | 'settings' | 'hosting' | 'sessions' | 'ssh' | 'reminders'
type ServiceFactory = () => Service

// Leave construction to the dispatcher so a late import cannot start work after close.
function lazy<T>(module: Promise<T>, create: (exports: T) => Service): Promise<ServiceFactory> {
  return module.then((exports) => () => create(exports))
}

function isTerminalAgentService(service: Service): service is Service & TerminalAgentService {
  const candidate = service as Partial<TerminalAgentService>
  return typeof candidate.agentCall === 'function' && typeof candidate.turnEnded === 'function'
}

// Long-running native component download lanes are cancelled via their service
// close() hooks; shutdown must never block waiting for a download to finish on its own.
const DETACHED_INSTALL_LANES: ReadonlySet<string> = new Set([
  'sharing:install',
  'providerBridge:install',
])

const SYNC_WRITE_SERVICES: ReadonlySet<ServiceName> = new Set([
  'workflows',
  'commands',
  'roles',
  'memory',
  'bots',
  'routines',
  'board',
  'ssh',
  'providers',
  'market',
  'hosting',
  'hosts',
])

export class LiveServices {
  private readonly runtime?: DesktopRuntime
  private readonly syncRelay?: LiveSyncRelay
  private readonly remoteTerminal?: RemoteTerminalPort
  private remoteCloud?: { enabled: boolean; marketplaceCatalog: boolean }
  private readonly loading = new Map<ServiceName, Promise<ServiceFactory>>()
  private readonly instances = new Map<ServiceName, Service>()
  private readonly pending = new Map<string, Promise<void>>()
  private readonly unsubRestore?: () => void
  private readonly unsubLocalSync?: () => void
  private readonly unsubSyncedData?: () => void
  private readonly unsubShowWindow?: () => void
  private readonly unsubSystemResume?: () => void
  private readonly sessionBrowser?: LiveSessionBrowserService
  private unbindRemoteAccountContext?: () => void
  private unbindTerminal?: () => void
  private unbindRelayAccount?: () => void
  private unsubCloudDisable?: () => void
  private boundRelayHub?: RemoteHub
  private ownedRemoteHub?: RemoteHub
  private draftsNeedsPurge = false
  private hostingResumed = false
  private closing = false
  private nativeDesktop = false
  private gitInstance?: import('./live-git').GitService
  private worktreesInstance?: import('./live-worktrees').WorktreesService
  private filesInstance?: import('./live-files').FilesService
  private hostsInstance?: import('./live-hosts').HostsService
  private pendingHostsResume?: HostsDesktopResume
  private hostsRestored = false
  private pendingViewer?: ViewerResume
  private closedPromise?: Promise<void>

  constructor(
    private readonly bindings: Bindings,
    private readonly emit: (frame: LiveResponse) => void,
    runtime?: DesktopRuntime,
    private readonly remote = false,
    remoteTerminal?: RemoteTerminalPort,
    private readonly remoteAdmin?: RemoteMarketAdmin,
  ) {
    // Remote workspaces must never touch the local DesktopRuntime (profile,
    // settings, account, RemoteHub, or local desktop callbacks).
    this.runtime = this.remote ? undefined : runtime
    this.remoteTerminal = this.remote ? remoteTerminal : undefined
    const localRuntime = this.runtime
    localRuntime?.decisionRenderer?.bindEmitter((request) => {
      if (!this.closing)
        this.emit({
          v: 1,
          op: 'service',
          service: 'review',
          id: 0,
          token: 0,
          data: { event: 'decisionRenderRequest', ...request },
        })
    })
    this.unsubRestore = localRuntime?.settings?.onRestoreLastSessionDisable?.(() =>
      this.purgeDraftsOnDisable(localRuntime.profile),
    )
    this.unsubLocalSync = localRuntime?.settings?.onLocalSyncChange?.(() =>
      this.notifyLocalSyncChange(),
    )
    this.unsubSyncedData = localRuntime?.onSyncedDataChanged?.(() => this.notifyLocalSyncChange())
    this.unsubShowWindow = localRuntime?.onShowWindow?.(() => {
      if (!this.closing) this.emit({ v: 1, op: 'showwindow' })
    })
    this.unsubSystemResume = localRuntime?.onSystemResume?.(() => this.resumeAutomaticSync())
    if (localRuntime?.remoteHub) this.syncRelay = new LiveSyncRelay(localRuntime.remoteHub)
    localRuntime?.marketCalls?.bindAccount(() => this.ensureAccount())
    this.unbindRemoteAccountContext = localRuntime?.remoteCalls?.bindAccountContext({
      account: () => this.ensureAccount(),
      ownRelayKeys: (assertAlive) => this.syncStore('hosting').syncRelaySecrets(assertAlive),
    })
    this.unbindTerminal = localRuntime?.terminalBinding?.bind({
      get: () => this.ensureLocalTerminal(),
      peek: () => this.peekLocalTerminal(),
    })
    const externalBrowser = localRuntime?.profile
      ? getExternalBrowserHost(localRuntime.profile)
      : undefined
    if (externalBrowser) {
      this.sessionBrowser = new LiveSessionBrowserService(externalBrowser, {
        rowKey: (rowId) => this.bindings.sessionDirectory.rowKey(rowId),
        rowForSession:
          localPlatform === 'win32'
            ? (key) => this.bindings.sessionDirectory.browserRow(key)
            : undefined,
        emit: (rowId, data) => {
          if (!this.closing) {
            this.emit({ v: 1, op: 'service', service: 'settings', id: rowId, token: 0, data })
          }
        },
      })
    }
  }

  private async purgeDrafts(profile: string): Promise<void> {
    const { DraftsService, purgeDraftsStore } = await import('./live-drafts')
    const existing = this.instances.get('drafts')
    if (existing instanceof DraftsService) await existing.purgeForDisable()
    else await purgeDraftsStore(profile)
    this.draftsNeedsPurge = false
  }

  private purgeDraftsOnDisable(profile: string): Promise<void> {
    this.draftsNeedsPurge = true
    const key = 'drafts'
    const run = (this.pending.get(key) ?? Promise.resolve()).then(() => this.purgeDrafts(profile))
    const tracked = run.then(
      () => undefined,
      () => undefined,
    )
    const entry = tracked.finally(() => {
      if (this.pending.get(key) === entry) this.pending.delete(key)
    })
    this.pending.set(key, entry)
    return run
  }

  restoreAccount(state: Resume['account']): void {
    if (state && !this.remote) this.ensureAccount().restoreDesktopState(state)
  }

  sleepAccount(): Resume['account'] {
    return this.peekLocalAccount()?.sleepDesktopState()
  }

  restoreHosts(state: Resume['hosts']): void {
    if (!state || this.remote || this.closing) return
    const parsed = parseHostsDesktopResume(state)
    this.hostsRestored = true
    const hub = this.runtime?.remoteHub ?? this.ownedRemoteHub
    if (hub) {
      hub.restoreDesktopState(parsed)
    }
    if (this.hostsInstance) {
      this.pendingHostsResume = undefined
      this.hostsInstance.restoreDesktopState(parsed)
    } else {
      this.pendingHostsResume = parsed
    }
  }

  sleepBrowserFocus(): Resume['browserFocus'] {
    return this.sessionBrowser?.sleepFocus()
  }

  sleepHosts(): HostsDesktopResume | undefined {
    if (this.closing || this.remote) return undefined
    const active = this.hostsInstance?.sleepDesktopState()
    if (active) return active
    const hub = this.runtime?.remoteHub ?? this.ownedRemoteHub
    const pending = this.pendingHostsResume
    if (!pending) {
      if (!hub) return undefined
      const disconnected = hub.disconnectedHosts()
      const generation = hub.generation()
      if (disconnected.length === 0 && generation === 0) return undefined
      return { revision: 0, shown: [], disconnected, generation }
    }
    const disconnected = hub?.isStarted() ? hub.disconnectedHosts() : [...pending.disconnected]
    const generation = hub ? Math.max(pending.generation, hub.generation()) : pending.generation
    if (
      pending.revision === 0 &&
      pending.shown.length === 0 &&
      disconnected.length === 0 &&
      generation === 0
    ) {
      return undefined
    }
    return {
      revision: pending.revision,
      shown: [...pending.shown],
      disconnected,
      generation,
    }
  }

  resumeSync(): void {
    if (
      !this.closing &&
      !this.remote &&
      this.runtime &&
      (this.syncRelay || this.runtime.autoSync || this.runtime.hostReady)
    ) {
      const account = this.ensureAccount()
      void account.resumeSync()
      if (this.runtime.onHostAccount) void account.restoreHostAccount()
    }
  }

  notifyLocalSyncChange(): void {
    if (this.closing || this.remote) return
    const account = this.instances.get('account')
    if (account instanceof AccountService) {
      account.notifyLocalSyncChange()
    }
  }

  resumeAutomaticSync(): void {
    if (this.closing || this.remote) return
    const account = this.instances.get('account')
    if (account instanceof AccountService) {
      account.resumeAutomaticSync()
    }
  }

  sleepPresence(): boolean | undefined {
    return this.remote
      ? undefined
      : (this.runtime?.hostingNotifications?.currentPresent ?? undefined)
  }

  resumeHosting(present?: boolean, direct?: DirectResume): void {
    const runtime = this.runtime
    if (this.hostingResumed || this.closing || this.remote || !runtime) return
    if (present !== undefined) runtime.hostingNotifications?.setPresent(present)
    if (!runtime.hostingHost) return
    this.hostingResumed = true
    const key = 'hosting'
    const task: Promise<void> = (this.pending.get(key) ?? Promise.resolve())
      .then(async () => {
        await runtime.agentsReady()
        if (this.closing || !runtime.settings.snapshot().remote.enabled) return
        let instance = this.instances.get(key)
        if (!instance) {
          instance = this.create(key)
          this.instances.set(key, instance)
        }
        if (instance instanceof HostingService) {
          await instance.resume(direct?.port)
          if (direct?.sharing && !this.closing) {
            runtime.native?.resumeSharing(direct.sharing.revision, direct.sharing.sha256)
          }
          if (direct && !this.closing)
            acceptDirect(direct, instance.acceptDesktopSocket.bind(instance))
        }
      })
      .catch(() => undefined)
      .finally(() => {
        if (this.pending.get(key) === task) this.pending.delete(key)
        if (this.pending.get('sharing') === task) this.pending.delete('sharing')
      })
    this.pending.set(key, task)
    if (direct?.sharing) this.pending.set('sharing', task)
  }

  private syncStore<T extends 'settings' | 'hosting'>(
    name: T,
  ): T extends 'settings' ? SettingsService : HostingService {
    if (this.closing || this.remote || !this.runtime) throw new PreviewError('operation_restricted')
    let instance = this.instances.get(name)
    if (!instance) {
      instance = this.create(name)
      this.instances.set(name, instance)
    }
    return instance as T extends 'settings' ? SettingsService : HostingService
  }

  private peekLocalTerminalService(): Pick<TerminalService, 'busyTerminals'> | null {
    if (this.closing || this.remote || !this.runtime) return null
    const instance = this.instances.get('terminal') as Partial<TerminalService> | undefined
    return instance && typeof instance.busyTerminals === 'function'
      ? (instance as Pick<TerminalService, 'busyTerminals'>)
      : null
  }

  private peekLocalAccount(): AccountService | null {
    if (this.closing || this.remote || !this.runtime) return null
    const instance = this.instances.get('account')
    return instance instanceof AccountService ? instance : null
  }

  private ensureAccount(): AccountService {
    if (this.closing || this.remote || !this.runtime) {
      throw new PreviewError('operation_restricted')
    }
    let instance = this.instances.get('account')
    if (!instance) {
      instance = this.create('account')
      this.instances.set('account', instance)
    }
    return instance as AccountService
  }

  private ensureSessions(): SessionsService {
    if (this.closing) throw new PreviewError('session_closed')
    let instance = this.instances.get('sessions')
    if (!instance) {
      instance = this.create('sessions')
      this.instances.set('sessions', instance)
    }
    return instance as SessionsService
  }

  restoreForSend(id: number, sessionId: string, current: () => boolean): Promise<void> {
    return this.ensureSessions().restoreForSend(id, sessionId, current)
  }

  private searchArchives(query: string) {
    if (this.closing || this.remote || !this.runtime) throw new PreviewError('operation_restricted')
    return this.ensureSessions().searchArchives(query)
  }

  private async ensureLocalTerminal(): Promise<TerminalAgentService | null> {
    if (this.closing || this.remote || !this.runtime) return null
    const instance = this.instances.get('terminal') ?? (await this.loadService('terminal'))
    return instance && isTerminalAgentService(instance) ? instance : null
  }

  private peekLocalTerminal(): TerminalAgentService | null {
    if (this.closing || this.remote || !this.runtime) return null
    const instance = this.instances.get('terminal')
    return instance && isTerminalAgentService(instance) ? instance : null
  }

  private ensureRemoteHub(): RemoteHub {
    const runtime = this.runtime
    if (this.closing || this.remote || !runtime) {
      throw new PreviewError('operation_restricted')
    }
    const hub =
      runtime.remoteHub ??
      (this.ownedRemoteHub ??= new RemoteHub(runtime.profile, {
        relayPreference: () => runtime.settings.snapshot().remote.relayPreference,
        ...(this.pendingHostsResume ? { desktopResume: this.pendingHostsResume } : {}),
      }))
    if (this.boundRelayHub !== hub) {
      this.unbindRelayAccount?.()
      this.unbindRelayAccount = undefined
      this.unsubCloudDisable?.()
      this.unsubCloudDisable = undefined
      this.boundRelayHub = hub
      const relay = hub.relay
      if (relay) {
        this.unbindRelayAccount = relay.bindAccount(
          () => this.ensureAccount(),
          () => runtime.settings.cloud(),
        )
        this.unsubCloudDisable = runtime.settings.onCloudDisable(() => {
          relay.disable()
        })
      }
    }
    return hub
  }

  private reviewOptions(): ReviewServiceOptions {
    const runtime = this.runtime
    if (!runtime) return { remoteWorkspace: this.remote, platform: localPlatform }
    return {
      computer: runtime.computer,
      platform: localPlatform,
      allowLocalHtmlWindow: ['win32', 'darwin', 'linux'].includes(localPlatform),
      ...(localPlatform === 'darwin'
        ? {
            openFileAccessSettings: async () => {
              await promisify(execFile)(
                '/usr/bin/open',
                ['x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles'],
                { timeout: 15000 },
              )
            },
          }
        : {}),
      ...(runtime.diagnostics
        ? {
            diagnostics: runtime.diagnostics,
            reportAccess: () => this.ensureAccount().reportAccess(),
          }
        : {}),
      enableComputerUse: async () => {
        runtime.computer?.invalidate()
        await runtime.settings.mutate((current) => ({
          ...current,
          computerUse: { ...current.computerUse, enabled: true },
        }))
      },
    }
  }

  reviewCapabilities(): import('./protocol').ReviewCapabilities {
    const options = this.reviewOptions()
    return {
      platform: options.platform,
      canEnableComputerUse: !!options.enableComputerUse,
      canSubmitProblemReport: !!this.runtime?.diagnostics,
      canOpenFileAccessSettings: !!options.openFileAccessSettings,
      canOpenExternalUrl: !this.remote,
      allowLocalHtmlWindow: options.allowLocalHtmlWindow === true,
    }
  }

  // UI lanes and reentrant agent calls must share one import without waiting on each other.
  private async loadService(service: ServiceName): Promise<Service | undefined> {
    const created = this.loading.get(service) ?? this.create(service)
    if (!(created instanceof Promise)) {
      this.instances.set(service, created)
      return created
    }
    this.loading.set(service, created)
    try {
      const create = await created
      if (this.closing) return undefined
      const instance = this.instances.get(service) ?? create()
      this.instances.set(service, instance)
      return instance
    } finally {
      if (this.loading.get(service) === created) this.loading.delete(service)
    }
  }

  private create(service: SynchronousService): Service
  private create(service: ServiceName): Service | Promise<ServiceFactory>
  private create(service: ServiceName): Service | Promise<ServiceFactory> {
    if (this.remote && !ALLOWED_REMOTE_SERVICES.has(service)) {
      throw new PreviewError('operation_restricted')
    }
    const runtime = this.runtime
    const context: ServiceContext = {
      ...this.bindings,
      remoteWorkspace: this.remote,
      ...(this.remote ? { terminalRow: undefined, replyCommand: undefined } : {}),
      get profile() {
        if (!runtime) throw new PreviewError('operation_restricted')
        return runtime.profile
      },
      locale: () => runtime?.settings.locale() ?? 'en',
      cloud: () =>
        this.remote ? (this.remoteCloud?.enabled ?? true) : (runtime?.settings.cloud() ?? false),
      marketplaceCatalog: () =>
        this.remote
          ? (this.remoteCloud?.marketplaceCatalog ?? true)
          : (runtime?.settings.marketplaceCatalog?.() ?? runtime?.settings.cloud() ?? false),
      emit: (id, data) => {
        if (!this.closing) this.emit({ v: 1, op: 'service', service, id, token: 0, data })
      },
      ...(!this.remote && service === 'rd'
        ? {
            emitBinary: (id: 0, data: unknown, payload: Uint8Array) => {
              if (!this.closing) {
                this.emit({ v: 1, op: 'binary', service, id, token: 0, data, payload })
              }
            },
          }
        : {}),
    }
    switch (service) {
      case 'files':
        return lazy(import('./live-files'), ({ FilesService }) => {
          const files = new FilesService(
            context,
            this.remote
              ? { readBytes: async () => ({ kind: 'unavailable' }) }
              : runtime
                ? {
                    allowLocalFileActions: true,
                    ...(runtime.grantUploadPath
                      ? { grantUploadPath: runtime.grantUploadPath }
                      : {}),
                    ...(runtime.editors ? { editors: runtime.editors } : {}),
                  }
                : undefined,
          )
          this.filesInstance = files
          const pending = this.takePendingViewer()
          if (pending) files.restoreViewer(pending)
          return files
        })
      case 'git':
        return lazy(
          import('./live-git'),
          ({ GitService }) =>
            (this.gitInstance = new GitService(context, { writer: runtime?.gitWriter })),
        )
      case 'terminal':
        if (context.terminalWorkspace) context.workspace = context.terminalWorkspace
        if (!this.remote && this.nativeDesktop) context.nativeTerminals = true
        if (this.remote) {
          if (!this.remoteTerminal) throw new PreviewError('operation_restricted')
          const remoteTerminal = this.remoteTerminal
          return lazy(
            import('./live-remote-terminal'),
            ({ RemoteTerminalService }) => new RemoteTerminalService(context, remoteTerminal),
          )
        }
        return lazy(
          import('./live-terminal'),
          ({ TerminalService }) =>
            new TerminalService(
              context,
              () => runtime?.settings.snapshot().terminal.shellPath ?? null,
            ),
        )
      case 'usage':
        return lazy(import('./live-usage'), ({ UsageService }) => new UsageService(context))
      case 'search':
        return lazy(
          import('./live-search'),
          ({ SearchService }) =>
            new SearchService(
              context,
              this.remote || !runtime ? undefined : (query) => this.searchArchives(query),
            ),
        )
      case 'options':
        return lazy(import('./live-options'), ({ OptionsService }) => new OptionsService(context))
      case 'projects':
        return new ProjectsService(context, {
          settings: this.remote ? undefined : runtime?.settings,
          remoteAdmin: this.remote ? this.remoteAdmin : undefined,
          ...(this.remote || !runtime?.editors ? {} : { editors: runtime.editors }),
        })
      case 'insights':
        return lazy(
          import('./live-thread-insights'),
          ({ ThreadInsightsService }) => new ThreadInsightsService(context),
        )
      case 'computer':
        return new ComputerControlService(context, {
          platform: process.platform,
          remoteWorkspace: this.remote,
          getHold: () => runtime?.computer?.currentHold() ?? null,
          onStopLocal: () => runtime?.computer?.invalidate(),
          ...(runtime?.computer && {
            controlLocalHold: runtime.computer.control.bind(runtime.computer),
          }),
        })
      case 'sessions':
        return new SessionsService(context, !this.remote ? runtime?.profile : undefined)
      case 'inbox':
        return lazy(
          import('./live-inbox'),
          ({ InboxService }) =>
            new InboxService(context, (sessionId, current) =>
              this.ensureSessions().restoreForSend(null, sessionId, current),
            ),
        )
      case 'reminders':
        return new RemindersService(context)
      case 'artifacts':
        return lazy(
          import('./live-artifacts'),
          ({ ArtifactsService }) =>
            new ArtifactsService(context, {
              runtimeRequest: runtime?.artifactRuntime,
              importPath: runtime?.artifactImporter,
            }),
        )
      case 'attachments':
        return new AttachmentsService({
          port: context.port,
          workspace: context.workspace,
          remote: this.remote,
          grantUploadPath: runtime?.grantUploadPath,
        })
      case 'routines':
        return lazy(
          import('./live-routines'),
          ({ RoutinesService }) => new RoutinesService(context),
        )
      case 'market':
        return lazy(
          import('./live-market'),
          ({ MarketService }) =>
            new MarketService(
              context,
              this.remote ? undefined : runtime?.mcpInstaller,
              this.remote ? undefined : runtime?.settings,
              this.remote ? undefined : runtime?.native,
              this.remote ? this.remoteAdmin : undefined,
              this.remote || !runtime ? undefined : this.ensureRemoteHub(),
            ),
        )
      case 'bots':
        return lazy(
          import('./live-bots'),
          ({ BotsService }) =>
            new BotsService(context, this.remote || !!runtime, {
              remote: this.remote,
              grantUploadPath: runtime?.grantUploadPath,
              mentionHub: runtime?.remoteHub,
              ...(this.remote ? this.bindings.avatarSource : undefined),
            }),
        )
      case 'workflows':
        return lazy(
          import('./live-workflows'),
          ({ WorkflowsService }) => new WorkflowsService(context),
        )
      case 'tasks':
        return lazy(import('./live-tasks'), ({ TasksService }) => new TasksService(context))
      case 'roles':
        return lazy(import('./live-roles'), ({ RolesService }) => new RolesService(context))
      case 'memory':
        return lazy(import('./live-memory'), ({ MemoryService }) => new MemoryService(context))
      case 'providers':
        return lazy(
          import('./live-providers'),
          ({ ProvidersService }) => new ProvidersService(context),
        )
      case 'access':
        return lazy(import('./live-access'), ({ AccessService }) => new AccessService(context))
      case 'worktrees':
        return lazy(
          import('./live-worktrees'),
          ({ WorktreesService }) => (this.worktreesInstance = new WorktreesService(context)),
        )
      case 'recovery':
        return new RecoveryService(context)
      case 'review':
        return lazy(
          import('./live-review'),
          ({ ReviewService }) => new ReviewService(context, this.reviewOptions()),
        )
      case 'handoff':
        return lazy(
          import('./live-handoff'),
          ({ HandoffService }) =>
            new HandoffService(
              context,
              this.remote || !runtime
                ? undefined
                : {
                    remoteHub: this.ensureRemoteHub(),
                    accountId: () => {
                      const account = this.instances.get('account')
                      return account instanceof AccountService ? account.relayAccountId() : null
                    },
                  },
            ),
        )
      case 'turnundo':
        return lazy(
          import('./live-turnundo'),
          ({ TurnundoService }) => new TurnundoService(context),
        )
      case 'sideagents':
        return lazy(
          import('./live-sideagents'),
          ({ SideagentsService }) => new SideagentsService(context),
        )
      case 'admin':
        return lazy(
          import('./live-admin'),
          ({ AdminService }) =>
            new AdminService(context, {
              localProjectApproval: !this.remote && !!runtime,
              ...(runtime &&
                !this.remote && {
                  storageOwner: {
                    profile: runtime.profile,
                    journal: runtime.diagnostics,
                    rebuildSearchIndex: runtime.rebuildSearchIndex,
                  },
                }),
            }),
        )
      case 'commands':
        return new CommandsService(context)
      case 'rewind':
        return lazy(import('./live-rewind'), ({ RewindService }) => new RewindService(context))
      case 'queueundo':
        return lazy(
          import('./live-queueundo'),
          ({ QueueundoService }) => new QueueundoService(context),
        )
      case 'board':
        return lazy(import('./live-board'), ({ BoardService }) => new BoardService(context))
      case 'linkpreview':
        if (!runtime) throw new PreviewError('operation_restricted')
        return lazy(
          import('./live-linkpreview'),
          ({ LinkpreviewService }) => new LinkpreviewService(context, runtime.settings),
        )
      case 'drafts':
        if (!runtime) throw new PreviewError('operation_restricted')
        return lazy(
          import('./live-drafts'),
          ({ DraftsService }) =>
            new DraftsService(context, runtime.settings, { registerDisableHandler: false }),
        )
      case 'migration':
        return new MigrationService(context, context)
      case 'settings':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new SettingsService(
          context,
          runtime.settings,
          runtime.agentsReady,
          runtime.diagnostics,
          runtime.computer,
          runtime.publishingHost
            ? new LiveArtifactSharing(context, {
                host: runtime.publishingHost,
                account: () => this.ensureAccount(),
              })
            : undefined,
          () => this.ensureAccount().reportAccess(),
          runtime.browserHost,
          runtime.native,
          {
            queryBusyTerminals: (timeoutMs) => {
              const terminal = this.peekLocalTerminalService()
              return terminal
                ? terminal.busyTerminals(timeoutMs)
                : Promise.resolve({ ok: true, items: [] })
            },
            betaVerification: {
              isSignedIn: () => this.peekLocalAccount()?.betaAccess().isSignedIn() ?? false,
              ensureSignedIn: () => this.ensureAccount().betaAccess().ensureSignedIn!(),
              fetchStatus: (ver) => this.ensureAccount().betaAccess().fetchStatus(ver),
              submitVote: (input) => this.ensureAccount().betaAccess().submitVote(input),
            },
          },
          runtime.setAgentEnv,
          runtime.prepareAgentRemove,
        )
      case 'account': {
        if (!runtime) throw new PreviewError('operation_restricted')
        const autoSync =
          runtime.autoSync ??
          (runtime.hostReady
            ? {
                hostReady: () => !this.closing && runtime.hostReady!(),
                handOver: async () => runtime.flushSyncedChanges?.(),
                online: () => hasNetwork(),
              }
            : undefined)
        return new AccountService(
          context,
          {
            ...runtime,
            ...(autoSync ? { autoSync } : {}),
            syncNetwork: (...args) => this.syncStore('hosting').syncNetwork(...args),
            syncRelaySecrets: (...args) => this.syncStore('hosting').syncRelaySecrets(...args),
            syncCloudflare: (...args) => this.syncStore('settings').syncCloudflare(...args),
          },
          this.syncRelay,
        )
      }
      case 'hosts':
        if (!runtime) throw new PreviewError('operation_restricted')
        return lazy(import('./live-hosts'), ({ HostsService }) => {
          const hosts = new HostsService(
            context,
            this.ensureRemoteHub(),
            (code, signal) => this.ensureAccount().redeemPairingCode(code, signal),
            runtime.settings,
            { shortCodes: () => this.ensureAccount() },
          )
          this.hostsInstance = hosts
          const pending = this.pendingHostsResume
          this.pendingHostsResume = undefined
          if (pending) hosts.restoreDesktopState(pending)
          return hosts
        })
      case 'hosting':
        if (!runtime?.hostingHost) throw new PreviewError('operation_restricted')
        return new HostingService(context, runtime.hostingHost, {
          ...(runtime.webRoot ? { webRoot: runtime.webRoot } : {}),
          ...(runtime.hostingNotifications
            ? { notificationFeed: runtime.hostingNotifications }
            : {}),
          ...(runtime.remoteCalls
            ? {
                onOwnRelayFeatures: (url, pin, features) => {
                  runtime.remoteCalls?.seedOwnRelayCapabilities(url, pin, features)
                  runtime.onWebhookChange?.()
                },
                onOwnRelaysChanged: () => {
                  runtime.remoteCalls?.invalidateOwnRelayCapabilities()
                  runtime.onWebhookChange?.()
                },
              }
            : {}),
          syncRelay: this.syncRelay,
          settings: runtime.settings,
          prepareSettings: runtime.agentsReady,
          storage: createStorageCleanupService({
            userDataPath: runtime.profile,
            logsDir: () =>
              runtime.diagnostics?.journalState === 'available'
                ? join(runtime.profile, 'logs')
                : null,
            ownsRotatedLog: (name) => /^(verbose-)?gpui-\d{4}-\d{2}-\d{2}\.1\.log$/.test(name),
            rebuildSearchIndex: runtime.rebuildSearchIndex,
            platform: localPlatform,
            currentVersion: PACKAGE_VERSION,
          }),
          account: () => this.ensureAccount(),
          shortCodes: () => this.ensureAccount(),
          ...(runtime.native ? { native: runtime.native } : {}),
        })
      case 'tunnels':
        if (this.remote || !runtime) throw new PreviewError('operation_restricted')
        return lazy(
          import('./live-remote-tunnels'),
          ({ TunnelsService }) =>
            new TunnelsService(this.ensureRemoteHub(), runtime.tunnelsOptions),
        )
      case 'remote':
        if (!runtime) throw new PreviewError('operation_restricted')
        return lazy(
          import('./live-remote-workspace'),
          ({ RemoteWorkspaceService }) =>
            new RemoteWorkspaceService(context, this.ensureRemoteHub()),
        )
      case 'rd':
        if (!runtime) throw new PreviewError('operation_restricted')
        return lazy(
          import('./live-rd'),
          ({ RdService }) =>
            new RdService(context, this.ensureRemoteHub(), {
              ...(!this.remote &&
                runtime.remoteClipboard && {
                  clipboard: {
                    own: runtime.remoteClipboard,
                    enabled: () =>
                      runtime.settings.snapshot().remoteDesktop.shareClipboard === true,
                    onChange: (listener: () => void) =>
                      runtime.settings.onRemoteDesktopChange(listener),
                  },
                }),
            }),
        )
      case 'ssh':
        if (this.remote || !runtime) throw new PreviewError('operation_restricted')
        if (!runtime.ssh) throw new PreviewError('agent_unavailable')
        return new SshService(context, runtime.ssh)
      case 'sharing': {
        const native = runtime?.native
        if (this.remote || !native) throw new PreviewError('operation_restricted')
        return lazy(
          import('./live-sharing'),
          ({ LiveSharingService }) => new LiveSharingService(context, native),
        )
      }
      case 'providerBridge':
        if (this.remote) return new LiveProviderBridgeService(context)
        if (!runtime?.native) throw new PreviewError('operation_restricted')
        return new LiveProviderBridgeService(context, runtime.native)
      case 'devices': {
        const deviceHost = runtime?.deviceHost
        if (this.remote || !deviceHost) throw new PreviewError('operation_restricted')
        return lazy(
          import('./live-devices'),
          ({ DevicesService }) => new DevicesService(context, deviceHost),
        )
      }
    }
  }

  process({ id, service, token, data }: ServiceRequest): void {
    // Serialize writes in a service, across rows for shared project and profile
    // state. OAuth cancellation must be able to pass an outstanding login,
    // remote child-window start/cancel must stay independent, long-running host
    // reconnects use their own lane so pairing and control stay responsive
    // while hosts/rd state transitions remain ordered, and agent install/update
    // tasks use their own serial lane on settings.
    const ownAction =
      data !== null &&
      typeof data === 'object' &&
      !Array.isArray(data) &&
      Object.prototype.hasOwnProperty.call(data, 'action')
        ? (data as { action?: unknown }).action
        : undefined
    // A navigation can be waiting for this reply in the sessionBrowser queue.
    if (service === 'settings' && ownAction === 'builtinReply' && !this.remote) {
      this.sessionBrowser?.receiveBuiltin(id, data as Record<string, unknown>)
      return
    }
    const decisionAnswer = service === 'review' && ownAction === 'decisionRenderAnswer'
    const sessionBrowserCall = service === 'settings' && ownAction === 'sessionBrowser'
    const archiveSearch =
      service === 'search' &&
      ownAction === 'search' &&
      (data as { includeArchived?: unknown }).includeArchived === true
    const archiveCancel =
      service === 'sessions' &&
      ownAction === 'archives' &&
      (data as { request?: unknown }).request === 'cancel'
    const agentTask =
      service === 'settings' && (ownAction === 'agentInstall' || ownAction === 'agentUpdate')
    const hostsReconnect = service === 'hosts' && ownAction === 'reconnect'
    const fleet = service === 'hosts' && ownAction === 'fleetUpdates'
    const fleetCommand = fleet ? (data as { operation?: unknown }).operation : null
    const hostsRelayTask =
      service === 'hosts' && (ownAction === 'enableRelay' || ownAction === 'refreshRelay')
    const sharingInstall = service === 'sharing' && ownAction === 'install'
    const providerBridgeInstall =
      service === 'providerBridge' && (ownAction === 'install' || ownAction === 'ensure')
    const hostingPresence = service === 'hosting' && ownAction === 'presence'
    // A deletion can wait for the agent to close a thread. Keep writes ordered,
    // but allow the next read-only confirmation to open while it finishes.
    const key =
      (service === 'sessions' && ownAction === 'inspectDelete') ||
      archiveCancel ||
      decisionAnswer ||
      service === 'computer' ||
      (service === 'devices' &&
        (ownAction === 'ack' || ownAction === 'unwatch' || ownAction === 'unwatchList')) ||
      service === 'insights' ||
      ((service === 'settings' || service === 'migration') &&
        (ownAction === 'migration.cancelScan' ||
          ownAction === 'migration.scan' ||
          ownAction === 'migration.importBatch')) ||
      (service === 'projects' && (ownAction === 'cancelDeepScan' || ownAction === 'deepScan')) ||
      (service === 'git' && (ownAction === 'cancelDeepScan' || ownAction === 'deepScan')) ||
      (service === 'market' &&
        (ownAction === 'cancelMcpOAuth' ||
          ownAction === 'servers.cancelOAuth' ||
          ownAction === 'communityPage' ||
          ownAction === 'translateListing' ||
          ownAction === 'search')) ||
      service === 'account' ||
      (service === 'settings' && ownAction === 'agentAuthenticate') ||
      (service === 'settings' && ownAction === 'stopComputer') ||
      (service === 'ssh' &&
        (ownAction === 'claimSignIn' ||
          ownAction === 'answerSignIn' ||
          ownAction === 'cancelDraftProbe')) ||
      (service === 'bots' && ownAction === 'cancelBotPairing') ||
      (service === 'hosts' &&
        (ownAction === 'workspacePage' ||
          ownAction === 'fleetTopology' ||
          ownAction === 'remotePairShortCode')) ||
      service === 'remote' ||
      (service === 'hosting' && ownAction === 'shortCode')
        ? `${service}:${token}`
        : archiveSearch
          ? 'sessions'
          : service === 'terminal'
            ? `${service}:${id}`
            : service === 'settings' && isArtifactSharingAction(ownAction)
              ? 'settings:artifact-sharing'
              : service === 'settings' && ownAction === 'browserConnection'
                ? 'settings:browserConnection'
                : sessionBrowserCall
                  ? 'settings:sessionBrowser'
                  : agentTask
                    ? 'settings:agent-task'
                    : fleet
                      ? fleetCommand === 'harnessCancel'
                        ? 'hosts:fleet-cancel'
                        : 'hosts:fleet'
                      : hostsReconnect
                        ? 'hosts:reconnect'
                        : hostsRelayTask
                          ? 'hosts:relay'
                          : sharingInstall
                            ? 'sharing:install'
                            : providerBridgeInstall
                              ? 'providerBridge:install'
                              : hostingPresence
                                ? 'hosting:presence'
                                : service
    const header = { v: 1, op: 'service', id, service, token } as const
    const task = (this.pending.get(key) ?? Promise.resolve())
      .then(async () => {
        if (this.closing) return
        if (this.remote && !ALLOWED_REMOTE_SERVICES.has(service)) {
          throw new PreviewError('operation_restricted')
        }
        if (decisionAnswer) {
          const renderer = this.runtime?.decisionRenderer
          if (!renderer) throw new PreviewError('operation_restricted')
          const reply = renderer.handleDecisionRenderAnswer(data)
          if (!this.closing) this.emit({ ...header, data: reply })
          return
        }
        if (sessionBrowserCall) {
          if (!this.sessionBrowser) throw new PreviewError('operation_restricted')
          const reply = await this.sessionBrowser.handle(id, data)
          if (!this.closing) this.emit({ ...header, data: reply ?? null })
          return
        }
        if (hostingPresence) {
          if (this.remote || !this.runtime) throw new PreviewError('operation_restricted')
          if (id !== 0) throw new PreviewError('invalid_session_id')
          const present = parseHostingPresenceRequest(data)
          this.runtime.hostingNotifications?.setPresent(present)
          if (!this.closing) this.emit({ ...header, data: { ok: true, present } })
          return
        }
        if (service === 'drafts' && this.draftsNeedsPurge) {
          if (!this.runtime) throw new PreviewError('operation_restricted')
          await this.purgeDrafts(this.runtime.profile)
        }
        const instance = this.instances.get(service) ?? (await this.loadService(service))
        if (!instance || this.closing) return
        const start = performance.now()
        const finishCreation =
          (service === 'sessions' && ownAction === 'fork') ||
          (service === 'handoff' && ownAction === 'delegate')
            ? this.bindings.sessionDirectory.beginCreation()
            : undefined
        let ok = false
        try {
          if (
            service === 'market' &&
            this.remote &&
            this.remoteAdmin &&
            (!this.remoteCloud ||
              ownAction === 'overview' ||
              ownAction === 'discover' ||
              ownAction === 'communityPage')
          ) {
            const { cloud } = await this.remoteAdmin.getSettings()
            if (this.closing) return
            // Legacy remote hosts predate the separate public catalog switch.
            const enabled = cloud?.enabled ?? true
            this.remoteCloud = {
              enabled,
              marketplaceCatalog: enabled || cloud?.marketplaceCatalog === true,
            }
          }
          const result = await instance.handle(id, token, data)
          ok = true
          if (!this.closing) {
            this.emit({ ...header, data: result ?? null })
            if (!this.remote && SYNC_WRITE_SERVICES.has(service)) {
              this.notifyLocalSyncChange()
            }
          }
        } finally {
          finishCreation?.()
          if (!this.remote)
            this.runtime?.diagnostics?.record(service, ownAction, ok, performance.now() - start)
        }
      })
      .catch((error: unknown) => {
        if (!this.closing) this.emit({ ...header, error: toSafeErrorCode(error, 'request_failed') })
      })
      .finally(() => {
        if (this.pending.get(key) === task) this.pending.delete(key)
      })
    this.pending.set(key, task)
  }

  receive(event: HostEvent): void {
    if (!this.closing) {
      if (event.type === 'ssh.signInOffer' && this.runtime?.ssh && !this.instances.has('ssh')) {
        this.instances.set('ssh', this.create('ssh'))
      }
      if (event.type === 'reminder.changed' && !this.instances.has('reminders')) {
        this.instances.set('reminders', this.create('reminders'))
      }
      if (this.pendingViewer) {
        if (event.type === 'session.removed' && this.pendingViewer.session === event.sessionId) {
          this.pendingViewer = undefined
        } else if (
          event.type === 'session.summary' &&
          event.summary.archivedAt != null &&
          this.pendingViewer.session === event.summary.id
        ) {
          this.pendingViewer = undefined
        } else if (event.type === 'projects.changed') {
          this.prunePendingViewer()
        }
      }
      this.sessionBrowser?.receive(event)
      for (const instance of this.instances.values()) instance.receive?.(event)
    }
  }

  private viewerMatchesBindings(viewer: ViewerResume): boolean {
    if (this.closing || this.remote || Date.now() >= viewer.expiresAt) return false
    if (typeof this.bindings.boundSession === 'function') {
      const bound = this.bindings.boundSession(viewer.id)
      if (bound === undefined || bound !== viewer.session) return false
    }
    try {
      this.bindings.workspace(viewer.id, viewer.project)
      return true
    } catch {
      return false
    }
  }

  private prunePendingViewer(): void {
    if (this.pendingViewer && !this.viewerMatchesBindings(this.pendingViewer)) {
      this.pendingViewer = undefined
    }
  }

  private takePendingViewer(): ViewerResume | undefined {
    this.prunePendingViewer()
    const pending = this.pendingViewer
    this.pendingViewer = undefined
    return pending
  }

  detachViewer(id: number): void {
    if (this.pendingViewer?.id === id) this.pendingViewer = undefined
    this.filesInstance?.detachRow(id)
  }

  clearViewerForSession(sessionId: string): void {
    if (this.pendingViewer?.session === sessionId) this.pendingViewer = undefined
    this.filesInstance?.clearViewerForSession(sessionId)
  }

  pruneViewer(): void {
    this.prunePendingViewer()
    this.filesInstance?.pruneViewer()
  }

  private hasActiveViewer(): boolean {
    this.prunePendingViewer()
    if (this.pendingViewer) return true
    return this.filesInstance?.hasActiveViewer() === true
  }

  async restoreDesktop({
    browserFocus,
    git,
    hosts,
    prepared,
    searchArchives,
    viewer,
    worktrees,
    sshRevision,
  }: Pick<
    Resume,
    | 'browserFocus'
    | 'git'
    | 'hosts'
    | 'prepared'
    | 'searchArchives'
    | 'viewer'
    | 'worktrees'
    | 'sshRevision'
  >): Promise<void> {
    if (this.remote) return
    this.nativeDesktop = true
    if (browserFocus) await this.sessionBrowser?.restoreFocus(browserFocus)
    if (hosts !== undefined && !this.hostsRestored) this.restoreHosts(hosts)
    if (prepared !== undefined) this.ensureSessions().restorePrepared(prepared)
    if (sshRevision !== undefined) this.runtime?.ssh?.restoreDesktopRevision(sshRevision)
    if (worktrees !== undefined) {
      if (!this.worktreesInstance) await this.loadService('worktrees')
      this.worktreesInstance?.restoreWorktrees(worktrees)
    }
    if (searchArchives !== undefined) this.ensureSessions().restoreSearchArchives(searchArchives)
    if (viewer !== undefined) {
      const parsed = parseViewerResume(viewer)
      const now = Date.now()
      const remaining = Math.min(parsed.expiresAt - now, VIEWER_TTL_MS)
      const bounded = remaining > 0 ? { ...parsed, expiresAt: now + remaining } : undefined
      this.pendingViewer = undefined
      this.filesInstance?.clearViewer()
      if (bounded && this.viewerMatchesBindings(bounded)) {
        if (this.filesInstance) this.filesInstance.restoreViewer(bounded)
        else this.pendingViewer = bounded
      }
    }
    if (!git) return
    if (!this.gitInstance) await this.loadService('git')
    await this.gitInstance?.restoreGit(git)
  }

  sleepSshRevision(): number | undefined {
    return this.remote ? undefined : this.runtime?.ssh?.desktopRevision
  }

  sleepWorktrees(): unknown {
    return this.worktreesInstance?.sleepWorktrees()
  }

  sleepGit(): GitResume | undefined {
    return this.gitInstance?.sleepGit()
  }

  canSleep(): boolean {
    const sessions = this.instances.get('sessions')
    const hosting = this.instances.get('hosting')
    const account = this.peekLocalAccount()
    const hub = this.runtime?.remoteHub ?? this.ownedRemoteHub
    return (
      !this.closing &&
      !this.loading.size &&
      (!account || account.canSleep()) &&
      (!this.sessionBrowser || this.sessionBrowser.canSleep()) &&
      (!(hosting instanceof HostingService) || hosting.canSleep()) &&
      (!this.hostsInstance || this.hostsInstance.canSleep()) &&
      (!hub || hub.canSleep()) &&
      !this.instances.has('remote') &&
      !this.instances.has('rd') &&
      !this.instances.has('tunnels') &&
      !this.pending.size &&
      !this.runtime?.ssh?.hasActiveImportBatch() &&
      !(sessions instanceof SessionsService && sessions.hasActiveArchiveState()) &&
      !this.hasActiveViewer()
    )
  }

  async drain(): Promise<void> {
    await Promise.all(this.pending.values())
  }

  close(): Promise<void> {
    return (this.closedPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    const errors: unknown[] = []
    const runClose = async (closeFn?: () => Promise<void>): Promise<void> => {
      if (!closeFn) return
      try {
        await closeFn()
      } catch (error) {
        errors.push(error)
      }
    }
    // Flush pending debounced sync uploads while AgentHost and network are still alive.
    const accountBeforeClose = this.instances.get('account')
    if (accountBeforeClose instanceof AccountService) {
      await runClose(() => accountBeforeClose.flushAutomaticSync())
    }
    this.closing = true
    this.pendingViewer = undefined
    this.filesInstance = undefined
    this.hostsInstance = undefined
    this.pendingHostsResume = undefined
    this.runtime?.hostingNotifications?.setPresent(false)
    this.sessionBrowser?.close()
    this.runtime?.decisionRenderer?.unbindEmitter()
    const unbindRemoteAccountContext = this.unbindRemoteAccountContext
    this.unbindRemoteAccountContext = undefined
    unbindRemoteAccountContext?.()
    const unbindTerminal = this.unbindTerminal
    this.unbindTerminal = undefined
    unbindTerminal?.()
    this.unsubRestore?.()
    this.unsubLocalSync?.()
    this.unsubSyncedData?.()
    this.unsubShowWindow?.()
    this.unsubSystemResume?.()
    const unsubCloud = this.unsubCloudDisable
    this.unsubCloudDisable = undefined
    unsubCloud?.()
    const unbindRelay = this.unbindRelayAccount
    this.unbindRelayAccount = undefined
    this.boundRelayHub = undefined
    unbindRelay?.()
    // Stop desktop sharing and protocol-bridge installs first, then inbound hosting,
    // then cancel pending browser sign-in, host pairing, or remote work before draining.
    const sharing = this.instances.get('sharing')
    if (sharing) {
      this.instances.delete('sharing')
      await runClose(sharing.close?.bind(sharing))
    }
    const providerBridge = this.instances.get('providerBridge')
    if (providerBridge) {
      this.instances.delete('providerBridge')
      await runClose(providerBridge.close?.bind(providerBridge))
    }
    const hosting = this.instances.get('hosting')
    if (hosting) {
      this.instances.delete('hosting')
      await runClose(hosting.close?.bind(hosting))
    }
    const early: Service[] = []
    const settings = this.instances.get('settings')
    if (settings instanceof SettingsService) {
      await runClose(() => settings.stopAgentSignIn())
    }
    for (const name of [
      'account',
      'hosts',
      'tunnels',
      'remote',
      'rd',
      'terminal',
      'devices',
    ] as const) {
      const instance = this.instances.get(name)
      if (instance) {
        this.instances.delete(name)
        early.push(instance)
      }
    }
    await Promise.all(early.map((instance) => runClose(instance.close?.bind(instance))))
    // Only close a RemoteHub created internally by this LiveServices instance;
    // an externally provided runtime.remoteHub is owned and closed by live-service.ts.
    const hub = this.ownedRemoteHub
    this.ownedRemoteHub = undefined
    await runClose(hub ? () => hub.close() : undefined)
    try {
      await Promise.all(
        [...this.pending.entries()]
          .filter(([key]) => !DETACHED_INSTALL_LANES.has(key))
          .map(([, task]) => task),
      )
    } catch (error) {
      errors.push(error)
    }
    const remaining = [...this.instances.values()]
    this.instances.clear()
    await Promise.all(remaining.map((instance) => runClose(instance.close?.bind(instance))))
    if (errors.length === 1) throw errors[0]
    if (errors.length > 1) throw new AggregateError(errors, 'Failed to close live services')
  }
}
