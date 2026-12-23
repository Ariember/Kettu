// Internal AgentHost <-> live-service boundary for authorized local MCP installs,
// catalog/community server installs, and mutations. Single-entry host:mcp-install callbacks
// matching an active one-shot approval are permitted; unauthorized, replayed, or mismatched
// calls are refused exact-once. Validation matches upstream `settings-schema.ts` for all
// HTTP(S) and stdio MCP specs (including oauth, node runtime, literal headers/env, and shell
// shims such as `cmd /c` / `sh -c`) while redacting sensitive tokens in preview targets.
// Secrets persist through LiveCredentials' serialized encrypted MarketKeys queue with rollback
// on settings failure and explicit prune reporting on server removal.
import { isDeepStrictEqual } from 'node:util'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import type { HostToMain } from '@shared/host-control'
import { createRedactor } from '@shared/log/redact'
import { writeLog } from '@shared/log/process-log'
import {
  MARKET_NAME,
  specInputs,
  type MarketKeyState,
  type MarketKeysPatch,
  type MarketServer,
  type McpSpec,
} from '@shared/marketplace'
import type { McpInstallEntry } from '@shared/mcp-discovery'
import { redactMcpPreviewUrl, redactMcpPreviewUrlsInText } from '@shared/mcp-terminal'
import { pluginItem } from '@shared/plugins'
import type { SettingsFile } from '@shared/settings'
import type { AgentHost } from '../../../src/agent-host/host'
import {
  mergeSettings,
  SettingsError,
  validateSettingsPatch,
} from '../../../src/host-services/settings-schema'
import { PreviewError } from './protocol'

export type McpInstallCallHost = Pick<AgentHost, 'mcpInstallResult'>
export type McpManageOperation = 'enable' | 'disable' | 'remove'

export interface McpInstallApproval {
  name: string
  spec: McpSpec
  agents?: 'all' | AgentId[]
}

export interface McpInstallSettings {
  snapshot(): SettingsFile
  mutate(transform: (current: SettingsFile) => SettingsFile): Promise<void>
}

export interface McpInstallCredentials {
  installMarketKeys(
    entries: readonly McpInstallEntry[],
    publish: () => Promise<void> | void,
  ): Promise<void>
  pruneMarketKeys(): Promise<void>
  setMarketKeys?(patch: MarketKeysPatch): Promise<MarketKeyState>
}

type McpInstallErrorCode =
  | 'mcp_install_unauthorized'
  | 'mcp_install_unavailable'
  | 'mcp_install_conflict'
  | 'mcp_install_invalid'
  | 'mcp_install_failed'

type McpInstallLogCode = McpInstallErrorCode | 'mcp_install_reply_failed'

interface ActiveApproval {
  readonly expected: McpInstallApproval
  consumed: boolean
  cancelled: boolean
  installedId: string | null
  error: PreviewError | null
  inFlight: Promise<void> | null
}

const LOG_SOURCE = 'mcp-install'
const SYNTHETIC_MANUAL_ID = 'manual:00000000-0000-0000-0000-000000000000'
const MANUAL_MCP_ID = /^manual:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/
const ALLOWED_ENTRY_KEYS = new Set(['server', 'secrets', 'project'])
const ALLOWED_APPROVAL_KEYS = new Set(['name', 'spec', 'agents'])
const HEADER_NAME_RE = /^[!#$%&'*+.^_`|~0-9A-Za-z-]{1,128}$/
const ENV_NAME_RE = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/
const MAX_TARGET_CHARS = 1024
const MAX_URL_CHARS = 2048
const MAX_SPEC_TEXT = 4096
const MAX_STDIO_ARGS = 200
const MAX_SPEC_VALUES = 64

const redactSecrets = createRedactor()

function logCode(level: 'warn' | 'error', code: McpInstallLogCode): void {
  writeLog(level, LOG_SOURCE, code)
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function validateHttpUrlForPreview(raw: unknown): string | null {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > MAX_URL_CHARS) return null
  if (/[\0\r\n\s]/.test(raw)) return null
  const parsed = URL.parse(raw)
  if (!parsed) return null
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return null
  if (!parsed.hostname) return null
  const redacted = redactMcpPreviewUrl(parsed.href)
  return redacted.length > MAX_TARGET_CHARS
    ? `${redacted.slice(0, MAX_TARGET_CHARS - 1)}…`
    : redacted
}

function checkSpecValues(raw: unknown, kind: 'header' | 'env'): boolean {
  if (!Array.isArray(raw) || raw.length > MAX_SPEC_VALUES) return false
  const nameRe = kind === 'header' ? HEADER_NAME_RE : ENV_NAME_RE
  const seen = new Set<string>()
  for (const entry of raw) {
    if (!isPlainObject(entry) || typeof entry.name !== 'string' || !nameRe.test(entry.name)) {
      return false
    }
    const dedupeKey = kind === 'header' ? entry.name.toLowerCase() : entry.name
    if (seen.has(dedupeKey)) return false
    seen.add(dedupeKey)
    if (Object.hasOwn(entry, 'input') && entry.input === true) {
      if (typeof entry.secret !== 'boolean' || typeof entry.required !== 'boolean') return false
      if (
        entry.prefix !== undefined &&
        (typeof entry.prefix !== 'string' ||
          entry.prefix.length > 64 ||
          /[\0\r\n]/.test(entry.prefix))
      ) {
        return false
      }
      continue
    }
    if (typeof entry.value !== 'string' || entry.value.length > MAX_SPEC_TEXT) return false
    if (entry.value.includes('\0')) return false
    if (kind === 'header' && /[\r\n]/.test(entry.value)) return false
  }
  return true
}

/**
 * Formats a redacted preview target for any valid upstream `McpSpec` (HTTP(S) or stdio).
 * Aligns structural validation with `src/host-services/settings-schema.ts` without imposing
 * extra command, env-name, literal-value, or shell-wrapper rejections beyond upstream.
 */
export function formatMcpTarget(spec: McpSpec): string | null {
  if (!isPlainObject(spec)) return null
  if (spec.type === 'http') {
    if (spec.transport !== 'streamable-http' && spec.transport !== 'sse') return null
    if (!checkSpecValues(spec.headers, 'header')) return null
    if (spec.oauth !== undefined) {
      if (
        !isPlainObject(spec.oauth) ||
        (spec.oauth.flow !== 'browser' && spec.oauth.flow !== 'device')
      ) {
        return null
      }
    }
    return validateHttpUrlForPreview(spec.url)
  }
  if (spec.type === 'stdio') {
    const { command, args, env, runtime } = spec
    if (
      typeof command !== 'string' ||
      command.trim().length === 0 ||
      command.length > MAX_SPEC_TEXT ||
      /[\0\r\n]/.test(command)
    ) {
      return null
    }
    if (!Array.isArray(args) || args.length > MAX_STDIO_ARGS) return null
    if (
      !args.every(
        (arg): arg is string =>
          typeof arg === 'string' && arg.length <= MAX_SPEC_TEXT && !arg.includes('\0'),
      )
    ) {
      return null
    }
    if (!checkSpecValues(env, 'env')) return null
    if (runtime !== undefined && runtime !== 'node') return null

    const safeParts = [command, ...args].map((part) =>
      redactSecrets(redactMcpPreviewUrlsInText(part)),
    )
    const rendered = JSON.stringify(safeParts)
    return rendered.length > MAX_TARGET_CHARS
      ? `${rendered.slice(0, MAX_TARGET_CHARS - 1)}…`
      : rendered
  }
  return null
}

function isValidAgents(agents: unknown): agents is 'all' | AgentId[] {
  if (agents === 'all') return true
  if (!Array.isArray(agents)) return false
  return agents.every(
    (id) => typeof id === 'string' && isAgentId(id) && harnessOf(id) !== 'fake-agent',
  )
}

export function isSupportedManualServer(value: unknown): value is MarketServer {
  if (!isPlainObject(value)) return false
  if (value.source !== 'manual') return false
  if (typeof value.id !== 'string' || !MANUAL_MCP_ID.test(value.id)) return false
  if (typeof value.name !== 'string' || !MARKET_NAME.test(value.name) || value.name === 'kettu') {
    return false
  }
  if (pluginItem(value.id) !== null) return false
  if (!isValidAgents(value.agents)) return false
  if (typeof value.on !== 'boolean') return false
  if (formatMcpTarget(value.spec as McpSpec) === null) return false
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [value] } },
    })
    return Boolean(patch.marketplace?.mcpEdit?.put?.[0])
  } catch {
    return false
  }
}

function mapPreviewErrorToInstallCode(error: unknown): McpInstallErrorCode {
  if (error instanceof PreviewError) {
    switch (error.code) {
      case 'conflict':
        return 'mcp_install_conflict'
      case 'operation_restricted':
        return 'mcp_install_unavailable'
      case 'invalid_request':
      case 'unexpected_field':
        return 'mcp_install_invalid'
      default:
        return 'mcp_install_failed'
    }
  }
  return 'mcp_install_failed'
}

function validateExpectedApproval(raw: unknown): McpInstallApproval {
  if (!isPlainObject(raw)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (!ALLOWED_APPROVAL_KEYS.has(key)) throw new PreviewError('invalid_request')
  }
  if (!Object.hasOwn(raw, 'name') || !Object.hasOwn(raw, 'spec')) {
    throw new PreviewError('invalid_request')
  }
  const { name, spec } = raw
  const agents = raw.agents === undefined ? 'all' : raw.agents
  if (typeof name !== 'string' || !MARKET_NAME.test(name) || name === 'kettu') {
    throw new PreviewError('invalid_request')
  }
  if (!isValidAgents(agents)) {
    throw new PreviewError('invalid_request')
  }
  let clonedSpec: unknown
  try {
    clonedSpec = structuredClone(spec)
  } catch {
    throw new PreviewError('invalid_request')
  }
  const synthetic: unknown = {
    id: SYNTHETIC_MANUAL_ID,
    name,
    title: name,
    source: 'manual',
    version: null,
    spec: clonedSpec,
    agents,
    on: true,
  }
  if (!isSupportedManualServer(synthetic)) {
    throw new PreviewError('invalid_request')
  }
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [synthetic] } },
    })
    const validated = patch.marketplace?.mcpEdit?.put?.[0]
    if (
      !validated ||
      !isSupportedManualServer(validated) ||
      !isDeepStrictEqual(validated.spec, synthetic.spec)
    ) {
      throw new PreviewError('invalid_request')
    }
    return { name, spec: validated.spec, agents: validated.agents }
  } catch (error) {
    throw error instanceof PreviewError ? error : new PreviewError('invalid_request')
  }
}

function validateExpectedManualServer(raw: unknown): MarketServer {
  let cloned: unknown
  try {
    cloned = structuredClone(raw)
  } catch {
    throw new PreviewError('invalid_request')
  }
  if (!isSupportedManualServer(cloned)) {
    throw new PreviewError('invalid_request')
  }
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [cloned] } },
    })
    const validated = patch.marketplace?.mcpEdit?.put?.[0]
    if (!validated || !isSupportedManualServer(validated)) {
      throw new PreviewError('invalid_request')
    }
  } catch (error) {
    throw error instanceof PreviewError ? error : new PreviewError('invalid_request')
  }
  return cloned
}

function validateCatalogOrManagedServer(raw: unknown): MarketServer {
  let cloned: unknown
  try {
    cloned = structuredClone(raw)
  } catch {
    throw new PreviewError('invalid_request')
  }
  if (!isPlainObject(cloned)) throw new PreviewError('invalid_request')
  if (cloned.source !== 'registry' && cloned.source !== 'kettu' && cloned.source !== 'manual') {
    throw new PreviewError('operation_restricted')
  }
  if (typeof cloned.id !== 'string' || pluginItem(cloned.id) !== null) {
    throw new PreviewError('operation_restricted')
  }
  if (!isValidAgents(cloned.agents)) {
    throw new PreviewError('invalid_request')
  }
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [cloned] } },
    })
    const validated = patch.marketplace?.mcpEdit?.put?.[0]
    if (!validated) throw new PreviewError('invalid_request')
    return validated
  } catch (error) {
    throw error instanceof PreviewError ? error : new PreviewError('invalid_request')
  }
}

function extractAuthorizedInstallEntry(
  rawEntries: unknown,
  expected: McpInstallApproval,
): McpInstallEntry | null {
  if (!Array.isArray(rawEntries) || rawEntries.length !== 1) return null
  const entry: unknown = rawEntries[0]
  if (!isPlainObject(entry)) return null
  for (const key of Object.keys(entry)) {
    if (!ALLOWED_ENTRY_KEYS.has(key)) return null
  }
  // Reject project-scoped imports.
  if (entry.project !== undefined) return null

  if (!isPlainObject(entry.secrets)) return null
  const secrets: Record<string, string> = {}
  for (const [key, value] of Object.entries(entry.secrets)) {
    if (typeof value !== 'string') return null
    secrets[key] = value
  }

  const rawServer: unknown = entry.server
  if (!isSupportedManualServer(rawServer)) return null
  if (rawServer.name !== expected.name) return null
  if (rawServer.on !== true) return null
  const expectedAgents = expected.agents ?? 'all'
  if (!isDeepStrictEqual(rawServer.agents, expectedAgents)) return null
  if (Object.hasOwn(rawServer, 'importedWith') && rawServer.importedWith !== undefined) return null
  if (Array.isArray(rawServer.importedFrom)) {
    for (const origin of rawServer.importedFrom) {
      if (!isPlainObject(origin) || origin.project !== undefined) return null
    }
  }
  const expectedTarget = formatMcpTarget(expected.spec)
  const serverTarget = formatMcpTarget(rawServer.spec)
  if (expectedTarget === null || serverTarget === null || serverTarget !== expectedTarget) {
    return null
  }
  if (!isDeepStrictEqual(rawServer.spec, expected.spec)) return null

  // Strip external config paths (importedFrom) so local paths and reverse-write metadata
  // never enter settings; AgentHost detects duplicates by spec fingerprint alone.
  const candidate: MarketServer = {
    id: rawServer.id,
    name: rawServer.name,
    title: rawServer.title,
    source: 'manual',
    version: null,
    spec: structuredClone(expected.spec),
    agents: structuredClone(expectedAgents),
    on: true,
  }
  if (!isSupportedManualServer(candidate)) return null
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [candidate] } },
    })
    const server = patch.marketplace?.mcpEdit?.put?.[0]
    if (
      !server ||
      !isSupportedManualServer(server) ||
      !isDeepStrictEqual(server.spec, expected.spec)
    ) {
      return null
    }
    return { server, secrets }
  } catch {
    return null
  }
}

function ensureNewManualServer(current: SettingsFile, server: MarketServer): void {
  if (!isSupportedManualServer(server)) {
    throw new PreviewError('conflict')
  }
  if (current.marketplace.mcp.some((item) => item.id === server.id || item.name === server.name)) {
    throw new PreviewError('conflict')
  }
}

function ensureInstallableServer(
  current: SettingsFile,
  server: MarketServer,
  replace: boolean,
): void {
  for (const existing of current.marketplace.mcp) {
    if (existing.id === server.id) {
      if (!replace) throw new PreviewError('conflict')
      if (existing.source === 'plugin') throw new PreviewError('operation_restricted')
      continue
    }
    if (existing.name === server.name) {
      throw new PreviewError('conflict')
    }
  }
}

function mergeMcpPatch(
  current: SettingsFile,
  patch: ReturnType<typeof validateSettingsPatch>,
): SettingsFile {
  try {
    return mergeSettings(current, patch)
  } catch (error) {
    if (error instanceof SettingsError) throw new PreviewError('conflict')
    throw error instanceof PreviewError ? error : new PreviewError('request_failed')
  }
}

export class LiveMcpInstall {
  private closed = false
  private closedPromise?: Promise<void>
  private opQueue: Promise<void> = Promise.resolve()
  private activeApproval: ActiveApproval | null = null
  private readonly inFlight = new Set<Promise<void>>()

  constructor(
    private readonly settings: McpInstallSettings,
    private readonly credentials: McpInstallCredentials,
  ) {}

  /** Internal read-only trusted snapshot of all configured marketplace MCP servers. */
  servers(): readonly MarketServer[] {
    return structuredClone(this.settings.snapshot().marketplace.mcp)
  }

  /**
   * Installs or updates a verified registry, Kettu community, or manual MCP server atomically
   * with its initial secret/input values via LiveCredentials (rolling back keys on failure).
   */
  async installServer(
    server: MarketServer,
    secrets: Record<string, string> = {},
    options?: { replace?: boolean },
  ): Promise<MarketServer> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const validated = validateCatalogOrManagedServer(server)
    if (!isPlainObject(secrets)) throw new PreviewError('invalid_request')
    const allowedInputs = new Set(specInputs(validated.spec).map((input) => input.name))
    const cleanSecrets: Record<string, string> = {}
    for (const [key, value] of Object.entries(secrets)) {
      if (!allowedInputs.has(key) || typeof value !== 'string') {
        throw new PreviewError('invalid_request')
      }
      if (value !== '') cleanSecrets[key] = value
    }
    const replace = options?.replace === true

    return this.enqueueOp(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      const work = this.commitDirectInstall(validated, cleanSecrets, replace)
      const tracked = work.then(
        () => undefined,
        () => undefined,
      )
      this.inFlight.add(tracked)
      try {
        return await work
      } finally {
        this.inFlight.delete(tracked)
      }
    })
  }

  /**
   * Mutates an existing installed MCP server in place with full schema validation.
   * Plugin-owned servers cannot have their spec, title, name, or version altered here.
   */
  async updateServer(
    serverId: string,
    updater: (current: MarketServer) => MarketServer,
  ): Promise<MarketServer> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (typeof serverId !== 'string' || serverId.length === 0 || typeof updater !== 'function') {
      throw new PreviewError('invalid_request')
    }
    return this.enqueueOp(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      let saved: MarketServer | null = null
      const work = this.settings.mutate((current) => {
        const existing = current.marketplace.mcp.find((item) => item.id === serverId)
        if (!existing) throw new PreviewError('not_found')
        const candidate = updater(structuredClone(existing))
        if (!isPlainObject(candidate)) throw new PreviewError('invalid_request')
        if (candidate.id !== existing.id || candidate.source !== existing.source) {
          throw new PreviewError('invalid_request')
        }
        if (existing.source === 'plugin') {
          if (
            candidate.name !== existing.name ||
            candidate.title !== existing.title ||
            candidate.version !== existing.version ||
            !isDeepStrictEqual(candidate.spec, existing.spec)
          ) {
            throw new PreviewError('operation_restricted')
          }
        }
        if (!isValidAgents(candidate.agents)) {
          throw new PreviewError('invalid_request')
        }
        let patch: ReturnType<typeof validateSettingsPatch>
        try {
          patch = validateSettingsPatch({
            marketplace: { mcpEdit: { put: [candidate] } },
          })
        } catch {
          throw new PreviewError('invalid_request')
        }
        const validated = patch.marketplace?.mcpEdit?.put?.[0]
        if (!validated) throw new PreviewError('invalid_request')
        saved = structuredClone(validated)
        return mergeMcpPatch(current, patch)
      })
      const tracked = work.then(
        () => undefined,
        () => undefined,
      )
      this.inFlight.add(tracked)
      try {
        await work
      } finally {
        this.inFlight.delete(tracked)
      }
      if (!saved) throw new PreviewError('request_failed')
      return saved
    })
  }

  /**
   * Removes an installed non-plugin MCP server and prunes its stored keys/OAuth credentials.
   */
  async removeServer(serverId: string): Promise<MarketServer> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (typeof serverId !== 'string' || serverId.length === 0) {
      throw new PreviewError('invalid_request')
    }
    return this.enqueueOp(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      let removed: MarketServer | null = null
      const work = (async () => {
        await this.settings.mutate((current) => {
          const existing = current.marketplace.mcp.find((item) => item.id === serverId)
          if (!existing) throw new PreviewError('not_found')
          if (existing.source === 'plugin' || pluginItem(existing.id) !== null) {
            throw new PreviewError('operation_restricted')
          }
          removed = structuredClone(existing)
          const patch = validateSettingsPatch({
            marketplace: { mcpEdit: { remove: [existing.id] } },
          })
          return mergeMcpPatch(current, patch)
        })
        await this.credentials.pruneMarketKeys()
      })()
      const tracked = work.then(
        () => undefined,
        () => undefined,
      )
      this.inFlight.add(tracked)
      try {
        await work
      } finally {
        this.inFlight.delete(tracked)
      }
      if (!removed) throw new PreviewError('request_failed')
      return removed
    })
  }

  /**
   * Stores or clears declared input/secret values for an installed MCP server via LiveCredentials.
   * Never logs values or accepts undeclared input names.
   */
  async setKeys(
    serverId: string,
    values: Record<string, string | null>,
  ): Promise<MarketKeyState | null> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (typeof serverId !== 'string' || serverId.length === 0 || !isPlainObject(values)) {
      throw new PreviewError('invalid_request')
    }
    const entries = Object.entries(values)
    if (entries.length === 0) throw new PreviewError('invalid_request')

    return this.enqueueOp(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      const server = this.settings.snapshot().marketplace.mcp.find((item) => item.id === serverId)
      if (!server) throw new PreviewError('not_found')
      const declared = new Set(specInputs(server.spec).map((input) => input.name))
      const patchValues: Record<string, string | null> = {}
      for (const [key, value] of entries) {
        if (!declared.has(key)) throw new PreviewError('invalid_request')
        if (value !== null && typeof value !== 'string') throw new PreviewError('invalid_request')
        patchValues[key] = value
      }

      if (typeof this.credentials.setMarketKeys === 'function') {
        const work = this.credentials.setMarketKeys({ serverId, values: patchValues })
        const tracked = work.then(
          () => undefined,
          () => undefined,
        )
        this.inFlight.add(tracked)
        try {
          return await work
        } finally {
          this.inFlight.delete(tracked)
        }
      }

      // Fallback when LiveCredentials.setMarketKeys is not wired yet: only safe when every
      // declared input is supplied as a non-null string (installMarketKeys replaces all keys
      // for the server rather than merging/clearing individual entries).
      const hasNull = Object.values(patchValues).some((v) => v === null)
      const coversAllDeclared = [...declared].every((name) => Object.hasOwn(patchValues, name))
      if (hasNull || !coversAllDeclared) {
        throw new PreviewError('operation_restricted')
      }
      const secrets: Record<string, string> = {}
      for (const [k, v] of Object.entries(patchValues)) {
        if (typeof v === 'string' && v !== '') secrets[k] = v
      }
      const work = this.credentials.installMarketKeys([{ server, secrets }], () => {})
      const tracked = work.then(
        () => undefined,
        () => undefined,
      )
      this.inFlight.add(tracked)
      try {
        await work
      } finally {
        this.inFlight.delete(tracked)
      }
      return null
    })
  }

  /**
   * Authorizes exactly one host:mcp-install callback matching `expected` for the duration of
   * `perform`. Serializes against other approvals/changes without deadlocking handle().
   */
  async approve(expected: McpInstallApproval, perform: () => Promise<string[]>): Promise<string[]> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (typeof perform !== 'function') throw new PreviewError('invalid_request')
    const validated = validateExpectedApproval(expected)
    return this.enqueueOp(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      const approval: ActiveApproval = {
        expected: validated,
        consumed: false,
        cancelled: false,
        installedId: null,
        error: null,
        inFlight: null,
      }
      this.activeApproval = approval
      try {
        const result = await perform()
        if (approval.inFlight) await approval.inFlight
        if (approval.error) throw approval.error
        if (
          !approval.consumed ||
          approval.installedId === null ||
          !Array.isArray(result) ||
          result.length !== 1 ||
          result[0] !== approval.installedId
        ) {
          logCode('warn', 'mcp_install_unauthorized')
          throw new PreviewError('conflict')
        }
        return [approval.installedId]
      } catch (error) {
        approval.cancelled = true
        if (approval.inFlight) await approval.inFlight
        if (approval.error) throw approval.error
        throw error
      } finally {
        approval.cancelled = true
        if (this.activeApproval === approval) this.activeApproval = null
        if (approval.inFlight) await approval.inFlight
      }
    })
  }

  /**
   * Enables, disables, or removes an existing manual MCP server only if the stored row still
   * matches `expected` in full. Prunes removed secrets through LiveCredentials and surfaces
   * persistence failures visibly.
   */
  async change(expected: MarketServer, operation: McpManageOperation): Promise<void> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (operation !== 'enable' && operation !== 'disable' && operation !== 'remove') {
      throw new PreviewError('invalid_request')
    }
    const snapshot = validateExpectedManualServer(expected)
    await this.enqueueOp(async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      const work = this.applyChange(snapshot, operation)
      const tracked = work.then(
        () => undefined,
        () => undefined,
      )
      this.inFlight.add(tracked)
      try {
        await work
      } finally {
        this.inFlight.delete(tracked)
      }
    })
  }

  handle(host: McpInstallCallHost, message: HostToMain): boolean {
    if (message.type !== 'host:mcp-install') return false
    if (!Number.isSafeInteger(message.callId)) return true
    const settle = this.createSettler(host, message.callId)
    try {
      if (this.closed) {
        logCode('warn', 'mcp_install_unavailable')
        settle('mcp_install_unavailable')
        return true
      }
      const approval = this.activeApproval
      if (!approval || approval.consumed || approval.cancelled) {
        logCode('warn', 'mcp_install_unauthorized')
        settle('mcp_install_unauthorized')
        return true
      }
      const matched = extractAuthorizedInstallEntry(message.entries, approval.expected)
      if (!matched) {
        logCode('warn', 'mcp_install_unauthorized')
        settle('mcp_install_unauthorized')
        return true
      }
      // Claim the one-shot approval synchronously before any await to prevent replay or hijack.
      approval.consumed = true
      const task = this.commitAuthorizedInstall(approval, matched, settle).finally(() => {
        this.inFlight.delete(task)
      })
      approval.inFlight = task
      this.inFlight.add(task)
    } catch {
      logCode('warn', 'mcp_install_failed')
      settle('mcp_install_failed')
    }
    return true
  }

  close(): Promise<void> {
    return (this.closedPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    const approval = this.activeApproval
    this.activeApproval = null
    if (approval) approval.cancelled = true
    await Promise.allSettled([...this.inFlight])
  }

  private enqueueOp<T>(work: () => Promise<T>): Promise<T> {
    const run = this.opQueue.then(work)
    this.opQueue = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }

  private createSettler(host: McpInstallCallHost, callId: number): (error: string | null) => void {
    let settled = false
    return (error: string | null): void => {
      if (settled) return
      settled = true
      try {
        host.mcpInstallResult(callId, error)
      } catch {
        logCode('warn', 'mcp_install_reply_failed')
      }
    }
  }

  private async commitDirectInstall(
    server: MarketServer,
    secrets: Record<string, string>,
    replace: boolean,
  ): Promise<MarketServer> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [server] } },
    })
    const before = this.settings.snapshot()
    ensureInstallableServer(before, server, replace)
    mergeMcpPatch(before, patch)

    const publish = async () => {
      if (this.closed) throw new PreviewError('operation_restricted')
      await this.settings.mutate((current) => {
        if (this.closed) throw new PreviewError('operation_restricted')
        ensureInstallableServer(current, server, replace)
        return mergeMcpPatch(current, patch)
      })
    }

    if (Object.keys(secrets).length > 0) {
      await this.credentials.installMarketKeys([{ server, secrets }], publish)
    } else {
      await publish()
    }
    return structuredClone(server)
  }

  private async commitAuthorizedInstall(
    approval: ActiveApproval,
    entry: McpInstallEntry,
    settle: (error: string | null) => void,
  ): Promise<void> {
    try {
      if (this.closed || approval.cancelled) {
        throw new PreviewError('operation_restricted')
      }
      const patch = validateSettingsPatch({
        marketplace: { mcpEdit: { put: [entry.server] } },
      })
      const before = this.settings.snapshot()
      ensureNewManualServer(before, entry.server)
      mergeMcpPatch(before, patch)

      await this.credentials.installMarketKeys([entry], async () => {
        if (this.closed || approval.cancelled) {
          throw new PreviewError('operation_restricted')
        }
        await this.settings.mutate((current) => {
          if (this.closed || approval.cancelled) {
            throw new PreviewError('operation_restricted')
          }
          ensureNewManualServer(current, entry.server)
          return mergeMcpPatch(current, patch)
        })
      })
      approval.installedId = entry.server.id
      settle(null)
    } catch (error) {
      const previewError =
        error instanceof PreviewError ? error : new PreviewError('request_failed')
      approval.error = previewError
      const code = mapPreviewErrorToInstallCode(previewError)
      logCode('warn', code)
      settle(code)
    }
  }

  private async applyChange(expected: MarketServer, operation: McpManageOperation): Promise<void> {
    if (operation === 'remove') {
      await this.settings.mutate((current) => {
        const existing = current.marketplace.mcp.find((item) => item.id === expected.id)
        if (!existing) throw new PreviewError('not_found')
        if (!isSupportedManualServer(existing)) {
          throw new PreviewError('conflict')
        }
        if (!isDeepStrictEqual(existing, expected)) {
          throw new PreviewError('conflict')
        }
        const patch = validateSettingsPatch({
          marketplace: { mcpEdit: { remove: [existing.id] } },
        })
        return mergeMcpPatch(current, patch)
      })
      await this.credentials.pruneMarketKeys()
      return
    }

    const nextOn = operation === 'enable'
    await this.settings.mutate((current) => {
      const existing = current.marketplace.mcp.find((item) => item.id === expected.id)
      if (!existing) throw new PreviewError('not_found')
      if (!isSupportedManualServer(existing)) {
        throw new PreviewError('conflict')
      }
      if (!isDeepStrictEqual(existing, expected)) {
        throw new PreviewError('conflict')
      }
      const nextServer: MarketServer = { ...structuredClone(existing), on: nextOn }
      if (!isSupportedManualServer(nextServer)) {
        throw new PreviewError('invalid_request')
      }
      const patch = validateSettingsPatch({
        marketplace: { mcpEdit: { put: [nextServer] } },
      })
      return mergeMcpPatch(current, patch)
    })
  }
}
