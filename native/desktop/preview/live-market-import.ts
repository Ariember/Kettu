// Controlled manual MCP paste-preview, explicit client-config discovery, single-item add,
// and manual server management (enable/disable/remove) for MarketService.
// Never auto-scans client configs, never runs commands or network checks itself, and never
// exposes raw paste text, secret values, header/env values, credentialed URLs, or host IDs.
import { randomBytes } from 'node:crypto'
import { isDeepStrictEqual } from 'node:util'
import {
  MARKET_NAME,
  mcpFingerprint,
  specInputs,
  type MarketServer,
  type McpSpec,
  type McpValue,
} from '@shared/marketplace'
import type {
  McpDiscovery,
  McpDiscoveryRow,
  McpDiscoverySource,
  McpImportChoice,
} from '@shared/mcp-discovery'
import { PortRequestError } from '@shared/port-rpc'
import { isManualMcpServer, manualMcpTarget } from './live-manual-mcp'
import type { LiveMcpInstall } from './live-mcp-install'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

export const MAX_MCP_PASTE_CHARS = 131_072

const IMPORT_HANDLE_RE = /^mcpimp_[0-9a-f]{32}$/
const DEFAULT_SESSION_TTL_MS = 5 * 60_000
const DEFAULT_RPC_TIMEOUT_MS = 15_000
const CLEAR_DRAFT_TIMEOUT_MS = 5_000
const MAX_IMPORT_ROWS = 100
const MAX_NAME_CHARS = 48
const MAX_HOST_ID_CHARS = 160
const MAX_SOURCE_ID_CHARS = 64
const MAX_TARGET_CHARS = 1024
const MAX_URL_CHARS = 512
const MAX_COMMAND_CHARS = 256
const MAX_ARG_CHARS = 256
const MAX_ARGS_COUNT = 32
const MAX_VALUE_ENTRIES = 32
const MAX_FIELD_NAME_CHARS = 128

const SHELL_REFERENCE_RE = /^(?:(?:Bearer|Basic) )?\$\{[a-zA-Z_][a-zA-Z_0-9]*\}$/
const SENSITIVE_QUERY_KEY_RE =
  /(?:^|[?&])(?:api[_-]?key|apikey|token|access[_-]?token|auth[_-]?token|secret|password|passwd|pwd|auth|authorization|sig|signature|key|credential|client[_-]?secret)=/i
const SENSITIVE_FIELD_HINT_RE =
  /(?:token|secret|password|passwd|pwd|api[_-]?key|apikey|auth|credential|private[_-]?key|cookie)/i
const SENSITIVE_ARG_FLAG_RE =
  /^--?(?:api[-_]?key|apikey|token|access[-_]?token|auth[-_]?token|bearer|secret|password|passwd|pwd|credential|credentials|private[-_]?key|client[-_]?secret|authorization|cookie)(?:=|$)/i
const INLINE_SECRET_FLAG_RE = /^(?:-H|--header|-e|--env)$/
const EXEC_HIJACK_FLAG_RE =
  /^--?(?:node-options|require|import|loader|experimental-loader|eval|print)(?:=|$)/i
const INLINE_TOKEN_VALUE_RE =
  /(?:^(?:Bearer|Basic)\s+\S|\b(?:sk-[A-Za-z0-9_-]{12,}|gh[pousr]_[A-Za-z0-9_]{12,}|github_pat_[A-Za-z0-9_]{12,}|xox[baprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})\b|-----BEGIN [A-Z ]*PRIVATE KEY-----|https?:\/\/[^/\s@]+:[^/\s@]*@)/i

// Environment variables that can inject code, preload modules, alter interpreter resolution,
// or hijack package registries/proxies when spawning stdio MCP servers.
const DANGEROUS_ENV_NAMES = new Set([
  'NODE_OPTIONS',
  'NODE_PATH',
  'NODE_EXTRA_CA_CERTS',
  'NODE_TLS_REJECT_UNAUTHORIZED',
  'NODE_REDIRECT_WARNINGS',
  'PYTHONPATH',
  'PYTHONSTARTUP',
  'PYTHONHOME',
  'PYTHONUSERBASE',
  'PYTHONINSPECT',
  'PYTHONEXECUTABLE',
  'PIP_INDEX_URL',
  'PIP_EXTRA_INDEX_URL',
  'PIP_CONFIG_FILE',
  'PIP_FIND_LINKS',
  'PIP_TRUSTED_HOST',
  'UV_INDEX_URL',
  'UV_EXTRA_INDEX_URL',
  'UV_DEFAULT_INDEX',
  'UV_INDEX',
  'UV_CONFIG_FILE',
  'UV_PYTHON',
  'UV_TOOL_DIR',
  'UV_CACHE_DIR',
  'PATH',
  'PATHEXT',
  'IFS',
  'ENV',
  'BASH_ENV',
  'SHELL',
  'SHELLOPTS',
  'PS4',
  'ZDOTDIR',
  'FPATH',
  'CDPATH',
  'PROMPT_COMMAND',
  'COMSPEC',
  'PERL5OPT',
  'PERL5LIB',
  'PERLLIB',
  'RUBYOPT',
  'RUBYLIB',
  'GEM_HOME',
  'GEM_PATH',
  'JAVA_TOOL_OPTIONS',
  '_JAVA_OPTIONS',
  'JDK_JAVA_OPTIONS',
  'CLASSPATH',
  'GOPATH',
  'GOBIN',
  'CARGO_HOME',
  'RUSTC_WRAPPER',
  'RUSTFLAGS',
  'GIT_SSH_COMMAND',
  'GIT_EXEC_PATH',
  'GIT_PROXY_COMMAND',
  'GIT_ASKPASS',
  'SSH_ASKPASS',
  'SSL_CERT_FILE',
  'SSL_CERT_DIR',
  'CURL_CA_BUNDLE',
  'REQUESTS_CA_BUNDLE',
  'HTTP_PROXY',
  'HTTPS_PROXY',
  'ALL_PROXY',
  'NO_PROXY',
  'ELECTRON_RUN_AS_NODE',
  'DOTNET_STARTUP_HOOKS',
  'COR_ENABLE_PROFILING',
  'CORECLR_ENABLE_PROFILING',
  'BROWSER',
  'EDITOR',
  'VISUAL',
])

const DANGEROUS_ENV_PREFIXES = [
  'NPM_CONFIG_',
  'NPX_',
  'YARN_',
  'PNPM_',
  'BUN_',
  'DENO_',
  'LD_',
  'DYLD_',
  'BASH_FUNC_',
]

export type WireMcpImportMode = 'preview' | 'discovered' | 'installed' | 'changed' | 'discarded'
export type WireMcpImportBlocked = 'conflict' | 'sensitive' | 'ambiguous' | 'unsupported'
export type McpManageOperation = 'enable' | 'disable' | 'remove'

export interface WireMcpImportRow {
  handle: string
  name: string
  transport: 'http' | 'stdio'
  target: string
  on: boolean
  secretCount: number
  blocked?: WireMcpImportBlocked
}

export interface WireMcpImportResult {
  action: 'mcpImport'
  mode: WireMcpImportMode
  rows: WireMcpImportRow[]
  errors: number
}

export interface MarketMcpImportOptions {
  sessionTtlMs?: number
  rpcTimeoutMs?: number
  now?: () => number
}

interface StagedImportRow {
  kind: 'preview' | 'discover'
  hostRowId: string
  sourceId?: string
  name: string
  spec: McpSpec
  target: string
}

interface ImportSession {
  rowId: number
  kind: 'preview' | 'discover'
  createdAt: number
  entries: Map<string, StagedImportRow>
  blockedHandles: Set<string>
}

interface ManageSession {
  rowId: number
  createdAt: number
  entries: Map<string, MarketServer>
  blockedHandles: Set<string>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrHiddenChars(value: string): boolean {
  return /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\ud800-\udfff]/u.test(value)
}

function hasUnsafePasteChars(value: string): boolean {
  // Allow tabs and newlines in pasted JSON/TOML/commands; reject NUL, other controls,
  // isolated surrogates, line/paragraph separators, and hidden/bidi format characters.
  if (!value.isWellFormed() || /[\p{Cf}\p{Zl}\p{Zp}]/u.test(value)) return true
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (
      (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d) ||
      (code >= 0x7f && code <= 0x9f)
    ) {
      return true
    }
  }
  return false
}

export function isMcpImportHandle(value: unknown): value is string {
  return typeof value === 'string' && IMPORT_HANDLE_RE.test(value)
}

export function isMcpManageOperation(value: unknown): value is McpManageOperation {
  return value === 'enable' || value === 'disable' || value === 'remove'
}

export function validateMcpPasteText(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  if (value.length > MAX_MCP_PASTE_CHARS) throw new PreviewError('text_too_long')
  if (value.trim().length === 0) throw new PreviewError('empty_text')
  if (hasUnsafePasteChars(value)) throw new PreviewError('invalid_request')
  return value
}

function nextHandle(): string {
  return `mcpimp_${randomBytes(16).toString('hex')}`
}

function sanitizeDisplayName(value: unknown): string {
  if (typeof value !== 'string') return 'server'
  let clean = value
    .replace(/[\p{Cc}\p{Cf}\ud800-\udfff]/gu, ' ')
    .replace(/[a-z][a-z0-9+.-]*:\/\/\S+/gi, '')
    .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, '')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length > MAX_NAME_CHARS) {
    clean = clean.slice(0, MAX_NAME_CHARS).trimEnd()
  }
  return clean || 'server'
}

function isDangerousEnvName(name: string): boolean {
  const upper = name.trim().toUpperCase()
  if (!upper) return true
  if (DANGEROUS_ENV_NAMES.has(upper)) return true
  return DANGEROUS_ENV_PREFIXES.some((prefix) => upper.startsWith(prefix))
}

function isValidMcpValueEntry(entry: unknown): entry is McpValue {
  if (!isRecord(entry)) return false
  if (
    typeof entry.name !== 'string' ||
    entry.name.length === 0 ||
    entry.name.length > MAX_FIELD_NAME_CHARS ||
    entry.name.trim() !== entry.name ||
    hasControlOrHiddenChars(entry.name) ||
    /\s/.test(entry.name)
  ) {
    return false
  }
  if ('input' in entry && entry.input === true) {
    return typeof entry.secret === 'boolean' && typeof entry.required === 'boolean'
  }
  return typeof entry.value === 'string' && !hasControlOrHiddenChars(entry.value)
}

function isWellFormedSpec(spec: unknown): spec is McpSpec {
  if (!isRecord(spec)) return false
  if (spec.type === 'http') {
    if (spec.transport !== 'streamable-http' && spec.transport !== 'sse') return false
    if (
      typeof spec.url !== 'string' ||
      spec.url.length === 0 ||
      spec.url.length > MAX_URL_CHARS ||
      hasControlOrHiddenChars(spec.url)
    ) {
      return false
    }
    if (spec.oauth !== undefined) return false
    if (
      !Array.isArray(spec.headers) ||
      spec.headers.length > MAX_VALUE_ENTRIES ||
      !spec.headers.every(isValidMcpValueEntry)
    ) {
      return false
    }
    return true
  }
  if (spec.type === 'stdio') {
    if (
      typeof spec.command !== 'string' ||
      spec.command.length === 0 ||
      spec.command.length > MAX_COMMAND_CHARS ||
      hasControlOrHiddenChars(spec.command)
    ) {
      return false
    }
    if (spec.runtime !== undefined) return false
    if (
      !Array.isArray(spec.args) ||
      spec.args.length > MAX_ARGS_COUNT ||
      !spec.args.every(
        (arg): arg is string =>
          typeof arg === 'string' && arg.length <= MAX_ARG_CHARS && !hasControlOrHiddenChars(arg),
      )
    ) {
      return false
    }
    if (
      !Array.isArray(spec.env) ||
      spec.env.length > MAX_VALUE_ENTRIES ||
      !spec.env.every(isValidMcpValueEntry)
    ) {
      return false
    }
    return true
  }
  return false
}

function hasSensitiveSpecContent(spec: unknown, sources?: readonly McpDiscoverySource[]): boolean {
  if (!isRecord(spec)) return false
  if (spec.type === 'http') {
    if (typeof spec.url === 'string') {
      const parsed = URL.parse(spec.url.trim())
      if (parsed) {
        if (parsed.username || parsed.password) return true
        if (parsed.search && SENSITIVE_QUERY_KEY_RE.test(parsed.search)) return true
        if (parsed.hash && SENSITIVE_FIELD_HINT_RE.test(parsed.hash)) return true
      } else if (INLINE_TOKEN_VALUE_RE.test(spec.url)) {
        return true
      }
    }
    if (Array.isArray(spec.headers)) {
      for (const entry of spec.headers) {
        if (!isRecord(entry) || ('input' in entry && entry.input === true)) continue
        if (
          typeof entry.value === 'string' &&
          entry.value !== '' &&
          !SHELL_REFERENCE_RE.test(entry.value)
        ) {
          return true
        }
      }
    }
    return false
  }

  if (spec.type === 'stdio') {
    if (Array.isArray(spec.env)) {
      for (const entry of spec.env) {
        if (!isRecord(entry)) continue
        if (typeof entry.name === 'string' && isDangerousEnvName(entry.name)) {
          return true
        }
        if (
          !('input' in entry && entry.input === true) &&
          typeof entry.value === 'string' &&
          entry.value !== '' &&
          !SHELL_REFERENCE_RE.test(entry.value)
        ) {
          return true
        }
      }
    }
    if (Array.isArray(sources)) {
      for (const source of sources) {
        if (!isRecord(source) || !Array.isArray(source.keys)) continue
        for (const keyName of source.keys) {
          if (typeof keyName === 'string' && isDangerousEnvName(keyName)) {
            return true
          }
        }
      }
    }
    if (Array.isArray(spec.args)) {
      for (const arg of spec.args) {
        if (typeof arg !== 'string') continue
        if (
          SENSITIVE_ARG_FLAG_RE.test(arg) ||
          INLINE_SECRET_FLAG_RE.test(arg) ||
          EXEC_HIJACK_FLAG_RE.test(arg) ||
          INLINE_TOKEN_VALUE_RE.test(arg) ||
          SENSITIVE_QUERY_KEY_RE.test(arg)
        ) {
          return true
        }
      }
    }
    return false
  }

  return false
}

function countSecrets(spec: unknown, sources?: readonly McpDiscoverySource[]): number {
  let count = 0
  if (isRecord(spec) && (spec.type === 'http' || spec.type === 'stdio')) {
    const values = spec.type === 'http' ? spec.headers : spec.env
    if (Array.isArray(values)) {
      count = specInputs(spec as McpSpec).filter((entry) => entry.secret === true).length
    }
  }
  if (Array.isArray(sources)) {
    for (const source of sources) {
      if (isRecord(source) && Array.isArray(source.keys)) {
        const uniqueKeys = new Set(
          source.keys.filter((k): k is string => typeof k === 'string' && k.length > 0),
        )
        if (uniqueKeys.size > count) count = uniqueKeys.size
      }
    }
  }
  return count
}

function transportOf(spec: unknown): 'http' | 'stdio' {
  return isRecord(spec) && spec.type === 'http' ? 'http' : 'stdio'
}

function fingerprintOf(spec: McpSpec): string | null {
  try {
    return JSON.stringify(mcpFingerprint(spec))
  } catch {
    return null
  }
}

class RpcTimeoutError extends Error {
  constructor() {
    super('request_failed')
    this.name = 'RpcTimeoutError'
  }
}

function classifyError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  if (error instanceof RpcTimeoutError) return new PreviewError('request_failed')
  if (error instanceof PortRequestError && error.code === 'conflict') {
    return new PreviewError('conflict')
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function hasProjectScope(source: unknown): boolean {
  if (!isRecord(source)) return true
  if (!('project' in source) || source.project === undefined || source.project === null) {
    return false
  }
  return true
}

function buildLibraryIndex(servers: readonly MarketServer[]): {
  names: Set<string>
  fingerprints: Set<string>
} {
  const names = new Set<string>()
  const fingerprints = new Set<string>()
  for (const server of servers) {
    if (!server || typeof server !== 'object') continue
    if (typeof server.name === 'string' && server.name.trim()) {
      names.add(server.name.trim().toLowerCase())
    }
    if (server.spec && typeof server.spec === 'object') {
      const fp = fingerprintOf(server.spec)
      if (fp) fingerprints.add(fp)
    }
  }
  return { names, fingerprints }
}

export class MarketMcpImport {
  private readonly sessionTtlMs: number
  private readonly rpcTimeoutMs: number
  private readonly now: () => number

  private importSession: ImportSession | null = null
  private manageSession: ManageSession | null = null
  private hasHostDraft = false
  private inFlight = false
  private importGen = 0
  private manageGen = 0
  private closing = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly installer?: LiveMcpInstall,
    options?: MarketMcpImportOptions,
  ) {
    this.sessionTtlMs = options?.sessionTtlMs ?? DEFAULT_SESSION_TTL_MS
    this.rpcTimeoutMs = options?.rpcTimeoutMs ?? DEFAULT_RPC_TIMEOUT_MS
    this.now = options?.now ?? (() => Date.now())
  }

  private requireInstaller(): LiveMcpInstall {
    if (this.closing) throw new PreviewError('request_failed')
    if (!this.installer) throw new PreviewError('operation_restricted')
    return this.installer
  }

  private async withTimeout<T>(promise: Promise<T>, timeoutMs = this.rpcTimeoutMs): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(
        () => {
          reject(new RpcTimeoutError())
        },
        Math.max(1, timeoutMs),
      )
      timer.unref?.()
    })
    try {
      return await Promise.race([promise, timeout])
    } finally {
      if (timer !== undefined) clearTimeout(timer)
    }
  }

  private async withBusyGuard<T>(run: () => Promise<T>): Promise<T> {
    if (this.closing) throw new PreviewError('request_failed')
    if (this.inFlight) throw new PreviewError('session_busy')
    this.inFlight = true
    try {
      return await run()
    } finally {
      this.inFlight = false
    }
  }

  private async clearHostDraft(): Promise<void> {
    if (!this.hasHostDraft) return
    this.hasHostDraft = false
    try {
      // AgentHost.previewMcp deletes mcpDrafts for this port before parseMcpPaste rejects blank text.
      await this.withTimeout(
        this.ctx.port.request('market.previewMcp', { text: ' ' }),
        CLEAR_DRAFT_TIMEOUT_MS,
      )
    } catch {
      // Expected rejection from parseMcpPaste on blank text, or port already closed.
    }
  }

  private requireRowId(rowId: number): number {
    if (!Number.isSafeInteger(rowId) || rowId < 0) {
      throw new PreviewError('invalid_request')
    }
    return rowId
  }

  private isImportSessionExpired(): boolean {
    return (
      this.importSession !== null && this.now() - this.importSession.createdAt >= this.sessionTtlMs
    )
  }

  private hasOtherRowSnapshot(rowId: number): boolean {
    return (
      (this.manageSession !== null && this.manageSession.rowId !== rowId) ||
      (this.importSession !== null && this.importSession.rowId !== rowId)
    )
  }

  private async expireStaleImportSession(): Promise<void> {
    if (!this.isImportSessionExpired()) return
    this.importGen++
    this.importSession = null
    if (this.hasHostDraft) await this.clearHostDraft()
  }

  private async clearOtherRowSnapshots(rowId: number): Promise<void> {
    if (this.manageSession && this.manageSession.rowId !== rowId) {
      this.manageGen++
      this.manageSession = null
    }
    if (this.importSession && this.importSession.rowId !== rowId) {
      this.importGen++
      this.importSession = null
      if (this.hasHostDraft) await this.clearHostDraft()
    }
  }

  private buildManualSnapshot(
    rowId: number,
    servers: readonly MarketServer[],
    stageHandles = true,
  ): WireMcpImportRow[] {
    const entries = new Map<string, MarketServer>()
    const blockedHandles = new Set<string>()
    const rows: WireMcpImportRow[] = []

    for (const server of servers) {
      if (rows.length >= MAX_IMPORT_ROWS) break
      if (!server || typeof server !== 'object' || server.source !== 'manual') continue

      const handle = nextHandle()
      const secretCount = countSecrets(server.spec)
      const transport = transportOf(server.spec)
      const on = server.on === true

      if (hasSensitiveSpecContent(server.spec)) {
        blockedHandles.add(handle)
        rows.push({
          handle,
          name: sanitizeDisplayName(server.name),
          transport,
          target: '',
          on,
          secretCount,
          blocked: 'sensitive',
        })
        continue
      }

      if (!isManualMcpServer(server) || !isWellFormedSpec(server.spec)) {
        blockedHandles.add(handle)
        rows.push({
          handle,
          name: sanitizeDisplayName(server.name),
          transport,
          target: '',
          on,
          secretCount,
          blocked: 'unsupported',
        })
        continue
      }

      const target = manualMcpTarget(server.spec)
      if (!target || target.length > MAX_TARGET_CHARS || hasControlOrHiddenChars(target)) {
        blockedHandles.add(handle)
        rows.push({
          handle,
          name: sanitizeDisplayName(server.name),
          transport,
          target: '',
          on,
          secretCount,
          blocked: 'unsupported',
        })
        continue
      }

      entries.set(handle, structuredClone(server))
      rows.push({
        handle,
        name: server.name,
        transport,
        target,
        on,
        secretCount,
      })
    }

    this.manageSession = stageHandles
      ? {
          rowId,
          createdAt: this.now(),
          entries,
          blockedHandles,
        }
      : null
    return rows
  }

  private stageDiscoveryRows(
    rowId: number,
    rawRows: readonly McpDiscoveryRow[],
    kind: 'preview' | 'discover',
    library: readonly MarketServer[],
  ): { rows: WireMcpImportRow[]; actionableCount: number } {
    const { names: existingNames, fingerprints: existingFingerprints } = buildLibraryIndex(library)
    const slice = rawRows.slice(0, MAX_IMPORT_ROWS)

    const batchNameCounts = new Map<string, number>()
    for (const row of slice) {
      if (row && typeof row.name === 'string') {
        const key = row.name.trim().toLowerCase()
        if (key) batchNameCounts.set(key, (batchNameCounts.get(key) ?? 0) + 1)
      }
    }

    const entries = new Map<string, StagedImportRow>()
    const blockedHandles = new Set<string>()
    const rows: WireMcpImportRow[] = []

    const pushBlocked = (
      row: McpDiscoveryRow | null | undefined,
      blocked: WireMcpImportBlocked,
      target = '',
    ): void => {
      const handle = nextHandle()
      blockedHandles.add(handle)
      rows.push({
        handle,
        name: sanitizeDisplayName(row?.name),
        transport: transportOf(row?.spec),
        target,
        on: false,
        secretCount: countSecrets(row?.spec, row?.sources),
        blocked,
      })
    }

    for (const row of slice) {
      if (!isRecord(row)) {
        pushBlocked(null, 'unsupported')
        continue
      }

      const sources = Array.isArray(row.sources) ? row.sources : []

      // 1. Sensitive checks take priority and never emit a target.
      if (hasSensitiveSpecContent(row.spec, sources)) {
        pushBlocked(row, 'sensitive')
        continue
      }

      // 2. Validate structural integrity, hidden characters, length bounds, and A's target guard.
      const hostRowId =
        typeof row.id === 'string' &&
        row.id.length > 0 &&
        row.id.length <= MAX_HOST_ID_CHARS &&
        !hasControlOrHiddenChars(row.id)
          ? row.id
          : null
      const rawName = typeof row.name === 'string' ? row.name : ''
      if (
        !hostRowId ||
        hasControlOrHiddenChars(rawName) ||
        rawName.length > MAX_NAME_CHARS ||
        !isWellFormedSpec(row.spec)
      ) {
        pushBlocked(row, 'unsupported')
        continue
      }

      const target = manualMcpTarget(row.spec)
      if (!target || target.length > MAX_TARGET_CHARS || hasControlOrHiddenChars(target)) {
        pushBlocked(row, 'unsupported')
        continue
      }

      // 3. Enforce single non-project source without ambiguity or differing secrets/specs.
      const differentKeys = Array.isArray(row.differentKeys) ? row.differentKeys : []
      if (
        differentKeys.length > 0 ||
        sources.length !== 1 ||
        sources.some((source) => hasProjectScope(source))
      ) {
        pushBlocked(row, 'ambiguous')
        continue
      }

      const singleSource = sources[0]!
      const sourceId =
        typeof singleSource.id === 'string' &&
        singleSource.id.length > 0 &&
        singleSource.id.length <= MAX_SOURCE_ID_CHARS &&
        !hasControlOrHiddenChars(singleSource.id)
          ? singleSource.id
          : null
      if (!sourceId) {
        pushBlocked(row, 'ambiguous')
        continue
      }
      if (singleSource.spec !== undefined && !isDeepStrictEqual(singleSource.spec, row.spec)) {
        pushBlocked(row, 'ambiguous')
        continue
      }

      // 4. Conflict checks against existing library, host flags, and same-batch duplicates.
      const normalizedName = rawName.trim().toLowerCase()
      const fp = fingerprintOf(row.spec)
      const isConflict =
        row.nameConflict === true ||
        !MARKET_NAME.test(rawName) ||
        rawName === 'kettu' ||
        (Array.isArray(row.existing) && row.existing.length > 0) ||
        singleSource.imported === true ||
        existingNames.has(normalizedName) ||
        (fp !== null && existingFingerprints.has(fp)) ||
        (batchNameCounts.get(normalizedName) ?? 0) > 1

      if (isConflict) {
        // Safe non-sensitive target from A may be shown on conflict rows.
        pushBlocked(row, 'conflict', target)
        continue
      }

      const handle = nextHandle()
      entries.set(handle, {
        kind,
        hostRowId,
        ...(kind === 'discover' ? { sourceId } : {}),
        name: rawName,
        spec: structuredClone(row.spec),
        target,
      })
      rows.push({
        handle,
        name: rawName,
        transport: row.spec.type === 'http' ? 'http' : 'stdio',
        target,
        on: false,
        secretCount: countSecrets(row.spec, sources),
      })
    }

    this.importSession = {
      rowId,
      kind,
      createdAt: this.now(),
      entries,
      blockedHandles,
    }
    return { rows, actionableCount: entries.size }
  }

  async previewMcp(rowId: number, text: string): Promise<WireMcpImportResult> {
    const installer = this.requireInstaller()
    const boundRow = this.requireRowId(rowId)
    const validText = validateMcpPasteText(text)
    return this.withBusyGuard(async () => {
      if (this.hasOtherRowSnapshot(boundRow)) {
        await this.clearOtherRowSnapshots(boundRow)
      }
      const gen = ++this.importGen
      this.importSession = null
      const requestPromise = this.ctx.port.request('market.previewMcp', { text: validText })
      let rawRows: McpDiscoveryRow[]
      try {
        rawRows = await this.withTimeout(requestPromise)
      } catch (error) {
        if (error instanceof RpcTimeoutError) {
          // If the host eventually finishes parsing after timeout, clear its orphaned draft.
          this.hasHostDraft = true
          void requestPromise.then(
            () => {
              if (this.closing || this.importGen !== gen) {
                void this.clearHostDraft()
              }
            },
            () => undefined,
          )
        } else {
          // On normal AgentHost parse rejection, host already cleared mcpDrafts.
          this.hasHostDraft = false
        }
        throw classifyError(error)
      }

      this.hasHostDraft = true
      if (this.closing || this.importGen !== gen) {
        await this.clearHostDraft()
        throw new PreviewError('request_failed')
      }

      const list = Array.isArray(rawRows) ? rawRows : []
      const { rows, actionableCount } = this.stageDiscoveryRows(
        boundRow,
        list,
        'preview',
        installer.servers(),
      )
      if (actionableCount === 0) {
        await this.clearHostDraft()
      }
      return {
        action: 'mcpImport',
        mode: 'preview',
        rows,
        errors: 0,
      }
    })
  }

  async discoverMcp(rowId: number): Promise<WireMcpImportResult> {
    const installer = this.requireInstaller()
    const boundRow = this.requireRowId(rowId)
    return this.withBusyGuard(async () => {
      if (this.hasOtherRowSnapshot(boundRow)) {
        await this.clearOtherRowSnapshots(boundRow)
      }
      const gen = ++this.importGen
      this.importSession = null
      if (this.hasHostDraft) {
        await this.clearHostDraft()
      }

      let discovery: McpDiscovery
      try {
        discovery = await this.withTimeout(this.ctx.port.request('market.discoverMcp', undefined))
      } catch (error) {
        throw classifyError(error)
      }

      if (this.closing || this.importGen !== gen) {
        throw new PreviewError('request_failed')
      }

      const list = Array.isArray(discovery?.servers) ? discovery.servers : []
      const errors = Array.isArray(discovery?.errors) ? discovery.errors.length : 0
      const { rows } = this.stageDiscoveryRows(boundRow, list, 'discover', installer.servers())
      return {
        action: 'mcpImport',
        mode: 'discovered',
        rows,
        errors,
      }
    })
  }

  async addMcp(rowId: number, handle: string): Promise<WireMcpImportResult> {
    const installer = this.requireInstaller()
    const boundRow = this.requireRowId(rowId)
    if (!isMcpImportHandle(handle)) throw new PreviewError('invalid_request')

    return this.withBusyGuard(async () => {
      if (this.isImportSessionExpired()) {
        await this.expireStaleImportSession()
      }
      const session = this.importSession
      if (!session) throw new PreviewError('not_found')

      if (session.rowId !== boundRow) {
        await this.clearOtherRowSnapshots(boundRow)
        throw new PreviewError('not_found')
      }

      if (session.blockedHandles.has(handle)) {
        throw new PreviewError('operation_restricted')
      }

      const staged = session.entries.get(handle)
      if (!staged) throw new PreviewError('not_found')

      // One-shot: invalidate the entire import snapshot before any async operation.
      this.importSession = null

      // Re-validate against closing state, A's guard, and live library before committing.
      if (this.closing) {
        if (staged.kind === 'preview') await this.clearHostDraft()
        throw new PreviewError('request_failed')
      }
      const currentTarget = manualMcpTarget(staged.spec)
      const { names, fingerprints } = buildLibraryIndex(installer.servers())
      const fp = fingerprintOf(staged.spec)
      if (
        !currentTarget ||
        currentTarget !== staged.target ||
        !MARKET_NAME.test(staged.name) ||
        staged.name === 'kettu' ||
        names.has(staged.name.toLowerCase()) ||
        (fp !== null && fingerprints.has(fp))
      ) {
        if (staged.kind === 'preview') await this.clearHostDraft()
        throw new PreviewError('conflict')
      }

      const expected = {
        name: staged.name,
        spec: structuredClone(staged.spec),
      }
      const choice: McpImportChoice =
        staged.kind === 'discover'
          ? {
              id: staged.hostRowId,
              sourceId: staged.sourceId,
              name: staged.name,
              agents: 'all',
            }
          : {
              id: staged.hostRowId,
              name: staged.name,
              agents: 'all',
            }
      const rpcMethod = staged.kind === 'discover' ? 'market.importMcp' : 'market.addMcp'

      const manageGen = this.manageGen
      let installedIds: string[]
      try {
        // Do not race write transactions with an outer timeout: LiveMcpInstall.approve owns
        // the in-process AgentHost callback transaction and must settle accurately.
        installedIds = await installer.approve(expected, () =>
          this.ctx.port.request(rpcMethod, { choices: [choice] }),
        )
      } catch (error) {
        if (staged.kind === 'preview') await this.clearHostDraft()
        throw classifyError(error)
      }

      if (staged.kind === 'preview') {
        // AgentHost.addMcp clears mcpDrafts on success.
        this.hasHostDraft = false
      }

      if (
        !Array.isArray(installedIds) ||
        installedIds.length !== 1 ||
        typeof installedIds[0] !== 'string' ||
        installedIds[0].length === 0
      ) {
        throw new PreviewError('request_failed')
      }

      const servers = installer.servers()
      if (
        !servers.some(
          (server) =>
            server &&
            typeof server === 'object' &&
            server.id === installedIds[0] &&
            server.source === 'manual',
        )
      ) {
        throw new PreviewError('request_failed')
      }
      const stageHandles = !this.closing && this.manageGen === manageGen
      const rows = this.buildManualSnapshot(boundRow, servers, stageHandles)
      return {
        action: 'mcpImport',
        mode: 'installed',
        rows,
        errors: 0,
      }
    })
  }

  async manageMcp(
    rowId: number,
    handle: string,
    operation: McpManageOperation,
  ): Promise<WireMcpImportResult> {
    const installer = this.requireInstaller()
    const boundRow = this.requireRowId(rowId)
    if (!isMcpImportHandle(handle) || !isMcpManageOperation(operation)) {
      throw new PreviewError('invalid_request')
    }

    return this.withBusyGuard(async () => {
      if (this.isImportSessionExpired()) {
        await this.expireStaleImportSession()
      }
      const session = this.manageSession
      if (!session) throw new PreviewError('not_found')

      if (this.now() - session.createdAt >= this.sessionTtlMs) {
        this.manageSession = null
        throw new PreviewError('not_found')
      }

      if (session.rowId !== boundRow) {
        await this.clearOtherRowSnapshots(boundRow)
        throw new PreviewError('not_found')
      }

      if (session.blockedHandles.has(handle)) {
        throw new PreviewError('operation_restricted')
      }

      const expected = session.entries.get(handle)
      if (!expected) throw new PreviewError('not_found')

      // One-shot: invalidate current manage snapshot before mutating.
      this.manageSession = null

      if (this.closing) {
        throw new PreviewError('request_failed')
      }
      if (!isManualMcpServer(expected)) {
        throw new PreviewError('operation_restricted')
      }
      // Verify the live server row still matches the staged snapshot before committing.
      const liveRow = installer.servers().find((server) => server?.id === expected.id)
      if (!liveRow) {
        throw new PreviewError('not_found')
      }
      if (!isDeepStrictEqual(liveRow, expected)) {
        throw new PreviewError('conflict')
      }

      const manageGen = this.manageGen
      try {
        // Await the actual LiveMcpInstall.change transaction without an outer timeout race.
        await installer.change(structuredClone(expected), operation)
      } catch (error) {
        throw classifyError(error)
      }

      const stageHandles = !this.closing && this.manageGen === manageGen
      const rows = this.buildManualSnapshot(boundRow, installer.servers(), stageHandles)
      return {
        action: 'mcpImport',
        mode: 'changed',
        rows,
        errors: 0,
      }
    })
  }

  async manualMcp(rowId: number): Promise<WireMcpImportResult> {
    const installer = this.requireInstaller()
    const boundRow = this.requireRowId(rowId)
    return this.withBusyGuard(async () => {
      if (this.isImportSessionExpired()) {
        await this.expireStaleImportSession()
      }
      if (this.hasOtherRowSnapshot(boundRow)) {
        await this.clearOtherRowSnapshots(boundRow)
      }
      const rows = this.buildManualSnapshot(boundRow, installer.servers())
      return {
        action: 'mcpImport',
        mode: 'installed',
        rows,
        errors: 0,
      }
    })
  }

  async discardMcp(rowId: number): Promise<WireMcpImportResult> {
    this.requireInstaller()
    this.requireRowId(rowId)
    this.importGen++
    this.manageGen++
    this.importSession = null
    this.manageSession = null
    await this.clearHostDraft()
    return {
      action: 'mcpImport',
      mode: 'discarded',
      rows: [],
      errors: 0,
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.importGen++
    this.manageGen++
    this.importSession = null
    this.manageSession = null
    await this.clearHostDraft()
  }
}
