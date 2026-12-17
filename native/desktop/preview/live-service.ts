import { access, lstat, mkdir, readdir, realpath } from 'node:fs/promises'
import { homedir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { Worker } from 'node:worker_threads'
import type { HostEvent } from '@shared/agent-host'
import { matchLocale, type Locale } from '@shared/locale'
import { captureConsole, openProcessLogFromEnv } from '@shared/log/process-log'
import { DEFAULT_SETTINGS } from '@shared/settings'
import { version } from '../../../package.json'
import { configureAgyWorker } from '../../../src/agent-host/acp/agy-worker-client'
import { createGitService } from '../../../src/agent-host/git'
import { AgentHost } from '../../../src/agent-host/host'
import { isAbsolutePath, isInside, samePath } from '../../../src/agent-host/paths'
import { nodeThreadWorker } from '../../../src/agent-host/threads/store'
import { nodeUsageWorker } from '../../../src/agent-host/usage/store'
import { hostSettings, withFirstStart } from '../../../src/main/settings-schema'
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
  const electron = process.env.KETTU_USER_DATA?.trim()
  if (electron) reserved.push(resolve(electron))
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

export async function startLiveService(
  onEvent: (event: HostEvent) => void,
  locale: Locale = matchLocale([Intl.DateTimeFormat().resolvedOptions().locale]),
): Promise<{
  port: HostRequester
  close(): Promise<void>
}> {
  const port = new AdapterPort(onEvent)
  let lock: DatabaseSync | undefined
  let host: AgentHost | undefined
  let closing: Promise<void> | undefined
  async function shutdown(): Promise<void> {
    try {
      port.disconnect()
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
    const settings = hostSettings(DEFAULT_SETTINGS, locale)
    settings.usage.fromComputer = false
    settings.downloadService = false
    settings.git.backgroundFetch = false
    settings.autoResumeAfterUpdate = false
    settings.continueAfterLimit = false
    settings.autoUpdateSafeExtensions = false
    settings.sessionTitles = false
    settings.localizeUpstreamTitles = false
    settings.promptSuggestions = false
    // Keep the two primary agents visible even when detection reports a missing executable.
    settings.agents = { codex: { enabled: true }, antigravity: { enabled: true } }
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
      settings,
      baseEnv: process.env,
      liveActivityEnabled: false,
      onCreated: (created) => {
        host = created
      },
      send(message) {
        if (message.type === 'host:settings-call') {
          host?.settingsResult(message.callId, { error: 'settings_unavailable' })
        }
        if (message.type === 'host:theme-call') {
          host?.themeResult(message.callId, { error: 'themes_unavailable' })
        }
      },
    })
    // Wait for the host's own PATH detection, including the Windows registry on first start.
    await local.agents.detectAll()
    if (local.env.info().source !== 'fallback') {
      const { agents } = withFirstStart(DEFAULT_SETTINGS, local.agents.userPrograms())
      await local.updateSettings({ ...settings, agents: { ...settings.agents, ...agents } })
    }
    local.connect(port, null)
    return { port, close: () => (closing ??= shutdown()) }
  } catch (error) {
    await shutdown()
    throw error instanceof ServiceError ? error : new ServiceError('host_start_failed')
  }
}
