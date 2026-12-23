// Unified Marketplace "+ Add" & "Import from your agents" live service (`add.*`).
// Aligns with upstream SmartAddDialog (add-dialogs.tsx + market-add-host.tsx) and
// ImportFromAgentsDialog (import-dialog.tsx + @shared/marketplace-import):
// - Multi-kind GitHub/URL and Local folder/file/.zip discovery across plugins, skills,
//   MCP bundles (.mcpb), MCP servers, themes, workflows, and avatar packs.
// - Direct workflow & avatar-pack installation for staged valid handles; other kinds
//   hand off to their existing native GPUI flows (plugin consent preview, skill preview,
//   local .mcpb bundle installer, manual MCP paste/review, theme installer).
// - Unified "Import from your agents" scan & batch import combining external MCP servers
//   (through LiveMcpInstall.approve on local host) and external agent skills.

import { randomBytes } from 'node:crypto'
import { readFile, stat } from 'node:fs/promises'
import path from 'node:path'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import type { MarketInspectItem, MarketInspectSummary } from '@shared/market-inspect'
import { displayTitle, type MarketSkill, type McpSpec } from '@shared/marketplace'
import { buildAgentImportSummary, homeShort } from '@shared/marketplace-import'
import type { McpDiscovery, McpDiscoveryFileError } from '@shared/mcp-discovery'
import type { PublishableKind } from '@shared/market-publish'
import { PortRequestError } from '@shared/port-rpc'
import {
  applyListEdit,
  type ListEdit,
  type SettingsFile,
  type SettingsPatch,
} from '@shared/settings'
import { parseGithubInput } from '../../../src/agent-host/marketplace/inspect'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import type { LiveMcpInstall } from './live-mcp-install'
import type { RemoteMarketAdmin } from './live-market-servers'
import type { ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'

const ITEM_HANDLE_RE = /^additem_[0-9a-f]{32}$/
const AGENT_MCP_HANDLE_RE = /^agtmcp_[0-9a-f]{32}$/
const AGENT_SKILL_HANDLE_RE = /^agtskill_[0-9a-f]{32}$/
const THEME_REPLACE_TOKEN_RE = /^[0-9A-Fa-f-]{36}$/
const NO_SKILLS_EDIT_RE = /Unknown setting "marketplace\.skillsEdit"/
const MAX_LOCAL_SERVER_JSON_BYTES = 131_072

const MAX_URL_CHARS = 2_048
const MAX_PATH_CHARS = 4_096
const MAX_INSPECT_ITEMS = 128
const MAX_IMPORT_HANDLES = 256
const MAX_DISPLAY_CHARS = 240
const MAX_DESC_CHARS = 1_024
const MAX_PROBLEM_CHARS = 1_024
const MAX_STAGED_HANDLES = 512

const VALID_KINDS = new Set<PublishableKind>([
  'agent-plugin',
  'skill',
  'mcp-server',
  'theme',
  'workflow',
  'avatar-pack',
])

const ACTION_KEYS: Record<string, ReadonlySet<string>> = {
  'add.inspectGithub': new Set(['action', 'url']),
  'add.inspectLocal': new Set(['action', 'path']),
  'add.releaseLocal': new Set(['action']),
  'add.installTheme': new Set(['action', 'handle', 'use']),
  'add.replaceTheme': new Set(['action', 'token']),
  'add.installWorkflow': new Set(['action', 'handle']),
  'add.installAvatarPack': new Set(['action', 'handle']),
  'add.prepareLocalMcp': new Set(['action', 'handle']),
  'add.importAgentsScan': new Set(['action']),
  'add.importAgentsApply': new Set(['action', 'mcpHandles', 'skillHandles']),
}

export function isMarketAddAction(action: unknown): action is string {
  return typeof action === 'string' && action.startsWith('add.')
}

export interface WireAddInspectSummary {
  script: boolean
  tools: number
  views: number
  permissionsCount: number
  format: number | null
  modes: string[]
  options: number
  hasFonts: boolean
  hasCss: boolean
  swatchBg: string | null
  swatchFg: string | null
  steps: number
  waits: number
  fileCount: number | null
  bytes: number | null
}

export interface WireAddInspectItem {
  handle: string | null
  key: string
  kind: PublishableKind
  name: string
  slug: string | null
  version: string | null
  description: string
  subpath: string
  githubUrl: string | null
  localPath: string | null
  localPathShort: string | null
  unpackedFromShort: string | null
  isFile: boolean
  isMcpb: boolean
  installName: string | null
  valid: boolean
  problem: string | null
  summary: WireAddInspectSummary
}

export interface WireAddInspectResponse {
  action: 'add.inspectGithub' | 'add.inspectLocal'
  sourceKind: 'github' | 'local'
  sourceLabel: string
  canonicalUrl: string | null
  ref: string | null
  commit: string | null
  items: WireAddInspectItem[]
}

export interface WireAgentImportMcpItem {
  handle: string | null
  key: string
  rowId: string
  name: string
  sourcesLabel: string
  needsReview: boolean
  transport: 'http' | 'stdio'
  alreadyCount: number
}

export interface WireAgentImportSkillItem {
  handle: string
  key: string
  name: string
  title: string
  installName: string | null
  needsName: boolean
  description: string
  folderShort: string
  agents: string[]
}

export interface WireAgentImportFileError {
  agentId: string
  pathShort: string
  message: string
}

export interface WireAgentImportScanResponse {
  action: 'add.importAgentsScan'
  canEdit: boolean
  mcp: WireAgentImportMcpItem[]
  skills: WireAgentImportSkillItem[]
  fileErrors: WireAgentImportFileError[]
  total: number
  selectableCount: number
}

export interface WireAgentImportApplyResponse {
  action: 'add.importAgentsApply'
  importedMcpCount: number
  importedSkillCount: number
  failedCount: number
  askFolders: string[]
}

interface StagedInspectItem {
  sourceKind: 'github' | 'local'
  kind: PublishableKind
  name: string
  slug: string | null
  githubUrl: string | null
  localPath: string | null
  workflowText: string | null
}

interface StagedAgentMcp {
  rowId: string
  name: string
  spec: McpSpec
}

interface StagedAgentSkill {
  path: string
  folder: string
  name: string
  installName: string | null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

const LONE_SURROGATE_RE =
  /(?:[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF])/g

function hasForbiddenChars(value: string): boolean {
  return (
    // eslint-disable-next-line no-control-regex
    /[\u0000-\u001f\u007f-\u009f]/.test(value) || LONE_SURROGATE_RE.test(value)
  )
}

function sanitizeText(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  const clean = redactLogText(
    value
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u001f\u007f-\u009f]/g, ' ')
      .replace(LONE_SURROGATE_RE, ''),
  )
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length <= maxLen) return clean
  let count = 0
  let i = 0
  while (i < clean.length && count < maxLen) {
    const cp = clean.codePointAt(i)!
    i += cp > 0xffff ? 2 : 1
    count++
  }
  return i >= clean.length ? clean : `${clean.slice(0, i).trimEnd()}…`
}

function safeToken(value: unknown, maxLen = MAX_DISPLAY_CHARS): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen || hasForbiddenChars(trimmed)) return null
  return redactLogText(trimmed)
}

function isRealAgent(value: unknown): value is AgentId {
  return typeof value === 'string' && isAgentId(value) && harnessOf(value) !== 'fake-agent'
}

function formatHarnessLabel(agentId: AgentId): string {
  const harness = harnessOf(agentId)
  const suffix = agentId.includes('~') ? agentId.slice(agentId.indexOf('~') + 1) : ''
  const base =
    harness === 'claude-code'
      ? 'Claude Code'
      : harness === 'codex'
        ? 'Codex'
        : harness === 'opencode'
          ? 'OpenCode'
          : harness === 'pi'
            ? 'Pi'
            : harness === 'gemini'
              ? 'Gemini CLI'
              : harness === 'cursor'
                ? 'Cursor'
                : harness === 'cline'
                  ? 'Cline'
                  : harness === 'deepseek'
                    ? 'DeepSeek'
                    : displayTitle(harness)
  return suffix ? `${base} (${suffix})` : base
}

function stripMatchingQuotes(value: string): string {
  const trimmed = value.trim()
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1).trim()
  }
  return trimmed
}

function parseGithubUrl(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = stripMatchingQuotes(value)
  if (!trimmed || trimmed.length > MAX_URL_CHARS || hasForbiddenChars(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  if (/^https?:\/\//i.test(trimmed)) {
    const parsed = URL.parse(trimmed)
    if (
      !parsed ||
      parsed.protocol !== 'https:' ||
      parsed.hostname.toLowerCase() !== 'github.com' ||
      parsed.username ||
      parsed.password ||
      parsed.search ||
      parsed.hash
    ) {
      throw new PreviewError('invalid_request')
    }
  } else if (trimmed.includes('?') || trimmed.includes('#') || trimmed.includes('@')) {
    // Allow '@' inside release tags (e.g. github.com/owner/repo/releases/tag/pkg@1.0.0) only.
    if (!/^(?:github\.com\/)?[^/\s@]+\/[^/\s@]+\/releases\/tag\/[^?#]+$/i.test(trimmed)) {
      throw new PreviewError('invalid_request')
    }
  }
  const gh = parseGithubInput(trimmed)
  if (!gh) {
    throw new PreviewError('invalid_request')
  }
  if (/^https:\/\/github\.com\//i.test(trimmed)) return trimmed
  if (/^github\.com\//i.test(trimmed)) return `https://${trimmed}`
  return gh.canonicalUrl
}

function formatDiscoveryFileError(
  err: McpDiscoveryFileError,
  locale: string,
): WireAgentImportFileError {
  const zh = locale.startsWith('zh')
  const reasonText = (() => {
    switch (err.reason) {
      case 'permission':
        return zh ? '权限不足，无法读取文件' : 'Permission denied'
      case 'not-file':
        return zh ? '目标路径不是普通文件' : 'Path is not a file'
      case 'too-large':
        return zh ? '配置文件超过大小限制' : 'File exceeds size limit'
      case 'invalid-json':
        return zh ? 'JSON 语法无效' : 'Invalid JSON'
      case 'invalid-toml':
        return zh ? 'TOML 语法无效' : 'Invalid TOML'
      case 'invalid-yaml':
        return zh ? 'YAML 语法无效' : 'Invalid YAML'
      case 'invalid-server':
        return zh ? '包含无效的 MCP 服务器配置' : 'Invalid MCP server entry'
      case 'unreadable':
      default:
        return zh ? '无法读取配置文件' : 'Could not read config file'
    }
  })()
  const lineSuffix =
    typeof err.line === 'number' && Number.isFinite(err.line) && err.line > 0
      ? zh
        ? `（第 ${Math.floor(err.line)} 行）`
        : ` (line ${Math.floor(err.line)})`
      : ''
  const agentId = isRealAgent(err.source?.agentId)
    ? err.source.agentId
    : safeToken(err.source?.app, 80) || 'unknown'
  return {
    agentId,
    pathShort: homeShort(typeof err.source?.path === 'string' ? err.source.path : ''),
    message: sanitizeText(`${reasonText}${lineSuffix}`, MAX_PROBLEM_CHARS),
  }
}

function extractPasteTextFromServerJson(raw: unknown): string | null {
  if (!isRecord(raw)) return null
  if (isRecord(raw.mcpServers)) {
    return JSON.stringify({ mcpServers: raw.mcpServers })
  }
  if (Array.isArray(raw.remotes)) {
    for (const remote of raw.remotes) {
      if (isRecord(remote) && typeof remote.url === 'string') {
        const parsed = URL.parse(remote.url.trim())
        if (
          parsed &&
          (parsed.protocol === 'https:' || parsed.protocol === 'http:') &&
          !parsed.username &&
          !parsed.password
        ) {
          return parsed.href
        }
      }
    }
  }
  if (Array.isArray(raw.packages)) {
    for (const pkg of raw.packages) {
      if (!isRecord(pkg)) continue
      const identifier = typeof pkg.identifier === 'string' ? pkg.identifier.trim() : ''
      const registryType =
        typeof pkg.registryType === 'string'
          ? pkg.registryType.toLowerCase()
          : typeof pkg.registry_type === 'string'
            ? pkg.registry_type.toLowerCase()
            : ''
      if (!identifier || /[\s"'`;&|<>]/.test(identifier)) continue
      if (registryType === 'npm') return `npx -y ${identifier}`
      if (registryType === 'pypi') return `uvx ${identifier}`
    }
  }
  return null
}

async function applyRemoteSkillsEdit(
  admin: RemoteMarketAdmin,
  edit: ListEdit<MarketSkill>,
): Promise<void> {
  try {
    await admin.updateSettings({
      marketplace: { skillsEdit: edit },
    } as SettingsPatch)
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    if (!NO_SKILLS_EDIT_RE.test(message)) throw error
    const current = await admin.getSettings()
    const next = applyListEdit(current.marketplace?.skills ?? [], edit)
    await admin.updateSettings({
      marketplace: { skills: next },
    } as SettingsPatch)
  }
}

function parseLocalPath(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (
    !trimmed ||
    trimmed.length > MAX_PATH_CHARS ||
    hasForbiddenChars(trimmed) ||
    !path.isAbsolute(trimmed)
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function assertExactKeys(data: Record<string, unknown>, action: string): void {
  const allowed = ACTION_KEYS[action]
  if (!allowed) throw new PreviewError('invalid_request')
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function projectSummary(summary: MarketInspectSummary | undefined): WireAddInspectSummary {
  const raw = summary ?? {}
  return {
    script: raw.script === true,
    tools: typeof raw.tools === 'number' && Number.isFinite(raw.tools) ? Math.max(0, raw.tools) : 0,
    views: typeof raw.views === 'number' && Number.isFinite(raw.views) ? Math.max(0, raw.views) : 0,
    permissionsCount: Array.isArray(raw.permissions) ? raw.permissions.length : 0,
    format: raw.format === 1 || raw.format === 2 ? raw.format : null,
    modes: Array.isArray(raw.modes)
      ? raw.modes.filter((m): m is 'light' | 'dark' => m === 'light' || m === 'dark')
      : [],
    options:
      typeof raw.options === 'number' && Number.isFinite(raw.options)
        ? Math.max(0, raw.options)
        : 0,
    hasFonts: raw.hasFonts === true,
    hasCss: raw.hasCss === true,
    swatchBg: safeToken(raw.swatch?.bg, 40),
    swatchFg: safeToken(raw.swatch?.fg, 40),
    steps: typeof raw.steps === 'number' && Number.isFinite(raw.steps) ? Math.max(0, raw.steps) : 0,
    waits: typeof raw.waits === 'number' && Number.isFinite(raw.waits) ? Math.max(0, raw.waits) : 0,
    fileCount:
      typeof raw.fileCount === 'number' && Number.isFinite(raw.fileCount)
        ? Math.max(0, Math.floor(raw.fileCount))
        : null,
    bytes:
      typeof raw.bytes === 'number' && Number.isFinite(raw.bytes)
        ? Math.max(0, Math.floor(raw.bytes))
        : null,
  }
}

function applySkillsPut(current: SettingsFile, items: readonly MarketSkill[]): SettingsFile {
  const normalized = items.map((skill) => ({
    ...skill,
    agents:
      skill.agents === 'all'
        ? ('all' as const)
        : skill.agents.filter((id): id is AgentId => isRealAgent(id)),
  }))
  return mergeSettings(
    current,
    validateSettingsPatch({ marketplace: { skillsEdit: { put: normalized } } }),
  )
}

function classifyError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  if (error instanceof PortRequestError) {
    if (error.code === 'conflict') return new PreviewError('conflict')
    if (error.code === 'not_found') return new PreviewError('not_found')
    if (error.code === 'invalid_params') return new PreviewError('invalid_request')
    if (error.code === 'auth_required') return new PreviewError('auth_required')
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

export class MarketAdd {
  private closing = false
  private writeChain: Promise<void> = Promise.resolve()
  private readonly stagedItems = new Map<string, StagedInspectItem>()
  private readonly stagedAgentMcp = new Map<string, StagedAgentMcp>()
  private readonly stagedAgentSkills = new Map<string, StagedAgentSkill>()
  private readonly stagedThemeReplaceTokens = new Map<string, string>()
  private pendingUnpackedReleasePath: string | null = null

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings,
    private readonly mcpInstaller?: LiveMcpInstall,
    private readonly remoteAdmin?: RemoteMarketAdmin,
  ) {}

  private serializeWrite<T>(work: () => Promise<T>): Promise<T> {
    const run = this.writeChain.then(work, work)
    this.writeChain = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }

  private requireCanEdit(): void {
    if (this.closing || (!this.settings && !this.remoteAdmin)) {
      throw new PreviewError('operation_restricted')
    }
  }

  private nextHandle(prefix: 'additem' | 'agtmcp' | 'agtskill'): string {
    return `${prefix}_${randomBytes(16).toString('hex')}`
  }

  private async releasePendingLocalCopy(): Promise<void> {
    const target = this.pendingUnpackedReleasePath
    this.pendingUnpackedReleasePath = null
    if (!target) return
    await this.ctx.port.request('market.releaseLocal', { path: target }).catch(() => {})
  }

  receive(): void {
    // MarketAdd is request-driven; host state refreshes flow through domain services.
  }

  async close(): Promise<void> {
    this.closing = true
    this.stagedItems.clear()
    this.stagedAgentMcp.clear()
    this.stagedAgentSkills.clear()
    this.stagedThemeReplaceTokens.clear()
    await this.releasePendingLocalCopy()
    await this.writeChain
  }

  private stageInspectItems(
    rawItems: readonly MarketInspectItem[],
    sourceKind: 'github' | 'local',
    canonicalUrl: string | null,
  ): WireAddInspectItem[] {
    this.stagedItems.clear()
    const out: WireAddInspectItem[] = []
    for (const item of rawItems.slice(0, MAX_INSPECT_ITEMS)) {
      if (!item || !VALID_KINDS.has(item.kind)) continue
      const githubUrl =
        sourceKind === 'github'
          ? typeof item.githubUrl === 'string' && parseGithubInput(item.githubUrl)
            ? item.githubUrl
            : canonicalUrl
          : null
      const localPath =
        sourceKind === 'local' &&
        typeof item.localPath === 'string' &&
        path.isAbsolute(item.localPath) &&
        !hasForbiddenChars(item.localPath)
          ? item.localPath
          : null
      const isValid =
        item.valid === true && (sourceKind === 'github' ? githubUrl !== null : localPath !== null)

      let handle: string | null = null
      if (isValid && this.stagedItems.size < MAX_STAGED_HANDLES) {
        handle = this.nextHandle('additem')
        this.stagedItems.set(handle, {
          sourceKind,
          kind: item.kind,
          name: sanitizeText(item.name, MAX_DISPLAY_CHARS) || item.slug || item.kind,
          slug: safeToken(item.slug, MAX_DISPLAY_CHARS),
          githubUrl,
          localPath,
          workflowText:
            item.kind === 'workflow' && typeof item.workflowText === 'string'
              ? item.workflowText
              : null,
        })
      }

      const cleanName = sanitizeText(item.name, MAX_DISPLAY_CHARS) || item.slug || item.kind
      out.push({
        handle,
        key: safeToken(item.key, 512) ?? `${item.kind}:${out.length}`,
        kind: item.kind,
        name: cleanName,
        slug: safeToken(item.slug, MAX_DISPLAY_CHARS),
        version: safeToken(item.version, 120),
        description: sanitizeText(item.description ?? '', MAX_DESC_CHARS),
        subpath: sanitizeText(item.subpath ?? '', 512),
        githubUrl,
        localPath,
        localPathShort: localPath ? homeShort(localPath) : null,
        unpackedFromShort:
          typeof item.unpackedFrom === 'string' && item.unpackedFrom.trim()
            ? homeShort(item.unpackedFrom)
            : null,
        isFile: item.isFile === true,
        isMcpb:
          item.kind === 'mcp-server' &&
          localPath !== null &&
          localPath.toLowerCase().endsWith('.mcpb'),
        installName: safeToken(item.installName, MAX_DISPLAY_CHARS),
        valid: isValid,
        problem: isValid ? null : sanitizeText(item.problem ?? '', MAX_PROBLEM_CHARS) || null,
        summary: projectSummary(item.summary),
      })
    }
    return out
  }

  private async handleInspectGithub(url: string): Promise<WireAddInspectResponse> {
    const inspected = await this.ctx.port.request('market.inspectGithub', { url })
    const canonical =
      typeof inspected?.canonicalUrl === 'string' && parseGithubInput(inspected.canonicalUrl)
        ? inspected.canonicalUrl
        : url
    const owner = sanitizeText(inspected?.owner ?? '', MAX_DISPLAY_CHARS)
    const repo = sanitizeText(inspected?.repo ?? '', MAX_DISPLAY_CHARS)
    const sourceLabel = owner && repo ? `${owner}/${repo}` : canonical
    const items = this.stageInspectItems(
      Array.isArray(inspected?.items) ? inspected.items : [],
      'github',
      canonical,
    )
    return {
      action: 'add.inspectGithub',
      sourceKind: 'github',
      sourceLabel,
      canonicalUrl: canonical,
      ref: safeToken(inspected?.ref, MAX_DISPLAY_CHARS),
      commit: safeToken(inspected?.commit, 64),
      items,
    }
  }

  private async handleInspectLocal(targetPath: string): Promise<WireAddInspectResponse> {
    await this.releasePendingLocalCopy()
    const inspected = await this.ctx.port.request('market.inspectLocal', { path: targetPath })
    const rawItems = Array.isArray(inspected?.items) ? inspected.items : []
    const unpacked = rawItems.find(
      (item) =>
        item.unpackedFrom !== undefined && typeof item.localPath === 'string' && item.localPath,
    )
    this.pendingUnpackedReleasePath = unpacked?.localPath ?? null
    const items = this.stageInspectItems(rawItems, 'local', null)
    return {
      action: 'add.inspectLocal',
      sourceKind: 'local',
      sourceLabel: homeShort(targetPath),
      canonicalUrl: null,
      ref: null,
      commit: null,
      items,
    }
  }

  private async handleInstallTheme(handle: string, use: boolean): Promise<unknown> {
    if (!ITEM_HANDLE_RE.test(handle)) throw new PreviewError('invalid_request')
    const staged = this.stagedItems.get(handle)
    if (!staged || staged.kind !== 'theme') throw new PreviewError('not_found')

    const res =
      staged.sourceKind === 'github'
        ? staged.githubUrl
          ? await this.ctx.port.request('market.installGithubTheme', {
              url: staged.githubUrl,
              use,
            })
          : (() => {
              throw new PreviewError('invalid_request')
            })()
        : staged.localPath
          ? await this.ctx.port.request('market.installLocalTheme', {
              path: staged.localPath,
              use,
            })
          : (() => {
              throw new PreviewError('invalid_request')
            })()

    if (res.status === 'installed') {
      return {
        action: 'add.installTheme',
        status: 'installed',
        id: res.id,
        name: staged.name,
      }
    }
    if (res.status === 'conflict') {
      const name = sanitizeText(res.name, MAX_DISPLAY_CHARS) || staged.name
      const installedName = sanitizeText(res.installedName, MAX_DISPLAY_CHARS) || name
      if (THEME_REPLACE_TOKEN_RE.test(res.token)) {
        if (this.stagedThemeReplaceTokens.size >= 32) {
          const oldest = this.stagedThemeReplaceTokens.keys().next().value
          if (oldest) this.stagedThemeReplaceTokens.delete(oldest)
        }
        this.stagedThemeReplaceTokens.set(res.token, name)
      }
      return {
        action: 'add.installTheme',
        status: 'conflict',
        token: res.token,
        name,
        installedName,
        canReplace: Boolean(this.settings?.themes),
      }
    }
    if (res.status === 'cancelled') {
      return {
        action: 'add.installTheme',
        status: 'cancelled',
        name: staged.name,
      }
    }
    const err = res.error
    return {
      action: 'add.installTheme',
      status: 'failed',
      name: staged.name,
      issue: err.code,
      requiredVersion: err.code === 'newer-kettu' ? err.version : null,
    }
  }

  private async handleReplaceTheme(token: string): Promise<unknown> {
    if (!THEME_REPLACE_TOKEN_RE.test(token)) throw new PreviewError('invalid_request')
    const name = this.stagedThemeReplaceTokens.get(token)
    if (!name) throw new PreviewError('not_found')
    const themes = this.settings?.themes
    if (!themes) throw new PreviewError('operation_restricted')
    this.stagedThemeReplaceTokens.delete(token)

    // Sync generation without passing `icons` so LiveThemes keeps its registered icon names.
    const state = (await themes.handle({ action: 'themeState' })) as {
      manifest?: { generation?: number }
    }
    const generation = state?.manifest?.generation
    if (typeof generation !== 'number' || !Number.isFinite(generation)) {
      throw new PreviewError('request_failed')
    }
    const replaced = (await themes.handle({
      action: 'themeReplace',
      token,
      confirmed: true,
      generation,
    })) as {
      manifest?: unknown
      issue?: string
      requiredVersion?: string
    }
    if (replaced?.manifest) {
      return {
        action: 'add.replaceTheme',
        status: 'installed',
        name,
      }
    }
    return {
      action: 'add.replaceTheme',
      status: 'failed',
      name,
      issue: typeof replaced?.issue === 'string' ? replaced.issue : 'request_failed',
      requiredVersion:
        typeof replaced?.requiredVersion === 'string' ? replaced.requiredVersion : null,
    }
  }

  private async handlePrepareLocalMcp(handle: string): Promise<unknown> {
    if (!ITEM_HANDLE_RE.test(handle)) throw new PreviewError('invalid_request')
    const staged = this.stagedItems.get(handle)
    if (
      !staged ||
      staged.kind !== 'mcp-server' ||
      staged.sourceKind !== 'local' ||
      !staged.localPath
    ) {
      throw new PreviewError('not_found')
    }
    const info = await stat(staged.localPath).catch(() => null)
    const filePath = info?.isDirectory()
      ? path.join(staged.localPath, 'server.json')
      : staged.localPath
    const fileInfo = await stat(filePath).catch(() => null)
    if (!fileInfo || !fileInfo.isFile() || fileInfo.size > MAX_LOCAL_SERVER_JSON_BYTES) {
      return { action: 'add.prepareLocalMcp', name: staged.name, pasteText: null }
    }
    try {
      const raw = JSON.parse(await readFile(filePath, 'utf8')) as unknown
      const pasteText = extractPasteTextFromServerJson(raw)
      return { action: 'add.prepareLocalMcp', name: staged.name, pasteText }
    } catch {
      return { action: 'add.prepareLocalMcp', name: staged.name, pasteText: null }
    }
  }

  private async handleInstallWorkflow(handle: string): Promise<unknown> {
    if (!ITEM_HANDLE_RE.test(handle)) throw new PreviewError('invalid_request')
    const staged = this.stagedItems.get(handle)
    if (!staged || staged.kind !== 'workflow') throw new PreviewError('not_found')

    if (staged.sourceKind === 'github') {
      if (!staged.githubUrl) throw new PreviewError('invalid_request')
      const entry = await this.ctx.port.request('workflows.add', {
        kind: 'url',
        url: staged.githubUrl,
      })
      return {
        action: 'add.installWorkflow',
        id: entry.id,
        name: staged.name,
      }
    }

    if (!staged.localPath || !staged.workflowText) {
      throw new PreviewError('invalid_request')
    }
    const fileName = path.basename(staged.localPath) || `${staged.slug ?? 'workflow'}.yaml`
    const entry = await this.ctx.port.request('workflows.add', {
      kind: 'file',
      name: fileName,
      text: staged.workflowText,
    })
    return {
      action: 'add.installWorkflow',
      id: entry.id,
      name: staged.name,
    }
  }

  private async handleInstallAvatarPack(handle: string): Promise<unknown> {
    if (!ITEM_HANDLE_RE.test(handle)) throw new PreviewError('invalid_request')
    const staged = this.stagedItems.get(handle)
    if (!staged || staged.kind !== 'avatar-pack' || !staged.localPath) {
      throw new PreviewError('not_found')
    }
    const res = await this.ctx.port.request('avatarPacks.installFolder', {
      path: staged.localPath,
    })
    if (!res.ok) {
      const firstProblem = res.problems?.[0]?.message
      return {
        action: 'add.installAvatarPack',
        ok: false,
        name: staged.name,
        problem:
          sanitizeText(firstProblem ?? '', MAX_PROBLEM_CHARS) || 'Could not install avatar pack.',
      }
    }
    return {
      action: 'add.installAvatarPack',
      ok: true,
      packId: res.pack.id,
      name: sanitizeText(res.pack.name, MAX_DISPLAY_CHARS) || staged.name,
    }
  }

  private async readSettingsFile(): Promise<SettingsFile | null> {
    if (!this.settings) return null
    try {
      return await this.settings.readTrustedSnapshot()
    } catch {
      return this.settings.snapshot()
    }
  }

  private async loadAgentLabels(file: SettingsFile | null): Promise<Map<AgentId, string>> {
    const names = new Map<AgentId, string>()
    try {
      const list = await this.ctx.port.request('agents.list', undefined)
      if (Array.isArray(list)) {
        for (const agent of list) {
          if (!agent || !isRealAgent(agent.id)) continue
          names.set(
            agent.id,
            sanitizeText(agent.name, MAX_DISPLAY_CHARS) || formatHarnessLabel(agent.id),
          )
        }
      }
    } catch {
      // Fall back to formatted harness labels.
    }
    if (file) {
      for (const added of file.addedAgents ?? []) {
        if (isRealAgent(added.id) && !names.has(added.id)) {
          names.set(
            added.id,
            sanitizeText(added.name, MAX_DISPLAY_CHARS) || formatHarnessLabel(added.id),
          )
        }
      }
    }
    return names
  }

  private async readKeptSkills(file: SettingsFile | null): Promise<readonly MarketSkill[]> {
    if (file) return file.marketplace.skills
    if (this.remoteAdmin) {
      try {
        const remote = await this.remoteAdmin.getSettings()
        return remote.marketplace?.skills ?? []
      } catch {
        return []
      }
    }
    return []
  }

  private async handleImportAgentsScan(): Promise<WireAgentImportScanResponse> {
    const file = await this.readSettingsFile()
    const keptSkills = await this.readKeptSkills(file)

    const [discoveryRes, skillsRes, agentLabels] = await Promise.all([
      this.ctx.port.request('market.discoverMcp', undefined).catch(() => null),
      this.ctx.port.request('market.skills', { cached: true }).catch(() => null),
      this.loadAgentLabels(file),
    ])

    const discovery: McpDiscovery | null = discoveryRes ?? null
    const locale = this.ctx.locale()
    const projectLabel = locale.startsWith('zh') ? '项目配置' : 'Project'
    const summary = buildAgentImportSummary(
      discovery,
      skillsRes?.own,
      keptSkills,
      (id) => agentLabels.get(id) ?? formatHarnessLabel(id),
      projectLabel,
      locale,
    )

    this.stagedAgentMcp.clear()
    this.stagedAgentSkills.clear()

    const mcp: WireAgentImportMcpItem[] = []
    for (const item of summary.mcp.slice(0, MAX_IMPORT_HANDLES)) {
      let handle: string | null = null
      if (!item.needsReview) {
        handle = this.nextHandle('agtmcp')
        this.stagedAgentMcp.set(handle, {
          rowId: item.row.id,
          name: item.row.name,
          spec: item.row.spec,
        })
      }
      mcp.push({
        handle,
        key: item.key,
        rowId: item.row.id,
        name: sanitizeText(item.row.name, MAX_DISPLAY_CHARS) || item.row.id,
        sourcesLabel: sanitizeText(item.sourcesLabel, MAX_DISPLAY_CHARS),
        needsReview: item.needsReview,
        transport: item.row.spec.type === 'http' ? 'http' : 'stdio',
        alreadyCount: item.row.existing.length,
      })
    }

    const skills: WireAgentImportSkillItem[] = []
    for (const item of summary.skills.slice(0, MAX_IMPORT_HANDLES)) {
      const realAgents = item.agents.filter((id) => isRealAgent(id))
      if (realAgents.length === 0) continue
      const handle = this.nextHandle('agtskill')
      this.stagedAgentSkills.set(handle, {
        path: item.path,
        folder: item.folder,
        name: item.name,
        installName: item.installName,
      })
      skills.push({
        handle,
        key: item.key,
        name: item.name,
        title: sanitizeText(displayTitle(item.name), MAX_DISPLAY_CHARS) || item.name,
        installName: item.installName,
        needsName: item.installName === null,
        description: sanitizeText(item.description, MAX_DESC_CHARS),
        folderShort: item.folderShort,
        agents: realAgents,
      })
    }

    const fileErrors: WireAgentImportFileError[] = (discovery?.errors ?? [])
      .slice(0, 64)
      .map((err) => formatDiscoveryFileError(err, locale))

    const selectableCount = mcp.filter((m) => !m.needsReview).length + skills.length
    return {
      action: 'add.importAgentsScan',
      canEdit: Boolean(this.settings || this.remoteAdmin),
      mcp,
      skills,
      fileErrors,
      total: mcp.length + skills.length,
      selectableCount,
    }
  }

  private async handleImportAgentsApply(
    mcpHandles: readonly string[],
    skillHandles: readonly string[],
  ): Promise<WireAgentImportApplyResponse> {
    this.requireCanEdit()
    let importedMcpCount = 0
    let importedSkillCount = 0
    let failedCount = 0
    const askFolders: string[] = []

    const selectedMcp: StagedAgentMcp[] = []
    for (const h of mcpHandles) {
      const staged = this.stagedAgentMcp.get(h)
      if (!staged) throw new PreviewError('conflict')
      selectedMcp.push(staged)
    }
    const selectedSkills: StagedAgentSkill[] = []
    for (const h of skillHandles) {
      const staged = this.stagedAgentSkills.get(h)
      if (!staged) throw new PreviewError('conflict')
      selectedSkills.push(staged)
    }

    if (selectedMcp.length > 0) {
      if (this.mcpInstaller) {
        for (const item of selectedMcp) {
          try {
            const ids = await this.mcpInstaller.approve(
              { name: item.name, spec: item.spec, agents: 'all' },
              () =>
                this.ctx.port.request('market.importMcp', {
                  choices: [
                    {
                      id: item.rowId,
                      name: item.name,
                      agents: 'all',
                      another: false,
                    },
                  ],
                }),
            )
            if (Array.isArray(ids) && ids.length > 0) {
              importedMcpCount += ids.length
            } else {
              failedCount++
            }
          } catch {
            failedCount++
          }
        }
      } else {
        try {
          const ids = await this.ctx.port.request('market.importMcp', {
            choices: selectedMcp.map((item) => ({
              id: item.rowId,
              name: item.name,
              agents: 'all' as const,
              another: false,
            })),
          })
          importedMcpCount += Array.isArray(ids) ? ids.length : selectedMcp.length
        } catch {
          failedCount += selectedMcp.length
        }
      }
    }

    for (const skill of selectedSkills) {
      if (skill.installName === null) {
        askFolders.push(skill.folder)
        continue
      }
      try {
        const res = await this.ctx.port.request('market.importExternalSkill', {
          path: skill.path,
          agents: 'all',
          conflict: 'check',
        })
        if (res.status === 'imported') {
          const entry: MarketSkill = { ...res.skill, agents: 'all', on: true }
          if (this.settings) {
            await this.settings.mutate((current) => applySkillsPut(current, [entry]))
          } else if (this.remoteAdmin) {
            await applyRemoteSkillsEdit(this.remoteAdmin, { put: [entry] })
          }
          importedSkillCount++
        } else {
          askFolders.push(skill.folder)
        }
      } catch {
        failedCount++
      }
    }

    for (const h of mcpHandles) this.stagedAgentMcp.delete(h)
    for (const h of skillHandles) this.stagedAgentSkills.delete(h)

    return {
      action: 'add.importAgentsApply',
      importedMcpCount,
      importedSkillCount,
      failedCount,
      askFolders,
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || typeof data.action !== 'string' || !data.action.startsWith('add.')) {
      throw new PreviewError('invalid_request')
    }
    const { action } = data
    assertExactKeys(data, action)

    try {
      switch (action) {
        case 'add.inspectGithub': {
          const url = parseGithubUrl(data.url)
          return await this.handleInspectGithub(url)
        }
        case 'add.inspectLocal': {
          const targetPath = parseLocalPath(data.path)
          return await this.handleInspectLocal(targetPath)
        }
        case 'add.releaseLocal': {
          await this.releasePendingLocalCopy()
          return { action: 'add.releaseLocal', released: true }
        }
        case 'add.installTheme': {
          if (
            typeof data.handle !== 'string' ||
            (data.use !== undefined && typeof data.use !== 'boolean')
          ) {
            throw new PreviewError('invalid_request')
          }
          const handle = data.handle
          const use = data.use !== false
          return await this.serializeWrite(() => this.handleInstallTheme(handle, use))
        }
        case 'add.replaceTheme': {
          if (typeof data.token !== 'string') throw new PreviewError('invalid_request')
          const token = data.token
          return await this.serializeWrite(() => this.handleReplaceTheme(token))
        }
        case 'add.prepareLocalMcp': {
          if (typeof data.handle !== 'string') throw new PreviewError('invalid_request')
          return await this.handlePrepareLocalMcp(data.handle)
        }
        case 'add.installWorkflow': {
          if (typeof data.handle !== 'string') throw new PreviewError('invalid_request')
          const handle = data.handle
          return await this.serializeWrite(() => this.handleInstallWorkflow(handle))
        }
        case 'add.installAvatarPack': {
          if (typeof data.handle !== 'string') throw new PreviewError('invalid_request')
          const handle = data.handle
          return await this.serializeWrite(() => this.handleInstallAvatarPack(handle))
        }
        case 'add.importAgentsScan': {
          return await this.handleImportAgentsScan()
        }
        case 'add.importAgentsApply': {
          const mcpRaw = data.mcpHandles ?? []
          const skillRaw = data.skillHandles ?? []
          if (
            !Array.isArray(mcpRaw) ||
            !Array.isArray(skillRaw) ||
            mcpRaw.length + skillRaw.length === 0 ||
            mcpRaw.length > MAX_IMPORT_HANDLES ||
            skillRaw.length > MAX_IMPORT_HANDLES
          ) {
            throw new PreviewError('invalid_request')
          }
          const mcpHandles: string[] = []
          for (const h of mcpRaw) {
            if (typeof h !== 'string' || !AGENT_MCP_HANDLE_RE.test(h)) {
              throw new PreviewError('invalid_request')
            }
            if (!mcpHandles.includes(h)) mcpHandles.push(h)
          }
          const skillHandles: string[] = []
          for (const h of skillRaw) {
            if (typeof h !== 'string' || !AGENT_SKILL_HANDLE_RE.test(h)) {
              throw new PreviewError('invalid_request')
            }
            if (!skillHandles.includes(h)) skillHandles.push(h)
          }
          return await this.serializeWrite(() =>
            this.handleImportAgentsApply(mcpHandles, skillHandles),
          )
        }
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw classifyError(error)
    }
  }
}
