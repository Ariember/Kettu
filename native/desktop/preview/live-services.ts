// Each service translates a small set of validated UI actions. No host method name,
// session key, filesystem root or account object is accepted directly from the wire.
import type { HostEvent } from '@shared/agent-host'
import type { Locale } from '@shared/locale'
import type { SessionView, ThreadEntry } from '@shared/thread'
import { AccessService } from './live-access'
import { AccountService } from './live-account'
import { AdminService } from './live-admin'
import { ArtifactsService } from './live-artifacts'
import { BoardService } from './live-board'
import { BotsService } from './live-bots'
import { CommandsService } from './live-commands'
import { DraftsService, purgeDraftsStore } from './live-drafts'
import { FilesService } from './live-files'
import { GitService } from './live-git'
import { HandoffService } from './live-handoff'
import { InboxService } from './live-inbox'
import { LinkpreviewService } from './live-linkpreview'
import { MarketService } from './live-market'
import { MemoryService } from './live-memory'
import { OptionsService } from './live-options'
import { ProjectsService, type ProjectDirectory } from './live-projects'
import type { LiveResponse, ServiceName, ServiceRequest } from './live-protocol'
import { ProvidersService } from './live-providers'
import { QueueundoService } from './live-queueundo'
import { RecoveryService } from './live-recovery'
import { ReviewService } from './live-review'
import { RewindService } from './live-rewind'
import { RolesService } from './live-roles'
import { RoutinesService } from './live-routines'
import { SearchService } from './live-search'
import { SessionsService } from './live-sessions'
import { SettingsService, type LiveSettings } from './live-settings'
import { SideagentsService } from './live-sideagents'
import { TasksService } from './live-tasks'
import { TerminalService } from './live-terminal'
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
  draftOptions(id: number): Pick<import('./live-agents').LiveAgents, 'draftEffort'> | undefined
  project(path: unknown): string
  workspace(id: number, path: unknown): string
  session(id: number): string
  reviewEntry?(id: number, anchor: string): ThreadEntry | undefined
  recoverySession?(id: number): SessionView | undefined
  paintedLinkMatch?(id: number, matchText: (text: string) => boolean): boolean
  turnTools?(id: number, anchor: string): { sessionId: string; toolIds: string[] } | undefined
  rewindTarget?(id: number, anchor: string): { sessionId: string; entry: ThreadEntry } | undefined
}

export interface ServiceContext extends Bindings {
  profile: string
  locale(): Locale
  cloud(): boolean
  emit(id: number, data: unknown): void
}

interface Service {
  handle(id: number, token: number, data: unknown): Promise<unknown>
  receive?(event: HostEvent): void
  close?(): Promise<void>
}

export class LiveServices {
  private readonly instances = new Map<ServiceName, Service>()
  private readonly pending = new Map<string, Promise<void>>()
  private readonly unsubRestore?: () => void
  private draftsNeedsPurge = false
  private closing = false

  constructor(
    private readonly bindings: Bindings,
    private readonly emit: (frame: LiveResponse) => void,
    private readonly runtime?: DesktopRuntime,
  ) {
    this.unsubRestore = runtime?.settings?.onRestoreLastSessionDisable?.(() =>
      this.purgeDraftsOnDisable(runtime.profile),
    )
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

  private create(service: ServiceName): Service {
    const runtime = this.runtime
    const context: ServiceContext = {
      ...this.bindings,
      get profile() {
        if (!runtime) throw new PreviewError('operation_restricted')
        return runtime.profile
      },
      locale: () => runtime?.settings.locale() ?? 'en',
      cloud: () => runtime?.settings.cloud() ?? false,
      emit: (id, data) => {
        if (!this.closing) this.emit({ v: 1, op: 'service', service, id, token: 0, data })
      },
    }
    switch (service) {
      case 'files':
        return new FilesService(context)
      case 'git':
        return new GitService(context)
      case 'terminal':
        return new TerminalService(context)
      case 'usage':
        return new UsageService(context)
      case 'search':
        return new SearchService(context)
      case 'options':
        return new OptionsService(context)
      case 'projects':
        return new ProjectsService(context)
      case 'sessions':
        return new SessionsService(context)
      case 'inbox':
        return new InboxService(context)
      case 'artifacts':
        return new ArtifactsService(context)
      case 'routines':
        return new RoutinesService(context)
      case 'market':
        return new MarketService(context)
      case 'bots':
        return new BotsService(context)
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
        return new ReviewService(context)
      case 'handoff':
        return new HandoffService(context)
      case 'turnundo':
        return new TurnundoService(context)
      case 'sideagents':
        return new SideagentsService(context)
      case 'admin':
        return new AdminService(context)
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
        return new SettingsService(context, runtime.settings, runtime.agentsReady)
      case 'account':
        if (!runtime) throw new PreviewError('operation_restricted')
        return new AccountService(context)
    }
  }

  process({ id, service, token, data }: ServiceRequest): void {
    // Serialize writes in a service, across rows for shared project and profile
    // state. OAuth cancellation must be able to pass an outstanding login, and
    // long-running agent install/update tasks use their own serial lane so
    // overview polling and task cancellation on settings remain responsive.
    const agentTask =
      service === 'settings' &&
      data !== null &&
      typeof data === 'object' &&
      !Array.isArray(data) &&
      Object.prototype.hasOwnProperty.call(data, 'action') &&
      ((data as { action?: unknown }).action === 'agentInstall' ||
        (data as { action?: unknown }).action === 'agentUpdate')
    const key =
      service === 'account'
        ? service + token
        : service === 'terminal'
          ? service + id
          : agentTask
            ? 'settings:agent-task'
            : service
    const header = { v: 1, op: 'service', id, service, token } as const
    const task = (this.pending.get(key) ?? Promise.resolve())
      .then(async () => {
        if (this.closing) return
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
        const result = await instance.handle(id, token, data)
        if (!this.closing) this.emit({ ...header, data: result ?? null })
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

  async close(): Promise<void> {
    this.closing = true
    this.unsubRestore?.()
    // Cancel a pending browser sign-in before waiting for its callback.
    const account = this.instances.get('account')
    this.instances.delete('account')
    await account?.close?.()
    await this.drain()
    await Promise.all([...this.instances.values()].map((instance) => instance.close?.()))
    this.instances.clear()
  }
}
