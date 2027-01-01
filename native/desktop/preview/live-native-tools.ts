// Lazy per-session built-in MCP tool server adapter for Rust native turns.
// No AgentHost, profile lock, or disk I/O: validates single-session grants against
// exact imported Kettu schemas, validates call arguments, forwards tool calls to Rust
// over NDJSON, and serves Codex/ACP via loopback HTTP (/mcp, /bridge/kettu) or stdio.
import { AsyncLocalStorage } from 'node:async_hooks'
import { createHash, randomBytes, randomUUID, timingSafeEqual } from 'node:crypto'
import http from 'node:http'
import type { AddressInfo } from 'node:net'
import type { Duplex, Readable, Writable } from 'node:stream'
import type { Server } from '@modelcontextprotocol/sdk/server/index.js'
import type { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js'
import type { StreamableHTTPServerTransport } from '@modelcontextprotocol/sdk/server/streamableHttp.js'
import type { CallToolResult, Tool } from '@modelcontextprotocol/sdk/types.js'
import type { JsonSchemaType, JsonSchemaValidator } from '@modelcontextprotocol/sdk/validation'
import {
  isBuiltinToolDisabled,
  isKettuBuiltinGroup,
  type BuiltinMcpFilter,
  type KettuBuiltinGroup,
} from '@shared/kettu-builtin'
import { version as APP_VERSION } from '../../../package.json'
import {
  INFRA_TOOLS,
  SERVICE_TOOLS,
  serviceEntry,
  TIERED_TOOLS,
} from '../../../src/agent-host/artifacts/service-catalog'
import { SessionBridgePool } from '../../../src/agent-host/artifacts/session-bridge'
import { TOOL_GROUPS } from '../../../src/agent-host/artifacts/tool-groups'
import { BOT_TOOLS } from '../../../src/agent-host/bots/tools'
import { COMPUTER_TOOLS } from '../../../src/agent-host/computer/tools'
import type { McpServer } from '../../../src/agent-host/connection'
import { DECISION_TOOLS } from '../../../src/agent-host/decision/tools'
import { FILE_ACCESS_TOOLS } from '../../../src/agent-host/file-access/service'
import { GENUI_TOOLS } from '../../../src/agent-host/genui/tools'
import {
  GUIDE_TOOL,
  guidePrompt,
  guideTool,
  guideTopics,
  serviceInstructions,
  type GuideFlags,
} from '../../../src/agent-host/guide/guide'
import { INBOX_TOOLS } from '../../../src/agent-host/inbox/tools'
import { EXTENSION_TOOLS } from '../../../src/agent-host/marketplace/extension-tools'
import { MCP_TOOLS } from '../../../src/agent-host/marketplace/mcp-tools'
import { MARKET_TOOLS } from '../../../src/agent-host/marketplace/publish-tools'
import { LIST_SKILLS, SKILL_TOOLS } from '../../../src/agent-host/marketplace/skill-tools'
import {
  BRIDGE_AGENT_HEADER,
  BRIDGE_PREFIX,
  BRIDGE_UPGRADE,
} from '../../../src/agent-host/mcp-router/router'
import { isGeminiSchemaClient, toGeminiCompatibleTool } from '../../../src/agent-host/mcp-schema'
import { MEMORY_TOOLS } from '../../../src/agent-host/memory/tools'
import { SUGGEST_TOOL, SUGGEST_TOOLS } from '../../../src/agent-host/next-message'
import { PLAN_TOOL } from '../../../src/agent-host/plan-tool'
import { CARD_TOOLS } from '../../../src/agent-host/reply-cards/tools'
import { ROUTINE_TOOLS } from '../../../src/agent-host/routines/tools'
import { SERVICE_NAME } from '../../../src/agent-host/service-name'
import {
  isSessionToolName,
  sessionToolsForRole,
} from '../../../src/agent-host/session-tools/schema'
import { SETTINGS_TOOLS } from '../../../src/agent-host/settings/tools'
import { SSH_TOOLS } from '../../../src/agent-host/ssh/tools'
import {
  described,
  GATEWAY_TOOL,
  gatewayInput,
  gatewayList,
  markAgyAlwaysLoad,
  tieredList,
  unknownTool,
  withArguments,
  withTextFallback,
  type ToolListing,
} from '../../../src/agent-host/tool-gateway'
import { WORKFLOW_TOOLS } from '../../../src/agent-host/workflow/tools'

export const NATIVE_TOOLS_PROTOCOL_VERSION = 1 as const
export const NATIVE_MCP_PATH = '/mcp'
export const NATIVE_BRIDGE_PATH = `${BRIDGE_PREFIX}${SERVICE_NAME}`
export const MAX_CONTROL_LINE_BYTES = 16 * 1024 * 1024
const SESSIONS_PER_GRANT = 8
const MAX_IN_FLIGHT_CALLS = 32
const DEFAULT_CALL_TIMEOUT_MS = 120_000
const TOKEN_RE = /^[A-Za-z0-9_-]{32,256}$/
const SESSION_ID_RE = /^[^\s\p{Cc}]{1,256}$/u
const SETUP_KEYS = new Set(
  'v op sessionId project tools token filter listing geminiSchema skills plan suggests guideFlags bridgeCommand transport callTimeoutMs'.split(
    ' ',
  ),
)
const UPDATE_KEYS = new Set(['v', 'op', 'tools', 'filter', 'listing', 'guideFlags'])
const RESULT_KEYS = new Set(['v', 'op', 'callId', 'result', 'error'])
const FILTER_KEYS = new Set(['disabledGroups', 'disabledTools'])
const noop = (): void => {}

export type NativeToolsErrorCode =
  | 'invalid_request'
  | 'invalid_grant'
  | 'unknown_tool'
  | 'no_tools_available'
  | 'invalid_result'
  | 'already_started'
  | 'not_ready'
  | 'bridge_closed'
  | 'internal_error'

export class NativeToolsError extends Error {
  constructor(
    readonly code: NativeToolsErrorCode,
    message: string,
  ) {
    super(message)
    this.name = 'NativeToolsError'
  }
}

export interface NativeToolsSetup {
  v: 1
  op: 'setup'
  sessionId: string
  project: string
  tools: readonly string[]
  token?: string
  filter?: BuiltinMcpFilter
  listing?: ToolListing
  geminiSchema?: boolean
  skills?: boolean
  plan?: boolean
  suggests?: 'none' | 'tool' | 'marker'
  guideFlags?: Partial<GuideFlags>
  bridgeCommand?: string
  transport?: 'http' | 'stdio' | 'both'
  callTimeoutMs?: number
}
export interface NativeToolsEndpoint {
  host: '127.0.0.1'
  port: number
  path: '/mcp'
  bridgePath: string
  url: string
}
export type NativeToolsInbound =
  | NativeToolsSetup
  | {
      v: 1
      op: 'updateTools'
      tools: readonly string[]
      filter?: BuiltinMcpFilter
      listing?: ToolListing
      guideFlags?: Partial<GuideFlags>
    }
  | {
      v: 1
      op: 'toolResult'
      callId: string
      result?: CallToolResult
      error?: { code: string; message: string }
    }
  | { v: 1; op: 'shutdown' }
export type NativeToolsOutbound =
  | {
      v: 1
      op: 'ready'
      sessionId: string
      toolsRevision: number
      tools: string[]
      listedTools: string[]
      endpoint?: NativeToolsEndpoint
      mcpServer?: McpServer
    }
  | {
      v: 1
      op: 'toolCall'
      callId: string
      sessionId: string
      project: string
      tool: string
      arguments: Record<string, unknown>
      viaGateway?: true
    }
  | { v: 1; op: 'toolCancel'; callId: string; sessionId: string }
  | {
      v: 1
      op: 'toolsUpdated'
      sessionId: string
      toolsRevision: number
      tools: string[]
      listedTools: string[]
    }
  | { v: 1; op: 'error'; code: NativeToolsErrorCode; message: string; callId?: string }
  | { v: 1; op: 'closed'; sessionId?: string }
export interface ValidatedNativeGrant extends Required<
  Omit<NativeToolsSetup, 'v' | 'op' | 'tools' | 'filter' | 'bridgeCommand' | 'guideFlags'>
> {
  tools: Tool[]
  filter?: BuiltinMcpFilter
  bridgeCommand?: string
  guideFlags: GuideFlags
}

let catalogCache: ReadonlyMap<string, Tool> | null = null
export function builtinToolCatalog(): ReadonlyMap<string, Tool> {
  if (catalogCache) return catalogCache
  const userSessions = new Map(
    sessionToolsForRole({ origin: 'user', isDerived: false }).map((t) => [t.name, t]),
  )
  const map = new Map<string, Tool>()
  for (const list of [
    SERVICE_TOOLS,
    SUGGEST_TOOLS,
    SKILL_TOOLS,
    MEMORY_TOOLS,
    WORKFLOW_TOOLS,
    MARKET_TOOLS,
    EXTENSION_TOOLS,
    SETTINGS_TOOLS,
    ROUTINE_TOOLS,
    MCP_TOOLS,
    BOT_TOOLS,
    GENUI_TOOLS,
    CARD_TOOLS,
    DECISION_TOOLS,
    INBOX_TOOLS,
    FILE_ACCESS_TOOLS,
    SSH_TOOLS,
    COMPUTER_TOOLS,
  ]) {
    for (const tool of list) {
      const resolved = isSessionToolName(tool.name) ? userSessions.get(tool.name) : tool
      if (resolved) map.set(resolved.name, resolved)
    }
  }
  return (catalogCache = map)
}

const isRecord = (v: unknown): v is Record<string, unknown> =>
  typeof v === 'object' && v !== null && !Array.isArray(v)
const hasControl = (v: string): boolean => /[\p{Cc}\ud800-\udfff]/u.test(v)
const digest = (token: string): Buffer => createHash('sha256').update(token).digest()
function fail(code: NativeToolsErrorCode, msg: string): never {
  throw new NativeToolsError(code, msg)
}
const assertKeys = (obj: Record<string, unknown>, allowed: ReadonlySet<string>) => {
  for (const k of Object.keys(obj))
    if (!allowed.has(k)) fail('invalid_request', `Unexpected field: ${k}`)
}
const refuse = (
  res: http.ServerResponse,
  status: number,
  text: string,
  extra?: Record<string, string>,
) => {
  res.writeHead(status, { 'Content-Type': 'text/plain', ...extra }).end(text)
}
const loadSdk = () =>
  Promise.all([
    import('@modelcontextprotocol/sdk/server/index.js'),
    import('@modelcontextprotocol/sdk/server/streamableHttp.js'),
    import('@modelcontextprotocol/sdk/server/stdio.js'),
    import('@modelcontextprotocol/sdk/types.js'),
    import('@modelcontextprotocol/sdk/validation/ajv'),
  ]).then(([s, h, st, t, v]) => ({ ...s, ...h, ...st, ...t, ...v }))
type Sdk = Awaited<ReturnType<typeof loadSdk>>

const validCallResult = (v: unknown): v is CallToolResult =>
  isRecord(v) &&
  Array.isArray(v.content) &&
  v.content.length <= 256 &&
  (v.isError === undefined || typeof v.isError === 'boolean') &&
  (v.structuredContent === undefined || isRecord(v.structuredContent)) &&
  v.content.every(
    (b) =>
      isRecord(b) &&
      ((b.type === 'text' && typeof b.text === 'string') ||
        ((b.type === 'image' || b.type === 'audio') &&
          typeof b.data === 'string' &&
          typeof b.mimeType === 'string') ||
        (b.type === 'resource_link' && typeof b.uri === 'string' && typeof b.name === 'string') ||
        (b.type === 'resource' && isRecord(b.resource))),
  )

async function readJsonBody(req: http.IncomingMessage): Promise<unknown> {
  const chunks: Buffer[] = []
  let bytes = 0
  for await (const chunk of req as AsyncIterable<Buffer>) {
    if ((bytes += chunk.length) > MAX_CONTROL_LINE_BYTES) throw new RangeError('Payload too large')
    chunks.push(chunk)
  }
  return JSON.parse(Buffer.concat(chunks).toString('utf8'))
}

function parseFilter(raw: unknown): BuiltinMcpFilter | undefined {
  if (raw === undefined) return undefined
  if (!isRecord(raw)) fail('invalid_grant', 'filter must be an object')
  assertKeys(raw, FILTER_KEYS)
  const disabledGroups: KettuBuiltinGroup[] = []
  if (raw.disabledGroups !== undefined) {
    if (!Array.isArray(raw.disabledGroups) || raw.disabledGroups.length > 64)
      fail('invalid_grant', 'Invalid disabledGroups')
    for (const g of raw.disabledGroups) {
      if (!isKettuBuiltinGroup(g)) fail('invalid_grant', `Unknown group: ${String(g)}`)
      if (!disabledGroups.includes(g)) disabledGroups.push(g)
    }
  }
  const disabledTools: string[] = []
  if (raw.disabledTools !== undefined) {
    const catalog = builtinToolCatalog()
    if (!Array.isArray(raw.disabledTools) || raw.disabledTools.length > 256)
      fail('invalid_grant', 'Invalid disabledTools')
    for (const t of raw.disabledTools) {
      if (typeof t !== 'string' || (t !== GUIDE_TOOL && !catalog.has(t)))
        fail('unknown_tool', `Unknown disabled tool: ${String(t)}`)
      if (!disabledTools.includes(t)) disabledTools.push(t)
    }
  }
  return { disabledGroups, disabledTools }
}

function resolveGrantedTools(
  rawTools: unknown,
  filter: BuiltinMcpFilter | undefined,
  rawFlags: unknown,
): { tools: Tool[]; guideFlags: GuideFlags } {
  if (!Array.isArray(rawTools) || rawTools.length === 0 || rawTools.length > 200)
    fail('invalid_grant', 'tools must be a non-empty array')
  if (rawFlags !== undefined && !isRecord(rawFlags))
    fail('invalid_grant', 'guideFlags must be an object')
  const catalog = builtinToolCatalog()
  const names = new Set<string>()
  for (const item of rawTools) {
    if (typeof item !== 'string' || item === GATEWAY_TOOL || names.has(item))
      fail('invalid_grant', `Invalid or duplicate tool: ${String(item)}`)
    if (item !== GUIDE_TOOL && !catalog.has(item))
      fail('unknown_tool', `Unknown built-in tool: ${item}`)
    names.add(item)
  }
  const f = (rawFlags ?? {}) as Partial<GuideFlags>
  const guideFlags: GuideFlags = {
    computer: f.computer === true,
    market: f.market === true,
    extensions: f.extensions === true,
    suggest: typeof f.suggest === 'boolean' ? f.suggest : names.has(SUGGEST_TOOL),
    workflows: f.workflows === true,
    memory: f.memory === true,
    passwords: f.passwords === true,
    ssh: f.ssh === true,
    devices: f.devices === true,
    fileAccess: f.fileAccess === true,
    ...(filter?.disabledGroups?.length ? { disabledGroups: filter.disabledGroups } : {}),
    ...(filter?.disabledTools?.length ? { disabledTools: filter.disabledTools } : {}),
  }
  const tools = [...names].flatMap((name) => {
    if (!INFRA_TOOLS.has(name) && isBuiltinToolDisabled(filter, TOOL_GROUPS.get(name), name))
      return []
    const tool =
      name === GUIDE_TOOL
        ? guideTopics(guideFlags).length > 0
          ? guideTool(guideFlags)
          : undefined
        : catalog.get(name)
    return tool ? [tool] : []
  })
  if (tools.length === 0) fail('no_tools_available', 'No granted tools remain enabled')
  return { tools, guideFlags }
}

/** Validates a Rust setup grant against exact imported Kettu schemas with zero I/O. */
export function validateNativeGrantRequest(raw: unknown): ValidatedNativeGrant {
  if (!isRecord(raw) || raw.v !== NATIVE_TOOLS_PROTOCOL_VERSION || raw.op !== 'setup')
    fail('invalid_request', 'Expected v=1 setup message')
  assertKeys(raw, SETUP_KEYS)
  const sessionId = raw.sessionId
  if (typeof sessionId !== 'string' || !SESSION_ID_RE.test(sessionId))
    fail('invalid_grant', 'Invalid sessionId')
  const project = raw.project
  if (
    typeof project !== 'string' ||
    project.length > 4096 ||
    hasControl(project) ||
    project.split(/[\\/]/).includes('..')
  )
    fail('invalid_grant', 'Invalid project path')
  const rawToken = raw.token
  if (rawToken !== undefined && (typeof rawToken !== 'string' || !TOKEN_RE.test(rawToken)))
    fail('invalid_grant', 'Invalid session token')
  const listing = raw.listing ?? 'all'
  if (listing !== 'all' && listing !== 'core' && listing !== 'tiered')
    fail('invalid_grant', 'Invalid listing mode')
  const transport = raw.transport ?? 'http'
  if (transport !== 'http' && transport !== 'stdio' && transport !== 'both')
    fail('invalid_grant', 'Invalid transport mode')
  const filter = parseFilter(raw.filter)
  const { tools, guideFlags } = resolveGrantedTools(raw.tools, filter, raw.guideFlags)
  const suggests = raw.suggests ?? (tools.some((t) => t.name === SUGGEST_TOOL) ? 'tool' : 'none')
  if (suggests !== 'none' && suggests !== 'tool' && suggests !== 'marker')
    fail('invalid_grant', 'Invalid suggests mode')
  const bridgeCommand = raw.bridgeCommand
  if (
    bridgeCommand !== undefined &&
    (typeof bridgeCommand !== 'string' || bridgeCommand.trim() === '' || hasControl(bridgeCommand))
  )
    fail('invalid_grant', 'Invalid bridgeCommand')
  const callTimeoutMs = raw.callTimeoutMs ?? DEFAULT_CALL_TIMEOUT_MS
  if (
    typeof callTimeoutMs !== 'number' ||
    !Number.isInteger(callTimeoutMs) ||
    callTimeoutMs < 100 ||
    callTimeoutMs > 600_000
  )
    fail('invalid_grant', 'Invalid callTimeoutMs')
  return {
    sessionId,
    project,
    tools,
    token: rawToken ?? randomBytes(32).toString('base64url'),
    ...(filter ? { filter } : {}),
    listing,
    geminiSchema: raw.geminiSchema === true,
    skills: raw.skills === true,
    plan: typeof raw.plan === 'boolean' ? raw.plan : tools.some((t) => t.name === PLAN_TOOL),
    suggests,
    guideFlags,
    ...(bridgeCommand ? { bridgeCommand } : {}),
    transport,
    callTimeoutMs,
  }
}

interface PendingCall {
  resolve(r: CallToolResult): void
  reject(c: string, m: string): void
  timer: ReturnType<typeof setTimeout>
  viaGateway: boolean
  tool: Tool
}

export class NativeToolsAdapter {
  private sdkPromise?: Promise<Sdk>
  private validator?: InstanceType<Sdk['AjvJsonSchemaValidator']>
  private readonly compiled = new WeakMap<Tool, JsonSchemaValidator<Record<string, unknown>>>()
  private readonly abortStore = new AsyncLocalStorage<AbortSignal>()
  private readonly httpSessions = new Map<
    string,
    { server: Server; transport: StreamableHTTPServerTransport }
  >()
  private readonly bridges = new SessionBridgePool()
  private readonly pending = new Map<string, PendingCall>()
  private readonly tokenDigest: Buffer
  private readonly grant: ValidatedNativeGrant
  private http: { server: http.Server; port: number } | null = null
  private stdioConn: { server: Server; transport: StdioServerTransport } | null = null
  private toolsRevision = 0
  private closed = false

  constructor(
    setup: NativeToolsSetup | ValidatedNativeGrant,
    private readonly emit: (frame: NativeToolsOutbound) => void,
    private readonly mcpStdio?: { input: Readable; output: Writable },
  ) {
    this.grant = 'op' in setup ? validateNativeGrantRequest(setup) : setup
    this.tokenDigest = digest(this.grant.token)
  }

  private listedTools(geminiClient = false): Tool[] {
    let tools = this.grant.tools
    if (this.grant.listing === 'core') tools = gatewayList(tools, false)
    else if (this.grant.listing === 'tiered')
      tools = tieredList(tools, (t) => TIERED_TOOLS.has(t.name))
    const gemini = this.grant.geminiSchema || geminiClient
    if (this.grant.listing === 'all' && gemini && !this.grant.skills)
      tools = tools.map((t) =>
        t.name === GUIDE_TOOL || t.name === LIST_SKILLS || t.name === SUGGEST_TOOL
          ? markAgyAlwaysLoad(t)
          : t,
      )
    return gemini ? tools.map(toGeminiCompatibleTool) : tools
  }

  async start(): Promise<{ endpoint?: NativeToolsEndpoint; mcpServer?: McpServer }> {
    if (this.closed) fail('bridge_closed', 'Adapter is closed')
    if (this.http || this.stdioConn) fail('already_started', 'Already started')
    const sdk = await (this.sdkPromise ??= loadSdk())
    this.validator = new sdk.AjvJsonSchemaValidator()
    let endpoint: NativeToolsEndpoint | undefined
    let mcpServer: McpServer | undefined
    if (this.grant.transport !== 'stdio') {
      const server = http.createServer((req, res) => {
        void this.handleHttp(req, res).catch(() => {
          if (!res.headersSent) refuse(res, 500, 'Internal error')
          else if (!res.writableEnded) res.end()
        })
      })
      server.on('upgrade', (req, socket, head) => this.handleUpgrade(req, socket, head))
      await new Promise<void>((resolve, reject) => {
        server.once('error', reject)
        server.listen(0, '127.0.0.1', () => resolve())
      })
      const port = (server.address() as AddressInfo).port
      this.http = { server, port }
      const base = `http://127.0.0.1:${port}`
      const url = `${base}${NATIVE_MCP_PATH}?scope=session&session=${encodeURIComponent(this.grant.sessionId)}`
      endpoint = {
        host: '127.0.0.1',
        port,
        path: NATIVE_MCP_PATH,
        bridgePath: NATIVE_BRIDGE_PATH,
        url,
      }
      const allowed = new Set(this.grant.tools.map((t) => t.name))
      const hasGateway = this.listedTools().some((t) => t.name === GATEWAY_TOOL)
      const prompt = guidePrompt(this.grant.guideFlags, this.grant.skills, this.grant.listing, {
        hasTools: this.grant.tools.some((t) => !INFRA_TOOLS.has(t.name)),
        hasGatewayTools: hasGateway,
        hasSkillsTool: !this.grant.skills && allowed.has(LIST_SKILLS),
      })
      mcpServer = serviceEntry(
        url,
        this.grant.token,
        prompt,
        this.grant.plan,
        this.grant.suggests,
        this.grant.listing === 'tiered' && hasGateway,
        this.toolsRevision,
        (n) => !allowed.has(n),
        this.grant.bridgeCommand ? { command: this.grant.bridgeCommand, origin: base } : null,
      )[0]
    }
    if (this.grant.transport !== 'http') {
      const mcpStdio = this.mcpStdio
      if (!mcpStdio) fail('invalid_grant', 'Missing stdio MCP streams')
      const server = this.createMcpServer(sdk)
      const transport = new sdk.StdioServerTransport(mcpStdio.input, mcpStdio.output)
      server.onclose = () => {
        this.stdioConn = null
      }
      this.stdioConn = { server, transport }
      await server.connect(transport)
    }
    this.emit({
      v: 1,
      op: 'ready',
      sessionId: this.grant.sessionId,
      toolsRevision: this.toolsRevision,
      tools: this.grant.tools.map((t) => t.name),
      listedTools: this.listedTools().map((t) => t.name),
      ...(endpoint ? { endpoint } : {}),
      ...(mcpServer ? { mcpServer } : {}),
    })
    return { endpoint, mcpServer }
  }

  async updateTools(raw: unknown): Promise<void> {
    if (this.closed) fail('bridge_closed', 'Adapter is closed')
    if (!isRecord(raw) || raw.v !== NATIVE_TOOLS_PROTOCOL_VERSION || raw.op !== 'updateTools')
      fail('invalid_request', 'Expected v=1 updateTools')
    assertKeys(raw, UPDATE_KEYS)
    const filter = raw.filter === undefined ? this.grant.filter : parseFilter(raw.filter)
    const listing = raw.listing ?? this.grant.listing
    if (listing !== 'all' && listing !== 'core' && listing !== 'tiered')
      fail('invalid_grant', 'Invalid listing mode')
    const { tools, guideFlags } = resolveGrantedTools(
      raw.tools,
      filter,
      raw.guideFlags ?? this.grant.guideFlags,
    )
    this.grant.filter = filter
    this.grant.listing = listing
    this.grant.tools = tools
    this.grant.guideFlags = guideFlags
    this.toolsRevision++
    await Promise.allSettled([
      ...[...this.httpSessions.values()].map((s) => s.server.sendToolListChanged()),
      this.bridges.notifyAll(noop),
      ...(this.stdioConn ? [this.stdioConn.server.sendToolListChanged()] : []),
    ])
    this.emit({
      v: 1,
      op: 'toolsUpdated',
      sessionId: this.grant.sessionId,
      toolsRevision: this.toolsRevision,
      tools: this.grant.tools.map((t) => t.name),
      listedTools: this.listedTools().map((t) => t.name),
    })
  }

  handleToolResult(raw: unknown): void {
    if (!isRecord(raw) || raw.v !== NATIVE_TOOLS_PROTOCOL_VERSION || raw.op !== 'toolResult')
      fail('invalid_request', 'Expected v=1 toolResult')
    assertKeys(raw, RESULT_KEYS)
    if (typeof raw.callId !== 'string') fail('invalid_request', 'Invalid callId')
    const entry = this.pending.get(raw.callId)
    if (!entry) return
    this.pending.delete(raw.callId)
    clearTimeout(entry.timer)
    if (raw.error !== undefined && raw.result !== undefined) {
      this.emit({
        v: 1,
        op: 'error',
        code: 'invalid_result',
        message: 'Conflicting result and error',
        callId: raw.callId,
      })
      return entry.reject('internal_error', 'Malformed tool result from native host.')
    }
    if (raw.error !== undefined)
      return entry.reject(
        isRecord(raw.error) && typeof raw.error.code === 'string' ? raw.error.code : '',
        isRecord(raw.error) && typeof raw.error.message === 'string'
          ? raw.error.message
          : 'Native tool execution failed.',
      )
    if (!validCallResult(raw.result)) {
      this.emit({
        v: 1,
        op: 'error',
        code: 'invalid_result',
        message: 'Malformed toolResult payload',
        callId: raw.callId,
      })
      return entry.reject('internal_error', 'Malformed tool result from native host.')
    }
    const normalized = withTextFallback(raw.result)
    entry.resolve(
      entry.viaGateway && normalized.isError ? withArguments(normalized, entry.tool) : normalized,
    )
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    for (const [id, entry] of this.pending) {
      this.pending.delete(id)
      clearTimeout(entry.timer)
      entry.reject('internal_error', 'Native tool adapter closed.')
    }
    const sessions = [...this.httpSessions.values()]
    this.httpSessions.clear()
    await Promise.allSettled([
      ...sessions.map((s) => s.server.close()),
      this.bridges.closeAll(),
      this.stdioConn?.server.close(),
    ])
    this.stdioConn = null
    if (this.http) {
      const { server } = this.http
      this.http = null
      await new Promise<void>((r) => {
        server.close(() => r())
        server.closeAllConnections()
      })
    }
    this.emit({ v: 1, op: 'closed', sessionId: this.grant.sessionId })
  }

  private authorized(header: string | undefined): boolean {
    const m = /^Bearer ([A-Za-z0-9_-]{32,256})$/.exec(header ?? '')
    return m !== null && timingSafeEqual(digest(m[1]!), this.tokenDigest)
  }

  private validateArgs(tool: Tool, input: unknown): Record<string, unknown> {
    const candidate = input === undefined ? {} : input
    if (!isRecord(candidate)) throw new Error('Tool arguments must be a JSON object.')
    let fn = this.compiled.get(tool)
    if (!fn) {
      if (!this.validator) throw new Error('Validator not initialized.')
      fn = this.validator.getValidator<Record<string, unknown>>(tool.inputSchema as JsonSchemaType)
      this.compiled.set(tool, fn)
    }
    const res = fn(candidate)
    if (!res.valid) throw new Error(res.errorMessage || 'Invalid tool arguments.')
    return res.data
  }

  private createMcpServer(sdk: Sdk): Server {
    const { CallToolRequestSchema, ErrorCode, ListToolsRequestSchema, McpError } = sdk
    const instructions = serviceInstructions(this.grant.guideFlags, this.grant.plan, {
      skills: this.grant.skills,
      tiered: this.grant.listing === 'tiered',
    })
    const server = new sdk.Server(
      { name: SERVICE_NAME, title: 'Oinas', version: APP_VERSION },
      { capabilities: { tools: { listChanged: true } }, instructions },
    )
    server.setRequestHandler(ListToolsRequestSchema, () => ({
      tools: this.listedTools(isGeminiSchemaClient(server.getClientVersion()?.name)),
    }))
    server.setRequestHandler(CallToolRequestSchema, async (request, extra) => {
      if (this.closed) throw new McpError(ErrorCode.InternalError, 'Native tool adapter is closed.')
      const { name, arguments: rawArgs } = request.params
      let target: Tool | undefined
      let argsInput: unknown = rawArgs
      let viaGateway = false
      if (name === GATEWAY_TOOL && this.grant.listing !== 'all') {
        const parsed = gatewayInput(rawArgs)
        if ('error' in parsed)
          return { content: [{ type: 'text', text: parsed.error }], isError: true }
        if (parsed.server !== undefined)
          return {
            content: [{ type: 'text', text: 'External servers are not served here.' }],
            isError: true,
          }
        const pool =
          this.grant.listing === 'tiered'
            ? this.grant.tools.filter((t) => TIERED_TOOLS.has(t.name))
            : this.grant.tools
        target = pool.find((t) => t.name === parsed.tool)
        if (!target)
          return this.grant.listing === 'tiered' &&
            this.grant.tools.some((t) => t.name === parsed.tool)
            ? {
                content: [
                  {
                    type: 'text',
                    text: `${parsed.tool} is in your function list: call it directly.`,
                  },
                ],
                isError: true,
              }
            : unknownTool(parsed.tool, pool)
        if (parsed.arguments === undefined) return described(target)
        argsInput = parsed.arguments
        viaGateway = true
      } else {
        target = this.grant.tools.find((t) => t.name === name)
        if (!target) throw new McpError(ErrorCode.MethodNotFound, `Tool "${name}" is not granted.`)
      }
      let validated: Record<string, unknown>
      try {
        validated = this.validateArgs(target, argsInput)
      } catch (err) {
        const msg = err instanceof Error ? err.message : 'Invalid tool arguments.'
        if (viaGateway)
          return withArguments({ content: [{ type: 'text', text: msg }], isError: true }, target)
        throw new McpError(ErrorCode.InvalidParams, msg)
      }
      const httpSig = this.abortStore.getStore()
      return this.forwardToRust(
        sdk,
        target,
        validated,
        viaGateway,
        extra.signal && httpSig
          ? AbortSignal.any([extra.signal, httpSig])
          : (extra.signal ?? httpSig),
      )
    })
    return server
  }

  private forwardToRust(
    sdk: Sdk,
    tool: Tool,
    args: Record<string, unknown>,
    viaGateway: boolean,
    signal?: AbortSignal,
  ): Promise<CallToolResult> {
    if (this.closed)
      return Promise.reject(new sdk.McpError(sdk.ErrorCode.InternalError, 'Adapter closed.'))
    if (this.pending.size >= MAX_IN_FLIGHT_CALLS)
      return Promise.reject(
        new sdk.McpError(sdk.ErrorCode.InternalError, 'Too many concurrent tool calls.'),
      )
    const callId = randomUUID()
    return new Promise<CallToolResult>((resolve, reject) => {
      const cleanup = () => signal?.removeEventListener('abort', onAbort)
      const cancel = (msg: string) => {
        if (!this.pending.delete(callId)) return
        clearTimeout(timer)
        cleanup()
        this.emit({ v: 1, op: 'toolCancel', callId, sessionId: this.grant.sessionId })
        reject(new sdk.McpError(sdk.ErrorCode.InternalError, msg))
      }
      const onAbort = () => cancel('Tool call cancelled.')
      const timer = setTimeout(() => cancel('Tool call timed out.'), this.grant.callTimeoutMs)
      timer.unref?.()
      this.pending.set(callId, {
        viaGateway,
        tool,
        timer,
        resolve: (result) => {
          cleanup()
          resolve(result)
        },
        reject: (code, msg) => {
          cleanup()
          const mcpCode =
            code === 'invalid_params'
              ? sdk.ErrorCode.InvalidParams
              : code === 'method_not_found' || code === 'unknown_tool'
                ? sdk.ErrorCode.MethodNotFound
                : sdk.ErrorCode.InternalError
          reject(new sdk.McpError(mcpCode, msg))
        },
      })
      signal?.addEventListener('abort', onAbort, { once: true })
      if (signal?.aborted) return onAbort()
      this.emit({
        v: 1,
        op: 'toolCall',
        callId,
        sessionId: this.grant.sessionId,
        project: this.grant.project,
        tool: tool.name,
        arguments: args,
        ...(viaGateway ? { viaGateway: true } : {}),
      })
    })
  }

  private async handleHttp(req: http.IncomingMessage, res: http.ServerResponse): Promise<void> {
    if (
      req.headers.origin !== undefined ||
      !this.http ||
      req.headers.host !== `127.0.0.1:${this.http.port}`
    )
      return refuse(res, 403, 'Forbidden')
    if ((req.url ?? '').split('?')[0] !== NATIVE_MCP_PATH) return refuse(res, 404, 'Not found')
    if (!this.authorized(req.headers.authorization))
      return refuse(res, 401, 'Unauthorized', { 'WWW-Authenticate': 'Bearer' })
    const sid = req.headers['mcp-session-id']
    if (typeof sid === 'string') {
      const held = this.httpSessions.get(sid)
      if (!held) return refuse(res, 404, 'Session not found')
      if (req.method !== 'POST') return held.transport.handleRequest(req, res)
      const ac = new AbortController()
      const onClose = () => {
        if (!res.writableEnded && !ac.signal.aborted) ac.abort()
      }
      res.once('close', onClose)
      try {
        await this.abortStore.run(ac.signal, () => held.transport.handleRequest(req, res))
      } finally {
        res.off('close', onClose)
      }
      return
    }
    if (req.method !== 'POST') return refuse(res, 405, 'Method not allowed', { Allow: 'POST' })
    let parsed: unknown
    if (req.headers['content-type']?.split(';')[0]?.trim().toLowerCase() === 'application/json') {
      try {
        parsed = await readJsonBody(req)
      } catch (e) {
        return refuse(
          res,
          e instanceof RangeError ? 413 : 400,
          e instanceof RangeError ? e.message : 'Invalid JSON',
        )
      }
    }
    const sdk = await (this.sdkPromise ??= loadSdk())
    const msgs = Array.isArray(parsed) ? parsed : parsed === undefined ? [] : [parsed]
    const stateful = msgs.some((m) => isRecord(m) && m.method === 'initialize')
    const server = this.createMcpServer(sdk)
    let opened: string | null = null
    const transport = new sdk.StreamableHTTPServerTransport({
      sessionIdGenerator: stateful ? () => randomUUID() : undefined,
      enableJsonResponse: true,
      maxRequestBodySize: MAX_CONTROL_LINE_BYTES,
      ...(stateful
        ? {
            onsessioninitialized: (id: string) => {
              while (this.httpSessions.size >= SESSIONS_PER_GRANT) {
                const oldestKey = this.httpSessions.keys().next().value
                if (!oldestKey) break
                const old = this.httpSessions.get(oldestKey)
                this.httpSessions.delete(oldestKey)
                if (old)
                  void old.server.close().catch(() =>
                    this.emit({
                      v: 1,
                      op: 'error',
                      code: 'internal_error',
                      message: 'MCP session close failed',
                    }),
                  )
              }
              opened = id
              this.httpSessions.set(id, { server, transport })
            },
            onsessionclosed: (id: string) => {
              this.httpSessions.delete(id)
            },
          }
        : {}),
    })
    const ac = new AbortController()
    if (stateful) {
      server.onclose = () => {
        if (opened !== null) this.httpSessions.delete(opened)
      }
    } else {
      res.once('close', () => {
        if (!res.writableEnded && !ac.signal.aborted) ac.abort()
        void server.close().catch(() =>
          this.emit({
            v: 1,
            op: 'error',
            code: 'internal_error',
            message: 'MCP session close failed',
          }),
        )
      })
    }
    await server.connect(transport)
    await this.abortStore.run(ac.signal, () => transport.handleRequest(req, res, parsed))
    if (stateful && opened === null) {
      await server.close()
    }
  }

  private handleUpgrade(req: http.IncomingMessage, socket: Duplex, head: Buffer): void {
    const deny = (status: number, text: string) => {
      socket.end(
        `HTTP/1.1 ${status} Error\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: ${Buffer.byteLength(text)}\r\n\r\n${text}`,
      )
    }
    if (
      req.headers.origin !== undefined ||
      !this.http ||
      req.headers.host !== `127.0.0.1:${this.http.port}`
    )
      return deny(403, 'Forbidden')
    if (
      (req.url ?? '').split('?')[0] !== NATIVE_BRIDGE_PATH ||
      req.headers.upgrade?.toLowerCase() !== BRIDGE_UPGRADE
    )
      return deny(404, 'Not found')
    if (req.headers[BRIDGE_AGENT_HEADER] !== undefined) return deny(403, 'Forbidden')
    if (!this.authorized(req.headers.authorization)) return deny(401, 'Unauthorized')
    void this.bridges.open({
      socket,
      head,
      grantKey: this.grant.sessionId,
      createServer: async () => this.createMcpServer(await (this.sdkPromise ??= loadSdk())),
      isGrantAlive: () => !this.closed,
      log: noop,
      maxPerGrant: SESSIONS_PER_GRANT,
    })
  }
}

/** Runs the single-session NDJSON stdin/stdout control loop driven by Rust. */
export async function runNativeToolsStdio(
  stdin: Readable,
  stdout: Writable,
  mcpStdio?: { input: Readable; output: Writable },
): Promise<void> {
  let adapter: NativeToolsAdapter | null = null
  const send = (frame: NativeToolsOutbound) => {
    if (!stdout.destroyed && !stdout.writableEnded) stdout.write(`${JSON.stringify(frame)}\n`)
  }
  const emitError = (err: unknown) =>
    send({
      v: 1,
      op: 'error',
      code: err instanceof NativeToolsError ? err.code : 'internal_error',
      message: err instanceof NativeToolsError ? err.message : 'Native tool request failed',
    })
  stdin.setEncoding('utf8')
  let buffered = ''
  try {
    for await (const chunk of stdin) {
      buffered += String(chunk)
      for (let nl = buffered.indexOf('\n'); nl >= 0; nl = buffered.indexOf('\n')) {
        const line = buffered.slice(0, nl).trim()
        buffered = buffered.slice(nl + 1)
        if (!line) continue
        if (Buffer.byteLength(line, 'utf8') > MAX_CONTROL_LINE_BYTES)
          fail('invalid_request', 'Control frame too large')
        let msg: unknown = null
        try {
          msg = JSON.parse(line)
        } catch {
          fail('invalid_request', 'Invalid JSON frame')
        }
        if (!isRecord(msg) || msg.v !== NATIVE_TOOLS_PROTOCOL_VERSION || typeof msg.op !== 'string')
          fail('invalid_request', 'Invalid protocol envelope')
        if (msg.op === 'setup') {
          if (adapter) fail('already_started', 'Session already initialized')
          adapter = new NativeToolsAdapter(validateNativeGrantRequest(msg), send, mcpStdio)
          await adapter.start()
        } else if (msg.op === 'shutdown') {
          await adapter?.close()
          return
        } else if (!adapter) fail('not_ready', 'Received message before setup')
        else if (msg.op === 'updateTools') {
          try {
            await adapter.updateTools(msg)
          } catch (err) {
            emitError(err)
          }
        } else if (msg.op === 'toolResult') {
          try {
            adapter.handleToolResult(msg)
          } catch (err) {
            emitError(err)
          }
        } else fail('invalid_request', `Unsupported op: ${msg.op}`)
      }
      if (Buffer.byteLength(buffered, 'utf8') > MAX_CONTROL_LINE_BYTES)
        fail('invalid_request', 'Control frame too large')
    }
    if (buffered.trim() !== '') fail('invalid_request', 'Truncated frame')
  } catch (err) {
    emitError(err)
  } finally {
    await adapter?.close()
  }
}
