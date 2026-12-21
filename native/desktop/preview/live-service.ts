import { access, lstat, mkdir, readdir, realpath } from 'node:fs/promises'
import { homedir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { Worker } from 'node:worker_threads'
import type { HostEvent } from '@shared/agent-host'
import { browserHostFile } from '@shared/browser-host'
import type { HostToMain } from '@shared/host-control'
import { matchLocale, type Locale } from '@shared/locale'
import { captureConsole, openProcessLogFromEnv, writeLog } from '@shared/log/process-log'
import { version } from '../../../package.json'
import { configureAgyWorker } from '../../../src/agent-host/acp/agy-worker-client'
import { createGitService } from '../../../src/agent-host/git'
import { AgentHost } from '../../../src/agent-host/host'
import { hostKernel, nativeHost } from '../../../src/agent-host/native-kernel'
import { openSqlite } from '../../../src/agent-host/native-sqlite'
import { isAbsolutePath, isInside, samePath } from '../../../src/agent-host/paths'
import { settingsTargets } from '../../../src/agent-host/prepared'
import { nodeThreadWorker } from '../../../src/agent-host/threads/store'
import { nodeUsageWorker } from '../../../src/agent-host/usage/store'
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
import { LiveDeviceHost } from './live-device-host'
import { LiveDiagnostics } from './live-diagnostics'
import { LocalComputer } from './live-desktop-preferences'
import { ArtifactError } from '../../../src/agent-host/artifacts/store'
import { answerUnboundMarketCall, LiveMarketCalls, type MarketCallHost } from './live-market-calls'
import { LiveMcpInstall } from './live-mcp-install'
import { LiveNative } from './live-native'
import { answerUnboundRemoteCall, LiveRemoteCalls, type RemoteCallHost } from './live-remote-calls'
import { RemoteHub } from './live-remote-hub'
import { LiveSettings } from './live-settings'
import { LiveSsh } from './live-ssh'
import {
  answerUnboundTerminalCall,
  LiveTerminalBinding,
  type TerminalCallHost,
} from './live-terminal-binding'
import type { DesktopRuntime } from './live-services'
import { AdapterPort } from './adapter-port'
import type { HostRequester } from './replica'
import { watchAgentSettings } from './live-agents'

class ServiceError extends Error {
  constructor(readonly code: 'profile_busy' | 'host_start_failed' | 'cleanup_failed') {
    super(code)
  }
}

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
  close(): void | Promise<void>
}

async function lockProfile(): Promise<{ dir: string; lock: ProfileLock }> {
  // The override names a parent, never a profile. Do not follow a redirected profile leaf.
  const parent = process.env.KETTU_GPUI_DATA_DIR ?? appData()
  if (!isAbsolutePath(parent, process.platform)) throw new ServiceError('host_start_failed')
  const dir = join(await canonical(resolve(parent)), 'Kettu GPUI Dev')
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
  const file = join(dir, lockName)
  if (nativeHost) {
    const lock = await hostKernel().lockProfile(file)
    if (!lock) throw new ServiceError('profile_busy')
    return { dir, lock }
  }
  const lock = openSqlite(file)
  try {
    lock.exec('BEGIN EXCLUSIVE')
  } catch (error) {
    lock.close()
    const SQLITE_BUSY = 5
    if (error instanceof Error && 'errcode' in error && error.errcode === SQLITE_BUSY) {
      throw new ServiceError('profile_busy')
    }
    throw error
  }
  return { dir, lock }
}

// Unbound / standalone calls always receive an explicit refusal so no host
// callId ever hangs without a live profile binding.
export function answerDesktopCall(
  host: DesktopCallHost &
    Partial<CredentialCallHost> &
    Partial<RemoteCallHost> &
    Partial<MarketCallHost> &
    Partial<TerminalCallHost>,
  message: HostToMain,
): void {
  if (answerUnboundCredentialCall(host, message)) return
  if (answerUnboundRemoteCall(host, message)) return
  if (answerUnboundMarketCall(host, message)) return
  if (answerUnboundTerminalCall(host, message)) return
  answerUnboundDesktopCall(host, message)
}

export async function startLiveService(
  onEvent: (event: HostEvent) => void,
  locale: Locale = matchLocale([Intl.DateTimeFormat().resolvedOptions().locale]),
  launchLocale?: Locale,
): Promise<{
  port: HostRequester
  runtime: DesktopRuntime
  close(): Promise<void>
}> {
  // Fail a damaged installation before opening the user's profile or workers.
  if (nativeHost) hostKernel()
  const port = new AdapterPort(onEvent)
  let lock: ProfileLock | undefined
  let host: AgentHost | undefined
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
  let ssh: LiveSsh | undefined
  let closing: Promise<void> | undefined
  let binding: Promise<void> | undefined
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
      port.disconnect()
      // A settings update already handed to the host must finish before the profile unlocks.
      if (binding) await Promise.allSettled([binding])
      await run(() => computer?.close() ?? Promise.resolve())
      // Stop desktop sharing first so any active viewer/controller disconnects immediately.
      await run(() => native?.close() ?? Promise.resolve())
      // Wait for in-flight local MCP install callbacks before closing credentials and host.
      await run(() => mcpInstaller?.close() ?? Promise.resolve())
      // Settle all host callbacks and unbind before closing the shared remote hub or host.
      await Promise.all([
        run(() => desktopCalls?.close() ?? Promise.resolve()),
        run(() => credentials?.close() ?? Promise.resolve()),
        run(() => marketCalls?.close() ?? Promise.resolve()),
        run(() => remoteCalls?.close() ?? Promise.resolve()),
        run(() => terminalBinding?.close() ?? Promise.resolve()),
        run(() => deviceHost?.close() ?? Promise.resolve()),
      ])
      await run(() => remoteHub?.close() ?? Promise.resolve())
      await run(() => host?.shutdown() ?? Promise.resolve())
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
    const bundle = (name: string): string => join(__dirname, name + '.cjs')
    await Promise.all(
      ['thread-worker', 'usage-worker', 'agy-worker', 'session-router', 'cline-host'].map((name) =>
        access(bundle(name)),
      ),
    )
    configureAgyWorker(bundle('agy-worker'))
    const settings = new LiveSettings(profile.dir, locale, launchLocale)
    await settings.load()
    diagnostics = new LiveDiagnostics(profile.dir, () => settings.snapshot())
    await diagnostics.start(debugRun)
    computer = new LocalComputer(settings)
    const hasComputerDriver = await computer.prepare()
    desktopCalls = new LiveDesktopCalls(settings)
    credentials = await LiveCredentials.load({
      profile: profile.dir,
      servers: () => settings.snapshot().marketplace.mcp,
    })
    mcpInstaller = new LiveMcpInstall(settings, credentials)
    // Load managed SSH state lazily inside the locked profile without touching ~/.ssh
    // or running probes/network. Keep the rest of the live session usable if loading fails.
    try {
      ssh = await LiveSsh.load(profile.dir)
    } catch {
      writeLog('warn', 'live-service', 'ssh_store_unavailable')
      ssh = undefined
    }
    // RemoteHub and LiveNative perform no I/O on construction and start only on explicit actions.
    remoteHub = new RemoteHub(profile.dir, {
      relayPreference: () => settings.snapshot().remote.relayPreference,
    })
    remoteCalls = new LiveRemoteCalls(remoteHub)
    marketCalls = new LiveMarketCalls()
    settings.themes.bindMarket(marketCalls.themeClient())
    terminalBinding = new LiveTerminalBinding()
    deviceHost = new LiveDeviceHost(profile.dir, () => settings.locale())
    native = new LiveNative(profile.dir, settings)
    const worker = (name: string, workerData: unknown): Worker => {
      const thread = new Worker(bundle(name), { workerData, stdout: true, stderr: true })
      thread.stdout.resume()
      thread.stderr.resume()
      return thread
    }
    const local = await AgentHost.start({
      userDataPath: profile.dir,
      harnessesDir: join(profile.dir, 'harnesses'),
      appVersion: version,
      ...(hasComputerDriver ? { computer: computer.options } : {}),
      platform: process.platform,
      nodeRuntime: { command: process.execPath, env: {} },
      fakeAgentPath: null,
      sessionRouterPath: bundle('session-router'),
      clineHostPath: bundle('cline-host'),
      threadWorker: (data) => nodeThreadWorker(worker('thread-worker', data)),
      usageWorker: (file) => nodeUsageWorker(worker('usage-worker', { file })),
      git: (deps) => createGitService(deps),
      settings: settings.host(),
      baseEnv: process.env,
      liveActivityEnabled: false,
      openBrowser: (url) =>
        closing || !marketCalls ? Promise.resolve(false) : marketCalls.openBrowser(url),
      onCreated: (created) => {
        host = created
      },
      send(message) {
        if (!host) return
        if (settings.notifications.handle(message)) return
        if (computer?.handle(message)) return
        if (credentials?.handle(host, message)) return
        if (mcpInstaller?.handle(host, message)) return
        if (ssh?.handleEvent(message)) return
        if (native?.handleEvent(host, message)) return
        if (remoteCalls?.handle(host, message)) return
        if (marketCalls?.handle(host, message)) return
        if (terminalBinding?.handle(host, message)) return
        if (deviceHost?.handle(host, message)) return
        desktopCalls?.handle(host, message)
      },
    })
    const threadStore = local.threads
    diagnostics.bindReportSources({
      sessions: () => local.sessions.list(),
      messages: () =>
        local.agents.ids().flatMap((id) => local.diagnostics.agentRecords(id).traffic),
    })
    credentials.bind(local)
    computer.bind(local)
    ssh?.bind(local)
    remoteCalls.bind(local)
    local.connect(port, null)
    // The host already started PATH and registry detection. Projects, saved sessions and
    // read-only preferences do not depend on the installed command line programs.
    let registration: Promise<void> | undefined
    async function registerAgents(): Promise<void> {
      await local.agents.detectAll()
      if (closing) throw new ServiceError('host_start_failed')
      binding = settings.bind(
        (next) => local.updateSettings(next),
        local.env.info().source === 'fallback' ? undefined : local.agents.userPrograms(),
      )
      await binding
    }
    const agentsReady = () => (registration ??= registerAgents())
    const hostingHost: Pick<AgentHost, 'connect'> = {
      connect: local.connect.bind(local),
    }
    return {
      port: {
        async request(method, params) {
          // Options are requested only for a visible slot already reported by
          // the host. Do not wait for unrelated CLIs or first-run registration.
          if (
            method.startsWith('agents.') &&
            method !== 'agents.options' &&
            method !== 'agents.readFirstOptions' &&
            method !== 'agents.readOptions'
          )
            await agentsReady()
          return port.request(method, params)
        },
      },
      runtime: {
        profile: profile.dir,
        settings,
        diagnostics,
        ...(threadStore ? { rebuildSearchIndex: () => threadStore.rebuildSearchIndex() } : {}),
        configSync: local.localConfigSync(),
        syncPlugins: local.localSyncPlugins(),
        syncMarketSecrets: credentials.syncSecrets.bind(credentials),
        computer,
        publishingHost: {
          artifacts: () => local.artifacts.briefs(),
          content: async (id, version) => {
            try {
              return { kind: 'found', ...(await local.artifacts.content(id, version ?? undefined)) }
            } catch (error) {
              return error instanceof ArtifactError ? { kind: 'not_found' } : { kind: 'failed' }
            }
          },
          claimOwner: (id, accountId) => local.claimArtifactOwner(id, accountId),
        },
        agentsReady,
        watchAgentOptions(agent, project, changed) {
          const targets = settingsTargets(
            agent,
            project ?? '',
            (name) => local.env.get(name, agent),
            homedir(),
            process.platform,
            local.agents.runningConfig(agent)?.chosen ?? null,
          )
          return watchAgentSettings(targets, changed)
        },
        remoteHub,
        marketCalls,
        mcpInstaller,
        terminalBinding,
        deviceHost,
        hostingHost,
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
      },
      close: () => (closing ??= shutdown()),
    }
  } catch (error) {
    await (closing ??= shutdown())
    throw error instanceof ServiceError ? error : new ServiceError('host_start_failed')
  }
}
