// Pure build-time-only extraction of Oinas's authoritative built-in MCP tool schemas,
// groups, sorted allowed flags, agent/role schema variants, guide pieces, and grant metadata
// for native Rust deserialization. Zero runtime I/O, process side effects, or secrets.

import type { Tool } from '@modelcontextprotocol/sdk/types.js'
import { HARNESS_IDS, type HarnessId } from '@shared/agents'
import {
  BUILTIN_GROUP_SKILL,
  BUILTIN_MCP_PRESETS,
  BUILTIN_SKILL_GROUP,
  KETTU_BUILTIN_GROUPS,
  type BuiltinMcpPresetId,
  type KettuBuiltinGroup,
} from '@shared/kettu-builtin'
import { ANTIGRAVITY } from '../../../src/agent-host/agents/antigravity'
import { CLAUDE_CODE } from '../../../src/agent-host/agents/claude-code'
import { CODEX } from '../../../src/agent-host/agents/codex'
import { OPENCODE } from '../../../src/agent-host/agents/opencode'
import { PI } from '../../../src/agent-host/agents/pi'
import { BROWSER_TOOLS } from '../../../src/agent-host/artifacts/browser-tools'
import { DATA_TOOLS } from '../../../src/agent-host/artifacts/runtime/data-tools'
import {
  ASKING_TOOLS,
  EXTERNAL_EXCLUDED_TOOLS,
  INFRA_TOOLS,
  SERVICE_TOOLS,
  TIERED_TOOLS,
  TOPIC_GROUPS,
  externalInstructions,
  serviceEntry,
} from '../../../src/agent-host/artifacts/service-catalog'
import { TOOL_GROUPS } from '../../../src/agent-host/artifacts/tool-groups'
import { TOOLS as ARTIFACT_TOOLS } from '../../../src/agent-host/artifacts/tools'
import { REPORT_DELIVERY } from '../../../src/agent-host/bots/delivery'
import { ATTACH_REPLY_FILES } from '../../../src/agent-host/bots/reply-file-tools'
import {
  BOT_GUARDED_TOOLS,
  BOT_TOOL_NAMES,
  BOT_TOOLS,
  botToolsForRole,
} from '../../../src/agent-host/bots/tools'
import { COMPUTER_TOOLS } from '../../../src/agent-host/computer/tools'
import { DECISION_TOOLS } from '../../../src/agent-host/decision/tools'
import { DEVICE_TOOLS } from '../../../src/agent-host/devices/tools'
import { FILE_ACCESS_TOOLS } from '../../../src/agent-host/file-access/service'
import { GENUI_TOOLS } from '../../../src/agent-host/genui/tools'
import {
  DIAGRAM_HINT,
  GUIDE_TOOL,
  allKettuSkills,
  guidePrompt,
  guideText,
  guideTool,
  replyCardsPrompt,
  serviceInstructions,
  type GuideFlags,
  type GuideTopic,
} from '../../../src/agent-host/guide/guide'
import { GUIDE_TOPICS, SKILL_SPECS, type PartTopic } from '../../../src/agent-host/guide/topics'
import { INBOX_TOOLS } from '../../../src/agent-host/inbox/tools'
import { EXTENSION_TOOLS } from '../../../src/agent-host/marketplace/extension-tools'
import { MCP_TOOLS } from '../../../src/agent-host/marketplace/mcp-tools'
import { MARKET_TOOLS } from '../../../src/agent-host/marketplace/publish-tools'
import { LIST_SKILLS, SKILL_TOOLS, skillRoute } from '../../../src/agent-host/marketplace/skill-tools'
import {
  isGeminiSchemaClient,
  toGeminiCompatibleInputSchema,
} from '../../../src/agent-host/mcp-schema'
import {
  ENTRY_MEMORY_TOOLS,
  MEMORY_TOOLS,
  memoryToolsFor,
} from '../../../src/agent-host/memory/tools'
import {
  SUGGEST_MARKER_PROMPT,
  SUGGEST_PROMPT,
  SUGGEST_TOOL,
  SUGGEST_TOOLS,
} from '../../../src/agent-host/next-message'
import {
  AGY_BUILTIN_PLAN_VERSION,
  PLAN_PROMPT,
  PLAN_TOOL,
  PLAN_TOOLS,
  isRowWhenFailed,
  isRowlessCall,
} from '../../../src/agent-host/plan-tool'
import { CARD_TOOLS } from '../../../src/agent-host/reply-cards/tools'
import { REPORT_TOOL, REPORT_TOOLS } from '../../../src/agent-host/report-tool'
import { ROUTINE_TOOLS } from '../../../src/agent-host/routines/tools'
import { SERVICE_NAME } from '../../../src/agent-host/service-name'
import {
  SESSION_TOOLS,
  sessionRoleRestrictionNote,
  sessionToolsForRole,
} from '../../../src/agent-host/session-tools/schema'
import { SETTINGS_TOOLS } from '../../../src/agent-host/settings/tools'
import { SSH_TOOLS } from '../../../src/agent-host/ssh/tools'
import {
  TERMINAL_TOOLS,
  TerminalTools,
  type TerminalToolDeps,
} from '../../../src/agent-host/terminals/tools'
import {
  AGY_LAZY_MCP_VERSION,
  CORE_TOOLS,
  FIND,
  FIND_TOOL,
  GATEWAY,
  GATEWAY_TOOL,
  GATEWAY_WITH_SERVERS,
  STEP_CORE_TOOLS,
  tieredList,
} from '../../../src/agent-host/tool-gateway'
import {
  CREATE_WORKFLOW_TOOL,
  GET_TASK_TOOL,
  GET_WORKFLOW_TOOL,
  INSPECT_TOOL_NAMES,
  LIST_TASKS_TOOL,
  STEP_TOOL_NAMES,
  SUGGEST_TOOL_NAMES,
  WORKFLOW_TOOLS,
} from '../../../src/agent-host/workflow/tools'

export const NATIVE_TOOL_CATALOG_SCHEMA_VERSION = 1 as const

const SERVICE_PATH = '/mcp'
const MAX_BODY_BYTES = 16 * 1024 * 1024
const MAX_SESSIONS_PER_GRANT = 8
const MAX_TOOLS_PER_GRANT = 200
const MAX_TOOL_NAME_BYTES = 256
const MAX_DISABLED_GROUPS = 64
const MAX_DISABLED_TOOLS = 256
const TOKEN_PATTERN = '^[A-Za-z0-9_-]{32,256}$'
const SESSION_ID_MAX_CHARS = 256

const WORKER_ONLY_KEYS: ReadonlySet<string> = new Set([
  'token',
  'url',
  'headers',
  'env',
  'command',
  'args',
  'secret',
  'bridgeCommand',
  'transport',
  'callTimeoutMs',
  'sessionId',
  'project',
  'endpoint',
  'mcpServer',
  'toolsRevision',
])

const GEMINI_COMBINATOR_KEYS: ReadonlySet<string> = new Set(['anyOf', 'oneOf', 'allOf', 'not'])
const GEMINI_SCALAR_TYPES: ReadonlySet<string> = new Set([
  'string',
  'number',
  'integer',
  'boolean',
  'array',
  'object',
])

const GUIDE_DESC_PREFIX = "Explains when and how to use Oinas's tools, by topic: "
const UTF8_ENCODER = new TextEncoder()

export interface CatalogTool {
  name: string
  title?: string
  description?: string
  inputSchema: Record<string, unknown>
  outputSchema?: Record<string, unknown>
  annotations?: Record<string, unknown>
  _meta?: Record<string, unknown>
}

export interface ToolVariant {
  tool: CatalogTool
  geminiInputSchema: Record<string, unknown>
}

export type GrantGate =
  | 'agent_skill_route_tools'
  | 'guide_has_enabled_topics'
  | 'host_artifact_data'
  | 'host_artifacts'
  | 'host_bots'
  | 'host_browser'
  | 'host_computer_driver'
  | 'host_decision'
  | 'host_devices'
  | 'host_extensions'
  | 'host_file_access'
  | 'host_genui'
  | 'host_inbox'
  | 'host_market_signed_in'
  | 'host_mcp_library'
  | 'host_reply_cards_on'
  | 'host_reports'
  | 'host_routines'
  | 'host_sessions'
  | 'host_settings'
  | 'host_ssh_configured'
  | 'host_terminals'
  | 'host_workflow_tasks'
  | 'host_workflows'
  | 'not_workflow_step'
  | 'session_answers_channel'
  | 'session_bot_work_worktree'
  | 'session_is_workflow_step'
  | 'session_plan_enabled'
  | 'session_role'
  | 'session_suggest_mode_tool'
  | 'setting_computer_use_enabled'
  | 'setting_memory_or_bot_memory'
  | 'setting_workflow_suggest'
  | 'setting_workflows_enabled'

export type RuntimeProtectionScope = 'always' | 'bot_session' | 'workflow_step'

export type ToolRoleScope =
  | 'bot'
  | 'memory'
  | 'none'
  | 'session'
  | 'workflow_ordinary'
  | 'workflow_step'

export interface ToolGrantPolicy {
  group: KettuBuiltinGroup
  infra: boolean
  asking: boolean
  readOnly: boolean
  dynamicGrant: true
  defaultEnabled: false
  requiredGates: GrantGate[]
  runtimeProtectedIn: RuntimeProtectionScope[]
  roleScoped: ToolRoleScope
  externalAllowed: boolean
}

export interface RuntimeGrantCheck {
  id: string
  scope: 'session_setup' | 'tools_list' | 'tools_call' | 'transport'
  enforcement: string
  affectedGates: GrantGate[]
}

export type SessionRoleId =
  | 'automated_non_user'
  | 'bot_main'
  | 'bot_routine_dispatch'
  | 'bot_work'
  | 'default_unscoped'
  | 'derived_leaf'
  | 'derived_user'
  | 'routine_no_subsessions'
  | 'routine_with_subsessions'
  | 'user'
  | 'user_subsession'

export type BotRoleId =
  | 'automated_none'
  | 'bot_main'
  | 'bot_main_channel'
  | 'bot_work'
  | 'bot_work_channel'
  | 'bot_work_worktree'
  | 'bot_work_worktree_channel'
  | 'default_unscoped'
  | 'derived_user'
  | 'routine_owner'
  | 'user'

export interface SessionRoleVariant {
  toolNames: string[]
  overrides: Record<string, ToolVariant>
  restrictionNote: string | null
}

export interface BotRoleVariant {
  toolNames: string[]
}

export interface MemoryModeVariant {
  toolNames: string[]
  overrides: Record<string, ToolVariant>
}

export interface GuideTopicTexts {
  baseline: string | null
  full: string
  variants?: Record<string, string>
}

export interface GuideSkillEntry {
  name: string
  topic: GuideTopic
  group: KettuBuiltinGroup
  parts: PartTopic[]
  description: string
  text: string
  files: { name: string; text: string }[]
}

export interface NativeToolCatalog {
  schemaVersion: typeof NATIVE_TOOL_CATALOG_SCHEMA_VERSION
  service: {
    name: string
    path: string
    maxBodyBytes: number
    maxSessionsPerGrant: number
    maxToolsPerGrant: number
    maxDisabledGroups: number
    maxDisabledTools: number
    tokenPattern: string
    sessionIdMaxChars: number
    gatewayTool: string
    findTool: string
    guideTool: string
    planTool: string
    suggestTool: string
    reportTool: string
    listSkillsTool: string
  }
  tools: CatalogTool[]
  gatewayTools: {
    gateway: CatalogTool
    gatewayWithServers: CatalogTool
    find: CatalogTool
    tieredGatewayDescriptionPrefix: string
    tieredGatewayDescriptionSuffix: string
  }
  groups: {
    ordered: KettuBuiltinGroup[]
    toolToGroup: Record<string, KettuBuiltinGroup>
    groupToTools: Record<KettuBuiltinGroup, string[]>
    groupToSkill: Record<string, string>
    presets: Record<BuiltinMcpPresetId, KettuBuiltinGroup[]>
    topicToGroup: Record<GuideTopic, KettuBuiltinGroup>
  }
  flags: {
    autoAllowBase: string[]
    autoAllowAll: string[]
    autoAllowConditional: {
      plan: string
      suggestNotMarker: string
      tieredGateway: string
    }
    autoModeAllow: string[]
    asking: string[]
    infra: string[]
    core: string[]
    stepCore: string[]
    tiered: string[]
    externalExcluded: string[]
    alwaysLoad: string[]
    entryMemory: string[]
    agyLazyAlwaysLoad: string[]
    readOnly: string[]
    rowless: string[]
    rowWhenFailed: string[]
    botGuarded: string[]
    stepTools: string[]
    workflowSuggestTools: string[]
    workflowInspectTools: string[]
    workflowTaskTools: string[]
    workflowBaseTools: string[]
    sessionTools: string[]
    botTools: string[]
  }
  variants: {
    agentRules: {
      agyLazyMcpVersion: string
      agyBuiltinPlanVersion: string
      agyAlwaysLoadMetaKey: string
      anthropicAlwaysLoadMetaKey: string
      defersMcpToolsHarnesses: HarnessId[]
      toolGatewayHarnesses: HarnessId[]
      mcpServersByNameHarnesses: HarnessId[]
      folderSkillHarnesses: HarnessId[]
      geminiSchemaHarnesses: HarnessId[]
      customProviderCoreHarnesses: HarnessId[]
    }
    geminiInputSchemas: Record<string, Record<string, unknown>>
    gatewayGeminiInputSchemas: {
      gateway: Record<string, unknown>
      gatewayWithServers: Record<string, unknown>
      find: Record<string, unknown>
    }
    sessionRoles: Record<SessionRoleId, SessionRoleVariant>
    botRoles: Record<BotRoleId, BotRoleVariant>
    memoryModes: {
      full: MemoryModeVariant
      botOnly: MemoryModeVariant
    }
    terminalPasswordOverrides: Record<string, ToolVariant>
  }
  guide: {
    topics: GuideTopic[]
    partTopics: PartTopic[]
    topicDescriptions: Record<string, string>
    toolTitle: string
    toolDescriptionPrefix: string
    toolDescriptionEmpty: string
    prompts: {
      diagramHint: string
      planPrompt: string
      suggestPrompt: string
      suggestMarkerPrompt: string
      replyCards: {
        off: string
        ask: string
        auto: string
      }
    }
    topicTexts: Record<GuideTopic, GuideTopicTexts>
    skills: GuideSkillEntry[]
    instructionPresets: {
      serviceDefaultSafeSkillsOff: string
      serviceDefaultSafeSkillsOn: string
      externalDefaultSafe: string
      guidePromptNoTools: string
    }
  }
  grants: {
    defaultDynamicFlags: {
      computer: false
      market: false
      extensions: false
      suggest: false
      workflows: false
      memory: false
      botMemory: false
      passwords: false
      ssh: false
      devices: false
      fileAccess: false
      replyCards: 'off'
    }
    toolPolicies: Record<string, ToolGrantPolicy>
    runtimeChecksRequired: RuntimeGrantCheck[]
  }
}

const SAFE_DEFAULT_GUIDE_FLAGS: GuideFlags = {
  computer: false,
  market: false,
  extensions: false,
  suggest: false,
  workflows: false,
  memory: false,
  passwords: false,
  ssh: false,
  devices: false,
  fileAccess: false,
  replyCards: 'off',
}

const ALL_ENABLED_GUIDE_FLAGS: GuideFlags = {
  computer: true,
  market: true,
  extensions: true,
  suggest: true,
  workflows: true,
  memory: true,
  passwords: true,
  ssh: true,
  devices: true,
  fileAccess: true,
  replyCards: 'auto',
}

const EMPTY_GUIDE_FLAGS: GuideFlags = {
  ...SAFE_DEFAULT_GUIDE_FLAGS,
  disabledGroups: [...KETTU_BUILTIN_GROUPS],
}

const KNOWN_AGENT_DEFS = [CLAUDE_CODE, CODEX, PI, ANTIGRAVITY, OPENCODE] as const

const SESSION_ROLE_CASES: ReadonlyArray<
  readonly [SessionRoleId, Parameters<typeof sessionToolsForRole>[0]]
> = [
  ['automated_non_user', { origin: 'task', isDerived: false }],
  ['bot_main', { origin: 'bot_main', isDerived: false }],
  [
    'bot_routine_dispatch',
    { origin: 'routine', isDerived: false, routineAllowSubsessions: true, isBotRoutine: true },
  ],
  ['bot_work', { origin: 'bot_work', isDerived: false }],
  ['default_unscoped', { origin: null, isDerived: false }],
  ['derived_leaf', { origin: 'task', isDerived: true }],
  ['derived_user', { origin: 'user', isDerived: true }],
  ['routine_no_subsessions', { origin: 'routine', isDerived: false, routineAllowSubsessions: false }],
  [
    'routine_with_subsessions',
    { origin: 'routine', isDerived: false, routineAllowSubsessions: true, isBotRoutine: false },
  ],
  ['user', { origin: 'user', isDerived: false, isSubsession: false }],
  ['user_subsession', { origin: 'user', isDerived: false, isSubsession: true }],
]

const BOT_ROLE_CASES: ReadonlyArray<readonly [BotRoleId, Parameters<typeof botToolsForRole>[0]]> = [
  ['automated_none', { origin: 'task', isDerived: false }],
  ['bot_main', { origin: 'bot_main', isDerived: false, answersChannel: false }],
  ['bot_main_channel', { origin: 'bot_main', isDerived: false, answersChannel: true }],
  ['bot_work', { origin: 'bot_work', isDerived: false, hasWorktree: false, answersChannel: false }],
  [
    'bot_work_channel',
    { origin: 'bot_work', isDerived: false, hasWorktree: false, answersChannel: true },
  ],
  [
    'bot_work_worktree',
    { origin: 'bot_work', isDerived: false, hasWorktree: true, answersChannel: false },
  ],
  [
    'bot_work_worktree_channel',
    { origin: 'bot_work', isDerived: false, hasWorktree: true, answersChannel: true },
  ],
  ['default_unscoped', { origin: null, isDerived: false }],
  ['derived_user', { origin: 'user', isDerived: true }],
  [
    'routine_owner',
    { origin: 'routine', isDerived: false, isSubsession: false, routineOwnerTurn: true },
  ],
  ['user', { origin: 'user', isDerived: false, isSubsession: false }],
]

const RUNTIME_CHECKS_REQUIRED: readonly RuntimeGrantCheck[] = [
  {
    id: 'loopback_auth_and_session_binding',
    scope: 'transport',
    enforcement:
      'Bind strictly to 127.0.0.1:0, validate Host header and reject Origin, verify per-session cryptographic token in constant time, and enforce max sessions and request body bounds.',
    affectedGates: [],
  },
  {
    id: 'explicit_host_capability_and_settings_gates',
    scope: 'session_setup',
    enforcement:
      'Enable dynamic tool families only when both the host service/driver is present and the corresponding user setting/account/vault gate is active (never enable dynamic grants by default).',
    affectedGates: [
      'host_artifact_data',
      'host_artifacts',
      'host_bots',
      'host_browser',
      'host_computer_driver',
      'host_decision',
      'host_devices',
      'host_extensions',
      'host_file_access',
      'host_genui',
      'host_inbox',
      'host_market_signed_in',
      'host_mcp_library',
      'host_reply_cards_on',
      'host_reports',
      'host_routines',
      'host_sessions',
      'host_settings',
      'host_ssh_configured',
      'host_terminals',
      'host_workflow_tasks',
      'host_workflows',
      'setting_computer_use_enabled',
      'setting_memory_or_bot_memory',
      'setting_workflow_suggest',
      'setting_workflows_enabled',
    ],
  },
  {
    id: 'builtin_mcp_filter_and_runtime_protections',
    scope: 'session_setup',
    enforcement:
      'Apply user disabledGroups and disabledTools from settings.mcp.kettu, validate against known groups/tools, keep infra tools enabled, preserve workflow step tools in step sessions, preserve bot and session tools in Bot sessions, and fail closed if zero granted tools remain.',
    affectedGates: ['guide_has_enabled_topics', 'session_is_workflow_step', 'session_role'],
  },
  {
    id: 'session_and_bot_role_projection',
    scope: 'tools_list',
    enforcement:
      'Select exact sessionRoles and botRoles subsets, apply start_session role overrides, gate attach_reply_files on answersChannel and report_delivery on Bot worktree, and enforce the same role checks again on tools/call.',
    affectedGates: ['session_answers_channel', 'session_bot_work_worktree', 'session_role'],
  },
  {
    id: 'workflow_step_isolation',
    scope: 'tools_list',
    enforcement:
      'Expose report_step and pick_step_agents only in workflow step sessions and hide ordinary workflow tools there; re-verify step binding on tools/call.',
    affectedGates: ['not_workflow_step', 'session_is_workflow_step'],
  },
  {
    id: 'memory_mode_and_empty_index_deferral',
    scope: 'tools_list',
    enforcement:
      'Choose memoryModes.full vs memoryModes.botOnly from live global/project and Bot memory settings, and strip _meta from entryMemory tools once per session when initial memory is empty.',
    affectedGates: ['setting_memory_or_bot_memory'],
  },
  {
    id: 'agent_listing_plan_suggest_skills_and_gemini_projection',
    scope: 'tools_list',
    enforcement:
      'Resolve listing mode (all/core/tiered) from agent harness, CLI version (agy >= 1.5.26), and custom provider status; gate set_plan (agy >= 1.5.18 uses built-in plan), suggest_next_message (tool mode only), skill tools (folder vs tools route), terminal_input password description, and Gemini schema projection by harness or initialize.clientInfo.name.',
    affectedGates: ['agent_skill_route_tools', 'session_plan_enabled', 'session_suggest_mode_tool'],
  },
  {
    id: 'guide_tool_dynamic_topics_and_instructions',
    scope: 'tools_list',
    enforcement:
      'Filter read_kettu_guide topic enum and description to currently enabled groups/skills, omit read_kettu_guide when zero topics remain enabled, and assemble initialize instructions and guide prompts strictly from active flags.',
    affectedGates: ['guide_has_enabled_topics'],
  },
  {
    id: 'call_time_authorization_aside_and_approval_cards',
    scope: 'tools_call',
    enforcement:
      'Authorize every tools/call against the session grant (including unwrapped gateway calls), reject unknown or ungranted tools before side effects, enforce read-only aside/looksOnly sessions, validate tool arguments against canonical JSON Schema, and enforce Kettu confirmation cards and permission modes for asking tools.',
    affectedGates: ['session_role'],
  },
  {
    id: 'external_mcp_exclusions_and_ownership_boundary',
    scope: 'tools_call',
    enforcement:
      'Block all externalExcluded tools on local external MCP connections and enforce external session ownership boundaries before any mutation.',
    affectedGates: [],
  },
]

function cmpAscii(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0
}

function sortUnique<T extends string>(items: Iterable<T>): T[] {
  return [...new Set(items)].sort(cmpAscii)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function normalizeJsonValue(value: unknown, path: string): unknown {
  if (value === null || typeof value === 'string' || typeof value === 'boolean') return value
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) throw new Error(`Non-finite number at ${path}`)
    return value
  }
  if (Array.isArray(value)) {
    return value.map((item, idx) => normalizeJsonValue(item, `${path}[${idx}]`))
  }
  if (isRecord(value)) {
    const out: Record<string, unknown> = {}
    for (const [key, item] of Object.entries(value)) {
      if (item === undefined) continue
      out[key] = normalizeJsonValue(item, `${path}.${key}`)
    }
    return out
  }
  throw new Error(`Unsupported non-JSON value (${typeof value}) at ${path}`)
}

function normalizeTool(tool: Tool): CatalogTool {
  if (typeof tool.name !== 'string' || tool.name.length === 0) {
    throw new Error('Tool is missing a valid name')
  }
  if (!isRecord(tool.inputSchema)) {
    throw new Error(`Tool ${tool.name} is missing an object inputSchema`)
  }
  const out: CatalogTool = {
    name: tool.name,
    inputSchema: normalizeJsonValue(tool.inputSchema, `${tool.name}.inputSchema`) as Record<
      string,
      unknown
    >,
  }
  if (tool.title !== undefined) out.title = tool.title
  if (tool.description !== undefined) out.description = tool.description
  if (tool.outputSchema !== undefined) {
    out.outputSchema = normalizeJsonValue(
      tool.outputSchema,
      `${tool.name}.outputSchema`,
    ) as Record<string, unknown>
  }
  if (tool.annotations !== undefined) {
    out.annotations = normalizeJsonValue(tool.annotations, `${tool.name}.annotations`) as Record<
      string,
      unknown
    >
  }
  if (tool._meta !== undefined) {
    out._meta = normalizeJsonValue(tool._meta, `${tool.name}._meta`) as Record<string, unknown>
  }
  return out
}

function geminiSchemaOf(tool: Tool): Record<string, unknown> {
  return normalizeJsonValue(
    toGeminiCompatibleInputSchema(tool.inputSchema),
    `${tool.name}.geminiInputSchema`,
  ) as Record<string, unknown>
}

function makeToolVariant(tool: Tool): ToolVariant {
  return {
    tool: normalizeTool(tool),
    geminiInputSchema: geminiSchemaOf(tool),
  }
}

function sortRecord<V>(entries: Iterable<readonly [string, V]>): Record<string, V> {
  const sorted = [...entries].sort(([a], [b]) => cmpAscii(a, b))
  return Object.fromEntries(sorted)
}

function extractTieredGatewayTemplate(): { prefix: string; suffix: string } {
  const sentinelA = '__KETTU_TIERED_A__'
  const sentinelB = '__KETTU_TIERED_B__'
  const listed = tieredList(
    [
      { name: sentinelA, inputSchema: { type: 'object' } },
      { name: sentinelB, inputSchema: { type: 'object' } },
    ],
    () => true,
  )
  const gateway = listed.find((tool) => tool.name === GATEWAY_TOOL)
  const desc = gateway?.description ?? ''
  const parts = desc.split(`${sentinelA}, ${sentinelB}`)
  if (parts.length !== 2) {
    throw new Error('Could not extract tiered gateway description template from tieredList')
  }
  return { prefix: parts[0]!, suffix: parts[1]! }
}

function extractGuideTopicDescriptions(
  partTopics: readonly PartTopic[],
): Record<string, string> {
  const partSet = new Set<string>(partTopics)
  const nonPartTopics = GUIDE_TOPICS.filter((topic) => !partSet.has(topic))
  const entries: [string, string][] = []
  for (const topic of nonPartTopics) {
    const group = TOPIC_GROUPS[topic]
    if (!group) throw new Error(`Missing TOPIC_GROUPS mapping for guide topic ${topic}`)
    const isolatedFlags: GuideFlags = {
      ...ALL_ENABLED_GUIDE_FLAGS,
      disabledGroups: KETTU_BUILTIN_GROUPS.filter((candidate) => candidate !== group),
    }
    const desc = guideTool(isolatedFlags).description ?? ''
    if (!desc.startsWith(GUIDE_DESC_PREFIX) || !desc.endsWith('.')) {
      throw new Error(`Unexpected guideTool description format for topic ${topic}`)
    }
    entries.push([topic, desc.slice(GUIDE_DESC_PREFIX.length, -1)])
  }
  const fullDesc = guideTool(ALL_ENABLED_GUIDE_FLAGS).description ?? ''
  const reconstructed = `${GUIDE_DESC_PREFIX}${entries.map(([, label]) => label).join('; ')}.`
  if (reconstructed !== fullDesc) {
    throw new Error('Extracted guide topic descriptions do not match guideTool(allFlags)')
  }
  return sortRecord(entries)
}

function buildToolGrantPolicies(
  tools: readonly CatalogTool[],
  toolToGroup: Readonly<Record<string, KettuBuiltinGroup>>,
): Record<string, ToolGrantPolicy> {
  const gateMap = new Map<string, { gates: GrantGate[]; roleScoped: ToolRoleScope }>()
  const assign = (
    list: readonly Pick<Tool, 'name'>[],
    gates: readonly GrantGate[],
    roleScoped: ToolRoleScope = 'none',
  ) => {
    for (const item of list) {
      gateMap.set(item.name, { gates: sortUnique(gates), roleScoped })
    }
  }

  assign([{ name: GUIDE_TOOL }], ['guide_has_enabled_topics'])
  assign(SKILL_TOOLS, ['agent_skill_route_tools'])
  assign(SUGGEST_TOOLS, ['session_suggest_mode_tool'])
  assign(FILE_ACCESS_TOOLS, ['host_file_access'])
  assign(PLAN_TOOLS, ['session_plan_enabled'])
  assign(REPORT_TOOLS, ['host_reports'])
  assign(ARTIFACT_TOOLS, ['host_artifacts'])
  assign(DATA_TOOLS, ['host_artifact_data'])
  assign(SESSION_TOOLS, ['host_sessions', 'session_role'], 'session')
  assign(BROWSER_TOOLS, ['host_browser'])
  assign(DEVICE_TOOLS, ['host_devices'])
  assign(TERMINAL_TOOLS, ['host_terminals'])
  assign(COMPUTER_TOOLS, ['host_computer_driver', 'setting_computer_use_enabled'])
  assign(MEMORY_TOOLS, ['setting_memory_or_bot_memory'], 'memory')
  assign(MARKET_TOOLS, ['host_market_signed_in'])
  assign(EXTENSION_TOOLS, ['host_extensions'])
  assign(SETTINGS_TOOLS, ['host_settings'])
  assign(ROUTINE_TOOLS, ['host_routines'])
  assign(MCP_TOOLS, ['host_mcp_library'])
  assign(GENUI_TOOLS, ['host_genui'])
  assign(CARD_TOOLS, ['host_reply_cards_on'])
  assign(DECISION_TOOLS, ['host_decision'])
  assign(INBOX_TOOLS, ['host_inbox'])
  assign(SSH_TOOLS, ['host_ssh_configured'])

  for (const tool of WORKFLOW_TOOLS) {
    if (STEP_TOOL_NAMES.includes(tool.name)) {
      gateMap.set(tool.name, {
        gates: sortUnique<GrantGate>(['host_workflows', 'session_is_workflow_step']),
        roleScoped: 'workflow_step',
      })
    } else if (SUGGEST_TOOL_NAMES.includes(tool.name)) {
      gateMap.set(tool.name, {
        gates: sortUnique<GrantGate>([
          'host_workflows',
          'not_workflow_step',
          'setting_workflows_enabled',
          'setting_workflow_suggest',
        ]),
        roleScoped: 'workflow_ordinary',
      })
    } else if (tool.name === LIST_TASKS_TOOL || tool.name === GET_TASK_TOOL) {
      gateMap.set(tool.name, {
        gates: sortUnique<GrantGate>([
          'host_workflows',
          'host_workflow_tasks',
          'not_workflow_step',
          'setting_workflows_enabled',
        ]),
        roleScoped: 'workflow_ordinary',
      })
    } else {
      gateMap.set(tool.name, {
        gates: sortUnique<GrantGate>([
          'host_workflows',
          'not_workflow_step',
          'setting_workflows_enabled',
        ]),
        roleScoped: 'workflow_ordinary',
      })
    }
  }

  for (const tool of BOT_TOOLS) {
    const gates: GrantGate[] = ['host_bots', 'session_role']
    if (tool.name === ATTACH_REPLY_FILES) gates.push('session_answers_channel')
    if (tool.name === REPORT_DELIVERY) gates.push('session_bot_work_worktree')
    gateMap.set(tool.name, { gates: sortUnique(gates), roleScoped: 'bot' })
  }

  const sessionSet = new Set(SESSION_TOOLS.map((tool) => tool.name))
  const botSet = new Set<string>(BOT_TOOL_NAMES)
  const stepSet = new Set<string>(STEP_TOOL_NAMES)

  const entries: [string, ToolGrantPolicy][] = []
  for (const tool of tools) {
    const group = toolToGroup[tool.name]
    if (!group) throw new Error(`Missing TOOL_GROUPS entry for ${tool.name}`)
    const spec = gateMap.get(tool.name)
    if (!spec || spec.gates.length === 0) {
      throw new Error(`Missing explicit grant policy for ${tool.name}`)
    }
    const protectedIn: RuntimeProtectionScope[] = []
    if (INFRA_TOOLS.has(tool.name)) protectedIn.push('always')
    if (stepSet.has(tool.name)) protectedIn.push('workflow_step')
    if (botSet.has(tool.name) || sessionSet.has(tool.name)) protectedIn.push('bot_session')

    entries.push([
      tool.name,
      {
        group,
        infra: INFRA_TOOLS.has(tool.name),
        asking: ASKING_TOOLS.has(tool.name),
        readOnly: tool.annotations?.readOnlyHint === true,
        dynamicGrant: true,
        defaultEnabled: false,
        requiredGates: spec.gates,
        runtimeProtectedIn: sortUnique(protectedIn),
        roleScoped: spec.roleScoped,
        externalAllowed: !EXTERNAL_EXCLUDED_TOOLS.has(tool.name),
      },
    ])
  }
  return sortRecord(entries)
}

function validateToolShape(tool: CatalogTool): void {
  if (
    typeof tool.name !== 'string' ||
    tool.name.length === 0 ||
    UTF8_ENCODER.encode(tool.name).length > MAX_TOOL_NAME_BYTES ||
    /[\s\p{Cc}]/u.test(tool.name)
  ) {
    throw new Error(`Invalid tool name: ${String(tool.name)}`)
  }
  if (!isRecord(tool.inputSchema)) {
    throw new Error(`Tool ${tool.name} inputSchema must be a plain object`)
  }
  if (tool.title !== undefined && typeof tool.title !== 'string') {
    throw new Error(`Tool ${tool.name} title must be a string`)
  }
  if (tool.description !== undefined && typeof tool.description !== 'string') {
    throw new Error(`Tool ${tool.name} description must be a string`)
  }
  for (const key of ['outputSchema', 'annotations', '_meta'] as const) {
    if (tool[key] !== undefined && !isRecord(tool[key])) {
      throw new Error(`Tool ${tool.name} ${key} must be a plain object`)
    }
  }
  for (const key of Object.keys(tool)) {
    if (WORKER_ONLY_KEYS.has(key)) {
      throw new Error(`Worker-only field ${key} leaked onto tool ${tool.name}`)
    }
  }
}

function validateGeminiSchemaNode(node: unknown, path: string, isRoot = false): void {
  if (!isRecord(node)) throw new Error(`Gemini schema at ${path} must be an object`)
  for (const key of GEMINI_COMBINATOR_KEYS) {
    if (key in node) throw new Error(`Gemini schema combinator ${key} forbidden at ${path}`)
  }
  if (typeof node.type !== 'string' || !GEMINI_SCALAR_TYPES.has(node.type)) {
    throw new Error(`Gemini schema at ${path} must have scalar string type`)
  }
  if (isRoot && node.type !== 'object') {
    throw new Error(`Gemini root inputSchema at ${path} must have type "object"`)
  }
  if (node.type === 'array') {
    validateGeminiSchemaNode(node.items, `${path}.items`, false)
  }
  if (node.type === 'object' && isRecord(node.properties)) {
    for (const [propName, propSchema] of Object.entries(node.properties)) {
      validateGeminiSchemaNode(propSchema, `${path}.properties.${propName}`, false)
    }
  }
  if (node.type === 'object' && isRecord(node.additionalProperties)) {
    validateGeminiSchemaNode(node.additionalProperties, `${path}.additionalProperties`, false)
  }
}

function assertSortedUnique(values: readonly string[], label: string): void {
  for (let i = 0; i < values.length; i++) {
    if (typeof values[i] !== 'string' || values[i]!.length === 0) {
      throw new Error(`${label}[${i}] must be a non-empty string`)
    }
    if (i > 0 && cmpAscii(values[i - 1]!, values[i]!) >= 0) {
      throw new Error(`${label} must be strictly sorted and unique at index ${i}`)
    }
  }
}

/** Validates structural, ordering, Gemini-schema, and grant invariants; fails closed on drift. */
export function validateNativeToolCatalog(catalog: NativeToolCatalog): void {
  if (catalog.schemaVersion !== NATIVE_TOOL_CATALOG_SCHEMA_VERSION) {
    throw new Error(`Unsupported catalog schemaVersion: ${String(catalog.schemaVersion)}`)
  }
  for (const key of Object.keys(catalog)) {
    if (WORKER_ONLY_KEYS.has(key)) throw new Error(`Worker-only top-level field: ${key}`)
  }

  const toolNames = new Set<string>()
  for (let i = 0; i < catalog.tools.length; i++) {
    const tool = catalog.tools[i]!
    validateToolShape(tool)
    if (toolNames.has(tool.name)) throw new Error(`Duplicate tool in catalog: ${tool.name}`)
    if (i > 0 && cmpAscii(catalog.tools[i - 1]!.name, tool.name) >= 0) {
      throw new Error(`Catalog tools must be sorted by name at ${tool.name}`)
    }
    toolNames.add(tool.name)
    const geminiSchema = catalog.variants.geminiInputSchemas[tool.name]
    if (!geminiSchema) throw new Error(`Missing Gemini schema for ${tool.name}`)
    validateGeminiSchemaNode(geminiSchema, `geminiInputSchemas.${tool.name}`, true)
  }

  validateToolShape(catalog.gatewayTools.gateway)
  validateToolShape(catalog.gatewayTools.gatewayWithServers)
  validateToolShape(catalog.gatewayTools.find)
  validateGeminiSchemaNode(catalog.variants.gatewayGeminiInputSchemas.gateway, 'gateway', true)
  validateGeminiSchemaNode(
    catalog.variants.gatewayGeminiInputSchemas.gatewayWithServers,
    'gatewayWithServers',
    true,
  )
  validateGeminiSchemaNode(catalog.variants.gatewayGeminiInputSchemas.find, 'find', true)

  for (const [name, group] of TOOL_GROUPS) {
    if (!toolNames.has(name)) {
      throw new Error(`TOOL_GROUPS entry ${name} (${group}) missing from extracted tools`)
    }
    if (catalog.groups.toolToGroup[name] !== group) {
      throw new Error(`Group mismatch for ${name}`)
    }
  }
  for (const name of toolNames) {
    if (!catalog.groups.toolToGroup[name]) throw new Error(`Tool ${name} has no group`)
    const policy = catalog.grants.toolPolicies[name]
    if (!policy) throw new Error(`Tool ${name} has no grant policy`)
    if (policy.defaultEnabled !== false || policy.dynamicGrant !== true) {
      throw new Error(`Tool ${name} must not unconditionally enable dynamic grants`)
    }
    assertSortedUnique(policy.requiredGates, `toolPolicies.${name}.requiredGates`)
    if (policy.requiredGates.length === 0) {
      throw new Error(`Tool ${name} must declare at least one requiredGate`)
    }
  }

  const flagLists: readonly [string, readonly string[]][] = [
    ['autoAllowBase', catalog.flags.autoAllowBase],
    ['autoAllowAll', catalog.flags.autoAllowAll],
    ['autoModeAllow', catalog.flags.autoModeAllow],
    ['asking', catalog.flags.asking],
    ['infra', catalog.flags.infra],
    ['core', catalog.flags.core],
    ['stepCore', catalog.flags.stepCore],
    ['tiered', catalog.flags.tiered],
    ['externalExcluded', catalog.flags.externalExcluded],
    ['alwaysLoad', catalog.flags.alwaysLoad],
    ['entryMemory', catalog.flags.entryMemory],
    ['agyLazyAlwaysLoad', catalog.flags.agyLazyAlwaysLoad],
    ['readOnly', catalog.flags.readOnly],
    ['rowless', catalog.flags.rowless],
    ['rowWhenFailed', catalog.flags.rowWhenFailed],
    ['botGuarded', catalog.flags.botGuarded],
    ['stepTools', catalog.flags.stepTools],
    ['workflowSuggestTools', catalog.flags.workflowSuggestTools],
    ['workflowInspectTools', catalog.flags.workflowInspectTools],
    ['workflowTaskTools', catalog.flags.workflowTaskTools],
    ['workflowBaseTools', catalog.flags.workflowBaseTools],
    ['sessionTools', catalog.flags.sessionTools],
    ['botTools', catalog.flags.botTools],
  ]
  const gatewayNames = new Set([GATEWAY_TOOL, FIND_TOOL])
  for (const [label, list] of flagLists) {
    assertSortedUnique(list, `flags.${label}`)
    for (const name of list) {
      if (!toolNames.has(name) && !gatewayNames.has(name)) {
        throw new Error(`Unknown tool ${name} in flags.${label}`)
      }
    }
  }

  for (const [key, value] of Object.entries(catalog.grants.defaultDynamicFlags)) {
    if (key === 'replyCards') {
      if (value !== 'off') throw new Error('defaultDynamicFlags.replyCards must default to "off"')
    } else if (value !== false) {
      throw new Error(`defaultDynamicFlags.${key} must default to false`)
    }
  }

  for (const [roleId, role] of Object.entries(catalog.variants.sessionRoles)) {
    assertSortedUnique(role.toolNames, `sessionRoles.${roleId}.toolNames`)
    for (const [toolName, variant] of Object.entries(role.overrides)) {
      validateToolShape(variant.tool)
      validateGeminiSchemaNode(
        variant.geminiInputSchema,
        `sessionRoles.${roleId}.overrides.${toolName}`,
        true,
      )
    }
  }
  for (const [roleId, role] of Object.entries(catalog.variants.botRoles)) {
    assertSortedUnique(role.toolNames, `botRoles.${roleId}.toolNames`)
  }
  for (const [toolName, variant] of Object.entries(
    catalog.variants.memoryModes.botOnly.overrides,
  )) {
    validateToolShape(variant.tool)
    validateGeminiSchemaNode(
      variant.geminiInputSchema,
      `memoryModes.botOnly.overrides.${toolName}`,
      true,
    )
  }
  for (const [toolName, variant] of Object.entries(catalog.variants.terminalPasswordOverrides)) {
    validateToolShape(variant.tool)
    validateGeminiSchemaNode(
      variant.geminiInputSchema,
      `terminalPasswordOverrides.${toolName}`,
      true,
    )
  }
}

/** Pure build-time generator extracting Oinas's authoritative built-in MCP catalog for Rust. */
export function buildNativeToolCatalog(): NativeToolCatalog {
  const rawTools = new Map<string, Tool>()
  const sources: readonly (readonly Tool[])[] = [
    [guideTool(ALL_ENABLED_GUIDE_FLAGS)],
    SERVICE_TOOLS,
    SKILL_TOOLS,
    SUGGEST_TOOLS,
    MEMORY_TOOLS,
    MARKET_TOOLS,
    EXTENSION_TOOLS,
    WORKFLOW_TOOLS,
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
  ]
  for (const list of sources) {
    for (const tool of list) {
      if (rawTools.has(tool.name)) {
        throw new Error(`Duplicate authoritative tool declaration: ${tool.name}`)
      }
      rawTools.set(tool.name, tool)
    }
  }

  const sortedRawTools = [...rawTools.values()].sort((a, b) => cmpAscii(a.name, b.name))
  const tools = sortedRawTools.map(normalizeTool)
  const canonicalJsonByName = new Map(tools.map((tool) => [tool.name, JSON.stringify(tool)]))

  const geminiInputSchemas = sortRecord(
    sortedRawTools.map((tool) => [tool.name, geminiSchemaOf(tool)] as const),
  )

  const toolToGroup = sortRecord(
    tools.map((tool) => {
      const group = TOOL_GROUPS.get(tool.name)
      if (!group) throw new Error(`Missing TOOL_GROUPS entry for ${tool.name}`)
      return [tool.name, group] as const
    }),
  )

  const groupToTools = Object.fromEntries(
    KETTU_BUILTIN_GROUPS.map((group) => [
      group,
      tools.filter((tool) => toolToGroup[tool.name] === group).map((tool) => tool.name),
    ]),
  ) as Record<KettuBuiltinGroup, string[]>

  const groupToSkill = sortRecord(
    Object.entries(BUILTIN_GROUP_SKILL).filter(
      (entry): entry is [string, string] => typeof entry[1] === 'string',
    ),
  )

  const presets: Record<BuiltinMcpPresetId, KettuBuiltinGroup[]> = {
    full: [...BUILTIN_MCP_PRESETS.full],
    coding: [...BUILTIN_MCP_PRESETS.coding],
    minimal: [...BUILTIN_MCP_PRESETS.minimal],
  }

  const artifactsSpec = SKILL_SPECS.find((spec) => spec.topic === 'artifacts')
  const partTopics: PartTopic[] = [...(artifactsSpec?.parts ?? [])]
  const partTopicSet = new Set<string>(partTopics)
  const topicToGroup = sortRecord(
    GUIDE_TOPICS.map((topic) => {
      const group = TOPIC_GROUPS[topic] ?? (partTopicSet.has(topic) ? 'artifacts' : undefined)
      if (!group) throw new Error(`Missing group for guide topic ${topic}`)
      return [topic, group] as const
    }),
  ) as Record<GuideTopic, KettuBuiltinGroup>

  // Reuse serviceEntry with build-time placeholders only to extract autoAllow / autoModeAllow.
  // Never emit placeholder URLs, tokens, headers, or worker fields.
  const placeholderUrl = 'http://127.0.0.1:0/mcp'
  const placeholderToken = '0'.repeat(32)
  const [entryBase] = serviceEntry(placeholderUrl, placeholderToken, '', false, 'marker', false)
  const [entryAll] = serviceEntry(placeholderUrl, placeholderToken, '', true, 'tool', true)
  const autoAllowBase = sortUnique(entryBase?.autoAllow ?? [])
  const autoAllowAll = sortUnique(entryAll?.autoAllow ?? [])
  const autoModeAllow = sortUnique(entryAll?.autoModeAllow ?? [])

  const { prefix: tieredPrefix, suffix: tieredSuffix } = extractTieredGatewayTemplate()

  const sessionRoles = Object.fromEntries(
    SESSION_ROLE_CASES.map(([roleId, params]) => {
      const roleTools = sessionToolsForRole(params)
      const overrides: [string, ToolVariant][] = []
      for (const tool of roleTools) {
        const normalized = normalizeTool(tool)
        if (JSON.stringify(normalized) !== canonicalJsonByName.get(tool.name)) {
          overrides.push([tool.name, makeToolVariant(tool)])
        }
      }
      return [
        roleId,
        {
          toolNames: sortUnique(roleTools.map((tool) => tool.name)),
          overrides: sortRecord(overrides),
          restrictionNote: sessionRoleRestrictionNote(params),
        } satisfies SessionRoleVariant,
      ]
    }),
  ) as Record<SessionRoleId, SessionRoleVariant>

  const botRoles = Object.fromEntries(
    BOT_ROLE_CASES.map(([roleId, params]) => [
      roleId,
      {
        toolNames: sortUnique(botToolsForRole(params).map((tool) => tool.name)),
      } satisfies BotRoleVariant,
    ]),
  ) as Record<BotRoleId, BotRoleVariant>

  const botOnlyMemoryTools = memoryToolsFor({ globalProject: false, bot: true })
  const memoryBotOnlyOverrides = sortRecord(
    botOnlyMemoryTools
      .filter((tool) => JSON.stringify(normalizeTool(tool)) !== canonicalJsonByName.get(tool.name))
      .map((tool) => [tool.name, makeToolVariant(tool)] as const),
  )

  const passwordTerminalTools = new TerminalTools({
    passwords: () => true,
  } as unknown as TerminalToolDeps).listed(TERMINAL_TOOLS)
  const terminalPasswordOverrides = sortRecord(
    passwordTerminalTools
      .filter((tool) => JSON.stringify(normalizeTool(tool)) !== canonicalJsonByName.get(tool.name))
      .map((tool) => [tool.name, makeToolVariant(tool)] as const),
  )

  const topicDescriptions = extractGuideTopicDescriptions(partTopics)
  const topicTexts = Object.fromEntries(
    GUIDE_TOPICS.map((topic) => {
      const baseline = guideText(topic, SAFE_DEFAULT_GUIDE_FLAGS)
      const full = guideText(topic, ALL_ENABLED_GUIDE_FLAGS)
      if (full === null) throw new Error(`Expected full guide text for topic ${topic}`)
      const variants: Record<string, string> = {}
      if (topic === 'terminals') {
        const offText = guideText(topic, { ...ALL_ENABLED_GUIDE_FLAGS, passwords: false })
        const onText = guideText(topic, { ...ALL_ENABLED_GUIDE_FLAGS, passwords: true })
        if (offText !== null) variants.passwordsOff = offText
        if (onText !== null) variants.passwordsOn = onText
      } else if (topic === 'workflows') {
        const offText = guideText(topic, { ...ALL_ENABLED_GUIDE_FLAGS, suggest: false })
        const onText = guideText(topic, { ...ALL_ENABLED_GUIDE_FLAGS, suggest: true })
        if (offText !== null) variants.suggestOff = offText
        if (onText !== null) variants.suggestOn = onText
      } else if (topic === 'marketplace') {
        const extOnly = guideText(topic, {
          ...ALL_ENABLED_GUIDE_FLAGS,
          extensions: true,
          market: false,
        })
        const marketOnly = guideText(topic, {
          ...ALL_ENABLED_GUIDE_FLAGS,
          extensions: false,
          market: true,
        })
        if (extOnly !== null) variants.extensionsOnly = extOnly
        if (marketOnly !== null) variants.marketOnly = marketOnly
        variants.both = full
      } else if (topic === 'ssh') {
        const navOff = guideText(topic, {
          ...ALL_ENABLED_GUIDE_FLAGS,
          disabledTools: ['browser_navigate'],
        })
        variants.browserNavigateOn = full
        if (navOff !== null) variants.browserNavigateOff = navOff
      } else if (topic === 'routines') {
        const browserOff = guideText(topic, {
          ...ALL_ENABLED_GUIDE_FLAGS,
          disabledGroups: ['browser'],
        })
        variants.browserOn = full
        if (browserOff !== null) variants.browserOff = browserOff
      }
      const entry: GuideTopicTexts =
        Object.keys(variants).length > 0
          ? { baseline, full, variants: sortRecord(Object.entries(variants)) }
          : { baseline, full }
      return [topic, entry]
    }),
  ) as Record<GuideTopic, GuideTopicTexts>

  const specByName = new Map(SKILL_SPECS.map((spec) => [spec.name, spec]))
  const skills: GuideSkillEntry[] = allKettuSkills(ALL_ENABLED_GUIDE_FLAGS)
    .map((skill) => {
      const spec = specByName.get(skill.name)
      const group = BUILTIN_SKILL_GROUP[skill.name]
      if (!spec || !group) throw new Error(`Missing metadata for built-in skill ${skill.name}`)
      return {
        name: skill.name,
        topic: spec.topic,
        group,
        parts: [...(spec.parts ?? [])],
        description: skill.description,
        text: skill.text,
        files: skill.files.map((file) => ({ name: file.name, text: file.text })),
      }
    })
    .sort((a, b) => cmpAscii(a.name, b.name))

  const emptyGuide = guideTool(EMPTY_GUIDE_FLAGS)
  const toolPolicies = buildToolGrantPolicies(tools, toolToGroup)

  const catalog: NativeToolCatalog = {
    schemaVersion: NATIVE_TOOL_CATALOG_SCHEMA_VERSION,
    service: {
      name: SERVICE_NAME,
      path: SERVICE_PATH,
      maxBodyBytes: MAX_BODY_BYTES,
      maxSessionsPerGrant: MAX_SESSIONS_PER_GRANT,
      maxToolsPerGrant: MAX_TOOLS_PER_GRANT,
      maxDisabledGroups: MAX_DISABLED_GROUPS,
      maxDisabledTools: MAX_DISABLED_TOOLS,
      tokenPattern: TOKEN_PATTERN,
      sessionIdMaxChars: SESSION_ID_MAX_CHARS,
      gatewayTool: GATEWAY_TOOL,
      findTool: FIND_TOOL,
      guideTool: GUIDE_TOOL,
      planTool: PLAN_TOOL,
      suggestTool: SUGGEST_TOOL,
      reportTool: REPORT_TOOL,
      listSkillsTool: LIST_SKILLS,
    },
    tools,
    gatewayTools: {
      gateway: normalizeTool(GATEWAY),
      gatewayWithServers: normalizeTool(GATEWAY_WITH_SERVERS),
      find: normalizeTool(FIND),
      tieredGatewayDescriptionPrefix: tieredPrefix,
      tieredGatewayDescriptionSuffix: tieredSuffix,
    },
    groups: {
      ordered: [...KETTU_BUILTIN_GROUPS],
      toolToGroup,
      groupToTools,
      groupToSkill,
      presets,
      topicToGroup,
    },
    flags: {
      autoAllowBase,
      autoAllowAll,
      autoAllowConditional: {
        plan: PLAN_TOOL,
        suggestNotMarker: SUGGEST_TOOL,
        tieredGateway: GATEWAY_TOOL,
      },
      autoModeAllow,
      asking: sortUnique(ASKING_TOOLS),
      infra: sortUnique(INFRA_TOOLS),
      core: sortUnique(CORE_TOOLS),
      stepCore: sortUnique(STEP_CORE_TOOLS),
      tiered: sortUnique(TIERED_TOOLS),
      externalExcluded: sortUnique(EXTERNAL_EXCLUDED_TOOLS),
      alwaysLoad: sortUnique(
        tools
          .filter(
            (tool) =>
              tool._meta?.['anthropic/alwaysLoad'] === true ||
              tool._meta?.['antigravity/alwaysLoad'] === true,
          )
          .map((tool) => tool.name),
      ),
      entryMemory: sortUnique(ENTRY_MEMORY_TOOLS),
      agyLazyAlwaysLoad: sortUnique([GUIDE_TOOL, LIST_SKILLS, SUGGEST_TOOL]),
      readOnly: sortUnique(
        tools.filter((tool) => tool.annotations?.readOnlyHint === true).map((tool) => tool.name),
      ),
      rowless: sortUnique(
        tools.filter((tool) => isRowlessCall(SERVICE_NAME, tool.name)).map((tool) => tool.name),
      ),
      rowWhenFailed: sortUnique(
        tools.filter((tool) => isRowWhenFailed(SERVICE_NAME, tool.name)).map((tool) => tool.name),
      ),
      botGuarded: sortUnique(BOT_GUARDED_TOOLS),
      stepTools: sortUnique(STEP_TOOL_NAMES),
      workflowSuggestTools: sortUnique(SUGGEST_TOOL_NAMES),
      workflowInspectTools: sortUnique(INSPECT_TOOL_NAMES),
      workflowTaskTools: sortUnique([LIST_TASKS_TOOL, GET_TASK_TOOL]),
      workflowBaseTools: sortUnique([CREATE_WORKFLOW_TOOL, GET_WORKFLOW_TOOL]),
      sessionTools: sortUnique(SESSION_TOOLS.map((tool) => tool.name)),
      botTools: sortUnique(BOT_TOOL_NAMES),
    },
    variants: {
      agentRules: {
        agyLazyMcpVersion: AGY_LAZY_MCP_VERSION,
        agyBuiltinPlanVersion: AGY_BUILTIN_PLAN_VERSION,
        agyAlwaysLoadMetaKey: 'antigravity/alwaysLoad',
        anthropicAlwaysLoadMetaKey: 'anthropic/alwaysLoad',
        defersMcpToolsHarnesses: sortUnique(
          KNOWN_AGENT_DEFS.filter((def) => def.defersMcpTools === true).map((def) => def.id),
        ),
        toolGatewayHarnesses: sortUnique(
          KNOWN_AGENT_DEFS.filter((def) => def.toolGateway === true).map((def) => def.id),
        ),
        mcpServersByNameHarnesses: sortUnique(
          KNOWN_AGENT_DEFS.filter((def) => def.mcpServersByName === true).map((def) => def.id),
        ),
        folderSkillHarnesses: sortUnique(
          HARNESS_IDS.filter((harness) => skillRoute(harness) === 'folder'),
        ),
        geminiSchemaHarnesses: sortUnique(
          HARNESS_IDS.filter((harness) => isGeminiSchemaClient(harness)),
        ),
        customProviderCoreHarnesses: ['claude-code'],
      },
      geminiInputSchemas,
      gatewayGeminiInputSchemas: {
        gateway: geminiSchemaOf(GATEWAY),
        gatewayWithServers: geminiSchemaOf(GATEWAY_WITH_SERVERS),
        find: geminiSchemaOf(FIND),
      },
      sessionRoles,
      botRoles,
      memoryModes: {
        full: {
          toolNames: sortUnique(
            memoryToolsFor({ globalProject: true, bot: true }).map((tool) => tool.name),
          ),
          overrides: {},
        },
        botOnly: {
          toolNames: sortUnique(botOnlyMemoryTools.map((tool) => tool.name)),
          overrides: memoryBotOnlyOverrides,
        },
      },
      terminalPasswordOverrides,
    },
    guide: {
      topics: [...GUIDE_TOPICS],
      partTopics,
      topicDescriptions,
      toolTitle: emptyGuide.title ?? 'Read the Oinas guide',
      toolDescriptionPrefix: GUIDE_DESC_PREFIX,
      toolDescriptionEmpty: emptyGuide.description ?? '',
      prompts: {
        diagramHint: DIAGRAM_HINT,
        planPrompt: PLAN_PROMPT,
        suggestPrompt: SUGGEST_PROMPT,
        suggestMarkerPrompt: SUGGEST_MARKER_PROMPT,
        replyCards: {
          off: replyCardsPrompt('off'),
          ask: replyCardsPrompt('ask'),
          auto: replyCardsPrompt('auto'),
        },
      },
      topicTexts,
      skills,
      instructionPresets: {
        serviceDefaultSafeSkillsOff: serviceInstructions(SAFE_DEFAULT_GUIDE_FLAGS, false, {
          skills: false,
          tiered: false,
        }),
        serviceDefaultSafeSkillsOn: serviceInstructions(SAFE_DEFAULT_GUIDE_FLAGS, false, {
          skills: true,
          tiered: false,
        }),
        externalDefaultSafe: externalInstructions(SAFE_DEFAULT_GUIDE_FLAGS),
        guidePromptNoTools: guidePrompt(SAFE_DEFAULT_GUIDE_FLAGS, false, 'all', {
          hasTools: false,
        }),
      },
    },
    grants: {
      defaultDynamicFlags: {
        computer: false,
        market: false,
        extensions: false,
        suggest: false,
        workflows: false,
        memory: false,
        botMemory: false,
        passwords: false,
        ssh: false,
        devices: false,
        fileAccess: false,
        replyCards: 'off',
      },
      toolPolicies,
      runtimeChecksRequired: RUNTIME_CHECKS_REQUIRED.map((check) => ({
        ...check,
        affectedGates: sortUnique(check.affectedGates),
      })),
    },
  }

  validateNativeToolCatalog(catalog)
  return catalog
}

/** Pure deterministic JSON serializer for build scripts generating Rust catalog artifacts. */
export function serializeNativeToolCatalog(pretty = false): string {
  return JSON.stringify(buildNativeToolCatalog(), null, pretty ? 2 : undefined)
}
