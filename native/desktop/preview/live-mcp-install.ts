// Internal AgentHost <-> live-service boundary for authorized local manual MCP installs
// and mutations. Only single-entry host:mcp-install callbacks matching an active one-shot
// approval are permitted; unauthorized, replayed, or mismatched calls are refused exact-once.
// Secrets persist through LiveCredentials' serialized encrypted MarketKeys queue with rollback
// on settings failure and explicit prune reporting on server removal.
import { isDeepStrictEqual } from 'node:util'
import type { HostToMain } from '@shared/host-control'
import { writeLog } from '@shared/log/process-log'
import { MARKET_NAME, type MarketServer, type McpSpec } from '@shared/marketplace'
import type { McpInstallEntry } from '@shared/mcp-discovery'
import { pluginItem } from '@shared/plugins'
import type { SettingsFile } from '@shared/settings'
import type { AgentHost } from '../../../src/agent-host/host'
import {
  mergeSettings,
  SettingsError,
  validateSettingsPatch,
} from '../../../src/host-services/settings-schema'
import { isManualMcpServer, manualMcpTarget } from './live-manual-mcp'
import { PreviewError } from './protocol'

export type McpInstallCallHost = Pick<AgentHost, 'mcpInstallResult'>
export type McpManageOperation = 'enable' | 'disable' | 'remove'

export interface McpInstallApproval {
  name: string
  spec: McpSpec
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
const ALLOWED_ENTRY_KEYS = new Set(['server', 'secrets', 'project'])

function logCode(level: 'warn' | 'error', code: McpInstallLogCode): void {
  writeLog(level, LOG_SOURCE, code)
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function isAuthorizedManualServer(value: unknown): value is MarketServer {
  return (
    isManualMcpServer(value) &&
    pluginItem(value.id) === null &&
    manualMcpTarget(value.spec) !== null
  )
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
  const keys = Object.keys(raw)
  if (keys.length !== 2 || !Object.hasOwn(raw, 'name') || !Object.hasOwn(raw, 'spec')) {
    throw new PreviewError('invalid_request')
  }
  const { name, spec } = raw
  if (typeof name !== 'string' || !MARKET_NAME.test(name) || name === 'kettu') {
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
    agents: 'all',
    on: true,
  }
  if (!isAuthorizedManualServer(synthetic)) {
    throw new PreviewError('invalid_request')
  }
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [synthetic] } },
    })
    const validated = patch.marketplace?.mcpEdit?.put?.[0]
    if (
      !validated ||
      !isAuthorizedManualServer(validated) ||
      !isDeepStrictEqual(validated.spec, synthetic.spec)
    ) {
      throw new PreviewError('invalid_request')
    }
    return { name, spec: validated.spec }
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
  if (!isAuthorizedManualServer(cloned)) {
    throw new PreviewError('invalid_request')
  }
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [cloned] } },
    })
    const validated = patch.marketplace?.mcpEdit?.put?.[0]
    if (!validated || !isAuthorizedManualServer(validated)) {
      throw new PreviewError('invalid_request')
    }
  } catch (error) {
    throw error instanceof PreviewError ? error : new PreviewError('invalid_request')
  }
  return cloned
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
  if (!isAuthorizedManualServer(rawServer)) return null
  if (rawServer.name !== expected.name) return null
  if (rawServer.on !== true) return null
  const expectedTarget = manualMcpTarget(expected.spec)
  const serverTarget = manualMcpTarget(rawServer.spec)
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
    agents: 'all',
    on: true,
  }
  if (!isAuthorizedManualServer(candidate)) return null
  try {
    const patch = validateSettingsPatch({
      marketplace: { mcpEdit: { put: [candidate] } },
    })
    const server = patch.marketplace?.mcpEdit?.put?.[0]
    if (
      !server ||
      !isAuthorizedManualServer(server) ||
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
  if (!isAuthorizedManualServer(server)) {
    throw new PreviewError('conflict')
  }
  if (current.marketplace.mcp.some((item) => item.id === server.id || item.name === server.name)) {
    throw new PreviewError('conflict')
  }
}

function mergeManualMcpPatch(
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
      mergeManualMcpPatch(before, patch)

      await this.credentials.installMarketKeys([entry], async () => {
        if (this.closed || approval.cancelled) {
          throw new PreviewError('operation_restricted')
        }
        await this.settings.mutate((current) => {
          if (this.closed || approval.cancelled) {
            throw new PreviewError('operation_restricted')
          }
          ensureNewManualServer(current, entry.server)
          return mergeManualMcpPatch(current, patch)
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
        if (!isAuthorizedManualServer(existing)) {
          throw new PreviewError('conflict')
        }
        if (!isDeepStrictEqual(existing, expected)) {
          throw new PreviewError('conflict')
        }
        const patch = validateSettingsPatch({
          marketplace: { mcpEdit: { remove: [existing.id] } },
        })
        return mergeManualMcpPatch(current, patch)
      })
      await this.credentials.pruneMarketKeys()
      return
    }

    const nextOn = operation === 'enable'
    await this.settings.mutate((current) => {
      const existing = current.marketplace.mcp.find((item) => item.id === expected.id)
      if (!existing) throw new PreviewError('not_found')
      if (!isAuthorizedManualServer(existing)) {
        throw new PreviewError('conflict')
      }
      if (!isDeepStrictEqual(existing, expected)) {
        throw new PreviewError('conflict')
      }
      const nextServer: MarketServer = { ...structuredClone(existing), on: nextOn }
      if (!isAuthorizedManualServer(nextServer)) {
        throw new PreviewError('invalid_request')
      }
      const patch = validateSettingsPatch({
        marketplace: { mcpEdit: { put: [nextServer] } },
      })
      return mergeManualMcpPatch(current, patch)
    })
  }
}
