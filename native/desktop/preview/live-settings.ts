// Keep GPUI's preferences inside the locked profile. The Node host is the only
// writer. Use the same field validators, merge rules and atomic writer as main.
import { lstat } from 'node:fs/promises'
import { join } from 'node:path'
import type { HostEvent } from '@shared/agent-host'
import { HARNESS_IDS, type HarnessId } from '@shared/agents'
import { resolveLocale, type Locale } from '@shared/locale'
import { DEFAULT_SETTINGS, type SettingsFile, type HostSettings } from '@shared/settings'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import {
  hostSettings,
  mergeSettings,
  validateSettingsPatch,
  withFirstStart,
} from '../../../src/host-services/settings-schema'
import { PreviewError } from './protocol'
import type { ServiceContext } from './live-services'

// Never project the rest of SettingsFile (proxies, identifiers, MCP headers,
// local binaries and paths) or allow those fields in a desktop patch.
const fields = {
  general: [
    'language',
    'sendKey',
    'runningSend',
    'restoreLastSession',
    'confirmQuitWhileRunning',
    'sessionTitles',
    'promptSuggestions',
    'continueAfterLimit',
    'autoResumeAfterUpdate',
    'strictPermissions',
  ],
  appearance: [
    'theme',
    'textSize',
    'codeSize',
    'conversationWidth',
    'codeBlockWrap',
    'zoom',
    'sidebarHover',
    'sidebarAutoFollow',
    'closeSidePanelWithLastTab',
    'sidebarHidden',
    'fonts',
    'effortGlow',
    'effortStyle',
    'reduceMotion',
  ],
  thread: [
    'restorePromptOnCancel',
    'restoreAttachmentsOnCancel',
    'guidedQuestions',
    'autoExpandTools',
    'autoCollapseAfterTurn',
    'promptCacheExpiryNotice',
    'confirmLinks',
    'thoughtExpand',
  ],
  notifications: ['permission', 'turnEnded', 'error', 'sound', 'badge'],
  shortcuts: ['overrides'],
  git: ['backgroundFetch'],
  terminal: ['fontSize', 'ctrlCopyPaste'],
  usage: ['fromComputer', 'sidebar', 'limits', 'tokenUnit', 'indicators'],
  cloud: ['enabled'],
} satisfies { [K in keyof SettingsFile]?: (keyof SettingsFile[K])[] }

function object(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
}

function checked(patch: unknown) {
  if (!object(patch) || !Object.keys(patch).length) throw new PreviewError('invalid_request')
  for (const [section, value] of Object.entries(patch)) {
    if (!Object.hasOwn(fields, section) || !object(value))
      throw new PreviewError('unexpected_field')
    const allowed: readonly string[] = fields[section as keyof typeof fields]
    if (Object.keys(value).some((key) => !allowed.includes(key)))
      throw new PreviewError('unexpected_field')
  }
  try {
    return validateSettingsPatch(patch)
  } catch {
    throw new PreviewError('invalid_request')
  }
}

function project(settings: SettingsFile) {
  return Object.fromEntries(
    Object.entries(fields).map(([section, keys]) => {
      const group: Record<string, unknown> = settings[section as keyof typeof fields]
      return [section, Object.fromEntries(keys.map((key) => [key, group[key]]))]
    }),
  )
}

// The atomic writer reuses a temporary file left by a previous run. Never
// truncate an unrelated file through a link placed at either profile path.
async function checkFile(path: string): Promise<void> {
  const stat = await lstat(path).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error
  })
  if (stat && (!stat.isFile() || stat.nlink !== 1)) throw new PreviewError('request_failed')
}

export class LiveSettings {
  private readonly file: string
  private current: SettingsFile
  private lastSession: string | null = null
  private lastProject: string | null = null
  private apply?: (settings: HostSettings) => Promise<void>
  private unavailable = false
  private detected?: HarnessId[]

  constructor(
    profile: string,
    private readonly systemLocale: Locale,
  ) {
    this.file = join(profile, 'settings.json')
    this.current = structuredClone(DEFAULT_SETTINGS)
    // A fresh GPUI profile must not run background agent tasks or import logs.
    Object.assign(this.current.general, {
      autoResumeAfterUpdate: false,
      continueAfterLimit: false,
      sessionTitles: false,
      localizeUpstreamTitles: false,
      promptSuggestions: false,
    })
    this.current.agents = { codex: { enabled: true }, antigravity: { enabled: true } }
  }

  async load(): Promise<void> {
    await checkFile(this.file)
    const saved = await readJsonFile(this.file)
    if (saved.kind === 'missing') return
    if (saved.kind !== 'ok' || !object(saved.value) || saved.value.version !== 1)
      throw new PreviewError('host_start_failed')
    const patch = { ...saved.value }
    delete patch.version
    const detected = patch.detected
    delete patch.detected
    if (detected !== undefined) {
      if (!Array.isArray(detected) || !detected.every((id) => typeof id === 'string'))
        throw new PreviewError('host_start_failed')
      this.register(detected)
    }
    const last = patch.lastSession
    delete patch.lastSession
    if (last != null && (typeof last !== 'string' || !last || last.length > 512))
      throw new PreviewError('host_start_failed')
    const lastProject = patch.lastProject
    delete patch.lastProject
    if (
      lastProject != null &&
      (typeof lastProject !== 'string' ||
        !lastProject ||
        lastProject.length > 32_768 ||
        /[\p{Cc}\ud800-\udfff]/u.test(lastProject))
    )
      throw new PreviewError('host_start_failed')
    this.current = mergeSettings(this.current, checked(patch))
    if (this.current.general.restoreLastSession) this.lastSession = last ?? null
    this.lastProject = lastProject ?? null
  }

  locale(): Locale {
    return resolveLocale(this.current.general.language, this.systemLocale)
  }

  cloud(): boolean {
    return this.current.cloud.enabled
  }

  defaultAgent(): string | null {
    return this.current.general.defaultAgent
  }

  // Persist only catalog ids, never paths, credentials, availability or permissions.
  // The next launch can register the same slots before detection and use the
  // inherited Windows environment like a normal post-setup host.
  private register(found: unknown[]): void {
    this.detected = HARNESS_IDS.filter((id) => id !== 'fake-agent' && found.includes(id))
    const initial = withFirstStart(DEFAULT_SETTINGS, this.detected)
    this.current.initialSetup = initial.initialSetup
    this.current.general.defaultAgent = initial.general.defaultAgent
    this.current.agents = {
      codex: { enabled: true },
      antigravity: { enabled: true },
      ...initial.agents,
    }
  }

  host(settings = this.current): HostSettings {
    const next = hostSettings(settings, this.systemLocale)
    next.downloadService = false
    next.autoUpdateSafeExtensions = false
    return next
  }

  async bind(apply: (settings: HostSettings) => Promise<void>, found?: HarnessId[]): Promise<void> {
    if (found !== undefined) {
      const before = this.detected
      this.register(found)
      if (JSON.stringify(before) !== JSON.stringify(this.detected)) {
        await apply(this.host())
        await this.save(this.current, this.lastSession)
      }
    }
    this.apply = apply
  }

  private async save(
    settings: SettingsFile,
    lastSession: string | null,
    lastProject = this.lastProject,
  ): Promise<void> {
    await checkFile(this.file)
    await checkFile(`${this.file}.tmp`)
    await writeFileAtomic(
      this.file,
      JSON.stringify({
        version: 1,
        lastSession,
        lastProject,
        detected: this.detected,
        ...project(settings),
      }) + '\n',
      0o600,
    )
    this.lastSession = lastSession
    this.lastProject = lastProject
  }

  async remember(session: string | null): Promise<void> {
    if (!this.apply || this.unavailable || !this.current.general.restoreLastSession)
      throw new PreviewError('operation_restricted')
    if (session !== this.lastSession) await this.save(this.current, session)
  }

  async rememberProject(projectPath: string | null): Promise<void> {
    if (!this.apply || this.unavailable) throw new PreviewError('operation_restricted')
    if (projectPath !== this.lastProject)
      await this.save(this.current, this.lastSession, projectPath)
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (!object(data)) throw new PreviewError('invalid_request')
    if (this.unavailable) throw new PreviewError('request_failed')
    if (data.action === 'get' && Object.keys(data).length === 1)
      return {
        ...project(this.current),
        lastSession: this.lastSession,
        lastProject: this.lastProject,
      }
    if (data.action !== 'patch' || Object.keys(data).length !== 2 || !Object.hasOwn(data, 'patch'))
      throw new PreviewError('invalid_request')
    if (!this.apply) throw new PreviewError('operation_restricted')
    const next = mergeSettings(this.current, checked(data.patch))
    const previous = this.host()
    const candidate = this.host(next)
    const hostChanged = JSON.stringify(previous) !== JSON.stringify(candidate)
    try {
      if (hostChanged) await this.apply(candidate)
      await this.save(next, next.general.restoreLastSession ? this.lastSession : null)
    } catch {
      // A failed write is not an acknowledgement. Restore the running host too.
      if (hostChanged) {
        try {
          await this.apply(previous)
        } catch {
          this.unavailable = true
        }
      }
      throw new PreviewError('request_failed')
    }
    this.current = next
    return project(next)
  }
}

// The settings page and the sidebar share today's totals. Never pass paths from
// UsageStatus.logs or import errors verbatim to the client.
export class SettingsService {
  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: LiveSettings,
    private readonly agentsReady: () => Promise<void>,
  ) {}

  receive(event: HostEvent): void {
    if (event.type === 'usage.changed' || event.type === 'usage.status')
      this.ctx.emit(0, { event: 'usage' })
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (!object(data)) throw new PreviewError('invalid_request')
    const { action } = data
    // Registration installs settings.apply. Reads can restore the workspace while it runs.
    if (action === 'remember' || action === 'rememberProject' || action === 'patch')
      await this.agentsReady()
    if (action === 'remember') {
      const session = data.session
      if (
        Object.keys(data).length !== 2 ||
        (session !== null &&
          (typeof session !== 'string' ||
            !session ||
            session.length > 512 ||
            !this.ctx.listed(session)))
      )
        throw new PreviewError('invalid_request')
      await this.settings.remember(session)
      return { remembered: true }
    }
    if (action === 'rememberProject') {
      const project = data.project
      if (Object.keys(data).length !== 2 || (project !== null && typeof project !== 'string'))
        throw new PreviewError('invalid_request')
      const resolved = project === null ? null : this.ctx.project(project)
      await this.settings.rememberProject(resolved)
      return { remembered: true }
    }
    if (action !== 'today' && action !== 'sync' && action !== 'clearRecord')
      return this.settings.handle(id, token, data)
    if (action === 'clearRecord') {
      if (data.confirm !== true || Object.keys(data).length !== 2)
        throw new PreviewError('invalid_request')
      await this.ctx.port.request('usage.clearRecord', undefined)
      return { cleared: true }
    }
    if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
    if (action === 'sync') {
      await this.ctx.port.request('usage.sync', undefined)
      return { synced: true }
    }
    const date = new Date()
    const from = date.setHours(0, 0, 0, 0)
    const to = date.setDate(date.getDate() + 1)
    const [totals, status] = await Promise.all([
      this.ctx.port.request('usage.total', { from, to }),
      this.ctx.port.request('usage.status', undefined),
    ])
    if (status.unavailable) throw new PreviewError('request_failed')
    return {
      total: totals.total,
      cost: totals.cost,
      unpriced: totals.unpricedTokens,
      scanning: status.scanning !== null,
      recorded: status.recordSince !== null,
      logs: status.logs.map(({ agentId, rows, error }) => ({ agentId, rows, failed: !!error })),
    }
  }
}
