import type { HostEvent } from '@shared/agent-host'
import { hasValidAgentId, type AgentId } from '@shared/agents'
import { botChats } from '@shared/bots'
import { FrontSessionsTracker } from '@shared/front-sessions'
import {
  followShownSession,
  removeEmptySessions,
  sessionRemoved,
  clearReturnedDraft,
  takeReturnedMessages,
} from '@renderer/app/actions'
import { hasPendingSessions } from '@renderer/stores/pending-sessions'
import { onAppEvent } from '@renderer/app/events'
import { launchTarget } from '@renderer/app/restore'
import { restoreDraftAttachments } from '@renderer/features/session/composer/attachments'
import { allPanes, readLayout } from '@renderer/features/split/layout'
import { openCatalogRow } from '@renderer/features/marketplace/plugin-landing'
import {
  botHost,
  errorMessage,
  forgetSessionHost,
  fromLocalHostEvent,
  host,
  hostAt,
  learnSessionHosts,
  reloadAppWindow,
  sessionHost,
} from '@renderer/lib/host'
import { whenHostHas } from '@renderer/lib/host-features'
import { hostOfPath } from '@renderer/lib/host-paths'
import { syncPlatformStyles } from '@renderer/lib/conditional-styles'
import { isHosted, platform } from '@renderer/lib/platform'
import {
  followPageVisibility,
  followWindowFocus,
  isWindowBlurred,
  subscribeWindowBlurred,
} from '@renderer/lib/page-visibility'
import { initAccount, useAccountStore } from '@renderer/stores/account'
import { loadAgentOptions, receiveAgentOptions } from '@renderer/stores/agent-options'
import { clearPlaceOutlineCache } from '@renderer/features/artifacts/place-outline'
import { saveBackSyncStopped } from '@renderer/features/artifacts/save-back'
import { clearArtifactThumbnailsCache } from '@renderer/features/artifacts/thumbnails'
import { clearWaitingRepliesCache } from '@renderer/features/artifacts/waiting-replies'
import {
  clearArtifactChangesCache,
  clearArtifactVersionReadsCache,
} from '@renderer/features/session/entries/artifact-changes'
import { invalidateFilePreviewCache } from '@renderer/features/files/file-hover-cache'
import {
  forgetSessionMedia,
  invalidateMediaForSession,
} from '@renderer/features/session/media/grants'
import { readHostDefaultAgent } from '@renderer/features/session/new-session/default-agent'
import {
  hostRestarted,
  preparedRemoved,
  receivePrepared,
} from '@renderer/features/session/new-session/prepared'
import { clearSessionOutputsCache } from '@renderer/features/sidebar/use-outputs'
import {
  hostAgentChanged,
  hostAgentRemoved,
  receiveSignInLink,
  useAgentsStore,
} from '@renderer/stores/agents'
import { clearArtifactViewerState } from '@renderer/stores/artifact-viewer'
import {
  artifactsAccountChanged,
  artifactsChanged,
  onHiddenArtifacts,
  receiveArtifactEvent,
  refreshLocalArtifacts,
} from '@renderer/stores/artifacts'
import { useConnectionStore } from '@renderer/stores/connection'
import { filesChanged, refreshWatchedFiles, rewatchFiles } from '@renderer/stores/files'
import {
  loadGitTools,
  receiveCurrentPr,
  receiveGitStatus,
  receiveGitTools,
  receiveProjectDeepScanProgress,
  receiveReference,
  refreshShownProject,
  rewatchGit,
  scheduleProjectRepositoriesRefresh,
  syncReferences,
} from '@renderer/stores/git'
import { needsRepositorySummaries } from '@renderer/stores/project-repos'
import { notifyProjectConfigConsentsChanged } from '@renderer/stores/project-config-events'
import { loadGitHubStar, receiveGitHubStar } from '@renderer/stores/github-star'
import {
  marketConnectionChanged,
  marketKeysChanged,
  useMarketplaceStore,
  marketPluginsChanged,
} from '@renderer/stores/marketplace'
import { marketPublishedChanged } from '@renderer/stores/market-published'
import { loadKettuCommands } from '@renderer/stores/kettu-commands'
import { loadPluginSurfaces, pluginSurfacesChanged } from '@renderer/stores/plugin-surfaces'
import {
  loadHostSshForwards,
  receiveSshForwards,
  receiveSshLeases,
  receiveSshVault,
} from '@renderer/stores/ssh-vault'
import { loadKettuRoles } from '@renderer/stores/kettu-roles'
import { loadPluginRefs } from '@renderer/stores/plugin-refs'
import { memoryChanged } from '@renderer/stores/memory'
import { findProjectForSession, projectFolders, useProjectsStore } from '@renderer/stores/projects'
import { sessionFolder } from '@renderer/lib/session-folder'
import { useBotsStore } from '@renderer/stores/bots'
import { useRoutinesStore } from '@renderer/stores/routines'
import { useIdleReleaseStore } from '@renderer/stores/idle-release'
import { useProtocolBridgeStore } from '@renderer/stores/protocol-bridge'
import { loadAutoFixSnapshot, receiveAutoFixWatch } from '@renderer/stores/autofix'
import { hostLoadOpened, receiveLoad } from '@renderer/stores/host-load'
import { useWorkflowsStore } from '@renderer/stores/workflows'
import {
  forgetInboxSession,
  inboxHostOpened,
  observeInboxSessionSummary,
  receiveInboxSuggestion,
} from '@renderer/features/overview/use-inbox-requests'
import { useAgentInboxStore } from '@renderer/stores/agent-inbox'
import { suggestionsHostOpened, useSuggestionsStore } from '@renderer/stores/workflow-suggestions'
import { useTasksStore } from '@renderer/stores/tasks'
import { cancelPendingSummary, enqueueSessionSummary } from '@renderer/stores/frame-batch'
import {
  hostSupportsArchivedLazy,
  hydrateSessionSummary,
  scheduleArchivedStatsRefresh,
} from '@renderer/stores/archived-sessions'
import { registerOpenSessionIdsReader, useSessionsStore } from '@renderer/stores/sessions'
import { initSettings, useSettingsStore } from '@renderer/stores/settings'
import {
  loadHostModelProviders,
  receiveAgentProviderHostEvent,
} from '@renderer/stores/agent-providers'
import { hostScopeEvent } from '@renderer/stores/host-scope'
import { fleetHostEvent } from '@renderer/stores/fleet-updates'
import { receiveProvidersChanged } from '@renderer/stores/providers'
import { initRemote } from '@renderer/stores/remote'
import { initSharing } from '@renderer/stores/sharing'
import { initTerminals } from '@renderer/stores/terminals'
import {
  followUninstalledPluginThemes,
  initThemes,
  leaveUninstalledPluginTheme,
} from '@renderer/stores/themes'
import { keepWatched, receiveBatch, rewatchAll } from '@renderer/stores/threads'
import {
  clearHostSessionBrowserTabs,
  forgetSessionBrowserTabs,
  hostBrowserTabsOpened,
  receiveSessionBrowserTabs,
} from '@renderer/stores/session-browser-tabs'
import { forgetViewers, receiveViewers } from '@renderer/stores/viewers'
import { initUpdates } from '@renderer/stores/updates'
import {
  followUsageHosts,
  loadToday,
  loadUsageStatus,
  receiveUsageStatus,
  refreshOpenCodeLimits,
  usageChanged,
} from '@renderer/stores/usage'
import {
  closeHiddenArtifacts,
  lastSessionId,
  layoutSessions,
  openArtifact,
  openSession,
  registerOpenSessionHydrator,
  resetLayout,
  restoreLayout,
  savedLayout,
  shownBotId,
  shownLayoutSessions,
  useViewStore,
} from '@renderer/stores/view'
import { hostRequestEvent } from '@renderer/features/settings/host-requests'

/** Refreshes a host's plugin-backed commands, roles, surfaces and link/mention refs. */
export function refreshHostPlugins(
  hostId: string | null,
  options: { loadSurfaces?: boolean } = {},
): void {
  void loadKettuCommands(hostId)
  void loadKettuRoles(hostId)
  if (options.loadSurfaces) void loadPluginSurfaces(hostId)
  else pluginSurfacesChanged(hostId)
  void loadPluginRefs(hostId, { retryFailed: true })
  // A plugin uninstalled while off takes its chosen theme with it, though no theme changed.
  if (hostId === null) void leaveUninstalledPluginTheme()
}

/** An event of this computer's agent host, or with `hostId` of another host's. */
export function onHostEvent(event: HostEvent, hostId: string | null = null): void {
  if (hostId === null) fromLocalHostEvent(event)
  // Another host's requests of devices of the account, which this computer may answer too.
  if (hostId !== null && hostRequestEvent(hostId, event)) return
  switch (event.type) {
    case 'session.patches':
      receiveBatch(event.batch)
      return
    case 'session.summary': {
      // A prepared session is New session's alone until its first message.
      if (event.summary.prepared) {
        receivePrepared(event.summary, hostId)
        return
      }
      observeInboxSessionSummary(event.summary)
      enqueueSessionSummary(
        event.summary,
        (summary) => {
          // 回合结束时刷新非实时仓库摘要、项目文件树以及媒体缓存。
          const owner = findProjectForSession(useProjectsStore.getState().projects, summary)
          if (owner && needsRepositorySummaries(owner)) {
            scheduleProjectRepositoriesRefresh(owner.path)
          }
          const roots = new Set<string>([sessionFolder(summary), summary.projectPath])
          for (const folder of summary.folders ?? []) roots.add(folder)
          if (summary.worktree?.path) roots.add(summary.worktree.path)
          for (const repo of summary.worktree?.repositories ?? []) {
            if (repo.path) roots.add(repo.path)
          }
          if (owner) {
            for (const folder of projectFolders(owner)) roots.add(folder)
          }
          for (const folder of roots) {
            if (folder) filesChanged(folder)
          }
          invalidateMediaForSession(summary.id)
        },
        (summary) => useSessionsStore.getState().upsert(summary),
        (id) => useSessionsStore.getState().byId[id],
      )
      return
    }
    case 'session.removed': {
      const prevSummary = useSessionsStore.getState().byId[event.sessionId]
      cancelPendingSummary(event.sessionId)
      forgetInboxSession(event.sessionId)
      forgetViewers(event.sessionId)
      forgetSessionBrowserTabs(event.sessionId)
      forgetSessionMedia(event.sessionId)
      invalidateFilePreviewCache({ sessionId: event.sessionId })
      if (!preparedRemoved(event.sessionId)) sessionRemoved(event.sessionId)
      if (hostId !== null) forgetSessionHost(event.sessionId)
      if (!prevSummary || prevSummary.archivedAt !== null) {
        scheduleArchivedStatsRefresh(hostId)
      }
      return
    }
    case 'session.returned':
      void takeReturnedMessages(event.sessionId, hostId)
      return
    case 'session.returnedCleared':
      clearReturnedDraft(event.sessionId, event.text, event.attachmentIds)
      return
    case 'session.viewers':
      receiveViewers(event.sessionId, event.viewers)
      return
    case 'browser.tabs':
      receiveSessionBrowserTabs(event.sessionId, event.tabs)
      return
    case 'projects.changed':
      useProjectsStore.getState().setAll(event.projects, hostId)
      if (event.noProject) useProjectsStore.getState().setNoProject(hostId, event.noProject)
      if (event.projectGroups !== undefined) {
        useProjectsStore.getState().setProjectGroups(hostId, event.projectGroups)
      }
      scheduleArchivedStatsRefresh(hostId)
      return
    case 'projects.deepScanProgress':
      receiveProjectDeepScanProgress(event.progress)
      return
    case 'git.changed':
      receiveGitStatus(event.status)
      return
    case 'files.changed':
      filesChanged(event.projectPath)
      return
    case 'git.pr':
      receiveCurrentPr(event.projectPath, event.pr)
      return
    case 'git.reference':
      receiveReference(event.url, event.found, hostId)
      return
    case 'git.tools':
      receiveGitTools(hostId, event.tools)
      return
    case 'autofix.changed':
      receiveAutoFixWatch(hostId, event.watch)
      return
    case 'agent.status':
      if (!hasValidAgentId(event.status)) return
      if (hostId === null) useAgentsStore.getState().setOne(event.status)
      else {
        hostAgentChanged(hostId, event.status)
        hostScopeEvent(hostId, event)
      }
      return
    case 'agent.removed':
      if (hostId === null) useAgentsStore.getState().remove(event.agentId)
      else {
        hostAgentRemoved(hostId, event.agentId)
        hostScopeEvent(hostId, event)
      }
      return
    case 'agent.options':
      receiveAgentOptions(event.options, hostId)
      return
    case 'agents.signInLink':
      receiveSignInLink(hostId, event.agentId, event.url)
      return
    case 'routine.changed':
      useRoutinesStore.getState().receive(event.routine, hostId)
      return
    case 'routine.removed':
      useRoutinesStore.getState().removed(event.routineId, hostId)
      return
    case 'routine.run':
      useRoutinesStore.getState().receiveRun(event.run, hostId)
      return
    case 'bot.changed':
      useBotsStore.getState().receiveBot(event.bot, hostId)
      return
    case 'bot.removed':
      useBotsStore.getState().receiveRemoved(event.botId, hostId)
      return
    case 'bot.request':
      useBotsStore.getState().receiveRequest(event.request, hostId)
      return
    case 'bot.requestsRemoved':
      useBotsStore.getState().receiveRequestsRemoved(event.botId, event.requestIds, hostId)
      return
    case 'bot.memoryProposals':
      useBotsStore.getState().receiveMemoryProposals(event.botId, event.proposals, hostId)
      return
    case 'bot.channelsChanged':
      useBotsStore.getState().receiveChannels(event.channels, hostId)
      return
    case 'bot.targetsChanged': {
      const bots = useBotsStore.getState()
      if (bots.targets.length > 0 && bots.targetsHome === hostId) {
        void bots.refreshTargets(hostId)
      }
      return
    }
    case 'task.changed':
      useTasksStore.getState().receive(event.task, hostId)
      return
    case 'task.removed':
      useTasksStore.getState().removed(event.taskId)
      return
    case 'workflows.changed':
      useWorkflowsStore.getState().changed(hostId)
      return
    case 'workflows.suggestion':
      useSuggestionsStore.getState().receive(event.suggestion)
      receiveInboxSuggestion(event.suggestion)
      return
    case 'agentInbox.changed':
      useAgentInboxStore.getState().receive(event, hostId)
      return
    case 'idleRelease.changed':
      useIdleReleaseStore.getState().receive(hostId, event.state)
      return
    case 'protocolBridge.changed':
      useProtocolBridgeStore.getState().receive(hostId, event.status)
      return
    case 'host.load':
      receiveLoad(hostId, event.load)
      return
    case 'ssh.leases':
      receiveSshLeases(hostId, event.leases)
      return
    case 'ssh.forwards':
      receiveSshForwards(hostId, event.forwards)
      return
  }
  receiveArtifactEvent(event, hostId)
  receiveAgentProviderHostEvent(hostId, event)
  if (event.type === 'artifacts.changed') artifactsChanged(hostId)
  if (event.type === 'artifacts.syncStopped') saveBackSyncStopped(event.path)
  if (event.type === 'memory.changed') memoryChanged(hostId)
  if (event.type === 'plugins.changed') {
    refreshHostPlugins(hostId)
    memoryChanged(hostId)
  }
  // The rest is each host's own: another host's goes to its Settings, if they have shown it.
  if (hostId !== null && event.type === 'usage.changed') usageChanged(hostId)
  // Only this window's own host is asked to star, as the prompts show its record.
  if (event.type === 'star.changed') {
    if (hostId === null) receiveGitHubStar(event.state)
    return
  }
  if (event.type === 'settings.open') {
    // A row of the desktop app's own comes only from this computer's host.
    openCatalogRow(event.section, event.item, event.row, hostId)
    return
  }
  if (hostId !== null) {
    fleetHostEvent(hostId, event)
    return hostScopeEvent(hostId, event)
  }
  switch (event.type) {
    case 'environment.changed':
      useAgentsStore.setState({ environment: event.info })
      break
    case 'usage.changed':
      usageChanged()
      break
    case 'usage.status':
      receiveUsageStatus(event.status)
      break
    case 'market.discoveryChanged':
      if (useMarketplaceStore.getState().discovery)
        void useMarketplaceStore.getState().loadDiscovery()
      if (useMarketplaceStore.getState().terminal)
        void useMarketplaceStore.getState().loadTerminal()
      break
    case 'market.skillTerminalChanged':
      if (useMarketplaceStore.getState().skillTerminal)
        void useMarketplaceStore.getState().loadSkillTerminal()
      break
    case 'market.mcpCheckChanged':
      useMarketplaceStore.setState((state) => ({
        mcpChecks: { ...state.mcpChecks, [event.serverId]: event.check },
      }))
      break
    case 'market.mcpToolsChanged':
      useMarketplaceStore.getState().mcpToolsChanged(event.serverId, event.changes)
      break
    case 'market.keysChanged':
      marketKeysChanged()
      break
    case 'market.connectionChanged':
      marketConnectionChanged(event)
      break
    case 'plugins.changed':
      marketPluginsChanged()
      break
    case 'market.publishedChanged':
      marketPublishedChanged(null)
      break
    case 'providers.changed':
      receiveProvidersChanged(null)
      break
    case 'projectConfig.consentsChanged':
      notifyProjectConfigConsentsChanged(null, event)
      break
  }
}

/** What the shell needs before it can show a session. */
function loadSessionState(): Promise<unknown> {
  return Promise.allSettled([
    useProjectsStore.getState().refresh(),
    useSessionsStore.getState().refresh(),
    useRoutinesStore.getState().load(),
    useBotsStore.getState().load(),
    useTasksStore.getState().load(),
    useAgentInboxStore.getState().load(null),
    loadAgentOptions(),
  ])
}

/**
 * This computer's agents. The host answers once it has detected them, after the login shell and
 * each harness's `--version`, so launch does not wait for them.
 */
function loadAgents(): Promise<void> {
  return useAgentsStore
    .getState()
    .refresh()
    .catch((error: unknown) => console.warn(`Could not read the agents: ${errorMessage(error)}`))
}

const MARKETPLACE_WARMUP_DELAY_MS = 4_000
const MARKETPLACE_WARMUP_INTERVAL_MS = 6 * 60 * 60_000
let marketplaceWarmupTimer: ReturnType<typeof setTimeout> | null = null
let marketplaceWarmupInterval: ReturnType<typeof setInterval> | null = null

/**
 * Lightweight background warmup of installed Marketplace state (plugins, workflows, community
 * standings, managed skill updates, and MCP statuses) so Sidebar badges and Settings › Updates
 * reflect pending reviews and available updates without opening Marketplace first.
 */
function runMarketplaceWarmup(): void {
  const market = useMarketplaceStore.getState()
  const settings = useSettingsStore.getState().settings
  const tasks: Promise<unknown>[] = [
    market.loadPlugins(),
    market.loadCommunityInstalled(false),
    useWorkflowsStore.getState().load(null),
  ]
  if (settings.marketplace.skills.length > 0) {
    tasks.push(market.checkSkillUpdates())
  }
  if (settings.marketplace.mcp.length > 0) {
    tasks.push(market.loadConnections(), market.loadMcpChecks(), market.loadMcpToolChanges())
  }
  void Promise.allSettled(tasks)
}

function scheduleMarketplaceWarmup(): void {
  if (marketplaceWarmupTimer !== null) clearTimeout(marketplaceWarmupTimer)
  marketplaceWarmupTimer = setTimeout(() => {
    marketplaceWarmupTimer = null
    runMarketplaceWarmup()
  }, MARKETPLACE_WARMUP_DELAY_MS)
  if (marketplaceWarmupInterval === null) {
    marketplaceWarmupInterval = setInterval(runMarketplaceWarmup, MARKETPLACE_WARMUP_INTERVAL_MS)
  }
}

/** Loads everything the shell shows; also runs after the agent host comes back. */
export async function loadHostState(): Promise<void> {
  useIdleReleaseStore.getState().reload(null)
  hostLoadOpened(null)
  refreshLocalArtifacts()
  await Promise.allSettled([
    loadSessionState(),
    loadAgents(),
    loadGitTools(),
    loadAutoFixSnapshot(null),
    loadGitHubStar(),
    loadUsageStatus(),
    loadToday(),
    loadHostModelProviders(null),
    loadHostSshForwards(null),
  ])
  scheduleMarketplaceWarmup()
}

/**
 * Loads it all again after it failed. A host that stopped for good refuses every request until it
 * is restarted, and its return reads it all again.
 */
export async function retryHostState(): Promise<void> {
  const state = useConnectionStore.getState().agentHost
  if (state === 'revoked') {
    reloadAppWindow()
    return
  }
  if (state !== 'failed') return loadHostState()
  try {
    await window.kettu.agents.restart()
  } catch (error) {
    useProjectsStore.setState({ error: errorMessage(error) })
  }
}

let launched = false

/** Hydrates local saved split/last sessions that are absent from `byId` (e.g. archived sessions). */
async function hydrateSavedLaunchSessions(): Promise<void> {
  if (!useSettingsStore.getState().settings.general.restoreLastSession) return
  if (!hostSupportsArchivedLazy(null)) return
  const { byId } = useSessionsStore.getState()
  const missing = new Set<string>()
  const parsed = readLayout(savedLayout)
  if (parsed) {
    for (const pane of allPanes(parsed)) {
      if (
        pane.view.kind === 'session' &&
        hostOfPath(pane.view.projectPath) === null &&
        !byId[pane.view.sessionId]
      ) {
        missing.add(pane.view.sessionId)
      }
    }
  }
  if (lastSessionId && !byId[lastSessionId]) {
    missing.add(lastSessionId)
  }
  if (missing.size === 0) return
  await Promise.allSettled(
    [...missing].map((id) => hydrateSessionSummary(id, null, { includeFamily: true })),
  )
}

/**
 * Leaves the launch view for the session shown when the app last closed, as Settings › General
 * allows, else for New session.
 */
function finishLaunch(): void {
  launched = true
  if (hasPendingSessions()) return
  const { main } = useViewStore.getState()
  // A viewer opened while launch was restoring would go back to the launch view, which nothing
  // leaves again: what launch shows goes beneath it, and the viewer opens over that.
  const over = main.kind === 'artifact' && main.back.kind === 'launch' ? main : null
  const { byId } = useSessionsStore.getState()
  const target = launchTarget({
    enabled: useSettingsStore.getState().settings.general.restoreLastSession,
    layout: savedLayout,
    lastSessionId,
    main: over ? over.back : main,
    byId,
  })
  if (target?.kind === 'layout') {
    restoreLayout(target.layout)
  } else if (target?.kind === 'session') {
    resetLayout(target.summary.projectPath, null)
    openSession(target.summary.id, target.summary.projectPath)
  } else if (target) {
    // New session alone, with the target host's default agent, in the selected project.
    const selectedProject = useViewStore.getState().projectPath
    const targetHost = selectedProject !== null ? hostOfPath(selectedProject) : null
    resetLayout(selectedProject, readHostDefaultAgent(targetHost, useAgentsStore.getState()))
  }
  if (over) openArtifact(over.id, over.history ? { history: true } : {})
}

const frontSessions = new FrontSessionsTracker()
let shownBot: string | null | undefined = undefined
/** The chat session told last as the shown Bot's, null being its main chat. */
let shownBotChat: string | null = null
/** The host told last which of its Bots is shown, null being this computer. */
let shownBotHost: string | null = null

function visibleFrontSessionIds(): string[] {
  const state = useViewStore.getState()
  const activeBotId = shownBotId(state)
  const botsState = useBotsStore.getState()
  const activeBot = activeBotId ? botsState.byId[activeBotId] : undefined
  const shownChat = activeBot
    ? botChats(activeBot).find(
        (chat) => !chat.archived && chat.id === botsState.chatShown?.[activeBot.id],
      )
    : undefined
  const botMainSessionId = (shownChat ? shownChat.sessionId : activeBot?.mainSessionId) ?? null
  const layoutShown = shownLayoutSessions(state)
  return botMainSessionId && !layoutShown.includes(botMainSessionId)
    ? [...layoutShown, botMainSessionId]
    : layoutShown
}

/**
 * Tells the host which sessions and Bot workbench are shown in front; work that finishes
 * anywhere else leaves its session or Bot unread. Every session of the split stays watched,
 * folded panes included.
 */
function showFront(again = false): void {
  const state = useViewStore.getState()
  const activeBotId = shownBotId(state)
  const botsState = useBotsStore.getState()
  const activeBot = activeBotId ? botsState.byId[activeBotId] : undefined
  // The Bot's page shows one of its chats, the main one unless another was picked.
  const shownChat = activeBot
    ? botChats(activeBot).find(
        (chat) => !chat.archived && chat.id === botsState.chatShown?.[activeBot.id],
      )
    : undefined
  const botMainSessionId = (shownChat ? shownChat.sessionId : activeBot?.mainSessionId) ?? null
  const botHome =
    activeBotId === null ? shownBotHost : (botsState.homes?.[activeBotId] ?? botHost(activeBotId))
  if (
    activeBotId !== null &&
    botMainSessionId !== null &&
    botHome !== null &&
    sessionHost(botMainSessionId) === null
  ) {
    learnSessionHosts(botHome, [botMainSessionId])
  }
  const layoutShown = shownLayoutSessions(state)
  const sessionIds =
    botMainSessionId && !layoutShown.includes(botMainSessionId)
      ? [...layoutShown, botMainSessionId]
      : layoutShown
  const layoutIds = layoutSessions(state.layout)
  keepWatched(
    botMainSessionId && !layoutIds.includes(botMainSessionId)
      ? [...layoutIds, botMainSessionId]
      : layoutIds,
  )
  const focused = !isWindowBlurred()
  const key =
    sessionIds.length === 0
      ? ''
      : `${focused ? '1' : '0'}\n${sessionIds.map((id) => `${sessionHost(id) ?? ''}\0${id}`).join('\n')}`
  const sessionsState = useSessionsStore.getState()
  const unreadShownSessions = sessionIds.filter(
    (id) => sessionsState.byId[id]?.attention === 'unread',
  )
  const shownChatUnread =
    activeBotId !== null &&
    botMainSessionId !== null &&
    sessionsState.byId[botMainSessionId]?.attention === 'unread'
  frontSessions.sync({
    sessionIds,
    key,
    unreadSessionIds: unreadShownSessions,
    force: again,
    send: (ids) => host('sessions.show', { sessionIds: ids, focused }),
    onClearUnread: (ids) => {
      const store = useSessionsStore.getState()
      for (const id of ids) {
        const currentSummary = store.byId[id]
        if (currentSummary?.attention === 'unread') {
          store.upsert({ ...currentSummary, attention: 'none' })
        }
      }
    },
  })
  const botUnreadWhileShown = activeBotId !== null && activeBot?.unread === true
  if (
    activeBotId !== shownBot ||
    botHome !== shownBotHost ||
    botMainSessionId !== shownBotChat ||
    botUnreadWhileShown ||
    shownChatUnread ||
    again
  ) {
    shownBot = activeBotId
    shownBotChat = botMainSessionId
    if (activeBotId !== null) {
      botsState.clearUnreadLocal(activeBotId)
    }
    // 同步乐观清除当前已打开 Bot 对话会话的本地未读态，避免往返主机期间蓝点闪烁或残留。
    if (activeBotId !== null && botMainSessionId !== null) {
      const currentSummary = useSessionsStore.getState().byId[botMainSessionId]
      if (currentSummary?.attention === 'unread') {
        useSessionsStore.getState().upsert({ ...currentSummary, attention: 'none' })
      }
    }
    // The Bot's home host hears it is shown; the one that showed another hears none is now.
    if (botHome !== shownBotHost) {
      void hostAt(shownBotHost, 'bots.show', { botId: null }).catch(() => {})
    }
    shownBotHost = botHome
    void hostAt(
      botHome,
      'bots.show',
      activeBotId !== null && botMainSessionId !== null
        ? { botId: activeBotId, chatSessionId: botMainSessionId }
        : { botId: activeBotId },
    ).catch(() => {})
  }
}

let wasDisconnected = false

/**
 * Starts loading what the shell shows; resolves once the settings and the themes are in, or
 * failed to load.
 */
export function bootstrap(): Promise<unknown> {
  // Platform styles, such as the Windows scrollbars, key off these.
  document.documentElement.dataset.platform = platform
  syncPlatformStyles(platform)
  document.documentElement.dataset.client = window.kettu.client
  registerOpenSessionIdsReader(() => {
    const state = useViewStore.getState()
    const ids = new Set<string>(layoutSessions(state.layout))
    if (state.main.kind === 'session') ids.add(state.main.sessionId)
    return ids
  })
  registerOpenSessionHydrator((sessionId, projectPath) => {
    const targetHost = hostOfPath(projectPath)
    if (targetHost !== null) learnSessionHosts(targetHost, [sessionId])
    if (!useSessionsStore.getState().byId[sessionId]) {
      void hydrateSessionSummary(sessionId, targetHost, { includeFamily: true })
    }
  })
  const agents = window.kettu.agents
  agents.onEvent((event) => onHostEvent(event))
  window.kettu.sshVault?.onChanged((snapshot) => receiveSshVault(null, snapshot))
  agents.onConnection((state) => {
    useConnectionStore.setState({ agentHost: state })
    // The host keeps the session through the drop: nothing is read again.
    if (state === 'resuming') return
    if (state !== 'connected') {
      wasDisconnected = true
      clearHostSessionBrowserTabs(null)
      return
    }
    if (!wasDisconnected) return
    wasDisconnected = false
    hostBrowserTabsOpened(null)
    // A host that stopped before it recorded the removal runs it now; one that did does nothing.
    void removeEmptySessions()
    void loadHostState()
    artifactsChanged()
    refreshHostPlugins(null, { loadSurfaces: true })
    marketPluginsChanged()
    suggestionsHostOpened(null)
    inboxHostOpened(null)
    hostRestarted(null)
    rewatchAll((sessionId) => sessionHost(sessionId) === null)
    showFront(true)
    rewatchGit(null)
    rewatchFiles(null)
  })
  useViewStore.subscribe(() => showFront())
  useSessionsStore.subscribe((state, prev) => {
    const visibleIds = visibleFrontSessionIds()
    if (
      visibleIds.some(
        (id) => state.byId[id]?.attention === 'unread' && prev.byId[id]?.attention !== 'unread',
      )
    ) {
      showFront()
    }
  })
  useBotsStore.subscribe((state, prev) => {
    const activeBotId = shownBotId(useViewStore.getState())
    if (!activeBotId) return
    const nextBot = state.byId[activeBotId]
    const prevBot = prev.byId[activeBotId]
    if (
      nextBot?.mainSessionId !== prevBot?.mainSessionId ||
      nextBot?.chats !== prevBot?.chats ||
      state.chatShown?.[activeBotId] !== prev.chatShown?.[activeBotId] ||
      state.homes?.[activeBotId] !== prev.homes?.[activeBotId] ||
      (nextBot?.unread === true && prevBot?.unread !== true)
    ) {
      showFront()
    }
  })
  onHiddenArtifacts((hidden) => {
    closeHiddenArtifacts(hidden)
    clearArtifactViewerState(hidden)
  })
  let seenAccountId: string | null | undefined = undefined
  useAccountStore.subscribe((state) => {
    if (state.status === null) return
    const next = state.status.state === 'signed-in' ? state.status.account.id : null
    if (seenAccountId === undefined) {
      seenAccountId = next
      return
    }
    if (next === seenAccountId) return
    seenAccountId = next
    clearArtifactChangesCache()
    clearArtifactThumbnailsCache()
    clearPlaceOutlineCache()
    clearWaitingRepliesCache()
    clearArtifactVersionReadsCache()
    clearSessionOutputsCache()
    artifactsAccountChanged()
  })
  followShownSession()
  followUsageHosts()
  // A project list that fills after launch, as after a failed first read, leaves the launch view.
  useProjectsStore.subscribe((state, previous) => {
    if (launched && state.projects !== previous.projects) finishLaunch()
  })

  const settingsReady = initSettings()
  const themesReady = initThemes()
  followUninstalledPluginThemes()
  void initRemote()
  // A host without them, as the daemon, is never asked.
  whenHostHas('sharing', () => void initSharing())
  whenHostHas('updates', () => {
    initUpdates().catch((error: unknown) => console.error('Could not read the updates', error))
  })
  if (isHosted) void initAccount()
  initTerminals()
  // The terminal command exiting is the only signal a sign-in finished. Read the account again,
  // including when the last attempt had marked it required.
  onAppEvent((event) => {
    if (event.kind !== 'sign-in-finished') return
    void hostAt(event.hostId, 'agents.refreshAccount', {
      agentId: event.agentId as AgentId,
      force: true,
      afterSignIn: true,
    }).catch((error: unknown) =>
      console.warn(`Could not read the account after sign-in: ${errorMessage(error)}`),
    )
  })
  // Before any composer shows, so each finds its draft's attachments.
  void restoreDraftAttachments()
  void takeReturnedMessages()
  // Asked first, so the host reads the threads before the ones the launch opens.
  void removeEmptySessions()
  refreshLocalArtifacts()
  const sessionState = loadSessionState()
  void loadAgents()
  void loadGitTools()
  void loadAutoFixSnapshot(null)
  void loadGitHubStar()
  // Leaving the launch view waits for the session list, not for the agents or git tools, whose
  // detection and `gh auth status` can take seconds.
  void Promise.allSettled([settingsReady, sessionState]).then(() =>
    hydrateSavedLaunchSessions().finally(() => {
      finishLaunch()
      scheduleMarketplaceWarmup()
    }),
  )

  followPageVisibility()
  subscribeWindowBlurred(() => showFront())
  followWindowFocus()
  window.addEventListener('online', () => {
    refreshOpenCodeLimits({ force: true, onlyWhenNeedsRecovery: true, includeRemote: true })
  })
  window.addEventListener('focus', () => {
    showFront()
    refreshShownProject()
    refreshWatchedFiles()
    refreshOpenCodeLimits({ force: false, onlyWhenNeedsRecovery: false, includeRemote: false })
  })
  // 窗口短时隐藏时延迟 15s 再向宿主发送空引用列表，避免快速切窗造成 <1 items>/<0 items> 震荡。
  let hideReferencesTimer: ReturnType<typeof setTimeout> | null = null
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') {
      if (hideReferencesTimer === null) {
        hideReferencesTimer = setTimeout(() => {
          hideReferencesTimer = null
          if (document.visibilityState === 'hidden') syncReferences(true)
        }, 15_000)
      }
      return
    }
    if (hideReferencesTimer !== null) {
      clearTimeout(hideReferencesTimer)
      hideReferencesTimer = null
    }
    syncReferences(true)
  })
  return Promise.allSettled([settingsReady, themesReady])
}
