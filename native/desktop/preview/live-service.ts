import { createHash, randomUUID } from 'node:crypto'
import { access, lstat, mkdir, readdir, realpath } from 'node:fs/promises'
import { homedir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { Worker } from 'node:worker_threads'
import type { HostEvent } from '@shared/agent-host'
import { attentionSoundScenario } from '@shared/attention'
import { browserHostFile } from '@shared/browser-host'
import { mcpBridgeFile } from '@shared/mcp-bridge'
import type { BusySession, HostToMain } from '@shared/host-control'
import type { MarketAccount } from '@shared/market-publish'
import type { UpdateResumeSession } from '@shared/update-resume'
import { matchLocale, type Locale } from '@shared/locale'
import { DESKTOP_DEV_PROFILE_DIR, DESKTOP_PROFILE_DIR } from '@shared/storage'
import { captureConsole, openProcessLogFromEnv, writeLog } from '@shared/log/process-log'
import type { AgentToPluginHost } from '@shared/plugin-host'
import { importKeyPair } from '@shared/remote/noise'
import { connectPort } from '@shared/socket-port'
import { version } from '../../../package.json'
import { configureAgyWorker } from '../../../src/agent-host/acp/agy-worker-client'
import { createGitService } from '../../../src/agent-host/git'
import { AgentHost } from '../../../src/agent-host/host'
import { hostKernel } from '../../../src/agent-host/native-kernel'
import { isAbsolutePath, isInside, samePath } from '../../../src/agent-host/paths'
import { settingsTargets } from '../../../src/agent-host/prepared'
import { nodeThreadWorker } from '../../../src/agent-host/threads/store'
import { nodeUsageWorker } from '../../../src/agent-host/usage/store'
import { PluginHost } from '../../../src/daemon/plugin-host'
import { DesktopPower } from './live-power'
import { watchClockJump, type ClockJumpWatcher } from '../../../src/host-services/clock-jump'
import { readJsonFile } from '../../../src/host-services/json-file'
import { liveIdentityCipher } from './live-identity-cipher'
import {
  answerUnboundCredentialCall,
  LiveCredentials,
  type CredentialCallHost,
} from './live-credentials'
import {
  answerUnboundDesktopCall,
  LiveDesktopCalls,
  type DesktopCallHost,
} from './live-desktop-calls'
import { ExternalBrowserHost, registerExternalBrowserHost } from './live-browser-external'
import { LiveEditors } from './live-editors'
import { LiveFileAccess } from './live-file-access'
import { LiveDeviceHost } from './live-device-host'
import { LiveDiagnostics } from './live-diagnostics'
import { LocalComputer } from './live-desktop-preferences'
import { LiveArtifactRuntime } from './live-artifact-runtime'
import { createHostArtifactImporter } from './live-artifact-import'
import { LiveDecisionRenderBridge } from './live-genui-render'
import { ArtifactError } from '../../../src/agent-host/artifacts/store'
import { answerUnboundMarketCall, LiveMarketCalls, type MarketCallHost } from './live-market-calls'
import { LiveMcpInstall } from './live-mcp-install'
import {
  answerUnboundPluginSystemCall,
  LivePluginSystem,
  PluginDesktopBridge,
  type PluginSystemCallHost,
} from './live-plugin-system'
import { LivePluginRemote } from './live-plugin-remote'
import { LiveNative } from './live-native'
import { remoteClipboard } from './live-rd-clipboard'
import { HostingNotificationFeed } from './live-hosting-notifications'
import { answerUnboundRemoteCall, LiveRemoteCalls, type RemoteCallHost } from './live-remote-calls'
import { RemoteHub } from './live-remote-hub'
import {
  applyProjectMovesToSettings,
  createFolderChangeHostCoordinator,
  forwardProjectMovesToRemotes,
  HostFolderChangeChannel,
  registerHostFolderChangeChannel,
  unregisterHostFolderChangeChannel,
} from './live-projects'
import { LiveSettings } from './live-settings'
import { LiveSsh } from './live-ssh'
import {
  answerUnboundTerminalCall,
  LiveTerminalBinding,
  type TerminalCallHost,
} from './live-terminal-binding'
import type { DesktopRuntime } from './live-services'
import { LiveMediaGrantStore } from './live-thread-media'
import { PreviewError } from './protocol'
import { AdapterPort } from './adapter-port'
import type { HostRequester } from './replica'
import { watchAgentSettings } from './live-agents'

class ServiceError extends Error {
  constructor(readonly code: 'profile_busy' | 'host_start_failed' | 'cleanup_failed') {
    super(code)
  }
}

declare const __KETTU_GPUI_PACKAGED__: boolean
declare const __KETTU_GPUI_WEB_DEV_ROOT__: string | null

function appData(): string {
  if (process.platform === 'win32') return process.env.APPDATA ?? join(homedir(), 'AppData/Roaming')
  if (process.platform === 'darwin') return join(homedir(), 'Library/Application Support')
  return process.env.XDG_CONFIG_HOME ?? join(homedir(), '.config')
}

// Resolve existing junctions even when the selected parent has not been created yet.
async function canonical(path: string): Promise<string> {
  try {
    return await realpath(path)
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT' || dirname(path) === path) throw error
    return join(await canonical(dirname(path)), basename(path))
  }
}

interface ProfileLock {
  close(): Promise<void>
}

async function lockProfile(): Promise<{ dir: string; lock: ProfileLock }> {
  // Match window_bounds.rs. An explicit parent always selects its Oinas profile.
  const packaged = typeof __KETTU_GPUI_PACKAGED__ !== 'undefined' && __KETTU_GPUI_PACKAGED__
  const override = process.env.KETTU_GPUI_DATA_DIR
  const parent = override ?? appData()
  if (!isAbsolutePath(parent, process.platform)) throw new ServiceError('host_start_failed')
  const name = packaged || override !== undefined ? DESKTOP_PROFILE_DIR : DESKTOP_DEV_PROFILE_DIR
  const dir = join(await canonical(resolve(parent)), name)
  const reserved = [join(appData(), 'Kettu'), join(appData(), 'Kettu Dev')]
  const reservedProfile = process.env.KETTU_USER_DATA?.trim()
  if (reservedProfile) reserved.push(resolve(reservedProfile))
  for (const path of reserved) {
    const root = await canonical(path)
    if (samePath(dir, root, process.platform) || isInside(dir, root, process.platform)) {
      throw new ServiceError('host_start_failed')
    }
  }
  await mkdir(dir, { recursive: true, mode: 0o700 })
  if ((await lstat(dir)).isSymbolicLink()) throw new ServiceError('host_start_failed')
  const lockName = 'gpui-lock.sqlite'
  const files = await readdir(dir, { withFileTypes: true })
  if (files.length && !files.some((file) => file.name === lockName && file.isFile())) {
    throw new ServiceError('host_start_failed')
  }

  // Hold a kernel-backed SQLite lock until shutdown has flushed all stores. Never unlink
  // the file: another process may already have opened it, including after a crash.
  const lock = await hostKernel().lockProfile(join(dir, lockName))
  if (!lock) throw new ServiceError('profile_busy')
  return { dir, lock }
}

// Unbound / standalone calls always receive an explicit refusal so no host
// callId ever hangs without a live profile binding.
export function answerDesktopCall(
  host: DesktopCallHost &
    Partial<CredentialCallHost> &
    Partial<RemoteCallHost> &
    Partial<MarketCallHost> &
    Partial<PluginSystemCallHost> &
    Partial<TerminalCallHost>,
  message: HostToMain,
): void {
  if (answerUnboundCredentialCall(host, message)) return
  if (answerUnboundRemoteCall(host, message)) return
  if (answerUnboundMarketCall(host, message)) return
  if (answerUnboundTerminalCall(host, message)) return
  if (answerUnboundPluginSystemCall(host, message)) return
  answerUnboundDesktopCall(host, message)
}

/**
 * Reads the persisted remote-host identity in read-only mode to derive the 32-hex
 * paired hostId without ever creating, migrating, or quarantining identity files.
 */
async function readExistingHostId(profileDir: string): Promise<string | null> {
  const file = join(profileDir, 'remote', 'identity.json')
  const stat = await lstat(file).catch(() => null)
  if (!stat || !stat.isFile() || stat.isSymbolicLink() || stat.nlink !== 1) return null
  const read = await readJsonFile(file)
  if (read.kind !== 'ok' || !read.value || typeof read.value !== 'object') return null
  const rec = read.value as Record<string, unknown>
  if (
    rec.version !== 1 ||
    typeof rec.privateKey !== 'string' ||
    typeof rec.encrypted !== 'boolean'
  ) {
    return null
  }
  let rawKey = rec.privateKey
  if (rec.encrypted) {
    if (!(await liveIdentityCipher.available())) return null
    try {
      rawKey = (await liveIdentityCipher.decrypt(Buffer.from(rec.privateKey, 'base64'))).result
    } catch {
      return null
    }
  }
  const bytes = Buffer.from(rawKey, 'base64')
  if (bytes.length !== 32) return null
  try {
    const pair = await importKeyPair(bytes)
    return createHash('sha256').update(pair.publicKey).digest('hex').slice(0, 32)
  } catch {
    return null
  }
}

export {
  applyProjectMovesToSettings,
  createFolderChangeHostCoordinator,
  forwardProjectMovesToRemotes,
} from './live-projects'

export async function startLiveService(
  onEvent: (event: HostEvent) => void,
  locale: Locale = matchLocale([Intl.DateTimeFormat().resolvedOptions().locale]),
  launchLocale?: Locale,
): Promise<{
  port: HostRequester
  runtime: DesktopRuntime
  canSleep(): boolean
  close(): Promise<void>
}> {
  // Fail a damaged installation before opening the user's profile or workers.
  const kernel = hostKernel()
  let currentPort = new AdapterPort(onEvent)
  const portFacade: HostRequester = {
    request: (method, params) => currentPort.request(method, params),
  }
  const artifactRuntime = new LiveArtifactRuntime()
  const mediaGrants = new LiveMediaGrantStore()
  const decisionRenderer = new LiveDecisionRenderBridge({ port: portFacade })
  const pluginDesktop = new PluginDesktopBridge()
  let lock: ProfileLock | undefined
  let profileDir: string | undefined
  let folderChangeChannel: HostFolderChangeChannel | undefined
  let host: AgentHost | undefined
  const requireHost = (): AgentHost => {
    if (!host || closing) throw new ServiceError('host_start_failed')
    return host
  }
  const artifactImporter = createHostArtifactImporter({
    artifactImport: (requestId, file, project) =>
      host
        ? host.artifactImport(requestId, file, project)
        : Promise.reject(new Error('host_not_ready')),
  })
  let pluginHost: PluginHost | undefined
  let pluginSystem: LivePluginSystem | undefined
  let externalBrowser: ExternalBrowserHost | undefined
  let desktopCalls: LiveDesktopCalls | undefined
  let credentials: LiveCredentials | undefined
  let remoteHub: RemoteHub | undefined
  let remoteCalls: LiveRemoteCalls | undefined
  let marketCalls: LiveMarketCalls | undefined
  let mcpInstaller: LiveMcpInstall | undefined
  let terminalBinding: LiveTerminalBinding | undefined
  let deviceHost: LiveDeviceHost | undefined
  let diagnostics: LiveDiagnostics | undefined
  let computer: LocalComputer | undefined
  let native: LiveNative | undefined
  let unbindIslandHost: (() => void) | undefined
  let hostingNotifications: HostingNotificationFeed | undefined
  let ssh: LiveSsh | undefined
  let boundSettings: LiveSettings | undefined
  const power = new DesktopPower()
  let unsubscribePower: (() => void) | undefined
  let clockJump: ClockJumpWatcher | undefined
  let hostAlive = false
  let cachedHostId: { stamp: string; id: string } | null = null
  const resumeListeners = new Set<() => void>()
  const syncedDataListeners = new Set<() => void>()
  const emitSyncedDataChanged = (): void => {
    if (closing || !hostAlive) return
    for (const listener of [...syncedDataListeners]) {
      try {
        listener()
      } catch {
        writeLog('warn', 'live-service', 'synced_data_listener_failed')
      }
    }
  }
  let closing: Promise<void> | undefined
  let renewing: Promise<void> | undefined
  let binding: Promise<void> | undefined
  let bindingInFlight = 0
  let agentsRegistering = 0
  let nextBusyId = 1
  let nextUpdateResumeId = 1
  const busyRequests = new Map<number, (result: { ok: boolean; items: BusySession[] }) => void>()
  const updateResumeRequests = new Map<number, (sessions: UpdateResumeSession[]) => void>()
  const settlePendingUpdateQueries = (): void => {
    for (const resolve of busyRequests.values()) resolve({ ok: false, items: [] })
    busyRequests.clear()
    for (const resolve of updateResumeRequests.values()) resolve([])
    updateResumeRequests.clear()
  }
  async function shutdown(): Promise<void> {
    let failed = false
    const run = async (step?: () => Promise<void>): Promise<void> => {
      if (!step) return
      try {
        await step()
      } catch {
        failed = true
      }
    }
    try {
      hostAlive = false
      unsubscribePower?.()
      power.close()
      clockJump?.stop()
      clockJump = undefined
      resumeListeners.clear()
      syncedDataListeners.clear()
      cachedHostId = null
      boundSettings?.bindDesktopUpdatesRuntime(null)
      settlePendingUpdateQueries()
      artifactRuntime.close()
      mediaGrants.clear()
      artifactImporter.close()
      decisionRenderer.close()
      pluginDesktop.close()
      hostingNotifications?.setPresent(false)
      hostingNotifications?.close()
      currentPort.disconnect()
      if (profileDir && folderChangeChannel) {
        unregisterHostFolderChangeChannel(profileDir, folderChangeChannel)
      }
      if (renewing) await Promise.allSettled([renewing])
      // A settings update already handed to the host must finish before the profile unlocks.
      if (binding) await Promise.allSettled([binding])
      await run(() => computer?.close() ?? Promise.resolve())
      // Stop desktop sharing and macOS Dynamic Island before tearing down the host.
      unbindIslandHost?.()
      unbindIslandHost = undefined
      await run(() => native?.close() ?? Promise.resolve())
      // Wait for in-flight local MCP install callbacks before closing credentials and host.
      await run(() => mcpInstaller?.close() ?? Promise.resolve())
      // Settle all host callbacks and unbind before closing the shared remote hub or host.
      await Promise.all([
        run(() => pluginSystem?.close() ?? Promise.resolve()),
        run(() => desktopCalls?.close() ?? Promise.resolve()),
        run(() => credentials?.close() ?? Promise.resolve()),
        run(() => marketCalls?.close() ?? Promise.resolve()),
        run(() => remoteCalls?.close() ?? Promise.resolve()),
        run(() => terminalBinding?.close() ?? Promise.resolve()),
        run(() => deviceHost?.close() ?? Promise.resolve()),
      ])
      await run(() => externalBrowser?.close() ?? Promise.resolve())
      await run(() => remoteHub?.close() ?? Promise.resolve())
      await run(() => host?.shutdown() ?? Promise.resolve())
      await run(() => pluginHost?.stop() ?? Promise.resolve())
      await run(() => credentials?.flush() ?? Promise.resolve())
      await run(() => ssh?.close() ?? Promise.resolve())
      await run(() => diagnostics?.close() ?? Promise.resolve())
      if (failed) throw new ServiceError('cleanup_failed')
      await lock?.close()
    } catch {
      // A failed shutdown may leave a writer alive. Keep its lock until process exit.
      throw new ServiceError('cleanup_failed')
    }
  }

  try {
    const debugRun = process.env.KETTU_GPUI_DEBUG_RUN === '1'
    delete process.env.KETTU_GPUI_DEBUG_RUN
    delete process.env.KETTU_LOG_DIR
    delete process.env.KETTU_LOG_ECHO
    openProcessLogFromEnv('gpui-live')
    captureConsole()
    const profile = await lockProfile()
    lock = profile.lock
    profileDir = profile.dir
    folderChangeChannel = registerHostFolderChangeChannel(profile.dir)
    const bundle = (name: string): string => join(__dirname, name + '.cjs')
    const wasmPath = join(__dirname, 'quickjs.wasm')
    const mcpBridgePath = join(__dirname, mcpBridgeFile(process.platform))
    await Promise.all([
      access(wasmPath),
      access(mcpBridgePath),
      access(bundle('agents-cli')),
      ...[
        'thread-worker',
        'usage-worker',
        'agy-worker',
        'session-router',
        'cline-host',
        'plugin-host',
      ].map((name) => access(bundle(name))),
    ])
    // A plugin can wake while AgentHost.start is still restoring its channels.
    pluginHost = new PluginHost({
      modulePath: bundle('plugin-host'),
      wasmPath,
      env: process.env,
      ready(socketPath) {
        if (closing) return
        void connectPort<AgentToPluginHost>(socketPath).then(
          (channel) => {
            if (!host || closing) channel.close()
            else host.connectPluginHost(channel)
          },
          () => writeLog('warn', 'live-service', 'plugin_host_connection_failed'),
        )
      },
    })
    configureAgyWorker(bundle('agy-worker'))
    const settings = new LiveSettings(profile.dir, locale, launchLocale)
    boundSettings = settings
    await settings.load()
    const syncPower = () => power.setRemote(settings.snapshot().remote)
    syncPower()
    unsubscribePower = settings.onRemotePowerChange(syncPower)
    diagnostics = new LiveDiagnostics(profile.dir, () => settings.snapshot())
    computer = new LocalComputer(settings)
    const showListeners = new Set<() => void>()
    const showKettu = () => {
      if (!closing) for (const listener of showListeners) listener()
    }
    pluginSystem = new LivePluginSystem(settings, {
      showKettu,
      ...pluginDesktop.options(process.platform, process.env),
    })
    const browserHostPath =
      typeof __KETTU_GPUI_WEB_DEV_ROOT__ === 'undefined'
        ? undefined
        : join(__dirname, browserHostFile(process.platform))
    // These stores use separate files. Wait for every handle before shutdown
    // can release the profile lock, even if one of the required reads fails.
    const [journal, driver, browser, keys, managedSsh] = await Promise.allSettled([
      diagnostics.start(debugRun),
      computer.prepare(),
      ExternalBrowserHost.create({
        profile: profile.dir,
        settings: () => settings.snapshot(),
        helperBinaryPath: browserHostPath,
      }),
      LiveCredentials.load({
        profile: profile.dir,
        servers: () => settings.snapshot().marketplace.mcp,
      }),
      LiveSsh.load(profile.dir),
    ])
    if (browser.status === 'fulfilled') externalBrowser = browser.value
    if (keys.status === 'fulfilled') credentials = keys.value
    if (managedSsh.status === 'fulfilled') ssh = managedSsh.value
    else writeLog('warn', 'live-service', 'ssh_store_unavailable')
    if (journal.status === 'rejected') throw journal.reason
    if (driver.status === 'rejected') throw driver.reason
    if (!externalBrowser || !credentials) throw new ServiceError('host_start_failed')
    const hasComputerDriver = driver.value
    registerExternalBrowserHost(profile.dir, externalBrowser)
    await externalBrowser.resume()
    const fileAccess = new LiveFileAccess({ userDataPath: profile.dir })
    desktopCalls = new LiveDesktopCalls(settings, {
      renderDecision: (callId, target) => decisionRenderer.renderTarget(callId, target),
      browser: externalBrowser,
      fileAccess: fileAccess.asDesktopHandlers(),
    })
    if (process.platform === 'darwin') {
      void fileAccess.probeFullDiskAccess().catch(() => 'unknown')
    }
    mcpInstaller = new LiveMcpInstall(settings, credentials)
    // RemoteHub and LiveNative perform no I/O on construction and start only on explicit actions.
    remoteHub = new RemoteHub(profile.dir, {
      relayPreference: () => settings.snapshot().remote.relayPreference,
    })
    const pluginRemote = new LivePluginRemote(remoteHub, { settings })
    remoteCalls = new LiveRemoteCalls(remoteHub, { pluginRemote, settings })
    marketCalls = new LiveMarketCalls()
    terminalBinding = new LiveTerminalBinding()
    deviceHost = new LiveDeviceHost(profile.dir, () => settings.locale())
    const clipboard = remoteClipboard()
    native = new LiveNative(profile.dir, settings, { clipboard })
    hostingNotifications = new HostingNotificationFeed()
    const worker = (name: string, workerData: unknown): Worker => {
      const thread = new Worker(bundle(name), { workerData, stdout: true, stderr: true })
      thread.stdout.resume()
      thread.stderr.resume()
      return thread
    }
    const folderCoordinator = createFolderChangeHostCoordinator({
      channel: folderChangeChannel,
      applyMoves: async (moves) => {
        await applyProjectMovesToSettings(settings, moves, process.platform)
        await forwardProjectMovesToRemotes(remoteHub, moves)
      },
      isClosing: () => Boolean(closing),
      onApplyError: () => writeLog('warn', 'live-service', 'follow_project_moves_failed'),
    })
    let activeAccount: string | null = null
    let activeMarketAccount: MarketAccount | null = null
    let registration: Promise<void> | undefined
    const applySettings = async (next: ReturnType<LiveSettings['host']>) => {
      if (!host) return
      await host.updateSettings(next)
      externalBrowser?.settingsChanged()
      native?.notifyIslandSettingsChanged()
    }
    const refreshWebhook = () => {
      if (closing) return
      void remoteCalls
        ?.refreshWebhookRoute(activeAccount !== null, (info) => {
          if (!closing) host?.setWebhookRoute(info)
        })
        .catch(() => writeLog('warn', 'live-service', 'webhook_refresh_failed'))
    }
    const pushAppearance = () =>
      host?.setColorMode(settings.snapshot().appearance.theme === 'dark' ? 'dark' : 'light')
    async function registerAgents(): Promise<void> {
      agentsRegistering++
      try {
        const currentHost = host
        if (!currentHost || closing) throw new ServiceError('host_start_failed')
        await currentHost.agents.detectAll()
        if (closing || host !== currentHost) throw new ServiceError('host_start_failed')
        bindingInFlight++
        try {
          binding = settings.bind(
            applySettings,
            currentHost.env.info().source === 'fallback'
              ? undefined
              : currentHost.agents.userPrograms(),
          )
          await binding
        } finally {
          bindingInFlight--
        }
      } finally {
        agentsRegistering--
      }
    }
    const agentsReady = () => (registration ??= registerAgents())
    const handleHostMessage = (message: HostToMain): void => {
      if (folderCoordinator.handleEarly(message)) return
      if (!host) return
      if (message.type === 'host:bot-work-working') {
        power.blocker.setBotWorkWorking(message.working)
        return
      }
      if (message.type === 'host:routines-working') {
        power.blocker.setRoutinesWorking(message.working)
        return
      }
      if (message.type === 'host:busy') {
        const resolve = busyRequests.get(message.requestId)
        if (resolve) {
          busyRequests.delete(message.requestId)
          resolve({ ok: true, items: message.sessions })
        }
        return
      }
      if (message.type === 'host:update-resume') {
        const resolve = updateResumeRequests.get(message.requestId)
        if (resolve) {
          updateResumeRequests.delete(message.requestId)
          resolve(message.sessions)
        }
        return
      }
      if (message.type === 'host:agent-used') {
        if (!closing)
          void settings
            .rememberAgent(message.agentId)
            .catch(() => writeLog('warn', 'live-service', 'remember_agent_failed'))
        return
      }
      if (message.type === 'host:focus-window') {
        showKettu()
        return
      }
      if (message.type === 'host:sync-local-changed') {
        emitSyncedDataChanged()
        return
      }
      if (message.type === 'host:plugin-recalls') {
        if (!closing)
          void native
            ?.applyNativePluginRecalls(message.list)
            .catch(() => writeLog('warn', 'live-service', 'apply_plugin_recalls_failed'))
        return
      }
      if (message.type === 'host:plugin-themes') {
        if (!closing) settings.pluginThemesChanged()
        return
      }
      if (message.type === 'host:plugin-host') {
        if (!closing) pluginHost?.setWanted(message.run)
        return
      }
      if (mediaGrants.handle(message)) return
      if (artifactRuntime.handle(message)) return
      if (artifactImporter.handleHostMessage(message)) return
      hostingNotifications?.handle(message)
      if (message.type === 'host:attention' && native?.handleIslandAttention(message)) {
        settings.notifications.handle({
          type: 'host:sound',
          scenario: attentionSoundScenario(message),
        })
        return
      }
      if (settings.notifications.handle(message)) return
      if (computer?.handle(message)) return
      if (credentials?.handle(host, message)) {
        emitSyncedDataChanged()
        return
      }
      if (mcpInstaller?.handle(host, message)) {
        emitSyncedDataChanged()
        return
      }
      if (ssh?.handleEvent(message)) {
        emitSyncedDataChanged()
        return
      }
      if (native?.handleEvent(host, message)) return
      if (remoteCalls?.handle(host, message)) return
      if (marketCalls?.handle(host, message)) return
      if (terminalBinding?.handle(host, message)) return
      if (deviceHost?.handle(host, message)) return
      if (pluginSystem?.handle(host, message)) {
        emitSyncedDataChanged()
        return
      }
      desktopCalls?.handle(host, message)
    }
    const handleHostExit = (): void => {
      mediaGrants.clear()
      if (closing || !folderCoordinator.takePendingRenewal() || renewing) return
      const run = (async () => {
        try {
          hostAlive = false
          registration = undefined
          settlePendingUpdateQueries()
          unbindIslandHost?.()
          unbindIslandHost = undefined
          folderCoordinator.resetForRenewal()
          currentPort.disconnect()
          currentPort = new AdapterPort(onEvent)
          host = undefined
          await bootHost()
          if (closing) return
          hostAlive = true
          // Sync post-renewal project catalog and last folder-change outcome to connected UI.
          const [latestChange, latestProjects] = await Promise.all([
            currentPort.request('projects.folderChange', undefined).catch(() => null),
            currentPort.request('projects.list', undefined).catch(() => null),
          ])
          if (!closing) {
            if (latestChange)
              onEvent({ type: 'projects.folderChangeChanged', change: latestChange })
            if (latestProjects) onEvent({ type: 'projects.changed', projects: latestProjects })
            void agentsReady().catch(() => writeLog('warn', 'live-service', 'renew_agents_failed'))
          }
        } catch (error) {
          writeLog('error', 'live-service', `host_renew_failed: ${String(error)}`)
          folderChangeChannel?.setRenewing(false)
          if (folderChangeChannel && folderChangeChannel.status().stuck === null) {
            const msg = error instanceof Error ? error.message : String(error)
            folderChangeChannel.setStuck(msg || 'Host restart failed')
          }
        }
      })()
      renewing = run
      void run.finally(() => {
        if (renewing === run) renewing = undefined
      })
    }
    const bootHost = async (): Promise<AgentHost> => {
      const started = await AgentHost.start({
        userDataPath: profile.dir,
        harnessesDir: join(profile.dir, 'harnesses'),
        appVersion: version,
        isDesktopApp: true,
        hasMainBrowser: true,
        canResolveSystemProxy: true,
        mcpBridgePath,
        ...(hasComputerDriver ? { computer: computer!.options } : {}),
        platform: process.platform,
        nodeRuntime: { command: process.execPath, env: {} },
        fakeAgentPath: null,
        sessionRouterPath: bundle('session-router'),
        clineHostPath: bundle('cline-host'),
        threadWorker: (data) => nodeThreadWorker(worker('thread-worker', data)),
        usageReads: kernel,
        usageWorker: (file) => nodeUsageWorker(worker('usage-worker', { file })),
        git: (deps) => createGitService(deps),
        settings: settings.host(),
        baseEnv: process.env,
        liveActivityEnabled: native!.shouldEnableLiveActivity(),
        openBrowser: (url) =>
          closing || !marketCalls ? Promise.resolve(false) : marketCalls.openBrowser(url),
        onCreated: (created) => {
          host = created
        },
        send: handleHostMessage,
        exit: handleHostExit,
      })
      host = started
      credentials!.bind(started)
      computer!.bind(started)
      externalBrowser!.bind(started)
      ssh?.bind(started)
      remoteCalls!.bind(started)
      // Plugin inspection and installation read the profile before CLI detection finishes.
      await settings.bind(applySettings)
      started.connect(currentPort, null)
      unbindIslandHost = native!.bindHost(started)
      pushAppearance()
      if (activeAccount !== null || activeMarketAccount !== null) {
        started.setAccount(activeAccount)
        started.setMarketAccount(activeMarketAccount)
        refreshWebhook()
      }
      await folderCoordinator.onSettingsBound()
      folderChangeChannel?.setReady()
      return started
    }
    const initialHost = await bootHost()
    const hasThreadStore = Boolean(initialHost.threads)
    settings.bindDesktopUpdatesRuntime({
      queryBusySessions(timeoutMs = 2000) {
        if (closing || !host) return Promise.resolve({ ok: false, items: [] })
        const requestId = nextBusyId++
        return new Promise((resolve) => {
          const timer = setTimeout(() => {
            busyRequests.delete(requestId)
            resolve({ ok: false, items: [] })
          }, timeoutMs)
          timer.unref?.()
          busyRequests.set(requestId, (result) => {
            clearTimeout(timer)
            resolve(result)
          })
          try {
            host!.busy(requestId)
          } catch {
            busyRequests.delete(requestId)
            clearTimeout(timer)
            resolve({ ok: false, items: [] })
          }
        })
      },
      queryUpdateResumeSessions(timeoutMs = 5000) {
        if (closing || !host) return Promise.resolve([])
        const requestId = nextUpdateResumeId++
        return new Promise((resolve) => {
          const timer = setTimeout(() => {
            updateResumeRequests.delete(requestId)
            resolve([])
          }, timeoutMs)
          timer.unref?.()
          updateResumeRequests.set(requestId, (sessions) => {
            clearTimeout(timer)
            resolve(sessions)
          })
          try {
            host!.updateResumeSnapshot(requestId)
          } catch {
            updateResumeRequests.delete(requestId)
            clearTimeout(timer)
            resolve([])
          }
        })
      },
    })
    diagnostics.bindReportSources({
      sessions: () => (host ? host.sessions.list() : []),
      messages: () =>
        host ? host.agents.ids().flatMap((id) => host!.diagnostics.agentRecords(id).traffic) : [],
    })
    const hostingHost: Pick<AgentHost, 'connect'> = {
      connect: (...args) => requireHost().connect(...args),
    }
    hostAlive = true
    const systemPower = (state: 'suspend' | 'resume') => {
      if (closing || !hostAlive || !host) return
      host.power(state)
      if (state === 'suspend') return
      clockJump?.reset()
      for (const listener of [...resumeListeners]) {
        try {
          listener()
        } catch {
          writeLog('warn', 'live-service', 'system_resume_listener_failed')
        }
      }
    }
    power.listen(systemPower)
    clockJump = watchClockJump(() => systemPower('resume'))
    const resolveLocalHostId = async (): Promise<string | null> => {
      if (closing) return null
      const file = join(profile.dir, 'remote', 'identity.json')
      const stat = await lstat(file).catch(() => null)
      if (!stat || !stat.isFile() || stat.isSymbolicLink() || stat.nlink !== 1) {
        cachedHostId = null
        return null
      }
      const stamp = `${stat.mtimeMs}:${stat.size}`
      if (cachedHostId?.stamp === stamp) return cachedHostId.id
      const id = await readExistingHostId(profile.dir)
      if (id) cachedHostId = { stamp, id }
      return id
    }
    const editors = new LiveEditors({ file: join(profile.dir, 'editors.json') })
    const grantUploadPath: NonNullable<DesktopRuntime['grantUploadPath']> = async (
      localPath,
      expected,
    ) => {
      if (closing || !hostAlive || !host) throw new ServiceError('host_start_failed')
      const info = await lstat(localPath)
      if (info.isSymbolicLink() || (!info.isFile() && !info.isDirectory())) {
        throw new Error('operation_restricted')
      }
      const isDirectory = info.isDirectory()
      if (
        expected &&
        (isDirectory !== (expected.size === null) ||
          (!isDirectory && (info.nlink !== 1 || info.size !== expected.size)) ||
          Math.abs(info.mtimeMs - expected.modified) > 1)
      ) {
        throw new PreviewError('invalid_path')
      }
      const grantId = randomUUID()
      host.grant(0, [{ grantId, path: localPath, kind: isDirectory ? 'folder' : 'file' }])
      return { grantId, size: isDirectory ? 0 : info.size, isDirectory }
    }
    settings.onAppearanceChange(pushAppearance)
    const runtime: DesktopRuntime = {
      gitWriter: {
        writeGitCommitMessage: (root, context) =>
          requireHost().writeGitCommitMessage(root, context),
        writeGitPullRequestDraft: (root, context) =>
          requireHost().writeGitPullRequestDraft(root, context),
      },
      remoteClipboard: clipboard,
      onHostAccount(id, market) {
        if (closing) return
        activeAccount = id
        activeMarketAccount = market
        host?.setAccount(id)
        host?.setMarketAccount(market)
        refreshWebhook()
      },
      onWebhookChange: refreshWebhook,
      profile: profile.dir,
      settings,
      diagnostics,
      grantUploadPath,
      mediaGrants,
      editors,
      hostId: resolveLocalHostId,
      flushSyncedChanges: () => host?.syncedChanges.flush(),
      hostReady: () => hostAlive && !closing && !renewing,
      bringToFront: showKettu,
      onShowWindow(listener) {
        showListeners.add(listener)
        return () => {
          showListeners.delete(listener)
        }
      },
      onSystemResume: (listener) => {
        if (closing) return () => {}
        resumeListeners.add(listener)
        return () => {
          resumeListeners.delete(listener)
        }
      },
      onSyncedDataChanged: (listener) => {
        if (closing) return () => {}
        syncedDataListeners.add(listener)
        return () => {
          syncedDataListeners.delete(listener)
        }
      },
      ...(hasThreadStore
        ? {
            rebuildSearchIndex: () => {
              const store = requireHost().threads
              if (!store) throw new Error('The thread store is not available')
              return store.rebuildSearchIndex()
            },
          }
        : {}),
      artifactRuntime: (id, message, emit, options) =>
        artifactRuntime.request(requireHost(), id, message, emit, options),
      artifactImporter: artifactImporter.importPath,
      decisionRenderer,
      pluginDesktop,
      configSync: {
        readSnapshot: () => requireHost().localConfigSync().readSnapshot(),
        applyChanges: (request) => requireHost().localConfigSync().applyChanges(request),
      },
      syncPlugins: {
        list: () => requireHost().localSyncPlugins().list(),
        invoke: (call) => requireHost().localSyncPlugins().invoke(call),
      },
      syncMarketSecrets: credentials.syncSecrets.bind(credentials),
      setAgentEnv: credentials.setAgentEnv.bind(credentials),
      prepareAgentRemove: async (agentId, release) => {
        const activeHost = requireHost()
        await activeHost.prepareAgentRemove(agentId, release)
        if (activeHost !== requireHost()) throw new ServiceError('host_start_failed')
      },
      computer,
      publishingHost: {
        artifacts: () => requireHost().artifacts.briefs(),
        content: async (id, version) => {
          try {
            return {
              kind: 'found',
              ...(await requireHost().artifacts.content(id, version ?? undefined)),
            }
          } catch (error) {
            return error instanceof ArtifactError ? { kind: 'not_found' } : { kind: 'failed' }
          }
        },
        claimOwner: (id, accountId) => requireHost().claimArtifactOwner(id, accountId),
      },
      agentsReady,
      watchAgentOptions(agent, project, changed) {
        const currentHost = requireHost()
        const targets = settingsTargets(
          agent,
          project ?? '',
          (name) => currentHost.env.get(name, agent),
          homedir(),
          process.platform,
          currentHost.agents.runningConfig(agent)?.chosen ?? null,
        )
        return watchAgentSettings(targets, changed)
      },
      remoteHub,
      pluginRemote,
      remoteCalls,
      marketCalls,
      mcpInstaller,
      terminalBinding,
      deviceHost,
      hostingHost,
      hostingNotifications,
      ...(typeof __KETTU_GPUI_WEB_DEV_ROOT__ === 'undefined'
        ? {}
        : {
            browserHost: join(__dirname, browserHostFile(process.platform)),
          }),
      ...(typeof __KETTU_GPUI_WEB_DEV_ROOT__ === 'undefined'
        ? {}
        : { webRoot: __KETTU_GPUI_WEB_DEV_ROOT__ ?? join(__dirname, 'web') }),
      native,
      ...(ssh ? { ssh } : {}),
    }
    return {
      port: {
        async request(method, params) {
          if (renewing) await renewing
          // Options are requested only for a visible slot already reported by
          // the host. Do not wait for unrelated CLIs or first-run registration.
          if (
            method.startsWith('agents.') &&
            method !== 'agents.options' &&
            method !== 'agents.readFirstOptions' &&
            method !== 'agents.readOptions'
          )
            await agentsReady()
          return currentPort.request(method, params)
        },
      },
      runtime,
      canSleep(): boolean {
        if (
          closing !== undefined ||
          renewing !== undefined ||
          bindingInFlight > 0 ||
          agentsRegistering > 0 ||
          !hostAlive ||
          !host
        ) {
          return false
        }
        if (busyRequests.size > 0 || updateResumeRequests.size > 0) return false
        if (host.hasActiveWork) return false
        if (terminalBinding?.hasActiveTerminals()) return false
        if (remoteHub && remoteHub.deviceId() !== null) return false
        return true
      },
      close: () => (closing ??= shutdown()),
    }
  } catch (error) {
    await (closing ??= shutdown())
    throw error instanceof ServiceError ? error : new ServiceError('host_start_failed')
  }
}
