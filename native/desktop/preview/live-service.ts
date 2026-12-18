import { access, lstat, mkdir, readdir, realpath } from 'node:fs/promises'
import { homedir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { Worker } from 'node:worker_threads'
import type { HostEvent } from '@shared/agent-host'
import { BROWSER_UNAVAILABLE } from '@shared/browser'
import type { HostToMain } from '@shared/host-control'
import { matchLocale, type Locale } from '@shared/locale'
import { captureConsole, openProcessLogFromEnv } from '@shared/log/process-log'
import { version } from '../../../package.json'
import { configureAgyWorker } from '../../../src/agent-host/acp/agy-worker-client'
import { createGitService } from '../../../src/agent-host/git'
import { AgentHost } from '../../../src/agent-host/host'
import { isAbsolutePath, isInside, samePath } from '../../../src/agent-host/paths'
import { nodeThreadWorker } from '../../../src/agent-host/threads/store'
import { nodeUsageWorker } from '../../../src/agent-host/usage/store'
import { LiveSettings } from './live-settings'
import type { DesktopRuntime } from './live-services'
import { AdapterPort } from './adapter-port'
import type { HostRequester } from './replica'

class ServiceError extends Error {
  constructor(readonly code: 'profile_busy' | 'host_start_failed' | 'cleanup_failed') {
    super(code)
  }
}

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

async function lockProfile(): Promise<{ dir: string; lock: DatabaseSync }> {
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
  const lock = new DatabaseSync(join(dir, lockName))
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

// These calls wait for an explicit reply from the desktop. The local host
// must settle them even when the corresponding window service is absent.
export function answerDesktopCall(
  host: Pick<AgentHost, 'browserResult' | 'openBrowserResult' | 'settingsResult' | 'themeResult'>,
  message: HostToMain,
): void {
  switch (message.type) {
    case 'host:browser-call':
      host.browserResult(message.callId, undefined, {
        code: 'unavailable',
        message: BROWSER_UNAVAILABLE,
      })
      break
    case 'host:open-browser':
      host.openBrowserResult(message.callId, false)
      break
    case 'host:settings-call':
      host.settingsResult(message.callId, { error: 'settings_unavailable' })
      break
    case 'host:theme-call':
      host.themeResult(message.callId, { error: 'themes_unavailable' })
      break
  }
}

export async function startLiveService(
  onEvent: (event: HostEvent) => void,
  locale: Locale = matchLocale([Intl.DateTimeFormat().resolvedOptions().locale]),
): Promise<{
  port: HostRequester
  runtime: DesktopRuntime
  close(): Promise<void>
}> {
  const port = new AdapterPort(onEvent)
  let lock: DatabaseSync | undefined
  let host: AgentHost | undefined
  let closing: Promise<void> | undefined
  let binding: Promise<void> | undefined
  async function shutdown(): Promise<void> {
    try {
      port.disconnect()
      // A settings update already handed to the host must finish before the profile unlocks.
      if (binding) await Promise.allSettled([binding])
      await host?.shutdown()
      lock?.close()
    } catch {
      // A failed shutdown may leave a writer alive. Keep its lock until process exit.
      throw new ServiceError('cleanup_failed')
    }
  }

  try {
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
    const settings = new LiveSettings(profile.dir, locale)
    await settings.load()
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
      onCreated: (created) => {
        host = created
      },
      send(message) {
        if (host) answerDesktopCall(host, message)
      },
    })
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
      runtime: { profile: profile.dir, settings, agentsReady },
      close: () => (closing ??= shutdown()),
    }
  } catch (error) {
    await shutdown()
    throw error instanceof ServiceError ? error : new ServiceError('host_start_failed')
  }
}
