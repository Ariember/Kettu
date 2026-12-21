// Each service translates a small set of validated UI actions. No host method name,
// session key, filesystem root or account object is accepted directly from the wire.
import { platform as localPlatform } from 'node:process'
import type { HostEvent } from '@shared/agent-host'
import type { AgentId } from '@shared/agents'
import type { Locale } from '@shared/locale'
import type { SessionView, ThreadEntry } from '@shared/thread'
import type { AgentHost } from '../../../src/agent-host/host'
import { AccessService } from './live-access'
import { AccountService } from './live-account'
import { LiveSyncRelay } from './live-sync-relay'
import { AdminService } from './live-admin'
import { LiveArtifactSharing, isArtifactSharingAction } from './live-artifact-sharing'
import { ArtifactsService } from './live-artifacts'
import { BoardService } from './live-board'
import { BotsService } from './live-bots'
import { CommandsService } from './live-commands'
import type { LiveDeviceHost } from './live-device-host'
import type { LiveDiagnostics } from './live-diagnostics'
import type { LocalComputer } from './live-desktop-preferences'
import { DevicesService } from './live-devices'
import { DraftsService, purgeDraftsStore } from './live-drafts'
import { FilesService } from './live-files'
import { GitService } from './live-git'
import { HandoffService } from './live-handoff'
import { HostingService } from './live-hosting'
import { HostsService } from './live-hosts'
import { InboxService } from './live-inbox'
import { LinkpreviewService } from './live-linkpreview'
import { MarketService } from './live-market'
import type { LiveMarketCalls } from './live-market-calls'
import type { LiveMcpInstall } from './live-mcp-install'
import { MemoryService } from './live-memory'
import { ProviderBridgeService, SharingService, type LiveNative } from './live-native'
import { OptionsService } from './live-options'
import { ProjectsService, type ProjectDirectory } from './live-projects'
import type { LiveResponse, ServiceName, ServiceRequest } from './live-protocol'
import { ProvidersService } from './live-providers'
import { QueueundoService } from './live-queueundo'
import { RdService } from './live-rd'
import { RecoveryService } from './live-recovery'
import { RemoteHub, type RemoteTerminalPort } from './live-remote-hub'
import { RemoteTerminalService } from './live-remote-terminal'
import { RemoteWorkspaceService } from './live-remote-workspace'
import { ReviewService } from './live-review'
import { RewindService } from './live-rewind'
import { RolesService } from './live-roles'
import { RoutinesService } from './live-routines'
import { SearchService } from './live-search'
import { SessionsService } from './live-sessions'
import { SettingsService, type LiveSettings } from './live-settings'
import { SideagentsService } from './live-sideagents'
import { SshService, type LiveSsh } from './live-ssh'
import { TasksService } from './live-tasks'
import { TerminalService } from './live-terminal'
import type { LiveTerminalBinding, TerminalAgentService } from './live-terminal-binding'
import { TurnundoService } from './live-turnundo'
import { UsageService } from './live-usage'
import { WorkflowsService } from './live-workflows'
import { WorktreesService } from './live-worktrees'
import { PreviewError, toSafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export interface DesktopRuntime {
  profile: string
  settings: LiveSettings
  agentsReady(): Promise<void>
  watchAgentOptions?(agent: AgentId, project: string | null, changed: () => void): () => void
  remoteHub?: RemoteHub
  marketCalls?: LiveMarketCalls
  mcpInstaller?: LiveMcpInstall
  terminalBinding?: LiveTerminalBinding
  diagnostics?: LiveDiagnostics
  rebuildSearchIndex?: () => Promise<void>
  configSync?: ReturnType<AgentHost['localConfigSync']>
  syncPlugins?: ReturnType<AgentHost['localSyncPlugins']>
  computer?: LocalComputer
  publishingHost?: import('../../../src/host-services/sharing').SharingHost
  deviceHost?: LiveDeviceHost
  hostingHost?: Pick<AgentHost, 'connect'>
  syncNetwork?: HostingService['syncNetwork']
  syncRelaySecrets?: HostingService['syncRelaySecrets']
  syncMarketSecrets?: import('./live-credentials').LiveCredentials['syncSecrets']
  syncCloudflare?: LiveArtifactSharing['syncCloudflare']
  webRoot?: string
  browserHost?: string
  native?: LiveNative
  ssh?: LiveSsh
}

interface Bindings {
  port: HostRequester
  sessionDirectory: import('./live-sessions').SessionDirectory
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
  profile: string
  locale(): Locale
  cloud(): boolean
  emit(id: number, data: unknown): void
  emitBinary?(id: 0, data: unknown, payload: Uint8Array): void
}

interface Service {
  handle(id: number, token: number, data: unknown): Promise<unknown>
  receive?(event: HostEvent): void
  close?(): Promise<void>
}

function isTerminalAgentService(service: Service): service is Service & TerminalAgentService {
  const candidate = service as Partial<TerminalAgentService>
  return typeof candidate.agentCall === 'function' && typeof candidate.turnEnded === 'function'
}

const REMOTE_SERVICES: ReadonlySet<ServiceName> = new Set([
  'options',
  'sessions',
  'projects',
  'files',
  'git',
  'review',
  'search',
  'terminal',
])

// Long-running native component download lanes are cancelled via their service
// close() hooks; shutdown must never block waiting for a download to finish on its own.
const DETACHED_INSTALL_LANES: ReadonlySet<string> = new Set([
  'sharing:install',
  'providerBridge:install',
])

export class LiveServices {
  private readonly runtime?: DesktopRuntime
  private readonly syncRelay?: LiveSyncRelay
  private readonly remoteTerminal?: RemoteTerminalPort
  private readonly instances = new Map<ServiceName, Service>()
  private readonly pending = new Map<string, Promise<void>>()
  private readonly unsubRestore?: () => void
  private unbindTerminal?: () => void
  private unbindRelayAccount?: () => void
  private unsubCloudDisable?: () => void
  private boundRelayHub?: RemoteHub
  private ownedRemoteHub?: RemoteHub
  private draftsNeedsPurge = false
  private hostingResumed = false
  private closing = false
  private closedPromise?: Promise<void>

  constructor(
    private readonly bindings: Bindings,
    private readonly emit: (frame: LiveResponse) => void,
    runtime?: DesktopRuntime,
    private readonly remote = false,
    remoteTerminal?: RemoteTerminalPort,
  ) {
    // Remote workspaces must never touch the local DesktopRuntime (profile,
    // settings, account, RemoteHub, or local desktop callbacks).
    this.runtime = this.remote ? undefined : runtime
    this.remoteTerminal = this.remote ? remoteTerminal : undefined
    const localRuntime = this.runtime
    this.unsubRestore = localRuntime?.settings?.onRestoreLastSessionDisable?.(() =>
      this.purgeDraftsOnDisable(localRuntime.profile),
    )
    if (localRuntime?.remoteHub) this.syncRelay = new LiveSyncRelay(localRuntime.remoteHub)
    localRuntime?.marketCalls?.bindAccount(() => this.ensureAccount())
    this.unbindTerminal = localRuntime?.terminalBinding?.bind({
      get: () => this.ensureLocalTerminal(),
      peek: () => this.peekLocalTerminal(),
    })
  }

  private purgeDraftsOnDisable(profile: string): Promise<void> {
    this.draftsNeedsPurge = true
    const key = 'drafts'
    const run = (this.pending.get(key) ?? Promise.resolve()).then(async () => {
      const existing = this.instances.get('drafts')
      if (existing instanceof DraftsService) {
        await existing.purgeForDisable()
      } else {
        await purgeDraftsStore(profile)
      }
      this.draftsNeedsPurge = false
    })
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

  resumeSync(): void {
    if (!this.closing && !this.remote && this.syncRelay && this.runtime) {
      void this.ensureAccount().resumeSync()
    }
  }

  resumeHosting(): void {
    const runtime = this.runtime
    if (this.hostingResumed || this.closing || this.remote || !runtime?.hostingHost) return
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
        if (instance instanceof HostingService) await instance.resume()
      })
      .catch(() => undefined)
      .finally(() => {
        if (this.pending.get(key) === task) this.pending.delete(key)
      })
    this.pending.set(key, task)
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

  private searchArchives(query: string) {
    if (this.closing || this.remote || !this.runtime) throw new PreviewError('operation_restricted')
    let instance = this.instances.get('sessions')
    if (!instance) {
      instance = this.create('sessions')
      this.instances.set('sessions', instance)
    }
    return (instance as SessionsService).searchArchives(query)
  }

  private ensureLocalTerminal(): TerminalAgentService | null {
    if (this.closing || this.remote || !this.runtime) return null
    let instance = this.instances.get('terminal')
    if (!instance) {
      instance = this.create('terminal')
      this.instances.set('terminal', instance)
    }
    return isTerminalAgentService(instance) ? instance : null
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

  private create(service: ServiceName): Service {
    if (this.remote && !REMOTE_SERVICES.has(service)) {
      throw new PreviewError('operation_restricted')
    }
    const runtime = this.runtime
    const context: ServiceContext = {
      ...this.bindings,
      ...(this.remote ? { terminalRow: undefined, replyCommand: undefined } : {}),
      get profile() {
        if (!runtime) throw new PreviewError('operation_restricted')
        return runtime.profile
      },
      locale: () => runtime?.settings.locale() ?? 'en',
      cloud: () => runtime?.settings.cloud() ?? false,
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
        return new FilesService(
          context,
          this.remote
            ? { readBytes: async () => ({ kind: 'unavailable' }) }
            : runtime
              ? { allowLocalFileActions: true }
              : undefined,
        )
      case 'git':
        return new GitService(context)
      case 'terminal':
        if (this.remote) {
          if (!this.remoteTerminal) throw new PreviewError('operation_restricted')
          return new RemoteTerminalService(context, this.remoteTerminal)
        }
        return new TerminalService(
          context,
          () => runtime?.settings.snapshot().terminal.shellPath ?? null,
        )
      case 'usage':
        return new UsageService(context)
      case 'search':
        return new SearchService(
          context,
          this.remote || !runtime ? undefined : (query) => this.searchArchives(query),
        )
      case 'options':
        return new OptionsService(context)
      case 'projects':
        return new ProjectsService(context)
      case 'sessions':
        return new SessionsService(context, !this.remote ? runtime?.profile : undefined)
      case 'inbox':
        return new InboxService(context)
      case 'artifacts':
        return new ArtifactsService(context)
      case 'routines':
        return new RoutinesService(context)
      case 'market':
        return new MarketService(context, this.remote ? undefined : runtime?.mcpInstaller)
      case 'bots':
        return new BotsService(context, !this.remote && !!runtime)
      case 'workflows':
        return new WorkflowsService(context)
      case 'tasks':
        return new TasksService(context)
      case 'roles':
        return new RolesService(context)
      case 'memory':
        return new MemoryService(context)
      case 'providers':
        return new ProvidersService(context)
      case 'access':
        return new AccessService(context)
      case 'worktrees':
        return new WorktreesService(context)
      case 'recovery':
        return new RecoveryService(context)
      case 'review':
        return new ReviewService(
          context,
          !this.remote && runtime
            ? { allowLocalHtmlWindow: localPlatform === 'win32', computer: runtime.computer }
            : undefined,
        )
      case 'handoff':
        return new HandoffService(context)
      case 'turnundo':
        return new TurnundoService(context)
      case 'sideagents':
        return new SideagentsService(context)
      case 'admin':
        return new AdminService(context, {
          localProjectApproval: !this.remote && !!runtime,
          ...(runtime &&
            !this.remote && {
              storageOwner: {
                profile: runtime.profile,
                journal: runtime.diagnostics,
                rebuildSearchIndex: runtime.rebuildSearchIndex,
              },
            }),
        })
      case 'commands':
        return new CommandsService(context)
      case 'rewind':
        return new RewindService(context)
      case 'queueundo':
        return new QueueundoService(context)
      case 'board':
        return new BoardService(context)
      case 'linkpreview':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new LinkpreviewService(context, runtime.settings)
      case 'drafts':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new DraftsService(context, runtime.settings, { registerDisableHandler: false })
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
        )
      case 'account':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new AccountService(
          context,
          {
            ...runtime,
            syncNetwork: (...args) => this.syncStore('hosting').syncNetwork(...args),
            syncRelaySecrets: (...args) => this.syncStore('hosting').syncRelaySecrets(...args),
            syncCloudflare: (...args) => this.syncStore('settings').syncCloudflare(...args),
          },
          this.syncRelay,
        )
      case 'hosts':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new HostsService(
          context,
          this.ensureRemoteHub(),
          (code, signal) => this.ensureAccount().redeemPairingCode(code, signal),
          runtime.settings,
        )
      case 'hosting':
        if (!runtime?.hostingHost) throw new PreviewError('operation_restricted')
        return new HostingService(context, runtime.hostingHost, {
          ...(runtime.webRoot ? { webRoot: runtime.webRoot } : {}),
          syncRelay: this.syncRelay,
          settings: runtime.settings,
          prepareSettings: runtime.agentsReady,
          account: () => this.ensureAccount(),
          shortCodes: () => this.ensureAccount(),
          ...(runtime.native ? { native: runtime.native } : {}),
        })
      case 'remote':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new RemoteWorkspaceService(context, this.ensureRemoteHub())
      case 'rd':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new RdService(context, this.ensureRemoteHub())
      case 'ssh':
        if (this.remote || !runtime) throw new PreviewError('operation_restricted')
        if (!runtime.ssh) throw new PreviewError('agent_unavailable')
        return new SshService(context, runtime.ssh)
      case 'sharing':
        if (this.remote || !runtime?.native) throw new PreviewError('operation_restricted')
        return new SharingService(context, runtime.native)
      case 'providerBridge':
        if (this.remote || !runtime?.native) throw new PreviewError('operation_restricted')
        return new ProviderBridgeService(context, runtime.native)
      case 'devices':
        if (this.remote || !runtime?.deviceHost) throw new PreviewError('operation_restricted')
        return new DevicesService(context, runtime.deviceHost)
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
    const providerBridgeInstall = service === 'providerBridge' && ownAction === 'install'
    const key =
      archiveCancel ||
      service === 'account' ||
      (service === 'settings' && ownAction === 'agentAuthenticate') ||
      (service === 'settings' && ownAction === 'stopComputer') ||
      (service === 'bots' && ownAction === 'cancelBotPairing') ||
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
                            : service
    const header = { v: 1, op: 'service', id, service, token } as const
    const task = (this.pending.get(key) ?? Promise.resolve())
      .then(async () => {
        if (this.closing) return
        if (this.remote && !REMOTE_SERVICES.has(service)) {
          throw new PreviewError('operation_restricted')
        }
        if (service === 'drafts' && this.draftsNeedsPurge) {
          if (!this.runtime) throw new PreviewError('operation_restricted')
          const existing = this.instances.get('drafts')
          if (existing instanceof DraftsService) {
            await existing.purgeForDisable()
          } else {
            await purgeDraftsStore(this.runtime.profile)
          }
          this.draftsNeedsPurge = false
        }
        let instance = this.instances.get(service)
        if (!instance) {
          instance = this.create(service)
          this.instances.set(service, instance)
        }
        const start = performance.now()
        const finishCreation =
          (service === 'sessions' && ownAction === 'fork') ||
          (service === 'handoff' && ownAction === 'delegate')
            ? this.bindings.sessionDirectory.beginCreation()
            : undefined
        let ok = false
        try {
          const result = await instance.handle(id, token, data)
          ok = true
          if (!this.closing) this.emit({ ...header, data: result ?? null })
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
      for (const instance of this.instances.values()) instance.receive?.(event)
    }
  }

  async drain(): Promise<void> {
    await Promise.all(this.pending.values())
  }

  close(): Promise<void> {
    return (this.closedPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closing = true
    const unbindTerminal = this.unbindTerminal
    this.unbindTerminal = undefined
    unbindTerminal?.()
    this.unsubRestore?.()
    const unsubCloud = this.unsubCloudDisable
    this.unsubCloudDisable = undefined
    unsubCloud?.()
    const unbindRelay = this.unbindRelayAccount
    this.unbindRelayAccount = undefined
    this.boundRelayHub = undefined
    unbindRelay?.()
    const errors: unknown[] = []
    const runClose = async (closeFn?: () => Promise<void>): Promise<void> => {
      if (!closeFn) return
      try {
        await closeFn()
      } catch (error) {
        errors.push(error)
      }
    }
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
    for (const name of ['account', 'hosts', 'remote', 'rd', 'terminal', 'devices'] as const) {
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
