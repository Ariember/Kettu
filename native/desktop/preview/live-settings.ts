// Keep GPUI's preferences inside the locked profile. The Node host is the only
// writer. Use the same field validators, merge rules and atomic writer as main.
import { lstat, readdir } from 'node:fs/promises'
import { platform } from 'node:os'
import { validateCaptureAreaShortcutPatch } from './live-area-capture'
import { join } from 'node:path'
import { writeLog } from '@shared/log/process-log'
import { MAX_PINNED_MODELS, type HostEvent } from '@shared/agent-host'
import {
  HARNESS_IDS,
  harnessOf,
  isAgentId,
  isHarnessId,
  isStartMode,
  takesStartMode,
  type AgentId,
  type HarnessId,
} from '@shared/agents'
import { compactSpec, inCompactRange, takesAutoCompact } from '@shared/auto-compact'
import { resolveLocale, type Locale } from '@shared/locale'
import type { MarketServer } from '@shared/marketplace'
import { pluginItem } from '@shared/plugins'
import { validateGlobalShortcut } from '@shared/shortcuts'
import {
  DEFAULT_SETTINGS,
  isAgentColor,
  piPermissionModesEnabled,
  syncLegacyRelayFields,
  type AddedAgent,
  type SettingsFile,
  type SettingsPatch,
  type HostSettings,
} from '@shared/settings'
import { isInside } from '../../../src/agent-host/paths'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import {
  agentName,
  assertSafeScratchSettingsOnDisk,
  hostSettings,
  MAX_MARKET_SERVERS,
  mergeSettings,
  parseSettingsFile,
  validateSettingsPatch,
  withAddedAgent,
  withAgentColor,
  withFirstStart,
  withUsedAgent,
  withRenamedAgent,
} from '../../../src/host-services/settings-schema'
import { desktopFields as fields } from './live-settings-fields'
import { liveIdentityCipher } from './live-identity-cipher'
import { isManualMcpServer } from './live-manual-mcp'
import { isSupportedManualServer } from './live-mcp-install'
import { nodeSystemNameForRun } from '../../../src/host-services/system-name'
import {
  AgentProxyProfiles,
  ProxyProfile,
  publicProxy,
  setNetworkProxy,
  withAgentProxy,
} from './live-network-preferences'
import type { ReportAccess } from './live-account'
import type { LiveDiagnostics } from './live-diagnostics'
import { RepositoryStar } from './live-github-star'
import { isArtifactSharingAction, type LiveArtifactSharing } from './live-artifact-sharing'
import {
  desktopDefaults,
  isDesktopPreferenceAction,
  DesktopPreferences,
  restoreDesktopPreferences,
  type LocalComputer,
} from './live-desktop-preferences'
import { GPUI_PROFILE_LOCK_FILE } from './live-admin-storage'
import { handleHarnessAction } from './live-harnesses'
import { handleUserCommands } from './live-settings-commands'
import {
  agentSourceOptions,
  changeAgentKey,
  configureAddedAgent,
  prepareAgentSetup,
} from './live-agent-setup'
import { AgentSignIn, resolveTerminalSignIn } from './live-agent-signin'
import { GoogleAgentLogin } from './live-agent-google'
import { LiveThemes, isThemeAction } from './live-themes'
import { ExtensionUpdates, type NativeUpdatesProvider } from './live-extension-updates'
import { PluginUpdates } from './live-plugin-updates'
import { InstalledReleaseNotes } from './live-release-notes'
import { DesktopUpdates, type DesktopUpdatesRuntime } from './live-desktop-updates'
import { managedSkillsForDisk, restoreManagedSkills } from './live-kept-skills'
import {
  isHostWorkspaceHostId,
  parseWorkspaceFilter,
  WORKSPACE_FILTER_PREFIX,
} from '@shared/host-workspaces'
import { WorkspacesService, isWorkspaceAction } from './live-host-workspaces'
import { marketplaceCatalogEnabled } from '@shared/settings'
import { startingAgent } from '@shared/agent-availability'
import { LiveAgentControls, isAgentControlAction } from './live-agent-controls'
import { MigrationService, isMigrationAction } from './live-migration'
import { LiveAgentFolders, registerExistingAgentFolder } from './live-agent-folders'
import { workflowModels, workflowSettings } from './live-workflow-settings'
import { DesktopNotifications } from './live-notifications'
import {
  developerPaths,
  agentBinaries,
  stripAgentBinaries,
  loadAgentBinaries,
  loadDeveloperPaths,
  pickDeveloperPath,
  projectGitTools,
} from './live-developer-tools'
import {
  agentSettingsPage,
  buildAgentsOverview,
  lightModelChoices,
  findHarnessTaskStatus,
  isSafeInstallRouteId,
  isUnsupportedPortError,
  mapAgentHostError,
  projectAgentDetails,
  projectAutoCompact,
  projectInstallOffer,
  projectUpdatePlan,
  verifyInstallPostStatus,
  verifyUpdatePostStatus,
} from './live-settings-agents'
import { PreviewError } from './protocol'
import { BrowserConnections } from './live-browser'
import { siteVisits } from './live-site-visits'
import type { ServiceContext } from './live-services'

function object(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (!object(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

const SECRET_HEADER_NAME =
  /^(?:authorization|proxy-authorization|cookie|set-cookie|x-api-key|api-key|x-auth-token|x-access-token)$|(?:secret|token|password|passwd|credential|apikey|api[-_]key|private[-_]key|access[-_]key)/i
const SECRET_ENV_NAME =
  /(?:secret|token|password|passwd|credential|api[_-]?key|private[_-]?key|access[_-]?key|auth[_-]?header)/i
const SECRET_VALUE_PATTERN = /^(?:bearer|basic|token)\s+\S/i

function isLoopbackHost(hostname: string): boolean {
  return hostname === 'localhost' || hostname === '[::1]' || /^127(\.\d{1,3}){3}$/.test(hostname)
}

function hasParentSegment(filePath: string): boolean {
  return filePath.split(/[\\/]/).includes('..')
}

function isInsidePluginRoot(targetPath: string, pluginRoot: string): boolean {
  if (hasParentSegment(targetPath)) return false
  return isInside(targetPath, pluginRoot, process.platform)
}

function checkPluginAgents(agents: unknown): 'ok' | 'invalid' | 'unsupported' {
  if (agents === 'all') return 'ok'
  if (!Array.isArray(agents)) return 'invalid'
  for (const id of agents) {
    if (!isAgentId(id)) return 'invalid'
    if (harnessOf(id) === 'fake-agent') return 'unsupported'
  }
  return 'ok'
}

function checkPluginSkillEntry(raw: unknown): 'ok' | 'invalid' | 'unsupported' {
  if (!isPlainObject(raw)) return 'invalid'
  if (raw.source !== 'plugin') return 'unsupported'
  if (typeof raw.id !== 'string' || pluginItem(raw.id) === null) return 'unsupported'
  return checkPluginAgents(raw.agents)
}

function checkPluginServerEntry(raw: unknown, profile: string): 'ok' | 'invalid' | 'unsupported' {
  if (!isPlainObject(raw)) return 'invalid'
  if (raw.source !== 'plugin') return 'unsupported'
  if (typeof raw.id !== 'string') return 'unsupported'
  const parsedId = pluginItem(raw.id)
  if (parsedId === null) return 'unsupported'
  if (
    Object.hasOwn(raw, 'importedFrom') ||
    Object.hasOwn(raw, 'importedWith') ||
    Object.hasOwn(raw, 'projects')
  ) {
    return 'unsupported'
  }
  const agentsStatus = checkPluginAgents(raw.agents)
  if (agentsStatus !== 'ok') return agentsStatus

  const spec = raw.spec
  if (!isPlainObject(spec)) return 'invalid'
  if (spec.type === 'http') {
    if (Object.hasOwn(spec, 'oauth')) return 'unsupported'
    if (typeof spec.url !== 'string' || /\s/.test(spec.url)) return 'invalid'
    const parsedUrl = URL.parse(spec.url)
    if (!parsedUrl || !parsedUrl.hostname) return 'invalid'
    if (parsedUrl.username !== '' || parsedUrl.password !== '' || parsedUrl.hash !== '') {
      return 'unsupported'
    }
    if (
      parsedUrl.protocol !== 'https:' &&
      !(parsedUrl.protocol === 'http:' && isLoopbackHost(parsedUrl.hostname))
    ) {
      return 'unsupported'
    }
    if (!Array.isArray(spec.headers)) return 'invalid'
    for (const entry of spec.headers) {
      if (!isPlainObject(entry)) return 'invalid'
      if (Object.hasOwn(entry, 'input')) {
        if (entry.secret === true && Object.hasOwn(entry, 'default') && entry.default !== '') {
          return 'unsupported'
        }
        continue
      }
      if (typeof entry.name !== 'string' || typeof entry.value !== 'string') return 'invalid'
      if (SECRET_HEADER_NAME.test(entry.name) || SECRET_VALUE_PATTERN.test(entry.value)) {
        return 'unsupported'
      }
    }
    return 'ok'
  }
  if (spec.type === 'stdio') {
    const pluginRoot = join(profile, 'marketplace', 'kettu-plugins', parsedId.pluginId)
    if (typeof spec.command !== 'string' || spec.command.length === 0) return 'invalid'
    const isBareCommand =
      !/[/\\\s\0]/.test(spec.command) && spec.command !== '.' && spec.command !== '..'
    if (!isBareCommand && !isInsidePluginRoot(spec.command, pluginRoot)) {
      return 'unsupported'
    }
    if (!Array.isArray(spec.args) || !spec.args.every((arg) => typeof arg === 'string')) {
      return 'invalid'
    }
    if (!Array.isArray(spec.env)) return 'invalid'
    for (const entry of spec.env) {
      if (!isPlainObject(entry)) return 'invalid'
      if (entry.name === 'PLUGIN_ROOT' || entry.name === 'PLUGIN_DATA') {
        if (Object.hasOwn(entry, 'input')) return 'unsupported'
        if (typeof entry.value !== 'string') return 'invalid'
        if (!isInsidePluginRoot(entry.value, pluginRoot)) return 'unsupported'
        continue
      }
      if (Object.hasOwn(entry, 'input')) {
        if (entry.secret === true && Object.hasOwn(entry, 'default') && entry.default !== '') {
          return 'unsupported'
        }
        continue
      }
      if (typeof entry.name !== 'string' || typeof entry.value !== 'string') return 'invalid'
      if (
        entry.value.length > 0 &&
        (SECRET_ENV_NAME.test(entry.name) || SECRET_VALUE_PATTERN.test(entry.value))
      ) {
        return 'unsupported'
      }
    }
    return 'ok'
  }
  return 'invalid'
}

function checkPluginListEdit(
  raw: unknown,
  kind: 'skill' | 'server',
  profile: string,
): Record<string, unknown> {
  if (!isPlainObject(raw)) throw new PreviewError('invalid_request')
  const keys = Object.keys(raw)
  if (keys.length === 0) throw new PreviewError('invalid_request')
  for (const key of keys) {
    if (key !== 'put' && key !== 'remove') throw new PreviewError('unexpected_field')
  }
  const clean: Record<string, unknown> = {}
  if (Object.hasOwn(raw, 'put')) {
    if (!Array.isArray(raw.put)) throw new PreviewError('invalid_request')
    for (const entry of raw.put) {
      const status =
        kind === 'skill' ? checkPluginSkillEntry(entry) : checkPluginServerEntry(entry, profile)
      if (status === 'unsupported') throw new PreviewError('unexpected_field')
      if (status === 'invalid') throw new PreviewError('invalid_request')
    }
    clean.put = structuredClone(raw.put)
  }
  if (Object.hasOwn(raw, 'remove')) {
    if (!Array.isArray(raw.remove)) throw new PreviewError('invalid_request')
    for (const id of raw.remove) {
      if (typeof id !== 'string') throw new PreviewError('invalid_request')
      if (pluginItem(id) === null) throw new PreviewError('unexpected_field')
    }
    clean.remove = [...(raw.remove as string[])]
  }
  return clean
}

function partitionMarketplaceMcp(
  servers: readonly MarketServer[],
  profile: string,
): { pluginMcp: MarketServer[]; manualMcp: MarketServer[]; marketServers: MarketServer[] } {
  if (!Array.isArray(servers) || servers.length > MAX_MARKET_SERVERS) {
    throw new PreviewError('invalid_request')
  }
  const pluginMcp: MarketServer[] = []
  const manualMcp: MarketServer[] = []
  const marketServers: MarketServer[] = []
  const seenIds = new Set<string>()
  const seenNames = new Set<string>()
  for (const item of servers) {
    const raw: unknown = item
    if (!isPlainObject(raw) || typeof raw.id !== 'string' || typeof raw.name !== 'string') {
      throw new PreviewError('invalid_request')
    }
    if (seenIds.has(raw.id) || seenNames.has(raw.name) || raw.name === 'kettu') {
      throw new PreviewError('conflict')
    }
    seenIds.add(raw.id)
    seenNames.add(raw.name)
    if (raw.source === 'plugin') {
      const status = checkPluginServerEntry(raw, profile)
      if (status === 'unsupported') throw new PreviewError('unexpected_field')
      if (status !== 'ok') throw new PreviewError('invalid_request')
      pluginMcp.push(item)
    } else if (isManualMcpServer(raw)) {
      manualMcp.push(item)
    } else if (
      raw.source === 'registry' ||
      raw.source === 'kettu' ||
      isSupportedManualServer(raw)
    ) {
      marketServers.push(item)
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  if (marketServers.length) {
    try {
      validateSettingsPatch({ marketplace: { mcp: marketServers } })
    } catch {
      throw new PreviewError('invalid_request')
    }
  }
  return { pluginMcp, manualMcp, marketServers }
}

function checkDesktopShortcuts(
  shortcuts: SettingsPatch['shortcuts'],
  errorCode: 'invalid_request' | 'host_start_failed',
): void {
  try {
    validateCaptureAreaShortcutPatch(shortcuts, platform())
    const toggle = shortcuts?.toggleWindow
    if (toggle) {
      const shortcut = validateGlobalShortcut(toggle, platform())
      if (!shortcut.ok) throw new PreviewError(errorCode)
      // Mod and Ctrl both resolve to the same physical modifier on Windows and Linux.
      if (platform() !== 'darwin' && shortcut.parsed.ctrl) {
        const physical = shortcut.normalized.replace(/^Ctrl\+/, 'Mod+')
        if (shortcut.parsed.mod || !validateGlobalShortcut(physical, platform()).ok)
          throw new PreviewError(errorCode)
      }
    }
  } catch (error) {
    throw error instanceof PreviewError && error.code === errorCode
      ? error
      : new PreviewError(errorCode)
  }
}

function checked(patch: unknown) {
  if (!object(patch) || !Object.keys(patch).length) throw new PreviewError('invalid_request')
  for (const [section, value] of Object.entries(patch)) {
    // Rules are keyed by agent id. The host schema validates each id and takeover step.
    if (section === 'atLimit' && object(value)) continue
    // Never expose paths, credentials or arbitrary harness options to the desktop.
    if (
      section === 'agents' &&
      object(value) &&
      Object.keys(value).length === 1 &&
      Object.hasOwn(value, 'antigravity') &&
      object(value.antigravity) &&
      Object.keys(value.antigravity).length === 1 &&
      Object.hasOwn(value.antigravity, 'autoCompactThreshold')
    )
      continue
    if (!Object.hasOwn(fields, section) || !object(value))
      throw new PreviewError('unexpected_field')
    const allowed: readonly string[] = fields[section as keyof typeof fields]
    if (Object.keys(value).some((key) => !allowed.includes(key)))
      throw new PreviewError('unexpected_field')
  }
  try {
    const validated = validateSettingsPatch(patch)
    checkDesktopShortcuts(validated.shortcuts, 'invalid_request')
    return validated
  } catch {
    throw new PreviewError('invalid_request')
  }
}

// Stored desktop preference sections may come from an older Kettu build with
// retired keys (such as appearance.sidebarPins) or legacy values that
// parseSettingsFile migrates. Keep only allowlisted desktop keys so host-only
// settings stay isolated, while corrupt values for known keys still fail closed.
function loadStoredPreferences(
  current: SettingsFile,
  patch: Record<string, unknown>,
): SettingsFile {
  if (!Object.keys(patch).length) return current
  const filtered: Record<string, Record<string, unknown>> = {}
  const presentKeys = new Map<keyof typeof fields, Set<string>>()
  for (const [section, value] of Object.entries(patch)) {
    if (!Object.hasOwn(fields, section) || !object(value)) {
      throw new PreviewError('host_start_failed')
    }
    const sectionKey = section as keyof typeof fields
    const allowed: readonly string[] = fields[sectionKey]
    const clean: Record<string, unknown> = {}
    const keys = new Set<string>()
    for (const key of allowed) {
      if (!Object.hasOwn(value, key)) continue
      if (sectionKey === 'terminal' && key === 'fontFamily' && value[key] === null) continue
      clean[key] = value[key]
      keys.add(key)
    }
    if (keys.size > 0) {
      filtered[sectionKey] = clean
      presentKeys.set(sectionKey, keys)
    }
  }
  if (!presentKeys.size) return current
  const parsed = parseSettingsFile({ version: DEFAULT_SETTINGS.version, ...filtered })
  if (parsed.problems.length > 0) throw new PreviewError('host_start_failed')
  if (presentKeys.has('shortcuts')) {
    checkDesktopShortcuts(parsed.settings.shortcuts, 'host_start_failed')
  }
  const normalized: Record<string, Record<string, unknown>> = {}
  for (const [sectionKey, keys] of presentKeys) {
    const source = parsed.settings[sectionKey] as unknown as Record<string, unknown>
    const copyKeys = new Set(keys)
    if (
      sectionKey === 'appearance' &&
      (keys.has('toolbarLeft') || keys.has('toolbarRight') || keys.has('toolbarHidden'))
    ) {
      copyKeys.add('toolbarLeft')
      copyKeys.add('toolbarRight')
      copyKeys.add('toolbarHidden')
    }
    const sectionPatch: Record<string, unknown> = {}
    for (const key of copyKeys) {
      sectionPatch[key] = structuredClone(source[key])
    }
    normalized[sectionKey] = sectionPatch
  }
  return mergeSettings(current, normalized as SettingsPatch)
}

// Local hosting has a separate service. Never accept these fields from a general
// settings patch or persist the running listener or discovery requests. Only the
// hosting service writes `enabled`, so remote access resumes on the next launch.
function hostingPreferences({ remote }: SettingsFile) {
  const {
    enabled,
    autoUpdateSshDaemons,
    relayPreference,
    name,
    direct,
    communityRelay,
    officialRelay,
    relayRegions,
    webhookRelayId,
    relayOrder,
    relayMode,
    ownRelays,
    discoverable,
    webRemoteAdmin,
    preventSleep,
    allowUserForwards,
    allowLanForwards,
    inbox,
  } = remote
  return {
    enabled,
    autoUpdateSshDaemons,
    relayPreference,
    name,
    direct,
    communityRelay,
    officialRelay,
    relayRegions,
    webhookRelayId,
    relayOrder,
    relayMode,
    ownRelays,
    discoverable,
    webRemoteAdmin,
    preventSleep,
    allowUserForwards,
    allowLanForwards,
    inbox,
  }
}

function project(settings: SettingsFile) {
  const autoCompactThreshold = settings.agents.antigravity?.autoCompactThreshold
  return {
    ...storedDesktopFields(settings),
    atLimit: settings.atLimit,
    ...(autoCompactThreshold !== undefined && {
      agents: { antigravity: { autoCompactThreshold } },
    }),
  }
}

function storedDesktopFields(settings: SettingsFile) {
  return Object.fromEntries(
    Object.entries(fields).map(([section, keys]) => {
      const group = settings[section as keyof typeof fields] as unknown as Record<string, unknown>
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

export type SavedSplitDirection = 'row' | 'column'

export type SavedSplitNode =
  | { kind: 'pane'; session: string; share: number }
  | { kind: 'split'; direction: SavedSplitDirection; share: number; children: SavedSplitNode[] }

export interface SavedSplitLayout {
  root: SavedSplitNode
  focus: string
}

const MAX_SPLIT_PANES = 9
const MAX_SPLIT_DEPTH = 9
const SPLIT_SHARE_SCALE = 10_000
const ABSOLUTE_PATH_KEY = /^(?:[a-zA-Z]:[\\/]|\/|\\\\)/

function isValidSessionKey(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= 512 &&
    !/[\p{Cc}\ud800-\udfff]/u.test(value) &&
    !ABSOLUTE_PATH_KEY.test(value)
  )
}

function quantizeSplitChildren(children: SavedSplitNode[]): SavedSplitNode[] | null {
  if (children.length < 2 || children.length > MAX_SPLIT_PANES) return null
  const total = children.reduce((sum, child) => sum + child.share, 0)
  if (!Number.isFinite(total) || total <= 0) return null
  const out: SavedSplitNode[] = []
  let used = 0
  for (let i = 0; i < children.length; i += 1) {
    const child = children[i]!
    const units =
      i + 1 === children.length
        ? SPLIT_SHARE_SCALE - used
        : Math.round((child.share / total) * SPLIT_SHARE_SCALE)
    if (units <= 0 || units >= SPLIT_SHARE_SCALE) return null
    used += units
    out.push({ ...child, share: units / SPLIT_SHARE_SCALE })
  }
  return used === SPLIT_SHARE_SCALE ? out : null
}

function normalizeSplitNode(node: SavedSplitNode): SavedSplitNode | null {
  if (node.kind === 'pane') return node
  const flat: SavedSplitNode[] = []
  for (const child of node.children) {
    const normalized = normalizeSplitNode(child)
    if (!normalized) return null
    if (normalized.kind === 'split' && normalized.direction === node.direction) {
      for (const grand of normalized.children) {
        flat.push({ ...grand, share: grand.share * normalized.share })
      }
    } else {
      flat.push(normalized)
    }
  }
  if (flat.length === 1) return { ...flat[0]!, share: node.share }
  const children = quantizeSplitChildren(flat)
  if (!children) return null
  return { kind: 'split', direction: node.direction, share: node.share, children }
}

function parseSavedSplitNode(
  raw: unknown,
  depth: number,
  seen: Set<string>,
  allowedSession?: (id: string) => boolean,
): SavedSplitNode | null {
  if (depth > MAX_SPLIT_DEPTH || !isPlainObject(raw)) return null
  const { share } = raw
  if (typeof share !== 'number' || !Number.isFinite(share) || share <= 0 || share > 1) return null
  const keys = Object.keys(raw)
  if (raw.kind === 'pane') {
    if (
      keys.length !== 3 ||
      !Object.hasOwn(raw, 'kind') ||
      !Object.hasOwn(raw, 'session') ||
      !Object.hasOwn(raw, 'share')
    ) {
      return null
    }
    if (!isValidSessionKey(raw.session)) return null
    if (allowedSession && !allowedSession(raw.session)) return null
    if (seen.has(raw.session) || seen.size >= MAX_SPLIT_PANES) return null
    seen.add(raw.session)
    return { kind: 'pane', session: raw.session, share }
  }
  if (raw.kind === 'split') {
    if (
      keys.length !== 4 ||
      !Object.hasOwn(raw, 'kind') ||
      !Object.hasOwn(raw, 'direction') ||
      !Object.hasOwn(raw, 'share') ||
      !Object.hasOwn(raw, 'children')
    ) {
      return null
    }
    if (raw.direction !== 'row' && raw.direction !== 'column') return null
    if (
      !Array.isArray(raw.children) ||
      raw.children.length < 2 ||
      raw.children.length > MAX_SPLIT_PANES
    ) {
      return null
    }
    const children: SavedSplitNode[] = []
    for (const child of raw.children) {
      const parsed = parseSavedSplitNode(child, depth + 1, seen, allowedSession)
      if (!parsed) return null
      children.push(parsed)
    }
    return { kind: 'split', direction: raw.direction, share, children }
  }
  return null
}

export function parseSavedSplit(
  raw: unknown,
  allowedSession?: (id: string) => boolean,
): SavedSplitLayout | null {
  if (!isPlainObject(raw)) return null
  const keys = Object.keys(raw)
  if (keys.length !== 2 || !Object.hasOwn(raw, 'root') || !Object.hasOwn(raw, 'focus')) {
    return null
  }
  if (!isValidSessionKey(raw.focus)) return null
  const seen = new Set<string>()
  const parsedRoot = parseSavedSplitNode(raw.root, 0, seen, allowedSession)
  if (!parsedRoot || seen.size < 2 || seen.size > MAX_SPLIT_PANES || !seen.has(raw.focus)) {
    return null
  }
  const normalized = normalizeSplitNode(parsedRoot)
  if (!normalized || normalized.kind !== 'split') return null
  return { root: { ...normalized, share: 1 }, focus: raw.focus }
}

export type BoardPlacement = 'floating' | 'side'
export type NewSessionBoardMode = 'off' | 'wide' | 'last'

export interface SavedBoardView {
  placement: BoardPlacement
  newSession: NewSessionBoardMode
  lastOpen: boolean
  width?: number
}

export function parseSavedBoardView(raw: unknown): SavedBoardView | null {
  if (!isPlainObject(raw)) return null
  const keys = Object.keys(raw)
  const hasWidth = Object.hasOwn(raw, 'width')
  if (
    keys.length !== (hasWidth ? 4 : 3) ||
    !Object.hasOwn(raw, 'placement') ||
    !Object.hasOwn(raw, 'newSession') ||
    !Object.hasOwn(raw, 'lastOpen')
  ) {
    return null
  }
  if (raw.placement !== 'floating' && raw.placement !== 'side') return null
  if (raw.newSession !== 'off' && raw.newSession !== 'wide' && raw.newSession !== 'last') {
    return null
  }
  if (typeof raw.lastOpen !== 'boolean') return null
  const view: SavedBoardView = {
    placement: raw.placement,
    newSession: raw.newSession,
    lastOpen: raw.lastOpen,
  }
  if (hasWidth) {
    const width = raw.width
    if (typeof width !== 'number' || !Number.isInteger(width) || width < 260 || width > 560) {
      return null
    }
    view.width = width
  }
  return view
}

export type TerminalDockPlacement = 'side' | 'bottom'

export interface SavedTerminalDock {
  placement: TerminalDockPlacement
  height: number
}

const MIN_TERMINAL_DOCK_HEIGHT = 140
const MAX_TERMINAL_DOCK_HEIGHT = 2400

export function parseSavedTerminalDock(raw: unknown): SavedTerminalDock | null {
  if (!isPlainObject(raw)) return null
  const keys = Object.keys(raw)
  if (keys.length !== 2 || !Object.hasOwn(raw, 'placement') || !Object.hasOwn(raw, 'height')) {
    return null
  }
  if (raw.placement !== 'side' && raw.placement !== 'bottom') return null
  if (
    typeof raw.height !== 'number' ||
    !Number.isFinite(raw.height) ||
    raw.height < MIN_TERMINAL_DOCK_HEIGHT ||
    raw.height > MAX_TERMINAL_DOCK_HEIGHT
  ) {
    return null
  }
  return {
    placement: raw.placement,
    height: Math.round(raw.height),
  }
}

export interface ExternalSettingsUpdate {
  revision: number
  languageSelected?: true
  marketplaceChanged?: true
  settings: Record<string, unknown>
}

export interface ExternalChangeSource {
  onExternalChange?(listener: (update: ExternalSettingsUpdate) => void): () => void
}

function freshProfileSettings() {
  return {
    // Omitting onboarding marks a file as a pre-onboarding profile.
    onboarding: DEFAULT_SETTINGS.onboarding,
    updates: { autoUpdateSafeExtensions: DEFAULT_SETTINGS.updates.autoUpdateSafeExtensions },
  }
}

// The live service takes the SQLite lock before loading preferences and before
// starting the agent host. Missing settings in a used profile must never opt
// existing extensions into automatic updates.
async function emptyLockedProfile(profile: string): Promise<boolean> {
  const entries = await readdir(profile, { withFileTypes: true }).catch(
    (error: NodeJS.ErrnoException) => {
      if (error.code !== 'ENOENT') throw error
      return []
    },
  )
  // BEGIN EXCLUSIVE can create the initial rollback journal beside the lock.
  if (!entries.some((entry) => entry.name === GPUI_PROFILE_LOCK_FILE)) return false
  for (const entry of entries) {
    if (
      !entry.isFile() ||
      (entry.name !== GPUI_PROFILE_LOCK_FILE && entry.name !== GPUI_PROFILE_LOCK_FILE + '-journal')
    )
      return false
    await checkFile(join(profile, entry.name))
  }
  return true
}

function hostFilter(value: unknown): string | null {
  if (value === null) return null
  if (
    !isHostWorkspaceHostId(value) ||
    (value.startsWith(WORKSPACE_FILTER_PREFIX) && !parseWorkspaceFilter(value))
  )
    throw new PreviewError('invalid_request')
  return value
}

export class LiveSettings {
  private activeHostFilter: string | null = null
  readonly themes: LiveThemes
  readonly notifications = new DesktopNotifications()
  private readonly profile: string
  private readonly file: string
  private current: SettingsFile
  private lastSession: string | null = null
  private lastProject: string | null = null
  private lastSplit: SavedSplitLayout | null = null
  private boardView: SavedBoardView | null = null
  private terminalDock: SavedTerminalDock | null = null
  private sealedServers?: { value: string; sealed: string }
  private readonly network = new ProxyProfile()
  private readonly browserNetwork = new ProxyProfile()
  private readonly agentNetwork = new AgentProxyProfiles()
  private apply?: (settings: HostSettings) => Promise<void>
  private loaded = false
  private unavailable = false
  private detected?: HarnessId[]
  private defaultAgentCustomized = false
  private hasAgentEdits = false
  private writeQueue: Promise<void> = Promise.resolve()
  private revision = 0
  private readonly appearanceListeners = new Set<() => void>()
  private readonly externalListeners = new Set<(update: ExternalSettingsUpdate) => void>()
  private readonly restoreDisableHandlers = new Set<() => Promise<void>>()
  private readonly cloudListeners = new Set<(enabled: boolean) => void>()
  private readonly remotePowerListeners = new Set<() => void>()
  private readonly remoteDesktopListeners = new Set<() => void>()
  private readonly sshAutoUpdateListeners = new Set<(enabled: boolean) => void>()
  private readonly updatesPrefsListeners = new Set<() => void>()
  private readonly privacyListeners = new Set<(hideAccount: boolean) => void>()
  private readonly localSyncListeners = new Set<() => void>()
  private desktopUpdatesRuntime: DesktopUpdatesRuntime | null = null

  constructor(
    profile: string,
    private readonly systemLocale: Locale,
    private launchLocale?: Locale,
  ) {
    this.profile = profile
    this.themes = new LiveThemes(profile, this)
    this.file = join(profile, 'settings.json')
    this.current = structuredClone(DEFAULT_SETTINGS)
    // Existing profiles without this preference used to have automatic updates off.
    this.current.updates.autoUpdateSafeExtensions = false
    // Keep isolated developer profiles out of the user's CLI logs and background tasks.
    this.current.usage.fromComputer = false
    Object.assign(this.current.general, {
      autoResumeAfterUpdate: false,
      continueAfterLimit: false,
      sessionTitles: false,
      localizeUpstreamTitles: false,
    })
    this.current.agents = { codex: { enabled: true }, antigravity: { enabled: true } }
  }

  async load(): Promise<void> {
    this.loaded = false
    await checkFile(this.file)
    let saved = await readJsonFile(this.file)
    if (saved.kind === 'missing' && (await emptyLockedProfile(this.profile))) {
      const value = { version: 1, ...freshProfileSettings() }
      await checkFile(`${this.file}.tmp`)
      await writeFileAtomic(this.file, JSON.stringify(value) + '\n', 0o600)
      saved = { kind: 'ok', value }
    }
    if (saved.kind === 'missing') {
      this.loaded = true
      return
    }
    if (saved.kind !== 'ok' || !object(saved.value) || saved.value.version !== 1)
      throw new PreviewError('host_start_failed')
    const hasOnboarding = Object.hasOwn(saved.value, 'onboarding')
    const patch = { ...saved.value }
    delete patch.version
    const promptSuggestionsDefaultOn = patch.promptSuggestionsDefaultOn
    delete patch.promptSuggestionsDefaultOn
    if (promptSuggestionsDefaultOn !== undefined && promptSuggestionsDefaultOn !== true) {
      throw new PreviewError('host_start_failed')
    }
    let next = structuredClone(this.current)
    next.updates.autoUpdateSafeExtensions = false
    if (Object.hasOwn(patch, 'developerPaths')) {
      next = loadDeveloperPaths(next, patch.developerPaths)
      delete patch.developerPaths
    }
    if (Object.hasOwn(patch, 'networkProxy')) {
      next = await this.network.load(next, patch.networkProxy)
      delete patch.networkProxy
    }
    if (Object.hasOwn(patch, 'browserProxy')) {
      next = await this.browserNetwork.load(next, patch.browserProxy, 'browser')
      delete patch.browserProxy
    }
    if (Object.hasOwn(patch, 'agentNetworks')) {
      next = await this.agentNetwork.load(next, patch.agentNetworks)
      delete patch.agentNetworks
    }
    if (Object.hasOwn(patch, 'desktopPreferences')) {
      next = restoreDesktopPreferences(next, patch.desktopPreferences)
      delete patch.desktopPreferences
    }
    const hosting = patch.hosting
    delete patch.hosting
    if (hosting !== undefined) {
      if (!object(hosting)) throw new PreviewError('host_start_failed')
      const parsed = parseSettingsFile({
        version: DEFAULT_SETTINGS.version,
        remoteDirectVersion: 1,
        remote: hosting,
      })
      if (parsed.problems.length) throw new PreviewError('host_start_failed')
      Object.assign(next.remote, hostingPreferences(parsed.settings))
      syncLegacyRelayFields(next.remote)
    }
    let nextDetected = this.detected
    let nextDefaultAgentCustomized = this.defaultAgentCustomized
    let nextHasAgentEdits = this.hasAgentEdits
    if (Object.hasOwn(patch, 'agentBinaries')) {
      next = loadAgentBinaries(next, patch.agentBinaries)
      nextHasAgentEdits = true
      delete patch.agentBinaries
    }
    const detected = patch.detected
    delete patch.detected
    if (detected !== undefined) {
      if (!Array.isArray(detected) || !detected.every((id) => typeof id === 'string'))
        throw new PreviewError('host_start_failed')
      const registered = this.computeRegistered(next, detected, false, false)
      nextDetected = registered.detected
      next = registered.next
    }
    const last = patch.lastSession
    delete patch.lastSession
    if (last != null && (typeof last !== 'string' || !last || last.length > 512))
      throw new PreviewError('host_start_failed')
    const defaultAgentCustomized = patch.defaultAgentCustomized
    delete patch.defaultAgentCustomized
    if (defaultAgentCustomized !== undefined) {
      if (typeof defaultAgentCustomized !== 'boolean') throw new PreviewError('host_start_failed')
      nextDefaultAgentCustomized = defaultAgentCustomized
    }
    const disabledAgents = patch.disabledAgents
    delete patch.disabledAgents
    const hostWorkspaces = patch.hostWorkspaces
    delete patch.hostWorkspaces
    const agentOrder = patch.agentOrder
    delete patch.agentOrder
    const atLimit = patch.atLimit
    delete patch.atLimit
    const startModes = patch.startModes
    delete patch.startModes
    const agentOverrides = patch.agentOverrides
    delete patch.agentOverrides
    const addedAgents = patch.addedAgents
    delete patch.addedAgents
    const pluginMarketplace = patch.pluginMarketplace
    delete patch.pluginMarketplace
    const managedSkills = patch.managedSkills
    delete patch.managedSkills
    const manualMcp = patch.manualMcp
    delete patch.manualMcp
    let marketServers = patch.marketServers
    delete patch.marketServers
    const serverOrder = patch.serverOrder
    delete patch.serverOrder
    const filter = patch.hostFilter
    delete patch.hostFilter
    const lastProject = patch.lastProject
    delete patch.lastProject
    const rawLastSplit = patch.lastSplit
    delete patch.lastSplit
    // An invalid saved split layout must never block startup or corrupt other settings.
    const parsedLastSplit = rawLastSplit == null ? null : parseSavedSplit(rawLastSplit)
    const rawBoardView = patch.boardView
    delete patch.boardView
    // An invalid saved boardView must never block startup or corrupt other settings.
    const parsedBoardView = rawBoardView == null ? null : parseSavedBoardView(rawBoardView)
    const rawTerminalDock = patch.terminalDock
    delete patch.terminalDock
    // An invalid saved terminalDock must never block startup or corrupt other settings.
    const parsedTerminalDock =
      rawTerminalDock == null ? null : parseSavedTerminalDock(rawTerminalDock)
    if (
      lastProject != null &&
      (typeof lastProject !== 'string' ||
        !lastProject ||
        lastProject.length > 32_768 ||
        /[\p{Cc}\ud800-\udfff]/u.test(lastProject))
    )
      throw new PreviewError('host_start_failed')
    next = loadStoredPreferences(next, patch)
    // Old builds persisted false even when the user never touched this switch.
    // The next normal save marks the profile so later opt-outs survive reloads.
    if (!promptSuggestionsDefaultOn) {
      next.general.promptSuggestions = DEFAULT_SETTINGS.general.promptSuggestions
    }
    if (!hasOnboarding) {
      // Existing GPUI profiles written before onboarding support must not be re-prompted.
      next = { ...next, onboarding: { done: true, step: 'welcome' } }
    }
    if (
      disabledAgents !== undefined ||
      atLimit !== undefined ||
      startModes !== undefined ||
      agentOrder !== undefined ||
      hostWorkspaces !== undefined
    ) {
      const extraPatch: Record<string, unknown> = {}
      if (agentOrder !== undefined) extraPatch.agentOrder = agentOrder
      if (hostWorkspaces !== undefined) extraPatch.hostWorkspaces = hostWorkspaces
      if (disabledAgents !== undefined) extraPatch.disabledAgents = disabledAgents
      if (atLimit !== undefined) extraPatch.atLimit = atLimit
      if (startModes !== undefined) extraPatch.startModes = startModes
      try {
        next = mergeSettings(next, validateSettingsPatch(extraPatch))
      } catch {
        throw new PreviewError('host_start_failed')
      }
    }
    if (agentOverrides !== undefined) {
      if (!object(agentOverrides)) throw new PreviewError('host_start_failed')
      try {
        next = mergeSettings(next, validateSettingsPatch({ agents: agentOverrides }))
        nextHasAgentEdits = true
      } catch {
        throw new PreviewError('host_start_failed')
      }
    }
    if (addedAgents !== undefined) {
      if (!Array.isArray(addedAgents)) throw new PreviewError('host_start_failed')
      for (const item of addedAgents) {
        if (
          !object(item) ||
          !isAgentId(item.id) ||
          typeof item.name !== 'string' ||
          typeof item.configDir !== 'string' ||
          typeof item.created !== 'boolean'
        ) {
          throw new PreviewError('host_start_failed')
        }
        const entry: AddedAgent = {
          id: item.id,
          name: item.name,
          configDir: item.configDir,
          created: item.created,
          ...(isAgentColor(item.color) ? { color: item.color } : {}),
          ...(item.sharedConfig === true ? { sharedConfig: true } : {}),
        }
        next = withAddedAgent(next, entry)
      }
      if (addedAgents.length > 0) nextHasAgentEdits = true
    }
    if (pluginMarketplace !== undefined) {
      if (!isPlainObject(pluginMarketplace)) throw new PreviewError('host_start_failed')
      const keys = Object.keys(pluginMarketplace)
      if (keys.length === 0 || keys.some((key) => key !== 'skills' && key !== 'mcp')) {
        throw new PreviewError('host_start_failed')
      }
      const marketplacePatch: Record<string, unknown> = {}
      if (Object.hasOwn(pluginMarketplace, 'skills')) {
        if (!Array.isArray(pluginMarketplace.skills)) throw new PreviewError('host_start_failed')
        for (const item of pluginMarketplace.skills) {
          if (checkPluginSkillEntry(item) !== 'ok') throw new PreviewError('host_start_failed')
        }
        marketplacePatch.skills = pluginMarketplace.skills
      }
      if (Object.hasOwn(pluginMarketplace, 'mcp')) {
        if (!Array.isArray(pluginMarketplace.mcp)) throw new PreviewError('host_start_failed')
        for (const item of pluginMarketplace.mcp) {
          if (checkPluginServerEntry(item, this.profile) !== 'ok') {
            throw new PreviewError('host_start_failed')
          }
        }
        marketplacePatch.mcp = pluginMarketplace.mcp
      }
      try {
        next = mergeSettings(next, validateSettingsPatch({ marketplace: marketplacePatch }), {
          plugins: true,
        })
      } catch {
        throw new PreviewError('host_start_failed')
      }
    }
    if (managedSkills !== undefined) {
      next = restoreManagedSkills(next, managedSkills)
    }
    if (manualMcp !== undefined) {
      if (!Array.isArray(manualMcp) || manualMcp.length > MAX_MARKET_SERVERS) {
        throw new PreviewError('host_start_failed')
      }
      for (const item of manualMcp) {
        if (!isManualMcpServer(item)) throw new PreviewError('host_start_failed')
      }
      try {
        next = mergeSettings(
          next,
          validateSettingsPatch({ marketplace: { mcpEdit: { put: manualMcp } } }),
        )
        partitionMarketplaceMcp(next.marketplace.mcp, this.profile)
      } catch {
        throw new PreviewError('host_start_failed')
      }
    }
    if (marketServers !== undefined || serverOrder !== undefined) {
      try {
        if (marketServers !== undefined) {
          if (
            isPlainObject(marketServers) &&
            typeof marketServers.sealed === 'string' &&
            Object.keys(marketServers).length === 1
          ) {
            const sealed = marketServers.sealed
            const { result, shouldReEncrypt } = await liveIdentityCipher.decrypt(
              Buffer.from(sealed, 'base64'),
            )
            const saved: unknown = JSON.parse(result)
            if (!isPlainObject(saved) || saved.version !== 1)
              throw new PreviewError('host_start_failed')
            marketServers = saved.servers
            if (!shouldReEncrypt) this.sealedServers = { value: result, sealed }
          }
          if (
            !Array.isArray(marketServers) ||
            marketServers.some((item) => item?.source === 'plugin')
          )
            throw new PreviewError('host_start_failed')
          const mcp = [...next.marketplace.mcp, ...marketServers]
          const patch = validateSettingsPatch({ marketplace: { mcp } })
          next = mergeSettings(next, patch)
          partitionMarketplaceMcp(next.marketplace.mcp, this.profile)
        }
        if (serverOrder !== undefined) {
          const all = new Map(next.marketplace.mcp.map((item) => [item.id, item]))
          if (
            !Array.isArray(serverOrder) ||
            serverOrder.length !== all.size ||
            new Set(serverOrder).size !== all.size
          )
            throw new PreviewError('host_start_failed')
          next.marketplace.mcp = serverOrder.map((id) => {
            const item = all.get(id)
            if (!item) throw new PreviewError('host_start_failed')
            return item
          })
        }
      } catch {
        throw new PreviewError('host_start_failed')
      }
    }
    const prevCloud = this.current.cloud.enabled
    this.current = next
    this.detected = nextDetected
    this.defaultAgentCustomized = nextDefaultAgentCustomized
    this.hasAgentEdits = nextHasAgentEdits
    if (this.current.general.restoreLastSession) {
      this.lastSession = last ?? null
      this.lastSplit = parsedLastSplit
    }
    this.activeHostFilter = hostFilter(filter ?? null)
    this.lastProject = lastProject ?? null
    this.boardView = parsedBoardView
    this.terminalDock = parsedTerminalDock
    this.loaded = true
    if (prevCloud !== next.cloud.enabled) {
      this.emitCloudChange()
    }
  }

  locale(): Locale {
    return this.launchLocale ?? resolveLocale(this.current.general.language, this.systemLocale)
  }

  marketplaceCatalog(): boolean {
    return marketplaceCatalogEnabled(this.current.cloud)
  }

  cloud(): boolean {
    return this.current.cloud.enabled
  }

  defaultAgent(): string | null {
    return startingAgent(this.current.general)
  }

  snapshot(): SettingsFile {
    return this.current
  }

  private serializeWrite<T>(work: () => Promise<T>): Promise<T> {
    const run = this.writeQueue.then(work, work)
    this.writeQueue = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }

  onAppearanceChange(listener: () => void): () => void {
    this.appearanceListeners.add(listener)
    return () => this.appearanceListeners.delete(listener)
  }

  onExternalChange(listener: (update: ExternalSettingsUpdate) => void): () => void {
    this.externalListeners.add(listener)
    return () => {
      this.externalListeners.delete(listener)
    }
  }

  onRestoreLastSessionDisable(handler: () => Promise<void>): () => void {
    this.restoreDisableHandlers.add(handler)
    return () => {
      this.restoreDisableHandlers.delete(handler)
    }
  }

  onRemotePowerChange(listener: () => void): () => void {
    this.remotePowerListeners.add(listener)
    return () => this.remotePowerListeners.delete(listener)
  }

  onRemoteDesktopChange(listener: () => void): () => void {
    this.remoteDesktopListeners.add(listener)
    return () => this.remoteDesktopListeners.delete(listener)
  }

  onSshAutoUpdateChange(listener: (enabled: boolean) => void): () => void {
    this.sshAutoUpdateListeners.add(listener)
    return () => this.sshAutoUpdateListeners.delete(listener)
  }

  onUpdatesPreferenceChange(listener: () => void): () => void {
    this.updatesPrefsListeners.add(listener)
    return () => this.updatesPrefsListeners.delete(listener)
  }

  bindDesktopUpdatesRuntime(runtime: DesktopUpdatesRuntime | null): void {
    this.desktopUpdatesRuntime = runtime
  }

  desktopUpdatesRuntimeSnapshot(): DesktopUpdatesRuntime | null {
    return this.desktopUpdatesRuntime
  }

  onCloudDisable(listener: () => void): () => void {
    return this.onCloudChange((enabled) => {
      if (!enabled) listener()
    })
  }

  onCloudChange(listener: (enabled: boolean) => void): () => void {
    this.cloudListeners.add(listener)
    return () => {
      this.cloudListeners.delete(listener)
    }
  }

  onPrivacyChange(listener: (hideAccount: boolean) => void): () => void {
    this.privacyListeners.add(listener)
    return () => {
      this.privacyListeners.delete(listener)
    }
  }

  onLocalSyncChange(listener: () => void): () => void {
    this.localSyncListeners.add(listener)
    return () => {
      this.localSyncListeners.delete(listener)
    }
  }

  private emitCloudChange(): void {
    for (const listener of [...this.cloudListeners]) {
      try {
        listener(this.current.cloud.enabled)
      } catch {
        // Never let a listener failure affect a committed settings write.
      }
    }
  }

  private async runRestoreLastSessionDisableHandlers(): Promise<void> {
    if (this.restoreDisableHandlers.size === 0) return
    let failed: unknown
    for (const handler of [...this.restoreDisableHandlers]) {
      try {
        await handler()
      } catch (error) {
        failed ??= error
      }
    }
    if (failed !== undefined) {
      throw failed instanceof PreviewError ? failed : new PreviewError('request_failed')
    }
  }

  pluginThemesChanged(): void {
    this.emitExternalChange(this.current, false, true)
  }

  private emitExternalChange(
    settings: SettingsFile,
    languageSelected = false,
    marketplaceChanged = false,
  ): void {
    if (this.externalListeners.size === 0) return
    const update: ExternalSettingsUpdate = {
      revision: this.revision,
      ...(languageSelected && { languageSelected: true as const }),
      ...(marketplaceChanged && { marketplaceChanged: true as const }),
      settings: {
        ...project(settings),
        customHostName: settings.remote.name,
        piPermissionModes: piPermissionModesEnabled(settings),
        lastSession: this.lastSession,
        lastProject: this.lastProject,
        lastSplit: this.lastSplit,
        boardView: this.boardView,
        terminalDock: this.terminalDock,
      },
    }
    for (const listener of [...this.externalListeners]) {
      try {
        listener(update)
      } catch {
        // Never let a listener failure affect a committed settings write.
      }
    }
  }

  // Trusted Node-internal snapshot for AgentHost settings calls. Refuses reads
  // before the host update hook is bound or after a failed rollback.
  trustedSnapshot(): SettingsFile {
    if (!this.apply || this.unavailable) throw new PreviewError('operation_restricted')
    return this.current
  }

  async readTrustedSnapshot(): Promise<SettingsFile> {
    await this.writeQueue
    return this.trustedSnapshot()
  }

  // Keep detection separate from user-selected program paths and agent overrides.
  // The next launch can register the same slots before detection and use the
  // inherited Windows environment like a normal post-setup host.
  private computeRegistered(
    base: SettingsFile,
    found: unknown[],
    defaultAgentCustomized = this.defaultAgentCustomized,
    hasAgentEdits = this.hasAgentEdits,
  ): { detected: HarnessId[]; next: SettingsFile } {
    const detected = HARNESS_IDS.filter((id) => id !== 'fake-agent' && found.includes(id))
    const initial = withFirstStart(DEFAULT_SETTINGS, detected)
    const next: SettingsFile = {
      ...base,
      initialSetup: initial.initialSetup,
      general: defaultAgentCustomized
        ? base.general
        : {
            ...base.general,
            defaultAgent: initial.general.defaultAgent,
            lastUsedAgent:
              base.general.lastUsedAgent &&
              (detected.includes(base.general.lastUsedAgent as HarnessId) ||
                base.addedAgents.some((a) => a.id === base.general.lastUsedAgent))
                ? base.general.lastUsedAgent
                : initial.general.lastUsedAgent,
          },
      agents: {
        codex: { enabled: true },
        antigravity: { enabled: true },
        ...initial.agents,
        ...(hasAgentEdits ? base.agents : {}),
      },
    }
    return { detected, next }
  }

  private canPersistWorkspaceMetadata(): boolean {
    return !this.unavailable && (this.loaded || this.apply !== undefined)
  }

  host(settings = this.current, applyLaunchLanguage = true): HostSettings {
    const next = hostSettings(settings, this.systemLocale)
    if (applyLaunchLanguage && this.launchLocale) next.locale = this.launchLocale
    return next
  }

  async bind(apply: (settings: HostSettings) => Promise<void>, found?: HarnessId[]): Promise<void> {
    await this.serializeWrite(async () => {
      if (this.unavailable) throw new PreviewError('operation_restricted')
      let notify = false
      if (found !== undefined) {
        const before = this.detected
        const beforeProjected = JSON.stringify(project(this.current))
        const { detected, next } = this.computeRegistered(this.current, found)
        if (JSON.stringify(before) !== JSON.stringify(detected)) {
          const previousHost = this.host()
          const candidateHost = this.host(next)
          const hostChanged = JSON.stringify(previousHost) !== JSON.stringify(candidateHost)
          try {
            await apply(candidateHost)
            await this.save(
              next,
              this.lastSession,
              this.lastProject,
              this.lastSplit,
              this.boardView,
              this.terminalDock,
              detected,
            )
          } catch (error) {
            if (hostChanged) {
              try {
                await apply(previousHost)
              } catch {
                this.unavailable = true
              }
            }
            throw error
          }
          this.detected = detected
          this.current = next
          this.revision += 1
          notify = beforeProjected !== JSON.stringify(project(this.current))
        }
      }
      this.apply = apply
      if (notify) this.emitExternalChange(this.current)
    })
  }

  // Imported MCP definitions can contain literal arguments or headers. Reuse
  // the system vault on Windows and the host's 0600 profile on POSIX.
  private async storedServers(servers: MarketServer[]) {
    if (!servers.length) {
      this.sealedServers = undefined
      return undefined
    }
    if (liveIdentityCipher.plainText()) return servers
    const value = JSON.stringify({ version: 1, servers })
    if (this.sealedServers?.value !== value) {
      const bytes = await liveIdentityCipher.encrypt(value)
      this.sealedServers = { value, sealed: bytes.toString('base64') }
    }
    return { sealed: this.sealedServers.sealed }
  }

  private async save(
    settings: SettingsFile,
    lastSession: string | null,
    lastProject = this.lastProject,
    lastSplit = this.lastSplit,
    boardView = this.boardView,
    terminalDock = this.terminalDock,
    detected = this.detected,
    filter = this.activeHostFilter,
  ): Promise<void> {
    await checkFile(this.file)
    await checkFile(`${this.file}.tmp`)
    const extra: Record<string, unknown> = {}
    if (settings.terminal.shellPath || settings.git.worktreeRoot) {
      extra.developerPaths = developerPaths(settings)
    }
    const globalProxy = await this.network.stored(settings.proxy)
    const browserProxy = await this.browserNetwork.stored(settings.browser.proxy)
    if (globalProxy) extra.networkProxy = globalProxy
    if (browserProxy) extra.browserProxy = browserProxy
    const agentNetworks = await this.agentNetwork.stored(settings.agentProxies)
    if (agentNetworks) extra.agentNetworks = agentNetworks
    const desktop = desktopDefaults(settings)
    if (JSON.stringify(desktop) !== JSON.stringify(desktopDefaults(DEFAULT_SETTINGS))) {
      extra.desktopPreferences = desktop
    }
    const hosting = hostingPreferences(settings)
    if (JSON.stringify(hosting) !== JSON.stringify(hostingPreferences(DEFAULT_SETTINGS))) {
      extra.hosting = hosting
    }
    if (this.defaultAgentCustomized) extra.defaultAgentCustomized = true
    if (settings.agentOrder.length > 0) extra.agentOrder = settings.agentOrder
    if (settings.hostWorkspaces.length > 0) extra.hostWorkspaces = settings.hostWorkspaces
    if (settings.disabledAgents.length > 0) extra.disabledAgents = settings.disabledAgents
    if (Object.keys(settings.atLimit).length > 0) extra.atLimit = settings.atLimit
    if (Object.keys(settings.startModes).length > 0) extra.startModes = settings.startModes
    const binaries = agentBinaries(settings)
    if (Object.keys(binaries).length > 0) extra.agentBinaries = binaries
    if (this.hasAgentEdits) {
      const overrides = stripAgentBinaries(settings.agents)
      if (Object.keys(overrides).length > 0) extra.agentOverrides = overrides
      if (settings.addedAgents.length > 0) extra.addedAgents = settings.addedAgents
    }
    const managedSkills = managedSkillsForDisk(settings)
    if (managedSkills) extra.managedSkills = managedSkills
    const pluginSkills = settings.marketplace.skills.filter(
      (item) => checkPluginSkillEntry(item) === 'ok',
    )
    const { pluginMcp, manualMcp, marketServers } = partitionMarketplaceMcp(
      settings.marketplace.mcp,
      this.profile,
    )
    if (pluginSkills.length > 0 || pluginMcp.length > 0) {
      extra.pluginMarketplace = { skills: pluginSkills, mcp: pluginMcp }
    }
    if (manualMcp.length > 0) {
      extra.manualMcp = manualMcp
    }
    extra.marketServers = await this.storedServers(marketServers)
    if (
      [...pluginMcp, ...manualMcp, ...marketServers].some(
        (item, index) => item.id !== settings.marketplace.mcp[index]?.id,
      )
    ) {
      extra.serverOrder = settings.marketplace.mcp.map((item) => item.id)
    }
    await writeFileAtomic(
      this.file,
      JSON.stringify({
        version: 1,
        promptSuggestionsDefaultOn: true,
        ...(filter !== null && { hostFilter: filter }),
        lastSession,
        lastProject,
        lastSplit,
        boardView,
        terminalDock,
        detected,
        ...extra,
        ...storedDesktopFields(settings),
      }) + '\n',
      0o600,
    )
    this.activeHostFilter = filter
    this.lastSession = lastSession
    this.lastProject = lastProject
    this.lastSplit = lastSplit
    this.boardView = boardView
    this.terminalDock = terminalDock
  }

  private async mutateLocked(
    transform: (current: SettingsFile) => SettingsFile | Promise<SettingsFile>,
    markAgentEdits = false,
    languageSelected = false,
    notifyLocalSync = true,
  ): Promise<void> {
    if (!this.apply || this.unavailable) throw new PreviewError('operation_restricted')
    const previousRemote = this.current.remote
    const previousDesktop = this.current.remoteDesktop
    const previousSshUpdates = this.current.remote.autoUpdateSshDaemons
    const previousUpdates = this.current.updates
    const previousHideAccount = this.current.privacy.hideAccount
    let next: SettingsFile
    try {
      next = await transform(this.current)
    } catch (error) {
      throw error instanceof PreviewError ? error : new PreviewError('invalid_request')
    }
    partitionMarketplaceMcp(next.marketplace.mcp, this.profile)
    if (next.marketplace !== this.current.marketplace) managedSkillsForDisk(next)
    // Refuse an unprotectable proxy before applying its credentials to the host.
    if (next.proxy !== this.current.proxy) await this.network.stored(next.proxy)
    if (next.browser.proxy !== this.current.browser.proxy)
      await this.browserNetwork.stored(next.browser.proxy)
    if (next.agentProxies !== this.current.agentProxies)
      await this.agentNetwork.stored(next.agentProxies)
    const prevRestore = this.current.general.restoreLastSession
    const prevCloud = this.current.cloud.enabled
    if (!prevRestore && next.general.restoreLastSession) {
      // Clear any leftover pre-disable drafts store (e.g. after an earlier failed
      // purge and process restart) before restoreLastSession becomes enabled again.
      await this.runRestoreLastSessionDisableHandlers()
    }
    const previous = this.host()
    const candidate = this.host(next, !languageSelected)
    const hostChanged = JSON.stringify(previous) !== JSON.stringify(candidate)
    const prevAgentEdits = this.hasAgentEdits
    if (markAgentEdits) this.hasAgentEdits = true
    try {
      if (hostChanged) await this.apply(candidate)
      await this.save(
        next,
        next.general.restoreLastSession ? this.lastSession : null,
        this.lastProject,
        next.general.restoreLastSession ? this.lastSplit : null,
      )
    } catch {
      this.hasAgentEdits = prevAgentEdits
      if (hostChanged) {
        try {
          await this.apply(previous)
        } catch {
          this.unavailable = true
        }
      }
      throw new PreviewError('request_failed')
    }
    const appearanceChanged =
      next.appearance !== this.current.appearance ||
      next.general.language !== this.current.general.language
    this.current = next
    this.revision += 1
    if (appearanceChanged) {
      for (const listener of [...this.appearanceListeners]) {
        try {
          listener()
        } catch {
          writeLog('warn', 'appearance', 'appearance_notification_failed')
        }
      }
    }
    if (prevCloud !== next.cloud.enabled) {
      this.emitCloudChange()
    }
    if (previousHideAccount !== next.privacy.hideAccount) {
      for (const listener of [...this.privacyListeners]) {
        try {
          listener(next.privacy.hideAccount)
        } catch {
          writeLog('warn', 'privacy', 'privacy_notification_failed')
        }
      }
    }
    if (notifyLocalSync) {
      for (const listener of [...this.localSyncListeners]) {
        try {
          listener()
        } catch {
          writeLog('warn', 'sync', 'local_sync_notification_failed')
        }
      }
    }
    if (
      prevCloud !== next.cloud.enabled ||
      previousUpdates.channel !== next.updates.channel ||
      previousUpdates.automatic !== next.updates.automatic ||
      previousUpdates.source !== next.updates.source
    ) {
      for (const listener of [...this.updatesPrefsListeners]) {
        try {
          listener()
        } catch {
          writeLog('warn', 'desktop-updates', 'updates_preference_notification_failed')
        }
      }
    }
    if (
      previousRemote.enabled !== next.remote.enabled ||
      previousRemote.preventSleep !== next.remote.preventSleep
    ) {
      for (const listener of this.remotePowerListeners) {
        try {
          listener()
        } catch {
          writeLog('warn', 'live-service', 'remote_power_notification_failed')
        }
      }
    }
    if (
      previousDesktop.shareClipboard !== next.remoteDesktop.shareClipboard ||
      previousDesktop.autoLockOnDisconnect !== next.remoteDesktop.autoLockOnDisconnect ||
      previousDesktop.smartModifierMap !== next.remoteDesktop.smartModifierMap ||
      previousDesktop.defaultQuality !== next.remoteDesktop.defaultQuality
    ) {
      for (const listener of [...this.remoteDesktopListeners]) {
        try {
          listener()
        } catch {
          writeLog('warn', 'live-service', 'remote_desktop_notification_failed')
        }
      }
    }
    if (previousSshUpdates !== next.remote.autoUpdateSshDaemons) {
      for (const listener of [...this.sshAutoUpdateListeners]) {
        try {
          listener(next.remote.autoUpdateSshDaemons)
        } catch {
          writeLog('warn', 'fleet-updates', 'ssh_auto_update_notification_failed')
        }
      }
    }
    if (prevRestore && !next.general.restoreLastSession) {
      await this.runRestoreLastSessionDisableHandlers()
    }
  }

  async mutate(
    transform: (current: SettingsFile) => SettingsFile | Promise<SettingsFile>,
    markAgentEdits = false,
  ): Promise<void> {
    return this.serializeWrite(() => this.mutateLocked(transform, markAgentEdits))
  }

  // Keep an installed skill's version and per-agent availability stable from
  // the final review check until the host has committed the new package.
  changeInstalledSkill(update: (current: SettingsFile) => Promise<SettingsFile>): Promise<void> {
    return this.serializeWrite(async () => {
      const next = await update(this.trustedSnapshot())
      await this.mutateLocked(() => next)
    })
  }

  // Resolve account folder ownership and write the resulting profile in one
  // serialized edit. Link changes are undone by the caller if saving fails.
  addAgent(harnessId: unknown, name: unknown, configDir: unknown) {
    return registerExistingAgentFolder(this, { harnessId, name, configDir })
  }

  async changeAgentFolders(
    update: (current: SettingsFile, save: (next: SettingsFile) => Promise<void>) => Promise<void>,
  ): Promise<void> {
    return this.serializeWrite(async () => {
      if (!this.apply || this.unavailable) throw new PreviewError('operation_restricted')
      await update(this.current, (next) => this.mutateLocked(() => next, true))
    })
  }

  // The local sync adapter already projected the approved Skills/MCP changes.
  // Revalidate before writing, and refuse to overwrite a concurrent local edit.
  async applySyncedMarketplace(
    reviewed: SettingsFile,
    patch: unknown,
    check: () => void,
  ): Promise<SettingsFile> {
    return this.serializeWrite(async () => {
      check()
      if (
        !isPlainObject(patch) ||
        Object.keys(patch).some((key) => key !== 'marketplace' && key !== 'mcp')
      ) {
        throw new PreviewError('unexpected_field')
      }
      if (patch.mcp !== undefined) {
        if (
          !isPlainObject(patch.mcp) ||
          !isPlainObject(patch.mcp.kettu) ||
          Object.keys(patch.mcp.kettu).some(
            (key) => !['off', 'disabledTools', 'disabledGroups'].includes(key),
          )
        ) {
          throw new PreviewError('unexpected_field')
        }
      }
      const validated = validateSettingsPatch(patch)
      await this.mutateLocked((current) => {
        check()
        if (current.marketplace !== reviewed.marketplace || current.mcp !== reviewed.mcp)
          throw new PreviewError('conflict')
        return mergeSettings(current, validated)
      })
      // Only a committed sync may invalidate the local permissions and catalog views.
      this.emitExternalChange(this.current, false, true)
      return this.current
    })
  }

  // Narrow internal entry point for AgentHost PluginsService marketplace edits.
  // Never reachable over the GPUI wire; enforces plugin-only ownership, profile
  // path containment, no plaintext secrets, schema validation and atomic writes.
  async applyHostMarketplaceEdit(edit: unknown, copies: boolean): Promise<void> {
    const patch = validateSettingsPatch({ marketplace: edit })
    await this.serializeWrite(async () => {
      await this.mutateLocked((current) => mergeSettings(current, patch, { copies }))
      this.emitExternalChange(this.current, false, true)
    })
  }

  async applyPluginMarketplaceEdit(edit: unknown): Promise<void> {
    return this.serializeWrite(async () => {
      if (!this.apply || this.unavailable) throw new PreviewError('operation_restricted')
      if (!isPlainObject(edit)) throw new PreviewError('invalid_request')
      const keys = Object.keys(edit)
      if (keys.length === 0) throw new PreviewError('invalid_request')
      for (const key of keys) {
        if (key !== 'skillsEdit' && key !== 'mcpEdit') throw new PreviewError('unexpected_field')
      }
      const marketplace: Record<string, unknown> = {}
      if (Object.hasOwn(edit, 'skillsEdit')) {
        marketplace.skillsEdit = checkPluginListEdit(edit.skillsEdit, 'skill', this.profile)
      }
      if (Object.hasOwn(edit, 'mcpEdit')) {
        marketplace.mcpEdit = checkPluginListEdit(edit.mcpEdit, 'server', this.profile)
      }
      await this.mutateLocked((current) => {
        const validated = validateSettingsPatch({ marketplace })
        return mergeSettings(current, validated, { plugins: true })
      })
    })
  }

  async rememberAgent(agentId: string): Promise<void> {
    await this.serializeWrite(async () => {
      const next = withUsedAgent(this.current, agentId)
      if (next === this.current) return
      await this.mutateLocked(() => next)
      this.emitExternalChange(this.current)
    })
  }

  async remember(session: string | null): Promise<void> {
    return this.serializeWrite(async () => {
      if (!this.canPersistWorkspaceMetadata() || !this.current.general.restoreLastSession)
        throw new PreviewError('operation_restricted')
      if (session !== this.lastSession) {
        await this.save(this.current, session)
        this.revision += 1
      }
    })
  }

  async rememberProject(projectPath: string | null): Promise<void> {
    return this.serializeWrite(async () => {
      if (!this.canPersistWorkspaceMetadata()) throw new PreviewError('operation_restricted')
      if (projectPath !== this.lastProject) {
        await this.save(this.current, this.lastSession, projectPath)
        this.revision += 1
      }
    })
  }

  async rememberSplit(split: SavedSplitLayout | null): Promise<void> {
    return this.serializeWrite(async () => {
      if (!this.canPersistWorkspaceMetadata() || !this.current.general.restoreLastSession)
        throw new PreviewError('operation_restricted')
      const normalized = split === null ? null : parseSavedSplit(split)
      if (split !== null && !normalized) throw new PreviewError('invalid_request')
      if (JSON.stringify(normalized) !== JSON.stringify(this.lastSplit)) {
        await this.save(this.current, this.lastSession, this.lastProject, normalized)
        this.revision += 1
      }
    })
  }

  async rememberBoardView(
    view: SavedBoardView,
  ): Promise<{ remembered: true; boardView: SavedBoardView; revision: number }> {
    return this.serializeWrite(async () => {
      if (!this.canPersistWorkspaceMetadata()) throw new PreviewError('operation_restricted')
      const clean = parseSavedBoardView(view)
      if (!clean) throw new PreviewError('invalid_request')
      if (JSON.stringify(clean) !== JSON.stringify(this.boardView)) {
        await this.save(this.current, this.lastSession, this.lastProject, this.lastSplit, clean)
        this.revision += 1
      }
      return { remembered: true, boardView: clean, revision: this.revision }
    })
  }

  async rememberTerminalDock(
    dock: SavedTerminalDock,
  ): Promise<{ remembered: true; terminalDock: SavedTerminalDock; revision: number }> {
    return this.serializeWrite(async () => {
      if (!this.canPersistWorkspaceMetadata()) throw new PreviewError('operation_restricted')
      const clean = parseSavedTerminalDock(dock)
      if (!clean) throw new PreviewError('invalid_request')
      if (JSON.stringify(clean) !== JSON.stringify(this.terminalDock)) {
        await this.save(
          this.current,
          this.lastSession,
          this.lastProject,
          this.lastSplit,
          this.boardView,
          clean,
        )
        this.revision += 1
      }
      return { remembered: true, terminalDock: clean, revision: this.revision }
    })
  }

  // SettingsTools already resolves the catalog's ask/raise policy in the agent host.
  // Use the same schema, disk checks and atomic write as a desktop change. The
  // narrower public pipe never receives the host's proxies, paths or MCP headers.
  async applyAgentPatch(raw: unknown): Promise<void> {
    return this.serializeWrite(async () => {
      let validated
      try {
        validated = validateSettingsPatch(raw)
      } catch {
        throw new PreviewError('invalid_request')
      }
      await this.applyPreferencePatch(validated, true)
    })
  }

  private async applyPreferencePatch(
    validated: ReturnType<typeof validateSettingsPatch>,
    notifyExternal: boolean,
    notifyLocalSync = true,
  ) {
    if (this.unavailable) throw new PreviewError('request_failed')
    if (!this.apply) throw new PreviewError('operation_restricted')
    const next = mergeSettings(this.current, validated)
    try {
      await assertSafeScratchSettingsOnDisk(next, validated, { userDataPath: this.profile })
    } catch {
      throw new PreviewError('invalid_request')
    }
    const previous = this.defaultAgentCustomized
    if (
      validated.general &&
      (Object.hasOwn(validated.general, 'defaultAgent') ||
        Object.hasOwn(validated.general, 'defaultAgentUnset'))
    )
      this.defaultAgentCustomized = true
    const languageSelected =
      this.launchLocale !== undefined && validated.general?.language !== undefined
    try {
      await this.mutateLocked(() => next, !!validated.agents, languageSelected, notifyLocalSync)
    } catch (error) {
      this.defaultAgentCustomized = previous
      throw error
    }
    if (languageSelected) this.launchLocale = undefined
    if (notifyExternal) this.emitExternalChange(next, languageSelected)
    return next
  }

  private async patchLocked(
    rawPatch: unknown,
    notifyExternal: boolean,
    notifyLocalSync = true,
  ): Promise<Record<string, unknown>> {
    const next = await this.applyPreferencePatch(checked(rawPatch), notifyExternal, notifyLocalSync)
    return {
      ...project(next),
      customHostName: next.remote.name,
      piPermissionModes: piPermissionModesEnabled(next),
      lastSession: this.lastSession,
      lastProject: this.lastProject,
      lastSplit: this.lastSplit,
      boardView: this.boardView,
      terminalDock: this.terminalDock,
      revision: this.revision,
    }
  }

  // Host-initiated ordinary preference patch (e.g. from AgentHost SettingsTools or cloud sync).
  // Runs on the same write queue as GPUI patches and notifies GPUI once saved.
  async applyExternalPatch(
    rawPatch: unknown,
    options?: { fromSync?: boolean },
  ): Promise<Record<string, unknown>> {
    return this.serializeWrite(() => this.patchLocked(rawPatch, true, options?.fromSync !== true))
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (!object(data)) throw new PreviewError('invalid_request')
    if (data.action === 'hostFilter') {
      if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
      const filter = hostFilter(data.filter)
      return this.serializeWrite(async () => {
        if (!this.loaded || this.unavailable) throw new PreviewError('operation_restricted')
        if (this.activeHostFilter !== filter) {
          await this.save(
            this.current,
            this.lastSession,
            this.lastProject,
            this.lastSplit,
            this.boardView,
            this.terminalDock,
            this.detected,
            filter,
          )
        }
        return { action: 'hostFilter', filter }
      })
    }
    if (data.action === 'siteVisits') {
      return this.serializeWrite(() => {
        if (!this.loaded || this.unavailable) throw new PreviewError('operation_restricted')
        return siteVisits(this.profile, data)
      })
    }
    if (data.action === 'get' && Object.keys(data).length === 1) {
      await this.writeQueue
      if (this.unavailable) throw new PreviewError('request_failed')
      return {
        ...project(this.current),
        customHostName: this.current.remote.name,
        piPermissionModes: piPermissionModesEnabled(this.current),
        notificationBadge: this.notifications.badge,
        ...(this.activeHostFilter !== null && { hostFilter: this.activeHostFilter }),
        computerStopShortcut: this.current.computerUse.stopShortcut,
        lastSession: this.lastSession,
        lastProject: this.lastProject,
        lastSplit: this.lastSplit,
        boardView: this.boardView,
        terminalDock: this.terminalDock,
        revision: this.revision,
      }
    }
    if (data.action !== 'patch' || Object.keys(data).length !== 2 || !Object.hasOwn(data, 'patch'))
      throw new PreviewError('invalid_request')
    return this.serializeWrite(() => this.patchLocked(data.patch, false))
  }
}

// The settings page and the sidebar share today's totals. Never pass paths from
// UsageStatus.logs or import errors verbatim to the client.
export class SettingsService {
  private readonly workspaces: WorkspacesService

  syncCloudflare(...args: Parameters<LiveArtifactSharing['syncCloudflare']>) {
    if (!this.publishing) throw new PreviewError('operation_restricted')
    return this.publishing.syncCloudflare(...args)
  }

  private readonly agentSignIn: AgentSignIn
  private readonly googleLogin: GoogleAgentLogin
  private readonly migration: MigrationService
  private readonly agentControls: LiveAgentControls
  private readonly agentFolders: LiveAgentFolders
  private readonly star: RepositoryStar
  private readonly extensionUpdates: ExtensionUpdates
  private readonly pluginUpdates: PluginUpdates
  private readonly releaseNotes: InstalledReleaseNotes
  private readonly desktopUpdates: DesktopUpdates
  private readonly unsubscribeDiagnostics?: () => void
  private readonly unsubscribeComputer?: () => void
  private readonly desktop: DesktopPreferences
  private readonly browserConnections?: BrowserConnections
  private readonly unsubscribeExternal?: () => void
  private readonly unsubscribeThemes?: () => void
  private readonly unsubscribeNotifications?: () => void
  private readonly unsubscribeUpdatesPrefs?: () => void
  private activeTask: {
    agentId: AgentId
    kind: 'install' | 'update'
    phase: 'precheck' | 'running' | 'postcheck'
    cancelRequested: boolean
  } | null = null

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings: LiveSettings,
    private readonly agentsReady: () => Promise<void>,
    private readonly diagnostics?: LiveDiagnostics,
    private readonly computer?: LocalComputer,
    private readonly publishing?: LiveArtifactSharing,
    private readonly reportAccess?: () => Promise<ReportAccess | null>,
    browserHost?: string,
    native?: NativeUpdatesProvider,
    updatesRuntime?: Partial<DesktopUpdatesRuntime>,
    setAgentEnv?: (agentId: string, variable: string, value: string | null) => Promise<void>,
    prepareAgentRemove?: (agentId: AgentId, release: boolean) => Promise<void>,
  ) {
    if (browserHost)
      this.browserConnections = new BrowserConnections({
        profile: ctx.profile,
        binary: browserHost,
        releases: { settings, locale: () => ctx.locale() },
        changed: () => ctx.emit(0, { event: 'browserConnection' }),
      })
    this.workspaces = new WorkspacesService(settings)
    this.star = new RepositoryStar(ctx)
    this.extensionUpdates = new ExtensionUpdates(ctx, settings, native)
    this.pluginUpdates = new PluginUpdates(ctx)
    this.releaseNotes = new InstalledReleaseNotes(ctx.profile, settings)
    const submitBetaReport =
      diagnostics && reportAccess
        ? async (description: string): Promise<string | null> => {
            if (!ctx.cloud()) return null
            const prepared = (await diagnostics.handle(
              {
                action: 'diagnostics',
                command: 'prepare',
                range: 'hour',
                verbose: false,
                description,
              },
              reportAccess,
            )) as { id?: number; canSubmit?: boolean; approval?: string } | null
            if (!prepared || typeof prepared.id !== 'number') return null
            try {
              if (!prepared.canSubmit) return null
              const result = (await diagnostics.handle(
                {
                  action: 'diagnostics',
                  command: 'submit',
                  id: prepared.id,
                  ...(prepared.approval ? { approval: prepared.approval } : {}),
                },
                reportAccess,
              )) as { submitted?: string } | null
              return typeof result?.submitted === 'string' ? result.submitted : null
            } finally {
              await diagnostics
                .handle({ action: 'diagnostics', command: 'drop', id: prepared.id })
                .catch(() => {})
            }
          }
        : undefined
    this.desktopUpdates = new DesktopUpdates({
      profile: ctx.profile,
      settings,
      runtime: () => {
        const base = settings.desktopUpdatesRuntimeSnapshot()
        if (!base && !updatesRuntime) return null
        const merged: DesktopUpdatesRuntime = { ...base, ...updatesRuntime }
        if (
          merged.betaVerification &&
          submitBetaReport &&
          !merged.betaVerification.submitDiagnosticReport
        ) {
          merged.betaVerification = {
            ...merged.betaVerification,
            submitDiagnosticReport: submitBetaReport,
          }
        }
        return merged
      },
      onChanged: () => {
        ctx.emit(0, { event: 'desktopUpdate' })
        const snap = this.desktopUpdates.snapshot()
        if (
          !snap.development &&
          !snap.skipped &&
          snap.target &&
          (snap.phase === 'ready' ||
            (snap.phase === 'available' &&
              (snap.mode === 'link' || settings.snapshot().updates.automatic === 'notify')))
        ) {
          settings.notifications?.notifyUpdate(snap.target, snap.phase)
        }
      },
    })
    this.desktopUpdates.start()
    this.unsubscribeUpdatesPrefs = settings.onUpdatesPreferenceChange(() => {
      this.desktopUpdates.syncPreferences()
    })
    this.agentSignIn = new AgentSignIn(ctx.port)
    this.googleLogin = new GoogleAgentLogin(ctx.port)
    this.migration = new MigrationService(ctx, settings)
    this.agentControls = new LiveAgentControls(
      ctx.port,
      settings,
      setAgentEnv ? { setAgentEnv } : {},
    )
    this.agentFolders = new LiveAgentFolders(
      ctx.port,
      settings,
      undefined,
      prepareAgentRemove ? { prepareAgentRemove } : undefined,
    )
    void publishing?.resume()
    this.desktop = new DesktopPreferences(ctx, settings, computer)
    this.unsubscribeComputer = computer?.listen((event) => this.ctx.emit(0, event))
    this.unsubscribeDiagnostics = diagnostics?.listen((autoReport) => {
      this.ctx.emit(0, { event: 'diagnostics', autoReport })
    })
    const source: ExternalChangeSource = this.settings
    this.unsubscribeNotifications = this.settings.notifications?.listen((event) => {
      this.ctx.emit(0, event)
    })
    this.unsubscribeThemes = this.settings.themes?.listen(() =>
      this.ctx.emit(0, { event: 'themes' }),
    )
    this.unsubscribeExternal = source.onExternalChange?.((update) => {
      this.ctx.emit(0, {
        event: 'updated',
        revision: update.revision,
        ...(update.languageSelected && { languageSelected: true }),
        ...(update.marketplaceChanged && { marketplaceChanged: true }),
        settings: update.settings,
      })
    })
  }

  async stopAgentSignIn(): Promise<void> {
    await Promise.all([this.agentSignIn.close(), this.googleLogin.close()])
  }

  async close(): Promise<void> {
    await this.migration.close()
    this.star.close()
    this.pluginUpdates.close()
    this.extensionUpdates.installed.close()
    this.releaseNotes.close()
    this.desktopUpdates.close()
    await this.browserConnections?.close()
    await this.stopAgentSignIn()
    await this.publishing?.close()
    this.unsubscribeDiagnostics?.()
    this.unsubscribeComputer?.()
    this.unsubscribeNotifications?.()
    this.unsubscribeUpdatesPrefs?.()
    this.unsubscribeExternal?.()
    this.unsubscribeThemes?.()
  }

  receive(event: HostEvent): void {
    this.migration.receive(event)
    this.agentSignIn.receive(event)
    this.publishing?.receive(event)
    if (event.type === 'star.changed') this.star.changed(event.state)
    if (event.type === 'usage.changed' || event.type === 'usage.status') {
      this.ctx.emit(0, { event: 'usage' })
    } else if (event.type === 'git.tools') {
      this.ctx.emit(0, { event: 'gitTools', ...projectGitTools(event.tools) })
    } else if (
      event.type === 'agent.status' ||
      event.type === 'agent.removed' ||
      event.type === 'agent.options' ||
      event.type === 'idleRelease.changed'
    ) {
      this.ctx.emit(0, { event: 'agents' })
    }
  }

  private async handleAgentAction(action: string, data: Record<string, unknown>): Promise<unknown> {
    if (action === 'agentCommands' || action === 'agentShowCommand') {
      return handleUserCommands(this.ctx, data)
    }
    if (action === 'agentPage')
      return agentSettingsPage(this.ctx.port, this.settings.snapshot(), data)
    if (action === 'agentsOverview') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
    }
    if (action === 'agentLightModels') {
      if (typeof data.read !== 'boolean' || Object.keys(data).length !== 2) {
        throw new PreviewError('invalid_request')
      }
      return lightModelChoices(this.ctx.port, data.read)
    }
    if (action === 'agentCheck') {
      const keys = Object.keys(data)
      if (keys.length === 1) {
        try {
          await this.ctx.port.request('agents.check', {})
        } catch (error) {
          throw mapAgentHostError(error, 'agent_check_failed')
        }
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      if (keys.length !== 2 || !Object.hasOwn(data, 'agentId')) {
        throw new PreviewError('unexpected_field')
      }
      const target = data.agentId
      if (!isAgentId(target) || harnessOf(target) === 'fake-agent') {
        throw new PreviewError('invalid_request')
      }
      try {
        await this.ctx.port.request('agents.check', { agentId: target })
      } catch (error) {
        throw mapAgentHostError(error, 'agent_check_failed')
      }
      return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
    }
    if (action === 'agentReloadEnvironment') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      try {
        await this.ctx.port.request('agents.reloadEnvironment', undefined)
      } catch (error) {
        throw mapAgentHostError(error, 'agent_check_failed')
      }
      return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
    }
    if (action === 'agentCheckUpdates') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      try {
        await this.ctx.port.request('agents.checkUpdates', undefined)
      } catch (error) {
        throw mapAgentHostError(error, 'request_failed')
      }
      return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
    }
    if (action === 'agentAddSources') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      return agentSourceOptions(this.ctx.port)
    }
    if (action === 'agentPickFolder') return this.agentFolders.pick(data)
    if (action === 'agentSetSharedConfig') {
      await this.agentFolders.share(data)
      return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
    }
    if (action === 'agentAdd') {
      const harness = data.harnessId
      const mode = data.mode
      if (
        !isHarnessId(harness) ||
        harness === 'fake-agent' ||
        (mode !== 'default' && mode !== 'new')
      ) {
        throw new PreviewError('invalid_request')
      }
      const { setup: input, ...registration } = data
      const setup = await prepareAgentSetup(this.ctx.port, harness, mode === 'new', input)
      let result
      if (mode === 'default') {
        if (
          Object.keys(registration).some(
            (key) => !['action', 'harnessId', 'mode', 'proxy'].includes(key),
          )
        ) {
          throw new PreviewError('invalid_request')
        }
        await this.settings.mutate(
          (current) =>
            mergeSettings(
              data.proxy === undefined ? current : withAgentProxy(current, harness, data.proxy),
              validateSettingsPatch({ agents: { [harness]: { enabled: true, hidden: false } } }),
            ),
          true,
        )
        result = { agentId: harness, login: false }
      } else {
        result = await this.agentFolders.add(registration)
      }
      const issue = await configureAddedAgent(this.ctx.port, result.agentId, setup)
      const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot()).catch(
        () => null,
      )
      return { ...result, issue: issue ?? (overview ? null : 'overview'), overview }
    }

    const agentId = data.agentId
    if (!isAgentId(agentId) || harnessOf(agentId) === 'fake-agent') {
      throw new PreviewError('invalid_request')
    }
    switch (action) {
      case 'agentGoogleLogin':
        return this.googleLogin.handle(data)
      case 'agentApiKey':
        await changeAgentKey(this.ctx.port, agentId, data)
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      case 'agentSetProxy': {
        if (Object.keys(data).length !== 3 || !Object.hasOwn(data, 'proxy'))
          throw new PreviewError('invalid_request')
        const status = (await this.ctx.port.request('agents.list', undefined)).find(
          (a) => a.id === agentId,
        )
        if (!status || status.uninstalled || status.hidden || status.registered === false)
          throw new PreviewError('agent_unavailable')
        await this.settings.mutate((current) => withAgentProxy(current, agentId, data.proxy))
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'harnessAutoUpdate':
      case 'harnessReinstall':
      case 'harnessUpdateCli':
      case 'harnessUninstall':
        return handleHarnessAction(this.ctx.port, this.settings, data)
      case 'agentDetails': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        const details = await this.ctx.port.request('agents.details', { agentId })
        return { agentId, ...projectAgentDetails(details) }
      }
      case 'agentRefreshLimits': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        await this.ctx.port.request('agents.refreshLimits', { agentId, force: true })
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentRefreshAccount': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        await this.ctx.port.request('agents.refreshAccount', { agentId, force: true })
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentRetry': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        await this.ctx.port.request('agents.retry', { agentId })
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentAuthenticate': {
        if (Object.keys(data).length !== 4 || data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        await this.agentSignIn.start(agentId, data.key)
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentCancelSignIn': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        await this.agentSignIn.cancel(agentId)
        return null
      }
      case 'agentCopySignIn': {
        if (Object.keys(data).length !== 4 || data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        const command = await resolveTerminalSignIn(this.ctx.port, {
          agentId,
          key: data.key,
          confirmed: true,
        })
        const { copyTerminalLoginToClipboard } = await import('./live-account-sync')
        await copyTerminalLoginToClipboard(command, AbortSignal.timeout(10_000))
        return null
      }
      case 'agentLogout': {
        if (Object.keys(data).length !== 3 || typeof data.confirmed !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const statuses = await this.ctx.port.request('agents.list', undefined)
        const current = statuses.find((item) => item.id === agentId)
        if (
          !current?.canLogout ||
          current.disabled ||
          current.uninstalled ||
          current.hidden ||
          current.registered === false ||
          current.signIn !== 'signed-in' ||
          (current.sharesSignIn && !data.confirmed)
        ) {
          throw new PreviewError('operation_restricted')
        }
        await this.ctx.port.request('agents.logout', { agentId })
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentToggle': {
        if (Object.keys(data).length !== 3 || typeof data.enabled !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const enabled = data.enabled
        await this.settings.mutate((current) => {
          const others = current.disabledAgents.filter((item) => item !== agentId)
          const disabledAgents: AgentId[] = enabled ? others : [...others, agentId]
          return mergeSettings(current, validateSettingsPatch({ disabledAgents }))
        })
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentStartMode': {
        if (Object.keys(data).length !== 3 || !takesStartMode(agentId)) {
          throw new PreviewError('invalid_request')
        }
        const mode = data.mode
        if (mode !== null && !isStartMode(agentId, mode)) {
          throw new PreviewError('invalid_request')
        }
        await this.settings.mutate((current) =>
          mergeSettings(current, validateSettingsPatch({ startModes: { [agentId]: mode } })),
        )
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentRename': {
        if (Object.keys(data).length !== 3) throw new PreviewError('invalid_request')
        let shown: string
        try {
          shown = agentName(data.name)
        } catch {
          throw new PreviewError('invalid_request')
        }
        await this.settings.mutate((current) => withRenamedAgent(current, agentId, shown), true)
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentSetColor': {
        if (Object.keys(data).length !== 3 || !isAgentColor(data.color)) {
          throw new PreviewError('invalid_request')
        }
        const color = data.color
        await this.settings.mutate((current) => withAgentColor(current, agentId, color), true)
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      case 'agentSetPinnedModels': {
        if (Object.keys(data).length !== 3 || !Array.isArray(data.models)) {
          throw new PreviewError('invalid_request')
        }
        const unique: string[] = []
        for (const item of data.models) {
          if (
            typeof item !== 'string' ||
            item.length === 0 ||
            item.length > 256 ||
            item.trim() !== item ||
            /[\p{Cc}\ud800-\udfff]/u.test(item)
          ) {
            throw new PreviewError('invalid_request')
          }
          if (!unique.includes(item)) unique.push(item)
        }
        if (unique.length > MAX_PINNED_MODELS) {
          throw new PreviewError('conflict')
        }
        try {
          await this.ctx.port.request('agents.setPinnedModels', { agentId, models: unique })
          return await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
            requireOptions: true,
          })
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentAutoCompact': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        if (!takesAutoCompact(agentId)) {
          return { agentId, status: 'unsupported' }
        }
        try {
          const settings = await this.ctx.port.request('agents.autoCompact', { agentId })
          return projectAutoCompact(agentId, settings)
        } catch (error) {
          if (isUnsupportedPortError(error)) return { agentId, status: 'unsupported' }
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentSetAutoCompact': {
        if (
          Object.keys(data).length !== 4 ||
          !Object.hasOwn(data, 'model') ||
          !Object.hasOwn(data, 'value')
        ) {
          throw new PreviewError('invalid_request')
        }
        const spec = compactSpec(harnessOf(agentId))
        if (!spec) throw new PreviewError('unsupported_op')
        const rawModel = data.model
        let model: string | null = null
        if (rawModel !== null) {
          if (
            typeof rawModel !== 'string' ||
            rawModel.length === 0 ||
            rawModel.length > 256 ||
            rawModel.trim() !== rawModel ||
            /[\s\p{Cc}\ud800-\udfff]/u.test(rawModel)
          ) {
            throw new PreviewError('invalid_request')
          }
          if (!spec.perModel) throw new PreviewError('invalid_request')
          model = rawModel
        }
        const rawValue = data.value
        let value: number | null = null
        if (rawValue !== null) {
          if (typeof rawValue !== 'number' || !inCompactRange(spec, rawValue)) {
            throw new PreviewError('invalid_request')
          }
          value = rawValue
        }
        try {
          await this.ctx.port.request('agents.setAutoCompact', {
            agentId,
            change: { model, value },
          })
          const settings = await this.ctx.port.request('agents.autoCompact', { agentId })
          return projectAutoCompact(agentId, settings)
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentInstallOffer': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        try {
          const statuses = await this.ctx.port.request('agents.list', undefined)
          const status = findHarnessTaskStatus(statuses, agentId)
          if (!status) throw new PreviewError('not_found')
          const offer = await this.ctx.port.request('agents.installOffer', { agentId })
          const disabled =
            status.disabled === true || this.settings.snapshot().disabledAgents.includes(agentId)
          return projectInstallOffer(agentId, status, offer, disabled)
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentInstall': {
        if (
          Object.keys(data).length !== 5 ||
          data.confirmed !== true ||
          !isSafeInstallRouteId(data.routeId) ||
          typeof data.fingerprint !== 'string' ||
          !/^[0-9a-f]{16}$/.test(data.fingerprint)
        ) {
          throw new PreviewError('invalid_request')
        }
        const routeId = data.routeId
        const fingerprint = data.fingerprint
        const task: {
          agentId: AgentId
          kind: 'install'
          phase: 'precheck' | 'running' | 'postcheck'
          cancelRequested: boolean
        } = { agentId, kind: 'install', phase: 'precheck', cancelRequested: false }
        this.activeTask = task
        try {
          // Re-read real host status and install offer immediately before executing.
          const statuses = await this.ctx.port.request('agents.list', undefined)
          const status = findHarnessTaskStatus(statuses, agentId)
          if (!status) throw new PreviewError('not_found')
          if (status.task?.state === 'running') throw new PreviewError('session_busy')
          const disabled =
            status.disabled === true || this.settings.snapshot().disabledAgents.includes(agentId)
          const offer = await this.ctx.port.request('agents.installOffer', { agentId })
          const fresh = projectInstallOffer(agentId, status, offer, disabled)
          const route = fresh.routes.find((item) => item.id === routeId)
          if (
            !fresh.eligible ||
            !route ||
            !route.installable ||
            route.fingerprint !== fingerprint
          ) {
            throw new PreviewError('conflict')
          }
          if (task.cancelRequested) {
            const postStatuses = await this.ctx.port.request('agents.list', undefined)
            const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
              statuses: postStatuses,
            })
            return { agentId, outcome: 'cancelled', overview }
          }
          task.phase = 'running'
          await this.ctx.port.request(
            'agents.install',
            routeId === 'copy' ? { agentId } : { agentId, method: routeId },
          )
          task.phase = 'postcheck'
          const postStatuses = await this.ctx.port.request('agents.list', undefined)
          const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
            statuses: postStatuses,
          })
          const postStatus = findHarnessTaskStatus(postStatuses, agentId)
          const updated =
            overview.agents.find((item) => item.id === agentId) ??
            overview.harnesses.find((item) => item.id === agentId)
          const outcome = verifyInstallPostStatus(postStatus, updated, route, task.cancelRequested)
          if (
            outcome === 'succeeded' &&
            isHarnessId(agentId) &&
            (status.registered === false || status.uninstalled)
          ) {
            await this.settings.mutate(
              (current) =>
                mergeSettings(
                  current,
                  validateSettingsPatch({
                    agents: { [agentId]: { enabled: true, hidden: false, uninstalled: false } },
                  }),
                ),
              true,
            )
            return {
              agentId,
              outcome,
              overview: await buildAgentsOverview(this.ctx.port, this.settings.snapshot()),
            }
          }
          return { agentId, outcome, overview }
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        } finally {
          if (this.activeTask === task) this.activeTask = null
        }
      }
      case 'agentUpdatePlan': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        try {
          const statuses = await this.ctx.port.request('agents.list', undefined)
          const status = findHarnessTaskStatus(statuses, agentId)
          if (!status) throw new PreviewError('not_found')
          const disabled =
            status.disabled === true || this.settings.snapshot().disabledAgents.includes(agentId)
          return projectUpdatePlan(agentId, status, disabled)
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentUpdate': {
        if (
          Object.keys(data).length !== 4 ||
          data.confirmed !== true ||
          typeof data.fingerprint !== 'string' ||
          !/^[0-9a-f]{16}$/.test(data.fingerprint)
        ) {
          throw new PreviewError('invalid_request')
        }
        const fingerprint = data.fingerprint
        const task: {
          agentId: AgentId
          kind: 'update'
          phase: 'precheck' | 'running' | 'postcheck'
          cancelRequested: boolean
        } = { agentId, kind: 'update', phase: 'precheck', cancelRequested: false }
        this.activeTask = task
        try {
          // Re-read real host status immediately before updating to reject busy or version drift.
          const statuses = await this.ctx.port.request('agents.list', undefined)
          const status = findHarnessTaskStatus(statuses, agentId)
          if (!status) throw new PreviewError('not_found')
          if (status.task?.state === 'running') throw new PreviewError('session_busy')
          const disabled =
            status.disabled === true || this.settings.snapshot().disabledAgents.includes(agentId)
          const plan = projectUpdatePlan(agentId, status, disabled)
          if (!plan.eligible || plan.fingerprint !== fingerprint) {
            throw new PreviewError('conflict')
          }
          if (task.cancelRequested) {
            const postStatuses = await this.ctx.port.request('agents.list', undefined)
            const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
              statuses: postStatuses,
            })
            return { agentId, outcome: 'cancelled', overview }
          }
          task.phase = 'running'
          await this.ctx.port.request('agents.update', { agentId })
          task.phase = 'postcheck'
          const postStatuses = await this.ctx.port.request('agents.list', undefined)
          const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
            statuses: postStatuses,
          })
          const postStatus = findHarnessTaskStatus(postStatuses, agentId)
          const updated =
            overview.agents.find((item) => item.id === agentId) ??
            overview.harnesses.find((item) => item.id === agentId)
          const outcome = verifyUpdatePostStatus(postStatus, updated, plan, task.cancelRequested)
          return { agentId, outcome, overview }
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        } finally {
          if (this.activeTask === task) this.activeTask = null
        }
      }
      case 'agentCancelTask': {
        const expectedState = data.expectedState
        const expectedKind = data.expectedKind
        if (
          Object.keys(data).length !== 4 ||
          (expectedState !== 'running' && expectedState !== 'failed') ||
          (expectedKind !== 'install' && expectedKind !== 'update')
        ) {
          throw new PreviewError('invalid_request')
        }
        try {
          // Re-verify real host task state and kind before cancelling to avoid hitting a next task.
          const statuses = await this.ctx.port.request('agents.list', undefined)
          const status = findHarnessTaskStatus(statuses, agentId)
          if (!status) throw new PreviewError('not_found')
          const hostTask = status.task
          if (expectedState === 'running') {
            if (hostTask?.state === 'running') {
              if (hostTask.kind !== expectedKind) {
                const overview = await buildAgentsOverview(
                  this.ctx.port,
                  this.settings.snapshot(),
                  { statuses },
                )
                return { agentId, status: 'mismatch', overview }
              }
              if (
                this.activeTask &&
                this.activeTask.agentId === agentId &&
                this.activeTask.kind === expectedKind
              ) {
                this.activeTask.cancelRequested = true
              }
              await this.ctx.port.request('agents.cancelTask', { agentId })
              const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot())
              return { agentId, status: 'cancelled', overview }
            }
            if (hostTask?.state === 'failed') {
              const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
                statuses,
              })
              return { agentId, status: 'already_ended', overview }
            }
            if (
              this.activeTask &&
              this.activeTask.agentId === agentId &&
              this.activeTask.kind === expectedKind &&
              this.activeTask.phase === 'precheck'
            ) {
              this.activeTask.cancelRequested = true
              const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
                statuses,
              })
              return { agentId, status: 'not_started', overview }
            }
            const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
              statuses,
            })
            return { agentId, status: 'already_ended', overview }
          }
          // expectedState === 'failed': only clear a matching failed task, never cancel a running one.
          if (hostTask?.state === 'failed' && hostTask.kind === expectedKind) {
            await this.ctx.port.request('agents.cancelTask', { agentId })
            const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot())
            return { agentId, status: 'cleared', overview }
          }
          if (hostTask === null) {
            const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
              statuses,
            })
            return { agentId, status: 'already_ended', overview }
          }
          const overview = await buildAgentsOverview(this.ctx.port, this.settings.snapshot(), {
            statuses,
          })
          return { agentId, status: 'mismatch', overview }
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentSkipUpdate': {
        if (
          Object.keys(data).length !== 3 ||
          typeof data.fingerprint !== 'string' ||
          !/^[0-9a-f]{16}$/.test(data.fingerprint)
        ) {
          throw new PreviewError('invalid_request')
        }
        try {
          const statuses = await this.ctx.port.request('agents.list', undefined)
          const status = findHarnessTaskStatus(statuses, agentId)
          if (!status) throw new PreviewError('not_found')
          const disabled =
            status.disabled === true || this.settings.snapshot().disabledAgents.includes(agentId)
          const plan = projectUpdatePlan(agentId, status, disabled)
          if (!plan.eligible || plan.fingerprint !== data.fingerprint) {
            throw new PreviewError('conflict')
          }
          await this.ctx.port.request('agents.skipUpdate', { agentId })
          return await buildAgentsOverview(this.ctx.port, this.settings.snapshot())
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentUnskipUpdate': {
        if (Object.keys(data).length !== 2) throw new PreviewError('unexpected_field')
        try {
          await this.ctx.port.request('agents.unskipUpdate', { agentId })
          return await buildAgentsOverview(this.ctx.port, this.settings.snapshot())
        } catch (error) {
          throw mapAgentHostError(error, 'request_failed')
        }
      }
      case 'agentRemove': {
        await this.agentFolders.remove(agentId, data)
        return buildAgentsOverview(this.ctx.port, this.settings.snapshot())
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (!object(data)) throw new PreviewError('invalid_request')
    const { action } = data
    if (isWorkspaceAction(action)) {
      if (action !== 'hostWorkspaces') await this.agentsReady()
      return this.workspaces.handle(data)
    }
    if (isMigrationAction(data)) return this.migration.handle(id, token, data)
    if (isAgentControlAction(action)) {
      await this.agentsReady()
      return this.agentControls.handle(action, data)
    }
    if (isThemeAction(action)) {
      if (action !== 'themeState' && action !== 'themeAssets') await this.agentsReady()
      return this.settings.themes.handle(data)
    }
    const isAgentAction =
      typeof action === 'string' &&
      (action === 'agentPage' ||
        action === 'agentsOverview' ||
        action === 'agentLightModels' ||
        action === 'agentCommands' ||
        action === 'agentShowCommand' ||
        action === 'agentCheck' ||
        action === 'agentReloadEnvironment' ||
        action === 'agentCheckUpdates' ||
        action === 'agentAdd' ||
        action === 'agentAddSources' ||
        action === 'agentApiKey' ||
        action === 'agentPickFolder' ||
        action === 'agentSetSharedConfig' ||
        action === 'agentDetails' ||
        action === 'harnessAutoUpdate' ||
        action === 'harnessReinstall' ||
        action === 'harnessUpdateCli' ||
        action === 'harnessUninstall' ||
        action === 'agentRefreshLimits' ||
        action === 'agentRefreshAccount' ||
        action === 'agentRetry' ||
        action === 'agentAuthenticate' ||
        action === 'agentGoogleLogin' ||
        action === 'agentSetProxy' ||
        action === 'agentCancelSignIn' ||
        action === 'agentCopySignIn' ||
        action === 'agentLogout' ||
        action === 'agentToggle' ||
        action === 'agentStartMode' ||
        action === 'agentRename' ||
        action === 'agentSetColor' ||
        action === 'agentSetPinnedModels' ||
        action === 'agentAutoCompact' ||
        action === 'agentSetAutoCompact' ||
        action === 'agentInstallOffer' ||
        action === 'agentInstall' ||
        action === 'agentUpdatePlan' ||
        action === 'agentUpdate' ||
        action === 'agentCancelTask' ||
        action === 'agentSkipUpdate' ||
        action === 'agentUnskipUpdate' ||
        action === 'agentRemove')
    // Registration installs settings.apply. Reads and local workspace metadata
    // writes can proceed once settings.load() succeeds; host-backed patches and
    // agent actions still wait for registration.
    if (action === 'patch' || isAgentAction) await this.agentsReady()
    if (isAgentAction) return this.handleAgentAction(action, data)
    if (isArtifactSharingAction(action)) {
      if (!this.publishing) throw new PreviewError('operation_restricted')
      return this.publishing.handle(data)
    }
    if (action === 'stopComputer') {
      if (!this.computer || Object.keys(data).length !== 1)
        throw new PreviewError('operation_restricted')
      return this.computer.stop()
    }
    if (action === 'browserConnection') {
      if (!this.browserConnections) throw new PreviewError('operation_restricted')
      return this.browserConnections.handle(data)
    }
    if (isDesktopPreferenceAction(action)) {
      await this.agentsReady()
      return this.desktop.handle(data)
    }
    if (action === 'diagnostics') {
      if (!this.diagnostics) throw new PreviewError('operation_restricted')
      if (data.command === 'submit' && (!this.ctx.cloud() || !this.reportAccess)) {
        throw new PreviewError('operation_restricted')
      }
      return this.diagnostics.handle(data, this.ctx.cloud() ? this.reportAccess : undefined)
    }
    if (action === 'networkProxy' || action === 'browserProxy') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      const current = await this.settings.readTrustedSnapshot()
      return publicProxy(action === 'browserProxy' ? current.browser.proxy : current.proxy)
    }
    if (action === 'setNetworkProxy' || action === 'setBrowserProxy') {
      await this.agentsReady()
      return setNetworkProxy(this.settings, data)
    }
    if (action === 'releaseNotes') {
      if (
        data.fromVersion !== undefined ||
        data.toVersion !== undefined ||
        data.range !== undefined ||
        data.limit !== undefined
      ) {
        return this.desktopUpdates.handleReleaseNotes(data, this.ctx.locale())
      }
      return this.releaseNotes.handle(data, this.ctx.locale())
    }
    if (action === 'desktopUpdate') return this.desktopUpdates.handle(data, this.ctx.locale())
    if (action === 'betaVerification') return this.desktopUpdates.handleBeta(data)
    if (action === 'repositoryStar') {
      await this.agentsReady()
      return this.star.handle(data)
    }
    if (action === 'systemName') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      return { system: await nodeSystemNameForRun() }
    }
    if (action === 'installedItem') {
      await this.agentsReady()
      return this.extensionUpdates.installed.handle(data)
    }
    if (action === 'pluginUpdate') {
      await this.agentsReady()
      return this.pluginUpdates.handle(id, data)
    }
    if (action === 'updateAllExtensions') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      await this.agentsReady()
      return this.extensionUpdates.updateAll()
    }
    if (action === 'extensionStatus' || action === 'checkExtensionUpdates') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      await this.agentsReady()
      return this.extensionUpdates.summary(action === 'checkExtensionUpdates')
    }
    if (action === 'workflowModels') {
      if (Object.keys(data).some((key) => key !== 'action' && key !== 'prepare'))
        throw new PreviewError('unexpected_field')
      await this.agentsReady()
      return workflowModels(this.ctx.port, data.prepare)
    }
    if (action === 'workflowSettings') {
      await this.agentsReady()
      return workflowSettings(this.ctx.port, data)
    }
    if (action === 'gitTools' || action === 'developerPaths') {
      if (Object.keys(data).length !== 1) throw new PreviewError('unexpected_field')
      await this.agentsReady()
      return action === 'gitTools'
        ? projectGitTools(await this.ctx.port.request('git.tools', undefined))
        : developerPaths(await this.settings.readTrustedSnapshot())
    }
    if (action === 'pickDeveloperPath') {
      await this.agentsReady()
      return pickDeveloperPath(this.settings, data)
    }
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
    if (action === 'rememberSplit') {
      if (Object.keys(data).length !== 2 || !Object.hasOwn(data, 'split'))
        throw new PreviewError('invalid_request')
      const rawSplit = data.split
      let clean: SavedSplitLayout | null = null
      if (rawSplit !== null) {
        clean = parseSavedSplit(rawSplit, (session) => this.ctx.listed(session))
        if (!clean) throw new PreviewError('invalid_request')
      }
      await this.settings.rememberSplit(clean)
      return { remembered: true }
    }
    if (action === 'rememberBoardView') {
      if (Object.keys(data).length !== 2 || !Object.hasOwn(data, 'boardView'))
        throw new PreviewError('invalid_request')
      const clean = parseSavedBoardView(data.boardView)
      if (!clean) throw new PreviewError('invalid_request')
      return this.settings.rememberBoardView(clean)
    }
    if (action === 'rememberTerminalDock') {
      if (Object.keys(data).length !== 2 || !Object.hasOwn(data, 'terminalDock'))
        throw new PreviewError('invalid_request')
      const clean = parseSavedTerminalDock(data.terminalDock)
      if (!clean) throw new PreviewError('invalid_request')
      return this.settings.rememberTerminalDock(clean)
    }
    if (action === 'reimport') {
      if (
        Object.keys(data).length !== 3 ||
        data.confirm !== true ||
        typeof data.agentId !== 'string' ||
        !isAgentId(data.agentId)
      )
        throw new PreviewError('invalid_request')
      // A scan may have started, or an instance become a follower of another
      // log source, while the confirmation dialog was visible.
      const status = await this.ctx.port.request('usage.status', undefined)
      if (status.unavailable) throw new PreviewError('request_failed')
      const log = status.logs.find((item) => item.agentId === data.agentId)
      if (!status.fromComputer || status.scanning || !log?.found || log.sharedWith)
        throw new PreviewError('invalid_request')
      await this.ctx.port.request('usage.reimport', { agentId: data.agentId })
      return { reimported: true }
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
      ...(status.scanning && status.scanning.bytes > 0
        ? { progress: { bytes: status.scanning.bytes, done: status.scanning.doneBytes } }
        : {}),
      recorded: status.recordSince !== null,
      logs: status.logs.map(({ agentId, rows, error, found, first, syncedAt, sharedWith }) => ({
        agentId,
        rows,
        failed: !!error,
        found,
        first,
        syncedAt,
        ...(sharedWith ? { sharedWith } : {}),
      })),
    }
  }
}
