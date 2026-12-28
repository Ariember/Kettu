// Live bots service for GPUI --live mode. Exposes validated Bot CRUD, agent/model/effort options,
// permissions (read/write/commands/full), avatars, project/computer/folder grants, limits, roles,
// collab/notifications, multi-chat & work inspection/cancellation with strict credential-free
// field projection (zero channel secrets, webhook URLs/secrets, or SSH credentials).
import { Buffer } from 'node:buffer'
import type { AgentOptions, HostEvent } from '@shared/agent-host'
import { scopedBotIdForHost } from '@shared/bot-sidebar-dedupe'
import type { RemoteHub } from './live-remote-hub'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { ATTACHMENT_LIMIT, IMAGE_BYTES, MODEL_IMAGE_TYPES } from '@shared/attachments'
import { isBotDeliveryAction, type BotDeliveryAction } from '@shared/bot-delivery'
import { parseBotGroups, type BotGroup, type BotGroupsState } from '@shared/bot-groups'
import {
  MAX_PROJECT_GROUPS,
  isValidProjectGroupId,
  validateProjectGroupName,
} from '@shared/project-groups'
import {
  addBotChats,
  mergeBotChatPages,
  type BotChatPage,
  type BotPageCursor,
} from '@shared/bot-paging'
import {
  BOT_AVATAR_PALETTES,
  BOT_AVATAR_PRESETS,
  BOT_CHAT_TITLE_CHARS,
  BOT_DESCRIPTION_CHARS,
  BOT_HANDLE_RE,
  BOT_INACTIVITY_LIMIT_MAX,
  BOT_INACTIVITY_LIMIT_MIN,
  BOT_MAX_CONCURRENT_MAX,
  BOT_MAX_CONCURRENT_MIN,
  BOT_MAX_DAILY_MAX,
  BOT_MAX_DAILY_MIN,
  BOT_MAX_PRIVATE_EXCEPTIONS,
  BOT_MAX_ROUNDS_MAX,
  BOT_MAX_ROUNDS_MIN,
  BOT_NAME_CHARS,
  BOT_ROLE_CHARS,
  DEFAULT_BOT_LIMITS,
  botAvatarPreset,
  botChatCeiling,
  botChats,
  botDefaultChat,
  botGrantHold,
  botShowsWorkInProjects,
  botSyncMode,
  isBotGrantLevel,
  normalizeBotProjectPath,
  isBotIdleEligible,
  isBotSshGrantLevel,
  isBotSyncMode,
  normalizeBotCollab,
  normalizeBotCreatedBy,
  normalizeBotNotify,
  type BotAvatar,
  type BotAvatarPalette,
  type BotAvatarPreset,
  type BotChanges,
  type BotChannelConnectionState,
  type BotChannelView,
  type BotChat,
  type BotChatStart,
  type BotCollab,
  type BotCreatedBy,
  type BotDraft,
  type BotGrant,
  type BotGrantAsk,
  type BotGrantLevel,
  type BotGrantRef,
  type BotHandoffView,
  type BotHostProjectMode,
  type BotHostTarget,
  type BotLimits,
  type BotNotify,
  type BotRequest,
  type BotRequestSourceKind,
  type BotRequestStatus,
  type BotSshGrantLevel,
  type BotStatus,
  type BotSyncMode,
  type BotTargetAccessDecision,
  type BotView,
} from '@shared/bots'
import {
  EXTERNAL_KEY_CHARS,
  isExternalColor,
  isExternalProvider,
  type ExternalColor,
  type ExternalConnectOptions,
  type ExternalConnectRequest,
  type ExternalConnectState,
  type ExternalProvider,
} from '@shared/external-bots'
import { createRedactor, REDACTED } from '@shared/log/redact'
import { botModeAllowedByCeiling, isRankedHarness, rankedModesOf } from '@shared/permission-modes'
import type { Platform } from '@shared/platform'
import { PortRequestError } from '@shared/port-rpc'
import { isTimeLimit, type TimeLimitMinutes } from '@shared/routines'
import type {
  Attachment,
  BotSshAccessDecision,
  ConfigOption,
  SessionSnapshot,
  SessionStatus,
  SlashCommand,
  ThreadEntry,
  UserContent,
} from '@shared/thread'
import { readJsonFile } from '../../../src/host-services/json-file'
import { sshVaultFile } from '../../../src/host-services/ssh-vault'
import type { ServiceContext } from './live-services'
import {
  LiveBotAvatarService,
  isBotAvatarAction,
  projectBotAvatar,
  type BotAvatarPort,
  type WireAvatarPack,
  type WireAvatarPackItem,
  type WireBotAvatar,
  type WireBotAvatarCrop,
} from './live-bot-avatar'
import { BotMentionsService } from './live-bot-mentions'
import { BotChannelSettings } from './live-bot-channels'
import { BotSpaceService } from './live-bot-space'
import { parseEntryId, PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export type { WireAvatarPack, WireAvatarPackItem, WireBotAvatar, WireBotAvatarCrop }

const MAX_PROJECT_GRANTS = 100
const MAX_FOLDER_GRANTS = 100
const MAX_COMPUTER_GRANTS = 32
const MAX_SSH_GRANTS = 100
const MAX_MCP_TOOL_GRANTS = 100
const MAX_CHAT_TEXT_CHARS = 32_768
const MAX_TRANSCRIPT_ENTRIES = 60
const MAX_ENTRY_TEXT_CHARS = 8_000
const MAX_SUMMARY_CHARS = 400
const MAX_LIST_BOTS = 200
const MAX_LIST_REQUESTS = 300
const MAX_DISPATCH_TITLE_CHARS = 160
const MAX_DISPATCH_PROMPT_CHARS = 32_768
const MAX_COMMANDS = 120
const MAX_RESOURCES_SERVERS = 64
const MAX_RESOURCE_TOOLS = 120
const ROLE_HASH_RE = /^[a-f0-9]{64}$/
const BOT_MCP_IDENTIFIER_RE = /^[^\s*?,;]+$/

const PALETTE_SET = new Set<string>(BOT_AVATAR_PALETTES)
const PRESET_SET = new Set<string>(BOT_AVATAR_PRESETS)
const CHAT_IMAGE_MIME_SET = new Set<string>(MODEL_IMAGE_TYPES)

const REQUEST_STATUSES = new Set<BotRequestStatus>([
  'received',
  'queued',
  'waiting_host',
  'running',
  'waiting_user',
  'approval_timeout',
  'delivered',
  'failed',
  'cancelled',
  'expired',
])

const SOURCE_KINDS = new Set<BotRequestSourceKind>([
  'main',
  'mention',
  'handoff',
  'channel',
  'routine',
  'webhook',
])

const BOT_STATUSES = new Set<BotStatus>(['needs_you', 'running', 'paused', 'idle'])
const CHANNEL_STATES = new Set<BotChannelConnectionState>([
  'off',
  'connecting',
  'connected',
  'reconnecting',
  'error',
])

const LIST_KEYS = new Set(['action'])
const GET_KEYS = new Set(['action', 'botId'])
const AGENT_OPTIONS_KEYS = new Set(['action'])
const CREATE_KEYS = new Set([
  'action',
  'name',
  'handle',
  'description',
  'avatarKind',
  'palette',
  'preset',
  'monogramText',
  'agentId',
  'model',
  'effort',
  'roleMarkdown',
  'chatLevel',
  'projectGrants',
  'computerGrantLevel',
  'computerGrants',
  'folderGrants',
  'sshGrants',
  'mcpToolGrants',
  'limits',
  'showWorkInProjects',
  'syncMode',
  'createdBy',
])
const UPDATE_KEYS = new Set([
  'action',
  'botId',
  'name',
  'handle',
  'description',
  'avatarKind',
  'palette',
  'preset',
  'monogramText',
  'agentId',
  'model',
  'effort',
  'roleMarkdown',
  'expectedRoleHash',
  'chatLevel',
  'grantChanges',
  'limits',
  'notify',
  'collab',
  'showWorkInProjects',
  'syncMode',
])
const DELETE_KEYS = new Set(['action', 'botId', 'keepSessions'])
const GRANT_CHANGES_KEYS = new Set([
  'set',
  'remove',
  'computerLevel',
  'setComputers',
  'removeComputers',
  'setFolders',
  'removeFolders',
  'setSsh',
  'removeSsh',
  'setMcpTools',
  'removeMcpTools',
])
const LIMITS_KEYS = new Set([
  'maxConcurrent',
  'maxDaily',
  'timeLimitMinutes',
  'maxUnattendedRounds',
  'inactivityLimitMinutes',
])
const NOTIFY_KEYS = new Set(['waiting', 'done', 'failed'])
const COLLAB_KEYS = new Set(['acceptHandoffs', 'private', 'exceptions'])
const PAUSE_KEYS = new Set(['action', 'botId', 'paused'])
const NEW_CHAT_KEYS = new Set(['action', 'botId'])
const CHAT_ID_KEYS = new Set(['action', 'botId', 'chatId'])
const RENAME_CHAT_KEYS = new Set(['action', 'botId', 'chatId', 'title'])
const SET_CHAT_LEVEL_KEYS = new Set(['action', 'botId', 'chatId', 'level'])
const SEND_CHAT_KEYS = new Set([
  'action',
  'botId',
  'chatId',
  'text',
  'attachments',
  'start',
  'preparedId',
])
const SEND_CHAT_START_KEYS = new Set(['agentId', 'model', 'effort', 'mode'])
const SEND_ATTACHMENT_PATH_KEYS = new Set(['kind', 'path'])
const SEND_ATTACHMENT_PICTURE_KEYS = new Set(['kind', 'name', 'mimeType', 'dataBase64'])
const CANCEL_CHAT_KEYS = new Set(['action', 'botId', 'sessionId'])
const RESPOND_PERM_KEYS = new Set(['action', 'botId', 'sessionId', 'requestId', 'optionId'])
const DELIVERY_ACTION_KEYS = new Set(['action', 'botId', 'requestId', 'deliveryAction'])
const ANSWER_CHANGE_KEYS = new Set([
  'action',
  'botId',
  'sessionId',
  'entryId',
  'decision',
  'keepSessions',
])
const MAX_TOOL_OUTPUT_CHARS = 2_400
const MAX_TOOL_DIFF_FILES = 4
const MAX_TOOL_DIFF_CHARS = 6_000
const MAX_TOOL_LOCATIONS = 8
const HISTORY_KEYS = new Set(['action', 'botId', 'sessionId'])
const CANCEL_REQ_KEYS = new Set(['action', 'botId', 'requestId'])
const GRANT_INPUT_KEYS = new Set(['hostId', 'hostName', 'path', 'name', 'level'])
const GRANT_REMOVE_OBJ_KEYS = new Set(['hostId', 'path'])
const COMPUTER_GRANT_INPUT_KEYS = new Set(['hostId', 'hostName', 'level'])
const SSH_GRANT_INPUT_KEYS = new Set(['serverId', 'name', 'level'])
const MCP_TOOL_GRANT_INPUT_KEYS = new Set(['server', 'tool'])
const SHOW_KEYS = new Set(['action', 'botId', 'chatSessionId', 'opened'])
const REVEAL_WORKSPACE_KEYS = new Set(['action', 'botId'])
const CHECK_FOLDER_KEYS = new Set(['action', 'hostId', 'path'])
const LIST_CHATS_KEYS = new Set([
  'action',
  'botId',
  'archived',
  'before',
  'limit',
  'chatId',
  'sessionId',
])
const LIST_REQUESTS_KEYS = new Set(['action', 'botId', 'before', 'limit'])
const KEPT_WORK_KEYS = new Set(['action', 'botId'])
const GRANT_CONFIRM_KEYS = new Set(['action', 'botId', 'holdId'])
const LIST_RESOURCES_KEYS = new Set(['action', 'botId', 'force'])
const MOVE_HOME_KEYS = new Set(['action', 'botId', 'hostId'])
const RESET_MAIN_KEYS = new Set(['action', 'botId'])
const PREPARE_CHAT_KEYS = new Set(['action', 'botId', 'chatId', 'start', 'replace'])
const DISCARD_PREPARED_KEYS = new Set(['action', 'botId', 'preparedId'])
const LIST_COMMANDS_KEYS = new Set(['action', 'botId', 'agentId', 'model'])
const DISPATCH_KEYS = new Set([
  'action',
  'botId',
  'targetHostId',
  'projectPath',
  'title',
  'prompt',
  'agentId',
  'model',
  'worktree',
])
const DISMISS_IDLE_KEYS = new Set(['action', 'botIds'])
const ANSWER_GRANT_ASK_KEYS = new Set([
  'action',
  'botId',
  'sessionId',
  'entryId',
  'kind',
  'decision',
  'level',
  'registerProject',
  'unregisterProject',
  'projectMode',
  'projectIndices',
])
const EDIT_CREATE_PROPOSAL_KEYS = new Set(['action', 'botId', 'sessionId', 'entryId'])
const EXPORT_BOT_KEYS = new Set(['action', 'botId'])
const WORK_REQUEST_ID_KEYS = new Set(['action', 'botId', 'requestId'])
const WORK_ARCHIVE_DONE_KEYS = new Set(['action', 'botId'])
const WORK_REQUEST_IDS_KEYS = new Set(['action', 'botId', 'requestIds'])
const COPY_WORK_SESSION_KEYS = new Set(['action', 'botId', 'sessionId'])
const SET_BOT_WORK_VISIBILITY_KEYS = new Set(['action', 'sessionId', 'visibility'])
const SETTLE_CREATE_PROPOSAL_KEYS = new Set(['action', 'sessionId', 'entryId', 'createdBotId'])
const GROUPS_KEYS = new Set(['action'])
const CREATE_GROUP_KEYS = new Set(['action', 'name', 'botIds'])
const RENAME_GROUP_KEYS = new Set(['action', 'id', 'name'])
const DELETE_GROUP_KEYS = new Set(['action', 'id'])
const REORDER_GROUPS_KEYS = new Set(['action', 'ids'])
const SET_GROUP_KEYS = new Set(['action', 'botId', 'groupId'])
const PIN_BOT_KEYS = new Set(['action', 'botId', 'pinned'])
const PIN_GROUP_KEYS = new Set(['action', 'id', 'pinned'])
const EXTERNAL_OPTIONS_KEYS = new Set(['action', 'provider'])
const EXTERNAL_CONNECT_KEYS = new Set([
  'action',
  'provider',
  'botId',
  'name',
  'color',
  'apiKey',
  'ownSignIn',
])
const EXTERNAL_CONNECT_CANCEL_KEYS = new Set(['action', 'connectId'])
const EXTERNAL_RETRY_KEYS = new Set(['action', 'botId'])
const UNKNOWN_METHOD_RE = /unknown method|not implemented|unsupported method/i
const CREATED_BY_KEYS = new Set([
  'kind',
  'at',
  'botId',
  'botName',
  'sessionId',
  'sessionTitle',
  'request',
])
const CURSOR_KEYS = new Set(['at', 'id'])
const MAX_EXPORT_BYTES = 16 * 1024 * 1024

export type WirePageCursor = BotPageCursor

export interface WireBotChatPage {
  openTotal: number
  openBefore: WirePageCursor | null
  archivedTotal: number
  archivedBefore: WirePageCursor | null
  removed: string[]
}

export interface WireBotGrantHold {
  id: string
  kind: 'ssh' | 'channel' | 'webhook'
  label: string
  was: BotGrantLevel | null
  targetId?: string
}

export interface WireBotGrantAsk {
  sessionId: string
  entryId: string
  kind: 'target' | 'ssh' | 'handoff'
  projectName: string | null
  hostId: string | null
  hostName: string
  level: BotGrantLevel
  expiresAt: number
  registerProjectOnly: boolean
  unregisterProjectOnly: boolean
  unregisterProjectCount: number | null
  existingFolderGrantLevel: BotGrantLevel | null
  handoffHandle: string | null
  sshAlias: string | null
  sshLevel: BotSshGrantLevel | null
}

export interface WireBotHandoff {
  id: string
  fromBotId: string | null
  toBotId: string
  title: string
  status: 'running' | 'completed' | 'failed'
  createdAt: number
  endedAt: number | null
}

export interface WireBotRelocation {
  hostId: string | null
  hostName: string | null
  movedAt: number
}

export interface WireBotCreatedBy {
  kind: string
  botId: string | null
  request: string | null
}

export type WireBotErrorKind =
  'usage_limit' | 'worktree' | 'auth' | 'api' | 'timeout' | 'session_lost' | 'expired' | 'failed'

export interface WireBotProjectGrant {
  hostId: string | null
  hostName: string
  path: string
  name: string
  level: BotGrantLevel
}

export interface WireBotComputerGrant {
  hostId: string | null
  hostName: string
  level: BotGrantLevel
}

export interface WireBotSshGrant {
  serverId: string
  name: string
  level: BotSshGrantLevel
  held: boolean
}

export interface WireBotMcpToolGrant {
  server: string
  tool: string
  grantedAt: number | null
}

export interface WireHostTargetProject {
  path: string
  name: string
}

export interface WireHostTarget {
  hostId: string | null
  name: string
  platform: Platform
  online: boolean
  self: boolean
  projects: WireHostTargetProject[]
}

export interface WireSshServerChoice {
  id: string
  alias: string
  host: string
  port: number
  username: string
  tier: 'standard' | 'production'
  remoteOs: string | null
}

export interface WireMcpToolChoice {
  name: string
  description: string
  readOnly: boolean
}

export interface WireMcpServerChoice {
  server: string
  title: string
  builtIn: boolean
  running: boolean
  tools: WireMcpToolChoice[]
}

export interface WireSlashCommand {
  name: string
  description: string
}

export interface WireBotLimits {
  maxConcurrent: number | null
  maxDaily: number | null
  timeLimitMinutes: number | null
  maxUnattendedRounds: number | null
  inactivityLimitMinutes: number | null
}

export interface WireBotChat {
  id: string
  kind: 'main' | 'user' | 'channel'
  sessionId: string | null
  title: string
  isDefault: boolean
  archived: boolean
  level: BotGrantLevel | null
  createdAt: number
  updatedAt: number
  channelTitle?: string
  channelDirect?: boolean
  ceiling?: BotGrantLevel
}

export interface WireBotChannelStatus {
  shortLabel: string
  title: string
  state: BotChannelConnectionState
  enabled: boolean
  conflict: boolean
}

export interface WireBotToolSummary {
  kind: 'skill' | 'mcp'
  id: string
  name: string
  title?: string
}

export interface WireBotExternalSummary {
  provider: string
  color?: string
  receiveOff?: boolean
}

export interface WireBotExternalState {
  state: 'ready' | 'signed_out' | 'unreachable'
  detail: string | null
  accountName: string | null
  syncedAt: number | null
}

export interface WireBot {
  id: string
  name: string
  handle: string
  description: string
  avatar: WireBotAvatar
  agentId: string
  model: string | null
  effort: string | null
  paused: boolean
  status: BotStatus
  unread: boolean
  idleEligible: boolean
  roleMarkdown: string
  roleHash: string | null
  roleChangedAt: number | null
  chatLevel: BotGrantLevel | null
  computerGrantLevel: BotGrantLevel | null
  computerGrants: WireBotComputerGrant[]
  projectGrants: WireBotProjectGrant[]
  folderGrants: WireBotProjectGrant[]
  sshGrants: WireBotSshGrant[]
  mcpToolGrants: WireBotMcpToolGrant[]
  otherGrantCount: number
  mainSessionId: string | null
  defaultChatId: string | null
  chats: WireBotChat[]
  chatPage: WireBotChatPage | null
  grantHolds: WireBotGrantHold[]
  grantAsks: WireBotGrantAsk[]
  handoffs: WireBotHandoff[]
  relocatedTo: WireBotRelocation | null
  createdBy: WireBotCreatedBy | null
  channelChatCount: number
  channels: WireBotChannelStatus[]
  activeCount: number
  needsYouCount: number
  pendingHostCount: number
  todayCount: number
  memoryCount: number
  limits: WireBotLimits
  notify: BotNotify
  collab: BotCollab
  showWorkInProjects: boolean
  syncMode: BotSyncMode
  pinned?: boolean
  ownTools?: WireBotToolSummary[]
  useInstalledTools?: boolean
  external?: WireBotExternalSummary | null
  externalState?: WireBotExternalState | null
  lastActivityAt: number | null
  createdAt: number
  updatedAt: number
}

export interface WireBotRequest {
  id: string
  botId: string
  title: string
  status: BotRequestStatus
  sourceKind: BotRequestSourceKind
  projectName: string
  workspace: boolean
  extraFolder: boolean
  remoteHost: boolean
  agentId: string
  level: BotGrantLevel | null
  sessionId: string | null
  sourceSessionId: string | null
  escalatedSessionId: string | null
  summary: string | null
  errorKind: WireBotErrorKind | null
  createdAt: number
  updatedAt: number
  startedAt: number | null
  endedAt: number | null
  archived: boolean
}

export interface WireTranscriptAttachment {
  name: string
  kind: string
}

export interface WireTranscriptDiff {
  path: string
  added: number
  removed: number
  patch: string
}

export interface WireTranscriptPermissionOption {
  id: string
  name: string
  kind: string
  description?: string
  preferred?: boolean
}

export interface WireTranscriptPermission {
  requestId: string
  risky: boolean
  risk?: 'safe' | 'risky' | 'destructive'
  reason?: string
  options: WireTranscriptPermissionOption[]
}

export interface WireTranscriptDeliveryCheck {
  name: string
  ok: boolean
  count?: number
}

export interface WireTranscriptDeliveryStep {
  kind: string
  state: string
  pr?: number
  into?: string
}

export interface WireTranscriptDelivery {
  summary: string
  rule: string | null
  base: string | null
  added: number | null
  removed: number | null
  files: number | null
  held: boolean
  choice: string | null
  empty: boolean
  passed: boolean
  stopped: boolean
  checks: WireTranscriptDeliveryCheck[]
  steps: WireTranscriptDeliveryStep[]
}

export interface WireTranscriptGrantAsk {
  askKind: 'target' | 'ssh' | 'handoff'
  targetName: string
  hostId: string | null
  hostName: string
  level: string
  reason: string
  production?: boolean
  current?: string
  registerProjectOnly?: boolean
  unregisterProjectOnly?: boolean
  needsScopeSelection?: boolean
  availableProjects?: { name: string; path: string; existing: boolean }[]
  requestedFolder?: boolean
  unregisterProjectCount?: number
  existingFolderGrantLevel?: string | null
  handoffHandle?: string | null
  outcome: string | null
}

export interface WireTranscriptReceiptJob {
  title: string
  projectName: string
  status: string
  sessionId: string | null
}

export interface WireTranscriptBotChange {
  op: string
  botName: string
  handle: string | null
  summary: string | null
  outcome: string | null
  canEditCreate?: boolean
}

export interface WireBotCreateProposalPrefill {
  sessionId: string
  entryId: string
  name: string
  handle: string
  description: string
  avatar:
    | { kind: 'preset'; preset: BotAvatarPreset; palette: BotAvatarPalette }
    | { kind: 'monogram'; text: string; palette: BotAvatarPalette }
  agentId: AgentId
  model: string | null
  effort: string | null
  roleMarkdown: string
  grants: BotGrant[]
  limits: BotLimits
  showWorkInProjects: boolean
  createdBy?: BotCreatedBy
}

export interface WireTranscriptEntry {
  kind:
    | 'user'
    | 'agent'
    | 'tool'
    | 'notice'
    | 'error'
    | 'interactive'
    | 'bot_dispatch'
    | 'bot_delivery'
    | 'bot_target_access'
    | 'bot_ssh_access'
    | 'bot_handoff'
    | 'bot_receipt'
    | 'bot_change'
    | 'bot_work_request'
  id: string
  text: string
  title?: string
  detail?: string
  cause?: string
  status?: string
  streaming?: boolean
  toolKind?: string
  locations?: string[]
  outputSummary?: string
  diffs?: WireTranscriptDiff[]
  attachments?: WireTranscriptAttachment[]
  permission?: WireTranscriptPermission
  permissionOutcome?: string
  needsFullSession?: boolean
  interactiveKind?: string
  requestId?: string
  sessionId?: string | null
  projectName?: string
  branch?: string | null
  delivery?: WireTranscriptDelivery
  grantAsk?: WireTranscriptGrantAsk
  handoffBotName?: string
  handoffBotHandle?: string
  jobs?: WireTranscriptReceiptJob[]
  botChange?: WireTranscriptBotChange
  at: number | null
}

export interface WireOptionChoice {
  value: string
  name: string
}

export interface WireAgentOptions {
  agentId: string
  models: WireOptionChoice[]
  effortsByModel: Record<string, WireOptionChoice[]>
  defaultEfforts: WireOptionChoice[]
  modes: WireOptionChoice[]
}

export interface BotsServiceOptions {
  grantUploadPath?: import('./live-files').UploadPathGranter
  mentionHub?: Pick<RemoteHub, 'list' | 'subscribe' | 'workspacePort' | 'settingsGeneration'>
  remote?: boolean
  /** Optional local host port in remote workspaces for cross-host avatar pack bundle transfer. */
  localPort?: BotAvatarPort
  /** Target host id (`null` for local host). */
  targetHostId?: string | null
  listSshServers?: () => Promise<WireSshServerChoice[]>
}

interface ParsedProjectGrant {
  hostId: string | null
  hostName?: string
  path: string
  name?: string
  level: BotGrantLevel
}

interface ParsedComputerGrant {
  hostId: string | null
  hostName?: string
  level: BotGrantLevel
}

interface ParsedSshGrant {
  serverId: string
  name?: string
  level: BotSshGrantLevel
}

interface ParsedMcpToolGrant {
  server: string
  tool: string
}

interface ParsedRemovePath {
  hostId: string | null
  path: string
}

interface ParsedGrantChanges {
  set: ParsedProjectGrant[]
  remove: ParsedRemovePath[]
  computerLevel?: BotGrantLevel | null
  setComputers: ParsedComputerGrant[]
  removeComputers: Array<string | null>
  setFolders: ParsedProjectGrant[]
  removeFolders: ParsedRemovePath[]
  setSsh: ParsedSshGrant[]
  removeSsh: string[]
  setMcpTools: ParsedMcpToolGrant[]
  removeMcpTools: ParsedMcpToolGrant[]
}

type ParsedChatAttachment =
  | { kind: 'file' | 'image' | 'folder'; path: string }
  | { kind: 'picture'; name: string; mimeType: string; dataBase64: string }

type ParsedRequest =
  | { action: 'list' }
  | { action: 'get'; botId: string }
  | { action: 'agentOptions' }
  | { action: 'listResources'; botId?: string; force: boolean }
  | {
      action: 'create'
      name: string
      handle: string
      description?: string
      avatarKind: 'preset' | 'monogram'
      palette: BotAvatarPalette
      preset: BotAvatarPreset
      monogramText?: string
      agentId: AgentId
      model?: string | null
      effort?: string | null
      roleMarkdown: string
      chatLevel: BotGrantLevel | null | undefined
      projectGrants: ParsedProjectGrant[]
      computerGrantLevel?: BotGrantLevel | null
      computerGrants: ParsedComputerGrant[]
      folderGrants: ParsedProjectGrant[]
      sshGrants: ParsedSshGrant[]
      mcpToolGrants: ParsedMcpToolGrant[]
      limits?: Partial<BotLimits>
      showWorkInProjects?: boolean
      syncMode?: BotSyncMode
      createdBy?: BotCreatedBy
    }
  | {
      action: 'update'
      botId: string
      name?: string
      handle?: string
      description?: string
      avatarKind?: 'preset' | 'monogram'
      palette?: BotAvatarPalette
      preset?: BotAvatarPreset
      monogramText?: string
      agentId?: AgentId
      model?: string | null
      effort?: string | null
      roleMarkdown?: string
      expectedRoleHash?: string
      chatLevel?: BotGrantLevel | null
      grantChanges?: ParsedGrantChanges
      limits?: Partial<BotLimits>
      notify?: Partial<BotNotify>
      collab?: Partial<BotCollab>
      showWorkInProjects?: boolean
      syncMode?: BotSyncMode
    }
  | { action: 'delete'; botId: string; keepSessions: boolean }
  | { action: 'setPaused'; botId: string; paused: boolean }
  | { action: 'newChat'; botId: string }
  | { action: 'renameChat'; botId: string; chatId: string; title: string }
  | { action: 'archiveChat'; botId: string; chatId: string }
  | { action: 'restoreChat'; botId: string; chatId: string }
  | { action: 'deleteChat'; botId: string; chatId: string }
  | { action: 'setDefaultChat'; botId: string; chatId: string }
  | { action: 'setChatLevel'; botId: string; chatId: string; level: BotGrantLevel }
  | {
      action: 'sendChat'
      botId: string
      chatId?: string
      text: string
      attachments?: ParsedChatAttachment[]
      start?: BotChatStart
      preparedId?: string
    }
  | { action: 'cancelChat'; botId: string; sessionId: string }
  | {
      action: 'respondPermission'
      botId: string
      sessionId: string
      requestId: string
      optionId: string
    }
  | {
      action: 'deliveryAction'
      botId: string
      requestId: string
      deliveryAction: BotDeliveryAction
    }
  | {
      action: 'answerBotChange'
      botId: string
      sessionId: string
      entryId: string
      decision: 'confirm' | 'decline'
      keepSessions?: boolean
    }
  | { action: 'chatHistory'; botId: string; sessionId: string }
  | { action: 'cancelRequest'; botId: string; requestId: string }
  | { action: 'show'; botId: string | null; chatSessionId?: string | null; opened?: boolean }
  | { action: 'revealWorkspace'; botId: string }
  | { action: 'checkFolder'; hostId: string | null; path: string }
  | {
      action: 'listChats'
      botId: string
      archived: boolean
      before: WirePageCursor | null
      limit: number
      chatId?: string
      sessionId?: string
    }
  | {
      action: 'listRequests'
      botId: string
      before: WirePageCursor | null
      limit: number
    }
  | { action: 'keptWork'; botId: string }
  | { action: 'grantConfirm'; botId: string; holdId: string }
  | { action: 'moveHome'; botId: string; hostId: string }
  | { action: 'resetMain'; botId: string }
  | {
      action: 'prepareChat'
      botId: string
      chatId?: string
      start?: BotChatStart
      replace: boolean
    }
  | { action: 'discardPrepared'; botId: string; preparedId?: string }
  | { action: 'listCommands'; botId: string; agentId?: AgentId; model?: string | null }
  | {
      action: 'dispatch'
      botId: string
      targetHostId: string | null
      projectPath: string
      title: string
      prompt: string
      agentId?: AgentId
      model?: string | null
      worktree?: boolean
    }
  | { action: 'dismissIdle'; botIds: string[] }
  | {
      action: 'answerGrantAsk'
      botId: string
      sessionId: string
      entryId: string
      kind: 'target' | 'ssh' | 'handoff'
      decision: 'allow_once' | 'allow_permanent' | 'decline'
      level?: BotGrantLevel
      registerProject?: boolean
      unregisterProject?: boolean
      projectMode?: BotHostProjectMode
      projectIndices?: number[]
    }
  | {
      action: 'editBotCreateProposal'
      botId: string
      sessionId: string
      entryId: string
    }
  | { action: 'exportBot'; botId: string }
  | { action: 'retryPending'; botId: string; requestId: string }
  | { action: 'moveToFront'; botId: string; requestId: string }
  | { action: 'archiveDone'; botId: string }
  | { action: 'archiveRequests'; botId: string; requestIds: string[] }
  | { action: 'unarchiveRequests'; botId: string; requestIds: string[] }
  | { action: 'deleteRequests'; botId: string; requestIds: string[] }
  | { action: 'copyAsMySession'; botId?: string; sessionId: string }
  | {
      action: 'setBotWorkVisibility'
      sessionId: string
      visibility: 'bot_private' | 'project'
    }
  | {
      action: 'settleCreateProposal'
      sessionId: string
      entryId: string
      createdBotId: string
    }
  | { action: 'groups' }
  | { action: 'createGroup'; name: string; botIds?: string[] }
  | { action: 'renameGroup'; id: string; name: string }
  | { action: 'deleteGroup'; id: string }
  | { action: 'reorderGroups'; ids: string[] }
  | { action: 'setGroup'; botId: string; groupId: string | null }
  | { action: 'pin'; botId: string; pinned: boolean }
  | { action: 'pinGroup'; id: string; pinned: boolean }
  | { action: 'externalOptions'; provider: ExternalProvider }
  | {
      action: 'externalConnect'
      provider: ExternalProvider
      botId?: string
      name?: string
      color?: ExternalColor
      apiKey?: string
      ownSignIn?: true
    }
  | { action: 'externalConnectCancel'; connectId: string }
  | { action: 'externalRetry'; botId: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(raw: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function isForbiddenMultilineCode(code: number): boolean {
  // Allow tab (0x09), LF (0x0a), CR (0x0d); forbid NUL, other C0/C1 controls, and DEL.
  return (
    code <= 0x08 ||
    code === 0x0b ||
    code === 0x0c ||
    (code >= 0x0e && code <= 0x1f) ||
    (code >= 0x7f && code <= 0x9f)
  )
}

function hasMultilineForbidden(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < value.length ? value.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        i++
        continue
      }
      return true
    }
    if ((code >= 0xdc00 && code <= 0xdfff) || isForbiddenMultilineCode(code)) {
      return true
    }
  }
  return false
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function optNonNegInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function safeId(value: unknown): string {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) throw new PreviewError('invalid_request')
  return id
}

function isRealAgent(agentId: unknown): agentId is AgentId {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) !== 'fake-agent'
}

function folderBasename(projectPath: string): string {
  const trimmed = projectPath.replace(/[\\/]+$/, '')
  if (!trimmed) return projectPath
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  return sep >= 0 ? trimmed.slice(sep + 1) || trimmed : trimmed
}

function cleanSingleLine(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  return value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
    .trim()
    .slice(0, maxLen)
}

function cleanMultiline(value: unknown, maxLen: number): string {
  if (typeof value !== 'string') return ''
  const normalized = value.replace(/\r\n/g, '\n')
  if (!hasMultilineForbidden(normalized)) return normalized.slice(0, maxLen)
  let out = ''
  for (let i = 0; i < normalized.length && out.length < maxLen; i++) {
    const code = normalized.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < normalized.length ? normalized.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += normalized.slice(i, i + 2)
        i++
      }
      continue
    }
    if ((code >= 0xdc00 && code <= 0xdfff) || isForbiddenMultilineCode(code)) {
      continue
    }
    out += normalized[i]!
  }
  return out.slice(0, maxLen)
}

function parseGrantLevel(value: unknown): BotGrantLevel {
  if (!isBotGrantLevel(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parsePalette(value: unknown): BotAvatarPalette {
  if (typeof value !== 'string' || !PALETTE_SET.has(value)) {
    throw new PreviewError('invalid_request')
  }
  return value as BotAvatarPalette
}

function parsePreset(value: unknown): BotAvatarPreset {
  if (typeof value !== 'string' || !PRESET_SET.has(value)) {
    throw new PreviewError('invalid_request')
  }
  return value as BotAvatarPreset
}

function parseMonogramText(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  const chars = [...trimmed]
  if (chars.length < 1 || chars.length > 2) throw new PreviewError('invalid_request')
  return trimmed
}

function parseOptionalModel(value: unknown): string | null {
  if (value === null) return null
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > 160) throw new PreviewError('invalid_request')
  return trimmed
}

function parseOptionalEffort(value: unknown): string | null {
  if (value === null) return null
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > 40) throw new PreviewError('invalid_request')
  return trimmed
}

function parseName(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > BOT_NAME_CHARS) throw new PreviewError('invalid_request')
  return trimmed
}

function parseHandle(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const normalized = value.trim().toLowerCase()
  if (!BOT_HANDLE_RE.test(normalized)) throw new PreviewError('invalid_request')
  return normalized
}

function parseDescription(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  return value.trim().slice(0, BOT_DESCRIPTION_CHARS)
}

function parseRoleMarkdown(value: unknown): string {
  if (typeof value !== 'string' || value.length > BOT_ROLE_CHARS || hasMultilineForbidden(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseFolderPath(value: unknown): string {
  if (typeof value !== 'string' || !value.trim() || value.length > 4_096) {
    throw new PreviewError('invalid_request')
  }
  if (hasControlOrSurrogate(value)) throw new PreviewError('invalid_request')
  return value.trim()
}

function parseOptionalHostId(value: unknown): string | null {
  if (value === undefined || value === null) return null
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > 200 || hasControlOrSurrogate(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseOptionalLabel(value: unknown, maxChars = 120): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  return trimmed ? trimmed.slice(0, maxChars) : undefined
}

function parseCreatedBy(value: unknown): BotCreatedBy {
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  assertAllowedKeys(value, CREATED_BY_KEYS)
  for (const field of ['kind', 'botId', 'botName', 'sessionId', 'sessionTitle', 'request']) {
    const raw = value[field]
    if (raw !== undefined && (typeof raw !== 'string' || hasControlOrSurrogate(raw))) {
      throw new PreviewError('invalid_request')
    }
  }
  const normalized = normalizeBotCreatedBy(value, Date.now())
  if (!normalized) throw new PreviewError('invalid_request')
  return normalized
}

function parseMcpIdentifier(value: unknown, maxLen: number): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen || !BOT_MCP_IDENTIFIER_RE.test(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseProjectGrants(
  raw: unknown,
  resolveProject: (path: unknown) => string,
): ParsedProjectGrant[] {
  if (!Array.isArray(raw) || raw.length > MAX_PROJECT_GRANTS) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedProjectGrant[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, GRANT_INPUT_KEYS)
    const hostId = parseOptionalHostId(item.hostId)
    const hostName = parseOptionalLabel(item.hostName, 120)
    const name = parseOptionalLabel(item.name, 120)
    const level = item.level === undefined ? 'read' : parseGrantLevel(item.level)
    let path: string
    if (hostId === null) {
      try {
        path = resolveProject(item.path)
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'project_unavailable'))
      }
    } else {
      path = parseFolderPath(item.path)
    }
    const key = `${hostId ?? ''}\0${path}`
    if (!seen.has(key)) {
      seen.add(key)
      out.push({
        hostId,
        ...(hostName ? { hostName } : {}),
        path,
        ...(name ? { name } : {}),
        level,
      })
    }
  }
  return out
}

function parseFolderGrants(raw: unknown): ParsedProjectGrant[] {
  if (!Array.isArray(raw) || raw.length > MAX_FOLDER_GRANTS) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedProjectGrant[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, GRANT_INPUT_KEYS)
    const hostId = parseOptionalHostId(item.hostId)
    const hostName = parseOptionalLabel(item.hostName, 120)
    const name = parseOptionalLabel(item.name, 120)
    const level = item.level === undefined ? 'read' : parseGrantLevel(item.level)
    const path = parseFolderPath(item.path)
    const key = `${hostId ?? ''}\0${path}`
    if (!seen.has(key)) {
      seen.add(key)
      out.push({
        hostId,
        ...(hostName ? { hostName } : {}),
        path,
        ...(name ? { name } : {}),
        level,
      })
    }
  }
  return out
}

function parseComputerGrants(raw: unknown): ParsedComputerGrant[] {
  if (!Array.isArray(raw) || raw.length > MAX_COMPUTER_GRANTS) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedComputerGrant[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, COMPUTER_GRANT_INPUT_KEYS)
    const hostId = parseOptionalHostId(item.hostId)
    const hostName = parseOptionalLabel(item.hostName, 120)
    const level = item.level === undefined ? 'read' : parseGrantLevel(item.level)
    const key = hostId ?? ''
    if (!seen.has(key)) {
      seen.add(key)
      out.push({ hostId, ...(hostName ? { hostName } : {}), level })
    }
  }
  return out
}

function parseSshGrants(raw: unknown): ParsedSshGrant[] {
  if (!Array.isArray(raw) || raw.length > MAX_SSH_GRANTS) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedSshGrant[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, SSH_GRANT_INPUT_KEYS)
    const serverId = safeId(item.serverId)
    const name = parseOptionalLabel(item.name, 120)
    let level: BotSshGrantLevel = 'exec'
    if (item.level !== undefined) {
      if (!isBotSshGrantLevel(item.level)) throw new PreviewError('invalid_request')
      level = item.level
    }
    if (!seen.has(serverId)) {
      seen.add(serverId)
      out.push({ serverId, ...(name ? { name } : {}), level })
    }
  }
  return out
}

function parseMcpToolGrants(raw: unknown): ParsedMcpToolGrant[] {
  if (!Array.isArray(raw) || raw.length > MAX_MCP_TOOL_GRANTS) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedMcpToolGrant[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, MCP_TOOL_GRANT_INPUT_KEYS)
    const server = parseMcpIdentifier(item.server, 128)
    const tool = parseMcpIdentifier(item.tool, 256)
    const key = `${server}\0${tool}`
    if (!seen.has(key)) {
      seen.add(key)
      out.push({ server, tool })
    }
  }
  return out
}

function parseRemovePaths(raw: unknown, maxLen: number): ParsedRemovePath[] {
  if (!Array.isArray(raw) || raw.length > maxLen) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedRemovePath[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    let hostId: string | null = null
    let path: string
    if (typeof item === 'string') {
      if (!item || item.length > 32_768 || hasControlOrSurrogate(item)) {
        throw new PreviewError('invalid_request')
      }
      path = item
    } else if (isRecord(item)) {
      assertAllowedKeys(item, GRANT_REMOVE_OBJ_KEYS)
      hostId = parseOptionalHostId(item.hostId)
      path = parseFolderPath(item.path)
    } else {
      throw new PreviewError('invalid_request')
    }
    const key = `${hostId ?? ''}\0${path}`
    if (!seen.has(key)) {
      seen.add(key)
      out.push({ hostId, path })
    }
  }
  return out
}

function parseRemoveHostIds(raw: unknown): Array<string | null> {
  if (!Array.isArray(raw) || raw.length > MAX_COMPUTER_GRANTS) {
    throw new PreviewError('invalid_request')
  }
  const out: Array<string | null> = []
  const seen = new Set<string>()
  for (const item of raw) {
    const hostId = parseOptionalHostId(item)
    const key = hostId ?? ''
    if (!seen.has(key)) {
      seen.add(key)
      out.push(hostId)
    }
  }
  return out
}

function parseIdList(raw: unknown, maxLen: number): string[] {
  if (!Array.isArray(raw) || raw.length > maxLen) {
    throw new PreviewError('invalid_request')
  }
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    const id = safeId(item)
    if (!seen.has(id)) {
      seen.add(id)
      out.push(id)
    }
  }
  return out
}

function parseGrantChanges(
  raw: unknown,
  resolveProject: (path: unknown) => string,
): ParsedGrantChanges {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, GRANT_CHANGES_KEYS)
  const set = raw.set === undefined ? [] : parseProjectGrants(raw.set, resolveProject)
  const remove = raw.remove === undefined ? [] : parseRemovePaths(raw.remove, MAX_PROJECT_GRANTS)
  const setComputers = raw.setComputers === undefined ? [] : parseComputerGrants(raw.setComputers)
  const removeComputers =
    raw.removeComputers === undefined ? [] : parseRemoveHostIds(raw.removeComputers)
  const setFolders = raw.setFolders === undefined ? [] : parseFolderGrants(raw.setFolders)
  const removeFolders =
    raw.removeFolders === undefined ? [] : parseRemovePaths(raw.removeFolders, MAX_FOLDER_GRANTS)
  const setSsh = raw.setSsh === undefined ? [] : parseSshGrants(raw.setSsh)
  const removeSsh = raw.removeSsh === undefined ? [] : parseIdList(raw.removeSsh, MAX_SSH_GRANTS)
  const setMcpTools = raw.setMcpTools === undefined ? [] : parseMcpToolGrants(raw.setMcpTools)
  const removeMcpTools =
    raw.removeMcpTools === undefined ? [] : parseMcpToolGrants(raw.removeMcpTools)
  let computerLevel: BotGrantLevel | null | undefined
  if (raw.computerLevel !== undefined) {
    computerLevel = raw.computerLevel === null ? null : parseGrantLevel(raw.computerLevel)
  }
  if (
    set.length === 0 &&
    remove.length === 0 &&
    setComputers.length === 0 &&
    removeComputers.length === 0 &&
    setFolders.length === 0 &&
    removeFolders.length === 0 &&
    setSsh.length === 0 &&
    removeSsh.length === 0 &&
    setMcpTools.length === 0 &&
    removeMcpTools.length === 0 &&
    computerLevel === undefined
  ) {
    throw new PreviewError('invalid_request')
  }
  return {
    set,
    remove,
    ...(computerLevel !== undefined ? { computerLevel } : {}),
    setComputers,
    removeComputers,
    setFolders,
    removeFolders,
    setSsh,
    removeSsh,
    setMcpTools,
    removeMcpTools,
  }
}

function parseBoundedIntOrNull(value: unknown, min: number, max: number): number | null {
  if (value === null) return null
  if (typeof value !== 'number' || !Number.isInteger(value) || value < min || value > max) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseLimits(raw: unknown): Partial<BotLimits> {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, LIMITS_KEYS)
  const out: Partial<BotLimits> = {}
  let hasAny = false
  if (raw.maxConcurrent !== undefined) {
    out.maxConcurrent = parseBoundedIntOrNull(
      raw.maxConcurrent,
      BOT_MAX_CONCURRENT_MIN,
      BOT_MAX_CONCURRENT_MAX,
    )
    hasAny = true
  }
  if (raw.maxDaily !== undefined) {
    out.maxDaily = parseBoundedIntOrNull(raw.maxDaily, BOT_MAX_DAILY_MIN, BOT_MAX_DAILY_MAX)
    hasAny = true
  }
  if (raw.timeLimitMinutes !== undefined) {
    if (raw.timeLimitMinutes !== null && !isTimeLimit(raw.timeLimitMinutes)) {
      throw new PreviewError('invalid_request')
    }
    out.timeLimitMinutes = raw.timeLimitMinutes as TimeLimitMinutes | null
    hasAny = true
  }
  if (raw.maxUnattendedRounds !== undefined) {
    out.maxUnattendedRounds = parseBoundedIntOrNull(
      raw.maxUnattendedRounds,
      BOT_MAX_ROUNDS_MIN,
      BOT_MAX_ROUNDS_MAX,
    )
    hasAny = true
  }
  if (raw.inactivityLimitMinutes !== undefined) {
    out.inactivityLimitMinutes = parseBoundedIntOrNull(
      raw.inactivityLimitMinutes,
      BOT_INACTIVITY_LIMIT_MIN,
      BOT_INACTIVITY_LIMIT_MAX,
    )
    hasAny = true
  }
  if (!hasAny) throw new PreviewError('invalid_request')
  return out
}

function parseNotify(raw: unknown): Partial<BotNotify> {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, NOTIFY_KEYS)
  const out: Partial<BotNotify> = {}
  let hasAny = false
  for (const key of ['waiting', 'done', 'failed'] as const) {
    if (raw[key] !== undefined) {
      if (typeof raw[key] !== 'boolean') throw new PreviewError('invalid_request')
      out[key] = raw[key]
      hasAny = true
    }
  }
  if (!hasAny) throw new PreviewError('invalid_request')
  return out
}

function parseCollab(raw: unknown): Partial<BotCollab> {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, COLLAB_KEYS)
  const out: Partial<BotCollab> = {}
  let hasAny = false
  if (raw.acceptHandoffs !== undefined) {
    if (typeof raw.acceptHandoffs !== 'boolean') throw new PreviewError('invalid_request')
    out.acceptHandoffs = raw.acceptHandoffs
    hasAny = true
  }
  if (raw.private !== undefined) {
    if (typeof raw.private !== 'boolean') throw new PreviewError('invalid_request')
    out.private = raw.private
    hasAny = true
  }
  if (raw.exceptions !== undefined) {
    if (!Array.isArray(raw.exceptions) || raw.exceptions.length > BOT_MAX_PRIVATE_EXCEPTIONS) {
      throw new PreviewError('invalid_request')
    }
    const ids: string[] = []
    const seen = new Set<string>()
    for (const item of raw.exceptions) {
      const id = safeId(item)
      if (!seen.has(id)) {
        seen.add(id)
        ids.push(id)
      }
    }
    out.exceptions = ids
    hasAny = true
  }
  if (!hasAny) throw new PreviewError('invalid_request')
  return out
}

function parseSendChatStart(raw: unknown): BotChatStart {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, SEND_CHAT_START_KEYS)
  const out: BotChatStart = {}
  if (raw.agentId !== undefined) {
    if (!isRealAgent(raw.agentId)) throw new PreviewError('invalid_request')
    out.agentId = raw.agentId
  }
  if (raw.model !== undefined) {
    out.model = parseOptionalModel(raw.model)
  }
  if (raw.effort !== undefined) {
    out.effort = parseOptionalEffort(raw.effort)
  }
  if (raw.mode !== undefined) {
    if (raw.mode === null || raw.mode === '') {
      out.mode = null
    } else if (
      typeof raw.mode === 'string' &&
      raw.mode.trim().length > 0 &&
      raw.mode.trim().length <= 80 &&
      !hasControlOrSurrogate(raw.mode)
    ) {
      out.mode = raw.mode.trim()
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  return out
}

function parseChatAttachments(raw: unknown): ParsedChatAttachment[] {
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > ATTACHMENT_LIMIT) {
    throw new PreviewError('invalid_request')
  }
  const out: ParsedChatAttachment[] = []
  for (const item of raw) {
    if (!isRecord(item) || typeof item.kind !== 'string') {
      throw new PreviewError('invalid_request')
    }
    if (item.kind === 'file' || item.kind === 'image' || item.kind === 'folder') {
      assertAllowedKeys(item, SEND_ATTACHMENT_PATH_KEYS)
      const p = parseFolderPath(item.path)
      out.push({ kind: item.kind, path: p })
    } else if (item.kind === 'picture') {
      assertAllowedKeys(item, SEND_ATTACHMENT_PICTURE_KEYS)
      if (
        typeof item.name !== 'string' ||
        !item.name.trim() ||
        item.name.length > 200 ||
        /[\\/]/u.test(item.name) ||
        hasControlOrSurrogate(item.name)
      ) {
        throw new PreviewError('invalid_request')
      }
      if (typeof item.mimeType !== 'string' || !CHAT_IMAGE_MIME_SET.has(item.mimeType)) {
        throw new PreviewError('invalid_request')
      }
      if (typeof item.dataBase64 !== 'string' || !/^[A-Za-z0-9+/=]+$/.test(item.dataBase64)) {
        throw new PreviewError('invalid_request')
      }
      const approxBytes = Math.ceil((item.dataBase64.length * 3) / 4)
      if (approxBytes === 0 || approxBytes > IMAGE_BYTES) {
        throw new PreviewError('invalid_request')
      }
      out.push({
        kind: 'picture',
        name: item.name.trim(),
        mimeType: item.mimeType,
        dataBase64: item.dataBase64,
      })
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  return out
}

function parsePageCursor(raw: unknown): WirePageCursor | null {
  if (raw === undefined || raw === null) return null
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  assertAllowedKeys(raw, CURSOR_KEYS)
  if (typeof raw.at !== 'number' || !Number.isFinite(raw.at) || raw.at < 0) {
    throw new PreviewError('invalid_request')
  }
  return { at: Math.floor(raw.at), id: safeId(raw.id) }
}

function parsePageLimit(raw: unknown): number {
  if (raw === undefined) return 50
  if (typeof raw !== 'number' || !Number.isInteger(raw) || raw < 1 || raw > 100) {
    throw new PreviewError('invalid_request')
  }
  return raw
}

function projectPageCursor(raw: unknown): WirePageCursor | null {
  if (!isRecord(raw)) return null
  if (typeof raw.at !== 'number' || !Number.isFinite(raw.at) || raw.at < 0) return null
  if (typeof raw.id !== 'string' || !raw.id || hasControlOrSurrogate(raw.id)) return null
  return { at: Math.floor(raw.at), id: raw.id }
}

function projectChatPage(raw: BotChatPage | undefined): WireBotChatPage | null {
  if (!raw || !isRecord(raw.open) || !isRecord(raw.archived)) return null
  const removed: string[] = []
  if (Array.isArray(raw.removed)) {
    const seen = new Set<string>()
    for (const id of raw.removed) {
      if (typeof id !== 'string' || !id || hasControlOrSurrogate(id) || seen.has(id)) continue
      seen.add(id)
      removed.push(id)
      if (removed.length >= 50) break
    }
  }
  return {
    openTotal: nonNegInt(raw.open.total),
    openBefore: projectPageCursor(raw.open.before),
    archivedTotal: nonNegInt(raw.archived.total),
    archivedBefore: projectPageCursor(raw.archived.before),
    removed,
  }
}

function parseBotGroupName(value: unknown): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  const checked = validateProjectGroupName(value)
  if (!checked.ok) throw new PreviewError('invalid_request')
  return checked.name
}

function parseBotGroupId(value: unknown): string {
  if (!isValidProjectGroupId(value) || hasControlOrSurrogate(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseBotGroupIdList(raw: unknown): string[] {
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_PROJECT_GROUPS) {
    throw new PreviewError('invalid_request')
  }
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    const id = parseBotGroupId(item)
    if (seen.has(id)) throw new PreviewError('invalid_request')
    seen.add(id)
    out.push(id)
  }
  return out
}

function isUnknownMethodError(error: unknown): boolean {
  const code =
    error instanceof PortRequestError
      ? error.code
      : error && typeof error === 'object' && 'code' in error && typeof error.code === 'string'
        ? error.code
        : null
  if (code === 'unknown_method' || code === 'not_implemented') return true
  return error instanceof Error && UNKNOWN_METHOD_RE.test(error.message)
}

function classifyBotError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (isUnknownMethodError(error)) return 'unsupported_op'
  if (
    error instanceof PortRequestError ||
    (error instanceof Error && error.name === 'PortRequestError' && 'code' in error)
  ) {
    const portErr = error as { code: unknown; data?: unknown }
    const data = isRecord(portErr.data) ? portErr.data : null
    const reason = typeof data?.reason === 'string' ? data.reason : null
    if (reason === 'handle_taken' || reason === 'role_conflict') return 'conflict'
    if (
      reason === 'invalid_handle' ||
      reason === 'invalid_name' ||
      reason === 'unsafe_folder' ||
      portErr.code === 'invalid_params'
    ) {
      return 'invalid_request'
    }
    if (reason === 'agent_unusable') return 'agent_unavailable'
    if (reason === 'not_found' || portErr.code === 'not_found') return 'not_found'
    if (portErr.code === 'conflict') return 'conflict'
    if (portErr.code === 'forbidden' || portErr.code === 'restricted') return 'operation_restricted'
  }
  return toSafeErrorCode(error, fallback)
}

interface SanitizedChannelMeta {
  shortLabel: string
  title: string
  mode: 'shared' | 'connections'
  sharedState: BotChannelConnectionState
  sharedEnabled: boolean
  defaultBotId: string | null
  perBot: Map<string, { state: BotChannelConnectionState; active: boolean; conflict: boolean }>
}

function safeChannelState(value: unknown): BotChannelConnectionState {
  return typeof value === 'string' && CHANNEL_STATES.has(value as BotChannelConnectionState)
    ? (value as BotChannelConnectionState)
    : 'off'
}

function sanitizeChannelViews(
  channels: readonly BotChannelView[] | undefined,
  locale: string,
): Map<string, SanitizedChannelMeta> {
  const out = new Map<string, SanitizedChannelMeta>()
  if (!Array.isArray(channels)) return out
  for (const ch of channels.slice(0, 32)) {
    if (!ch || typeof ch.channelKey !== 'string' || !ch.channelKey) continue
    const rawTitle =
      (isRecord(ch.title) && typeof ch.title[locale] === 'string' ? ch.title[locale] : null) ??
      (isRecord(ch.title) && typeof ch.title.en === 'string' ? ch.title.en : null) ??
      ch.pluginTitle
    const title = cleanSingleLine(rawTitle, 40) || 'Channel'
    const shortLabel = cleanSingleLine(ch.shortLabel, 12) || title.slice(0, 4).toUpperCase()
    const mode = ch.mode === 'connections' ? 'connections' : 'shared'
    const perBot = new Map<
      string,
      { state: BotChannelConnectionState; active: boolean; conflict: boolean }
    >()
    if (Array.isArray(ch.connections)) {
      for (const conn of ch.connections.slice(0, MAX_LIST_BOTS)) {
        if (!conn || typeof conn.botId !== 'string' || !conn.botId) continue
        perBot.set(conn.botId, {
          state: safeChannelState(conn.state),
          active: conn.active === true,
          conflict: conn.conflict === true,
        })
      }
    }
    out.set(ch.channelKey, {
      shortLabel,
      title,
      mode,
      sharedState: safeChannelState(ch.state),
      sharedEnabled: ch.config?.enabled === true,
      defaultBotId:
        typeof ch.config?.defaultBotId === 'string' && ch.config.defaultBotId
          ? ch.config.defaultBotId
          : null,
      perBot,
    })
  }
  return out
}

function projectBotChannels(
  bot: BotView,
  channelMeta: ReadonlyMap<string, SanitizedChannelMeta>,
): WireBotChannelStatus[] {
  const bindings = isRecord(bot.channels) ? bot.channels : {}
  const keys = new Set<string>(Object.keys(bindings))
  for (const [key, meta] of channelMeta) {
    if (meta.perBot.has(bot.id)) keys.add(key)
  }
  const out: WireBotChannelStatus[] = []
  for (const key of keys) {
    const meta = channelMeta.get(key)
    if (!meta) continue
    const rawBinding = bindings[key]
    const boundEnabled = isRecord(rawBinding) && rawBinding.enabled === true
    if (meta.mode === 'connections') {
      const conn = meta.perBot.get(bot.id)
      if (!conn && !boundEnabled) continue
      out.push({
        shortLabel: meta.shortLabel,
        title: meta.title,
        state: conn ? conn.state : 'off',
        enabled: conn ? conn.active : false,
        conflict: conn ? conn.conflict : false,
      })
    } else if (boundEnabled) {
      out.push({
        shortLabel: meta.shortLabel,
        title: meta.title,
        state: meta.sharedEnabled ? meta.sharedState : 'off',
        enabled: meta.sharedEnabled,
        conflict: false,
      })
    }
    if (out.length >= 16) break
  }
  return out
}

function projectBot(
  bot: BotView,
  channelMeta: ReadonlyMap<string, SanitizedChannelMeta> = new Map(),
  holdRefsOut?: Map<string, BotGrantRef>,
): WireBot | null {
  if (typeof bot.id !== 'string' || !bot.id || hasControlOrSurrogate(bot.id)) return null
  if (!isRealAgent(bot.agentId)) return null
  const name = cleanSingleLine(bot.name, BOT_NAME_CHARS) || 'Bot'
  const handle = typeof bot.handle === 'string' && BOT_HANDLE_RE.test(bot.handle) ? bot.handle : ''
  const status: BotStatus = BOT_STATUSES.has(bot.status)
    ? bot.status
    : bot.paused
      ? 'paused'
      : 'idle'

  const projectGrants: WireBotProjectGrant[] = []
  const folderGrants: WireBotProjectGrant[] = []
  const computerGrants: WireBotComputerGrant[] = []
  const sshGrants: WireBotSshGrant[] = []
  const mcpToolGrants: WireBotMcpToolGrant[] = []
  let computerGrantLevel: BotGrantLevel | null = null
  let otherGrantCount = 0
  for (const grant of Array.isArray(bot.grants) ? bot.grants : []) {
    if (!grant) continue
    if (
      grant.kind === 'project' &&
      (grant.hostId === null ||
        (typeof grant.hostId === 'string' &&
          grant.hostId.length > 0 &&
          !hasControlOrSurrogate(grant.hostId))) &&
      typeof grant.path === 'string' &&
      grant.path.length > 0 &&
      !hasControlOrSurrogate(grant.path) &&
      isBotGrantLevel(grant.level)
    ) {
      projectGrants.push({
        hostId: grant.hostId,
        hostName: cleanSingleLine(grant.hostName, 120),
        path: grant.path,
        name: cleanSingleLine(grant.name, 120) || folderBasename(grant.path),
        level: grant.level,
      })
    } else if (
      grant.kind === 'folder' &&
      (grant.hostId === null ||
        (typeof grant.hostId === 'string' &&
          grant.hostId.length > 0 &&
          !hasControlOrSurrogate(grant.hostId))) &&
      typeof grant.path === 'string' &&
      grant.path.length > 0 &&
      !hasControlOrSurrogate(grant.path) &&
      isBotGrantLevel(grant.level)
    ) {
      folderGrants.push({
        hostId: grant.hostId,
        hostName: cleanSingleLine(grant.hostName, 120),
        path: grant.path,
        name: cleanSingleLine(grant.name, 120) || folderBasename(grant.path),
        level: grant.level,
      })
    } else if (
      grant.kind === 'computer' &&
      (grant.hostId === null ||
        (typeof grant.hostId === 'string' &&
          grant.hostId.length > 0 &&
          !hasControlOrSurrogate(grant.hostId))) &&
      isBotGrantLevel(grant.level)
    ) {
      if (grant.hostId === null) computerGrantLevel = grant.level
      computerGrants.push({
        hostId: grant.hostId,
        hostName: cleanSingleLine(grant.hostName, 120),
        level: grant.level,
      })
    } else if (
      grant.kind === 'ssh' &&
      typeof grant.serverId === 'string' &&
      grant.serverId.length > 0 &&
      !hasControlOrSurrogate(grant.serverId) &&
      isBotSshGrantLevel(grant.level)
    ) {
      sshGrants.push({
        serverId: grant.serverId,
        name: cleanSingleLine(grant.name, 120) || grant.serverId,
        level: grant.level,
        held: Boolean(botGrantHold(bot, { kind: 'ssh', serverId: grant.serverId })),
      })
    } else if (
      grant.kind === 'mcp_tool' &&
      typeof grant.server === 'string' &&
      typeof grant.tool === 'string' &&
      BOT_MCP_IDENTIFIER_RE.test(grant.server) &&
      BOT_MCP_IDENTIFIER_RE.test(grant.tool)
    ) {
      mcpToolGrants.push({
        server: grant.server,
        tool: grant.tool,
        grantedAt: optNonNegInt(grant.grantedAt),
      })
    } else {
      otherGrantCount++
    }
  }

  const allChats = botChats(bot)
  const defaultChat = botDefaultChat(bot)
  const activeChats: WireBotChat[] = []
  const archivedChats: WireBotChat[] = []
  let channelChatCount = 0
  for (const chat of allChats) {
    if (typeof chat.id !== 'string' || !chat.id || hasControlOrSurrogate(chat.id)) continue
    const isChannel = chat.kind === 'channel'
    if (isChannel && !chat.archived) channelChatCount++
    const sessionId =
      typeof chat.sessionId === 'string' && chat.sessionId && !hasControlOrSurrogate(chat.sessionId)
        ? chat.sessionId
        : null
    const archived = chat.archived === true
    const channelMetaTitle =
      isChannel && chat.channel
        ? cleanSingleLine(
            chat.channel.keyTitle ||
              chat.channel.chatTitle ||
              channelMeta.get(chat.channel.channelKey)?.title ||
              '',
            120,
          )
        : ''
    const ceiling = isChannel && chat.channel ? botChatCeiling(bot, chat) : 'full'
    const wireChat: WireBotChat = {
      id: chat.id,
      kind: isChannel ? 'channel' : chat.kind === 'main' ? 'main' : 'user',
      sessionId,
      title: cleanSingleLine(chat.title, BOT_CHAT_TITLE_CHARS),
      isDefault: !isChannel && !archived && defaultChat?.id === chat.id,
      archived,
      level: isBotGrantLevel(chat.level) ? chat.level : null,
      createdAt: nonNegInt(chat.createdAt),
      updatedAt: nonNegInt(chat.updatedAt),
      ...(isChannel && channelMetaTitle ? { channelTitle: channelMetaTitle } : {}),
      ...(isChannel && chat.channel ? { channelDirect: chat.channel.direct === true } : {}),
      ...(ceiling !== 'full' ? { ceiling } : {}),
    }
    if (archived) archivedChats.push(wireChat)
    else activeChats.push(wireChat)
  }
  activeChats.sort((a, b) => Number(b.isDefault) - Number(a.isDefault) || b.updatedAt - a.updatedAt)
  archivedChats.sort((a, b) => b.updatedAt - a.updatedAt)
  const chats = [...activeChats.slice(0, 60), ...archivedChats.slice(0, 30)]

  const mainSessionId =
    typeof bot.mainSessionId === 'string' &&
    bot.mainSessionId &&
    !hasControlOrSurrogate(bot.mainSessionId)
      ? bot.mainSessionId
      : null
  const roleHash =
    typeof bot.roleHash === 'string' && ROLE_HASH_RE.test(bot.roleHash) ? bot.roleHash : null

  const chatPage = projectChatPage(bot.chatPage)
  const grantHolds: WireBotGrantHold[] = []
  if (Array.isArray(bot.grantHolds)) {
    let idx = 0
    for (const item of bot.grantHolds.slice(0, 32)) {
      if (!item) continue
      const was = isBotGrantLevel(item.was) ? item.was : null
      if (item.kind === 'ssh' && typeof item.serverId === 'string' && item.serverId) {
        const sshGrant = (Array.isArray(bot.grants) ? bot.grants : []).find(
          (g) => g && g.kind === 'ssh' && g.serverId === item.serverId,
        )
        const label =
          sshGrant && sshGrant.kind === 'ssh'
            ? cleanSingleLine(sshGrant.name, 80) || 'SSH server'
            : 'SSH server'
        const holdId = `h_${idx++}`
        holdRefsOut?.set(holdId, { kind: 'ssh', serverId: item.serverId })
        grantHolds.push({
          id: holdId,
          kind: 'ssh',
          label,
          was,
          targetId: item.serverId,
        })
      } else if (
        item.kind === 'channel' &&
        typeof item.channelKey === 'string' &&
        item.channelKey
      ) {
        const meta = channelMeta.get(item.channelKey)
        const holdId = `h_${idx++}`
        holdRefsOut?.set(holdId, { kind: 'channel', channelKey: item.channelKey })
        grantHolds.push({
          id: holdId,
          kind: 'channel',
          label: meta?.title ?? 'Channel',
          was,
        })
      } else if (item.kind === 'webhook' && typeof item.webhookId === 'string' && item.webhookId) {
        const hook = (Array.isArray(bot.webhooks) ? bot.webhooks : []).find(
          (w) => w && w.id === item.webhookId,
        )
        const holdId = `h_${idx++}`
        holdRefsOut?.set(holdId, { kind: 'webhook', webhookId: item.webhookId })
        grantHolds.push({
          id: holdId,
          kind: 'webhook',
          label: cleanSingleLine(hook?.name, 80) || 'Webhook',
          was,
        })
      }
    }
  }

  const grantAsks: WireBotGrantAsk[] = []
  if (Array.isArray(bot.grantAsks)) {
    for (const ask of bot.grantAsks.slice(0, 32)) {
      if (!ask || typeof ask.sessionId !== 'string' || !ask.sessionId) continue
      if (typeof ask.entryId !== 'string' || !ask.entryId) continue
      if (hasControlOrSurrogate(ask.sessionId) || hasControlOrSurrogate(ask.entryId)) continue
      const kind: WireBotGrantAsk['kind'] = ask.ssh ? 'ssh' : ask.handoff ? 'handoff' : 'target'
      const askHostId =
        typeof ask.hostId === 'string' && ask.hostId && !hasControlOrSurrogate(ask.hostId)
          ? ask.hostId
          : null
      grantAsks.push({
        sessionId: ask.sessionId,
        entryId: ask.entryId,
        kind,
        projectName:
          typeof ask.projectName === 'string' && ask.projectName
            ? cleanSingleLine(ask.projectName, 120) || null
            : null,
        hostId: askHostId,
        hostName: cleanSingleLine(ask.hostName, 120),
        level: isBotGrantLevel(ask.level) ? ask.level : 'read',
        expiresAt: nonNegInt(ask.expiresAt),
        registerProjectOnly: ask.registerProjectOnly === true,
        unregisterProjectOnly: ask.unregisterProjectOnly === true,
        unregisterProjectCount: optNonNegInt(ask.unregisterProjectCount),
        existingFolderGrantLevel: isBotGrantLevel(ask.existingFolderGrantLevel)
          ? ask.existingFolderGrantLevel
          : null,
        handoffHandle:
          ask.handoff && typeof ask.handoff.handle === 'string'
            ? cleanSingleLine(ask.handoff.handle, 60) || null
            : null,
        sshAlias:
          ask.ssh && typeof ask.ssh.alias === 'string'
            ? cleanSingleLine(ask.ssh.alias, 120) || null
            : null,
        sshLevel: ask.ssh && isBotSshGrantLevel(ask.ssh.level) ? ask.ssh.level : null,
      })
    }
  }

  const handoffs: WireBotHandoff[] = []
  if (Array.isArray(bot.handoffs)) {
    for (const h of bot.handoffs.slice(0, 32) as BotHandoffView[]) {
      if (!h || typeof h.id !== 'string' || !h.id || hasControlOrSurrogate(h.id)) continue
      if (typeof h.toBotId !== 'string' || !h.toBotId || hasControlOrSurrogate(h.toBotId)) continue
      const fromBotId =
        typeof h.fromBotId === 'string' && h.fromBotId && !hasControlOrSurrogate(h.fromBotId)
          ? h.fromBotId
          : null
      const hStatus: WireBotHandoff['status'] =
        h.status === 'running' || h.status === 'completed' || h.status === 'failed'
          ? h.status
          : 'failed'
      handoffs.push({
        id: h.id,
        fromBotId,
        toBotId: h.toBotId,
        title: cleanSingleLine(h.title, 180) || 'Handoff',
        status: hStatus,
        createdAt: nonNegInt(h.createdAt),
        endedAt: optNonNegInt(h.endedAt),
      })
    }
  }

  const relocatedTo: WireBotRelocation | null =
    bot.relocatedTo &&
    (bot.relocatedTo.hostId === null ||
      (typeof bot.relocatedTo.hostId === 'string' &&
        bot.relocatedTo.hostId &&
        !hasControlOrSurrogate(bot.relocatedTo.hostId)))
      ? {
          hostId: bot.relocatedTo.hostId,
          hostName: cleanSingleLine(bot.relocatedTo.hostName, 120) || null,
          movedAt: nonNegInt(bot.relocatedTo.at),
        }
      : null

  const createdBy: WireBotCreatedBy | null =
    bot.createdBy && typeof bot.createdBy.kind === 'string'
      ? {
          kind: cleanSingleLine(bot.createdBy.kind, 40) || 'user',
          botId:
            typeof bot.createdBy.botId === 'string' &&
            bot.createdBy.botId &&
            !hasControlOrSurrogate(bot.createdBy.botId)
              ? bot.createdBy.botId
              : null,
          request: cleanSingleLine(bot.createdBy.request, 200) || null,
        }
      : null

  let isChannelDefault = false
  for (const meta of channelMeta.values()) {
    if (meta.sharedEnabled && meta.defaultBotId === bot.id) {
      isChannelDefault = true
      break
    }
  }

  const ownTools: WireBotToolSummary[] = Array.isArray(bot.ownTools)
    ? bot.ownTools.slice(0, 200).map((item) => ({
        kind: item.kind,
        id: item.id,
        name: cleanSingleLine(item.name, 120) || item.id,
        ...(typeof item.title === 'string' && item.title && item.title !== item.name
          ? { title: cleanSingleLine(item.title, 120) }
          : {}),
      }))
    : []
  const external: WireBotExternalSummary | null = bot.external
    ? {
        provider: cleanSingleLine(bot.external.provider, 60),
        ...(bot.external.color ? { color: cleanSingleLine(bot.external.color, 40) } : {}),
        ...(bot.external.receiveOff ? { receiveOff: true } : {}),
      }
    : null
  const externalState: WireBotExternalState | null = bot.externalState
    ? {
        state:
          bot.externalState.state === 'signed_out' || bot.externalState.state === 'unreachable'
            ? bot.externalState.state
            : 'ready',
        detail: bot.externalState.detail ? cleanSingleLine(bot.externalState.detail, 240) : null,
        accountName: bot.externalState.accountName
          ? cleanSingleLine(bot.externalState.accountName, 120)
          : null,
        syncedAt: optNonNegInt(bot.externalState.syncedAt),
      }
    : null

  return {
    id: bot.id,
    name,
    handle,
    description: cleanSingleLine(bot.description, BOT_DESCRIPTION_CHARS),
    avatar: projectBotAvatar(bot.avatar, name),
    agentId: bot.agentId,
    model: bot.model ? cleanSingleLine(bot.model, 160) || null : null,
    effort: bot.effort ? cleanSingleLine(bot.effort, 40) || null : null,
    paused: bot.paused === true,
    status,
    unread: bot.unread === true,
    idleEligible: isBotIdleEligible(bot, {
      now: Date.now(),
      hasRoutine: false,
      isChannelDefault,
    }),
    roleMarkdown: cleanMultiline(bot.roleMarkdown, BOT_ROLE_CHARS),
    roleHash,
    roleChangedAt: optNonNegInt(bot.roleChangedAt),
    chatLevel: isBotGrantLevel(bot.chatLevel) ? bot.chatLevel : null,
    computerGrantLevel,
    computerGrants: computerGrants.slice(0, MAX_COMPUTER_GRANTS),
    projectGrants: projectGrants.slice(0, MAX_PROJECT_GRANTS),
    folderGrants: folderGrants.slice(0, MAX_FOLDER_GRANTS),
    sshGrants: sshGrants.slice(0, MAX_SSH_GRANTS),
    mcpToolGrants: mcpToolGrants.slice(0, MAX_MCP_TOOL_GRANTS),
    otherGrantCount,
    mainSessionId,
    defaultChatId: defaultChat?.id ?? null,
    chats,
    chatPage,
    grantHolds,
    grantAsks,
    handoffs,
    relocatedTo,
    createdBy,
    channelChatCount,
    channels: projectBotChannels(bot, channelMeta),
    activeCount: nonNegInt(bot.activeCount),
    needsYouCount: nonNegInt(bot.needsYouCount),
    pendingHostCount: nonNegInt(bot.pendingHostCount),
    todayCount: nonNegInt(bot.todayCount),
    memoryCount: nonNegInt(bot.memoryCount),
    limits: {
      maxConcurrent: optNonNegInt(bot.limits?.maxConcurrent),
      maxDaily: optNonNegInt(bot.limits?.maxDaily),
      timeLimitMinutes: optNonNegInt(bot.limits?.timeLimitMinutes),
      maxUnattendedRounds: optNonNegInt(bot.limits?.maxUnattendedRounds),
      inactivityLimitMinutes: optNonNegInt(bot.limits?.inactivityLimitMinutes),
    },
    notify: normalizeBotNotify(bot.notify),
    collab: normalizeBotCollab(bot.collab),
    showWorkInProjects: botShowsWorkInProjects(bot),
    syncMode: botSyncMode(bot),
    ...(ownTools.length > 0 ? { ownTools } : {}),
    ...(bot.installedTools === false ? { useInstalledTools: false } : {}),
    ...(external ? { external } : {}),
    ...(externalState ? { externalState } : {}),
    lastActivityAt: optNonNegInt(bot.lastActivityAt),
    createdAt: nonNegInt(bot.createdAt),
    updatedAt: nonNegInt(bot.updatedAt),
  }
}

const USAGE_LIMIT_RE =
  /usage limit|rate limit|quota|too many requests|\b429\b|billing|credit balance|limit has been reached/i
const WORKTREE_RE = /git worktree|worktree|branch .* already|already checked out/i
const AUTH_RE =
  /unauthorized|invalid api key|authentication|bearer|invalid[\s_-]?token|expired[\s_-]?token|not logged in|sign in|login required|\b401\b|\b403\b|permission denied|access denied/i
const API_RE =
  /badrequesterror|openaiexception|anthropicerror|apierror|econnrefused|etimedout|enotfound|network error|fetch failed|status code 5\d\d|\b50[0234]\b|bad request|invalid_request_error/i
const TIMEOUT_RE = /timed?\s*out|timeout|deadline exceeded/i
const SESSION_LOST_RE =
  /work session no longer exists|work session closed before finishing|before its work session started|session not found/i

function classifyRequestErrorKind(req: BotRequest): WireBotErrorKind | null {
  if (req.status === 'approval_timeout') return 'timeout'
  if (req.status === 'expired') return 'expired'
  if (req.status !== 'failed') return null
  const text = typeof req.error === 'string' ? req.error : ''
  if (SESSION_LOST_RE.test(text) || req.sessionId === null) return 'session_lost'
  if (USAGE_LIMIT_RE.test(text)) return 'usage_limit'
  if (WORKTREE_RE.test(text)) return 'worktree'
  if (AUTH_RE.test(text)) return 'auth'
  if (API_RE.test(text)) return 'api'
  if (TIMEOUT_RE.test(text)) return 'timeout'
  return 'failed'
}

function projectRequest(req: BotRequest): WireBotRequest | null {
  if (typeof req.id !== 'string' || !req.id || hasControlOrSurrogate(req.id)) return null
  if (typeof req.botId !== 'string' || !req.botId || hasControlOrSurrogate(req.botId)) return null
  if (!isRealAgent(req.agentId)) return null
  const status: BotRequestStatus = REQUEST_STATUSES.has(req.status) ? req.status : 'failed'
  const sourceKind: BotRequestSourceKind = SOURCE_KINDS.has(req.source?.kind)
    ? req.source.kind
    : 'main'
  const remoteHost = req.targetHostId !== null
  const errorKind = classifyRequestErrorKind(req)
  // Only expose a local sessionId for watch-only transcript inspection when usable.
  const sessionId =
    !remoteHost &&
    errorKind !== 'session_lost' &&
    typeof req.sessionId === 'string' &&
    req.sessionId &&
    !hasControlOrSurrogate(req.sessionId)
      ? req.sessionId
      : null

  const sourceSessionId =
    typeof req.source?.sessionId === 'string' &&
    req.source.sessionId &&
    !hasControlOrSurrogate(req.source.sessionId)
      ? req.source.sessionId
      : null
  const escalatedSessionId =
    typeof req.escalatedSessionId === 'string' &&
    req.escalatedSessionId &&
    !hasControlOrSurrogate(req.escalatedSessionId)
      ? req.escalatedSessionId
      : null

  return {
    id: req.id,
    botId: req.botId,
    title: cleanSingleLine(req.title, 180) || 'Work',
    status,
    sourceKind,
    projectName:
      cleanSingleLine(req.projectName, 120) ||
      (req.workspace ? '' : folderBasename(req.projectPath || '')),
    workspace: req.workspace === true,
    extraFolder: req.extraFolder === true,
    remoteHost,
    agentId: req.agentId,
    level: isBotGrantLevel(req.level) ? req.level : null,
    sessionId,
    sourceSessionId,
    escalatedSessionId,
    summary: req.summary ? cleanMultiline(req.summary, MAX_SUMMARY_CHARS).trim() || null : null,
    errorKind,
    createdAt: nonNegInt(req.createdAt),
    updatedAt: nonNegInt(req.updatedAt),
    startedAt: optNonNegInt(req.startedAt),
    endedAt: optNonNegInt(req.endedAt),
    archived: req.archivedAt !== null && req.archivedAt !== undefined,
  }
}

function projectOptionChoices(
  opt: ConfigOption | undefined,
  maxValueLen: number,
): WireOptionChoice[] {
  if (!opt || opt.type !== 'select' || !Array.isArray(opt.choices)) return []
  const out: WireOptionChoice[] = []
  const seen = new Set<string>()
  for (const ch of opt.choices.slice(0, 80)) {
    if (!ch || typeof ch.value !== 'string') continue
    const value = cleanSingleLine(ch.value, maxValueLen)
    if (!value || seen.has(value)) continue
    seen.add(value)
    const name = cleanSingleLine(ch.name, 120) || value
    out.push({ value, name })
  }
  return out
}

function projectAgentOptions(raw: readonly AgentOptions[] | undefined): WireAgentOptions[] {
  if (!Array.isArray(raw)) return []
  const out: WireAgentOptions[] = []
  for (const entry of raw.slice(0, 32)) {
    if (!entry || !isRealAgent(entry.agentId)) continue
    const config: readonly ConfigOption[] = Array.isArray(entry.config) ? entry.config : []
    const modelOpt = config.find((o: ConfigOption) => o && o.category === 'model')
    const effortOpt = config.find((o: ConfigOption) => o && o.category === 'thought_level')
    const modeOpt = config.find(
      (o: ConfigOption) => o && (o.category === 'mode' || o.id === 'mode'),
    )
    const models = projectOptionChoices(modelOpt, 160)
    const defaultEfforts = projectOptionChoices(effortOpt, 40)
    let modes = projectOptionChoices(modeOpt, 80)
    if (modes.length === 0) {
      const h = harnessOf(entry.agentId)
      if (isRankedHarness(h)) {
        modes = rankedModesOf(h).map((value) => ({ value, name: value }))
      }
    }
    const effortsByModel: Record<string, WireOptionChoice[]> = {}
    if (isRecord(entry.levels)) {
      for (const [modelKey, lvlOpt] of Object.entries(entry.levels).slice(0, 80)) {
        const key = cleanSingleLine(modelKey, 160)
        if (!key) continue
        const choices = projectOptionChoices(lvlOpt as ConfigOption | undefined, 40)
        if (choices.length > 0) effortsByModel[key] = choices
      }
    }
    out.push({
      agentId: entry.agentId,
      models,
      effortsByModel,
      defaultEfforts,
      modes,
    })
  }
  return out
}

function extractUserTextAndAttachments(content: readonly UserContent[]): {
  text: string
  attachments: WireTranscriptAttachment[]
} {
  const parts: string[] = []
  const attachments: WireTranscriptAttachment[] = []
  for (const item of content) {
    if (item.type === 'text' && typeof item.text === 'string' && item.text.trim()) {
      parts.push(item.text)
    } else if (item.type === 'ref' && item.ref.kind === 'link') {
      const name = cleanSingleLine(item.ref.name, 120)
      if (name) attachments.push({ name, kind: 'link' })
    } else if (item.type === 'ref' && item.ref.kind === 'attachment') {
      const name = cleanSingleLine(item.ref.attachment.name, 120) || 'Attachment'
      const kind = cleanSingleLine(item.ref.attachment.type, 24) || 'file'
      attachments.push({ name, kind })
    } else if (item.type === 'ref' && item.ref.kind === 'image') {
      attachments.push({ name: 'Image', kind: 'image' })
    }
  }
  return {
    text: cleanMultiline(parts.join('\n'), MAX_ENTRY_TEXT_CHARS).trim(),
    attachments: attachments.slice(0, ATTACHMENT_LIMIT),
  }
}

function buildCompactDiffPatch(
  oldText: string | null | undefined,
  newText: string,
): {
  added: number
  removed: number
  patch: string
} {
  const oldLines = typeof oldText === 'string' && oldText.length > 0 ? oldText.split(/\r?\n/) : []
  const newLines = newText.length > 0 ? newText.split(/\r?\n/) : []
  let added = 0
  let removed = 0
  const lines: string[] = []
  for (const l of oldLines.slice(0, 80)) {
    removed++
    lines.push(`- ${l}`)
  }
  for (const l of newLines.slice(0, 120)) {
    added++
    lines.push(`+ ${l}`)
  }
  if (oldLines.length > 80) removed += oldLines.length - 80
  if (newLines.length > 120) added += newLines.length - 120
  return {
    added,
    removed,
    patch: cleanMultiline(lines.join('\n'), MAX_TOOL_DIFF_CHARS),
  }
}

const transcriptRedactor = createRedactor()
const CASELESS_BEARER_RE = /\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{6,}/gi
const SENSITIVE_HOME_PATH_RE =
  /(?:\/(?:home|Users)\/[^\s"'`,;()[\]{}]+|[A-Za-z]:\\Users\\[^\s"'`,;()[\]{}]+)/g

function sanitizeTranscriptText(raw: unknown, maxLen: number, multiline: boolean): string {
  if (typeof raw !== 'string') return ''
  const redacted = transcriptRedactor(raw)
    .replace(CASELESS_BEARER_RE, (_, scheme: string) => `${scheme} ${REDACTED}`)
    .replace(SENSITIVE_HOME_PATH_RE, '<path>')
  return multiline ? cleanMultiline(redacted, maxLen).trim() : cleanSingleLine(redacted, maxLen)
}

export function projectTranscriptEntries(entries: readonly ThreadEntry[]): WireTranscriptEntry[] {
  const out: WireTranscriptEntry[] = []
  const slice = entries.slice(-MAX_TRANSCRIPT_ENTRIES)
  for (const entry of slice) {
    const id = typeof entry.id === 'string' && !hasControlOrSurrogate(entry.id) ? entry.id : ''
    if (!id) continue
    switch (entry.kind) {
      case 'user': {
        // Hide internal host-injected prompts and external channel metadata.
        if (entry.approval || entry.kettu) continue
        const { text, attachments } = extractUserTextAndAttachments(entry.content)
        if (!text && attachments.length === 0) continue
        out.push({
          kind: 'user',
          id,
          text,
          ...(attachments.length > 0 ? { attachments } : {}),
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'agent': {
        const text = cleanMultiline(entry.markdown, MAX_ENTRY_TEXT_CHARS).trim()
        if (!text && !entry.streaming) continue
        out.push({
          kind: 'agent',
          id,
          text,
          streaming: entry.streaming === true,
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'tool': {
        const title = cleanSingleLine(entry.title, 140) || 'Tool'
        const status = cleanSingleLine(entry.status, 32) || 'completed'
        const toolKind = cleanSingleLine(entry.toolKind, 24) || 'other'
        const detail = cleanSingleLine(entry.description, 240)
        const locations = Array.isArray(entry.locations)
          ? entry.locations
              .slice(0, MAX_TOOL_LOCATIONS)
              .map((loc) => cleanSingleLine(loc?.path, 220))
              .filter(Boolean)
          : []
        const outputParts: string[] = []
        const diffs: WireTranscriptDiff[] = []
        for (const item of Array.isArray(entry.content) ? entry.content : []) {
          if (!item) continue
          if (
            item.type === 'markdown' &&
            typeof item.markdown === 'string' &&
            item.markdown.trim()
          ) {
            outputParts.push(item.markdown.trim())
          } else if (item.type === 'diff' && diffs.length < MAX_TOOL_DIFF_FILES) {
            const path = cleanSingleLine(item.path, 240)
            if (!path) continue
            if (Array.isArray(item.hunks) && item.hunks.length > 0) {
              let added = 0
              let removed = 0
              const patchLines: string[] = []
              for (const h of item.hunks.slice(0, 8)) {
                patchLines.push(`@@ -${h.oldStart} +${h.newStart} @@`)
                if (h.oldText) {
                  for (const line of h.oldText.split(/\r?\n/).slice(0, 60)) {
                    removed++
                    patchLines.push(`- ${line}`)
                  }
                }
                if (h.newText) {
                  for (const line of h.newText.split(/\r?\n/).slice(0, 60)) {
                    added++
                    patchLines.push(`+ ${line}`)
                  }
                }
              }
              diffs.push({
                path,
                added,
                removed,
                patch: cleanMultiline(patchLines.join('\n'), MAX_TOOL_DIFF_CHARS),
              })
            } else if (typeof item.newText === 'string') {
              const built = buildCompactDiffPatch(item.oldText, item.newText)
              diffs.push({ path, ...built })
            }
          }
        }
        const outputSummary = sanitizeTranscriptText(
          outputParts.join('\n\n'),
          MAX_TOOL_OUTPUT_CHARS,
          true,
        )

        let permission: WireTranscriptPermission | undefined
        if (
          entry.permission &&
          typeof entry.permission.requestId === 'string' &&
          entry.permission.requestId &&
          !hasControlOrSurrogate(entry.permission.requestId) &&
          Array.isArray(entry.permission.options) &&
          entry.permission.options.length > 0 &&
          !entry.permission.questions?.length &&
          !entry.permission.elicitation
        ) {
          const options: WireTranscriptPermissionOption[] = []
          for (const opt of entry.permission.options.slice(0, 8)) {
            if (!opt || typeof opt.id !== 'string' || !opt.id || hasControlOrSurrogate(opt.id)) {
              continue
            }
            const name = cleanSingleLine(opt.name, 100) || opt.id
            const kind = cleanSingleLine(opt.kind, 32) || 'allow_once'
            const desc = cleanSingleLine(opt.description, 160)
            options.push({
              id: opt.id,
              name,
              kind,
              ...(desc ? { description: desc } : {}),
              ...(opt.preferred ? { preferred: true } : {}),
            })
          }
          if (options.length > 0) {
            const risk =
              entry.permission.risk === 'safe' ||
              entry.permission.risk === 'risky' ||
              entry.permission.risk === 'destructive'
                ? entry.permission.risk
                : undefined
            const reason = cleanSingleLine(entry.permission.reason, 240)
            permission = {
              requestId: entry.permission.requestId,
              risky: entry.permission.risky === true || risk === 'risky' || risk === 'destructive',
              ...(risk ? { risk } : {}),
              ...(reason ? { reason } : {}),
              options,
            }
          }
        }
        const permissionOutcome =
          entry.permissionResult === 'cancelled' || entry.permissionResult === 'withdrawn'
            ? entry.permissionResult
            : entry.permissionResult && typeof entry.permissionResult === 'object'
              ? cleanSingleLine(entry.permissionResult.name || entry.permissionResult.kind, 60)
              : undefined

        const hasQuestions = Boolean(entry.permission?.questions?.length)
        const hasElicitation = Boolean(entry.permission?.elicitation)
        const needsFullSession = !permissionOutcome && (hasQuestions || hasElicitation)
        const interactiveKind = needsFullSession
          ? hasElicitation
            ? 'elicitation'
            : 'questions'
          : undefined
        const questionDetail = needsFullSession
          ? cleanSingleLine(
              entry.permission?.elicitation?.message ??
                entry.permission?.questions?.[0]?.question ??
                entry.permission?.questions?.[0]?.header ??
                entry.permission?.reason,
              240,
            )
          : ''
        const resolvedDetail = detail || questionDetail

        out.push({
          kind: 'tool',
          id,
          text: resolvedDetail || title,
          title,
          ...(resolvedDetail ? { detail: resolvedDetail } : {}),
          status,
          toolKind,
          ...(locations.length > 0 ? { locations } : {}),
          ...(outputSummary ? { outputSummary } : {}),
          ...(diffs.length > 0 ? { diffs } : {}),
          ...(permission ? { permission } : {}),
          ...(permissionOutcome ? { permissionOutcome } : {}),
          ...(needsFullSession ? { needsFullSession: true } : {}),
          ...(interactiveKind ? { interactiveKind } : {}),
          at: null,
        })
        break
      }
      case 'notice': {
        const title = sanitizeTranscriptText(entry.title, 180, false)
        const detail = sanitizeTranscriptText(entry.description, 600, true)
        const cause = cleanSingleLine(entry.cause, 64)
        const isError =
          entry.severity === 'error' ||
          entry.cause === 'turn_failed' ||
          entry.cause === 'out_of_credit' ||
          entry.cause === 'protocol_conversion_failed'
        if (isError) {
          const text = detail || title || cause || 'turn_failed'
          out.push({
            kind: 'error',
            id,
            text,
            ...(title ? { title } : {}),
            ...(detail ? { detail } : {}),
            ...(cause ? { cause } : {}),
            at: null,
          })
        } else {
          out.push({
            kind: 'notice',
            id,
            text: detail || title || 'Notice',
            ...(title ? { title } : {}),
            ...(detail ? { detail } : {}),
            ...(cause ? { cause } : {}),
            at: null,
          })
        }
        break
      }
      case 'bot_dispatch': {
        const title = cleanSingleLine(entry.title, 140) || 'Work'
        const status = REQUEST_STATUSES.has(entry.status) ? entry.status : 'running'
        const projectName = cleanSingleLine(entry.projectName, 120)
        const requestId =
          typeof entry.requestId === 'string' && !hasControlOrSurrogate(entry.requestId)
            ? entry.requestId
            : undefined
        const sessionId =
          typeof entry.sessionId === 'string' && !hasControlOrSurrogate(entry.sessionId)
            ? entry.sessionId
            : null
        out.push({
          kind: 'bot_dispatch',
          id,
          text: projectName ? `${title} · ${projectName}` : title,
          title,
          status,
          ...(requestId ? { requestId } : {}),
          ...(projectName ? { projectName } : {}),
          sessionId,
          at: null,
        })
        break
      }
      case 'bot_work_request': {
        const title = cleanSingleLine(entry.toolTitle, 140) || 'Approval'
        const detail = sanitizeTranscriptText(entry.reason, 240, false)
        const sessionId =
          typeof entry.workSessionId === 'string' && !hasControlOrSurrogate(entry.workSessionId)
            ? entry.workSessionId
            : null
        const toolKind = cleanSingleLine(entry.toolKind, 32) || 'other'
        const locations = Array.isArray(entry.locations)
          ? entry.locations
              .slice(0, 6)
              .map((loc) => {
                const p = sanitizeTranscriptText(loc?.path, 160, false)
                if (!p) return ''
                return typeof loc?.line === 'number' && Number.isInteger(loc.line) && loc.line > 0
                  ? `${p}:${loc.line}`
                  : p
              })
              .filter(Boolean)
          : []
        let permission: WireTranscriptPermission | undefined
        if (
          entry.permission &&
          typeof entry.permission.requestId === 'string' &&
          entry.permission.requestId &&
          !hasControlOrSurrogate(entry.permission.requestId) &&
          Array.isArray(entry.permission.options) &&
          entry.permission.options.length > 0 &&
          !entry.permission.questions?.length &&
          !entry.permission.elicitation
        ) {
          const reqId = entry.permission.requestId
          const options: WireTranscriptPermissionOption[] = []
          for (const opt of entry.permission.options.slice(0, 8)) {
            if (!opt || typeof opt.id !== 'string' || !opt.id || hasControlOrSurrogate(opt.id)) {
              continue
            }
            const name = cleanSingleLine(opt.name, 100) || opt.id
            const kind = cleanSingleLine(opt.kind, 32) || 'allow_once'
            const description = sanitizeTranscriptText(opt.description, 160, false)
            options.push({
              id: opt.id,
              name,
              kind,
              ...(description ? { description } : {}),
              ...(opt.preferred ? { preferred: true } : {}),
            })
          }
          if (options.length > 0) {
            const risk =
              entry.permission.risk === 'safe' ||
              entry.permission.risk === 'risky' ||
              entry.permission.risk === 'destructive'
                ? entry.permission.risk
                : undefined
            const reason = sanitizeTranscriptText(entry.permission.reason, 240, false)
            permission = {
              requestId: reqId,
              risky: entry.permission.risky === true || risk === 'risky' || risk === 'destructive',
              ...(risk ? { risk } : {}),
              ...(reason ? { reason } : {}),
              options,
            }
          }
        }
        const permissionOutcome =
          entry.permissionResult === 'cancelled' || entry.permissionResult === 'withdrawn'
            ? entry.permissionResult
            : entry.permissionResult && typeof entry.permissionResult === 'object'
              ? cleanSingleLine(entry.permissionResult.name || entry.permissionResult.kind, 60)
              : undefined
        const hasQuestions = Boolean(entry.permission?.questions?.length)
        const hasElicitation = Boolean(entry.permission?.elicitation)
        const needsFullSession = !permissionOutcome && (hasQuestions || hasElicitation)
        const interactiveKind = needsFullSession
          ? hasElicitation
            ? 'elicitation'
            : 'questions'
          : undefined
        const questionDetail = needsFullSession
          ? cleanSingleLine(
              entry.permission?.elicitation?.message ??
                entry.permission?.questions?.[0]?.question ??
                entry.permission?.questions?.[0]?.header ??
                entry.permission?.reason,
              240,
            )
          : ''
        const resolvedDetail = detail || questionDetail
        const status =
          permissionOutcome ?? (permission || needsFullSession ? 'awaiting_permission' : 'done')
        out.push({
          kind: 'bot_work_request',
          id,
          text: resolvedDetail ? `${title} — ${resolvedDetail}` : title,
          title,
          ...(resolvedDetail ? { detail: resolvedDetail } : {}),
          status,
          toolKind,
          ...(locations.length > 0 ? { locations } : {}),
          ...(permission ? { permission } : {}),
          ...(permissionOutcome ? { permissionOutcome } : {}),
          ...(needsFullSession ? { needsFullSession: true } : {}),
          ...(interactiveKind ? { interactiveKind } : {}),
          sessionId,
          at: null,
        })
        break
      }
      case 'bot_target_access': {
        const handoff = entry.handoff
        const handoffHandle = cleanSingleLine(handoff?.handle, 60) || null
        const targetName =
          cleanSingleLine(
            entry.requestedProjectName || handoff?.name || handoff?.handle || entry.hostName,
            120,
          ) || 'Access request'
        const reason = cleanSingleLine(entry.reason, 240)
        const hostName = cleanSingleLine(entry.hostName, 80)
        const hostId =
          typeof entry.hostId === 'string' && !hasControlOrSurrogate(entry.hostId)
            ? entry.hostId
            : null
        const level = isBotGrantLevel(entry.level) ? entry.level : 'read'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.decision, 32) : null
        const askKind = handoff ? 'handoff' : 'target'
        const needsScopeSelection = !entry.requestedProjectPath && !handoff
        const existingProjects = new Set(
          (entry.existingProjects ?? []).map((path) =>
            normalizeBotProjectPath(path, entry.platform),
          ),
        )
        const availableProjects =
          needsScopeSelection && !entry.outcome
            ? (entry.availableProjects ?? []).map(({ name, path }) => ({
                name: cleanSingleLine(name, 120) || folderBasename(path),
                path,
                existing: existingProjects.has(normalizeBotProjectPath(path, entry.platform)),
              }))
            : undefined
        const unregisterProjectCount =
          entry.unregisterProjectOnly &&
          !entry.requestedProjectPath &&
          Array.isArray(entry.availableProjects)
            ? entry.availableProjects.length
            : undefined
        out.push({
          kind: 'bot_target_access',
          id,
          text: reason ? `${targetName} — ${reason}` : targetName,
          title: targetName,
          status: outcome ?? 'pending',
          grantAsk: {
            askKind,
            targetName,
            hostId,
            hostName,
            level,
            reason,
            ...(entry.registerProjectOnly ? { registerProjectOnly: true } : {}),
            ...(entry.unregisterProjectOnly ? { unregisterProjectOnly: true } : {}),
            ...(needsScopeSelection ? { needsScopeSelection: true, availableProjects } : {}),
            ...(entry.requestedFolder ? { requestedFolder: true } : {}),
            ...(unregisterProjectCount !== undefined ? { unregisterProjectCount } : {}),
            existingFolderGrantLevel: isBotGrantLevel(entry.existingFolderGrantLevel)
              ? entry.existingFolderGrantLevel
              : null,
            handoffHandle,
            outcome,
          },
          at: null,
        })
        break
      }
      case 'bot_ssh_access': {
        const alias = cleanSingleLine(entry.alias, 120) || 'SSH access'
        const reason = cleanSingleLine(entry.reason, 240)
        const level = isBotSshGrantLevel(entry.level) ? entry.level : 'read'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.decision, 32) : null
        out.push({
          kind: 'bot_ssh_access',
          id,
          text: reason ? `${alias} — ${reason}` : alias,
          title: alias,
          status: outcome ?? 'pending',
          grantAsk: {
            askKind: 'ssh',
            targetName: alias,
            hostId: null,
            hostName: '',
            level,
            reason,
            production: entry.production === true,
            current: cleanSingleLine(entry.current, 16) || 'none',
            outcome,
          },
          at: null,
        })
        break
      }
      case 'bot_delivery': {
        const title = cleanSingleLine(entry.title, 140) || 'Delivery'
        const projectName = cleanSingleLine(entry.projectName, 100)
        const branch = cleanSingleLine(entry.branch, 100) || null
        const requestId =
          typeof entry.requestId === 'string' && !hasControlOrSurrogate(entry.requestId)
            ? entry.requestId
            : undefined
        const sessionId =
          typeof entry.sessionId === 'string' && !hasControlOrSurrogate(entry.sessionId)
            ? entry.sessionId
            : null
        const d = entry.delivery
        const delivery: WireTranscriptDelivery | undefined = d
          ? {
              summary: cleanSingleLine(d.summary, 200),
              rule: d.rule ? cleanSingleLine(d.rule, 240) || null : null,
              base: d.base ? cleanSingleLine(d.base, 100) || null : null,
              added: typeof d.added === 'number' && Number.isInteger(d.added) ? d.added : null,
              removed:
                typeof d.removed === 'number' && Number.isInteger(d.removed) ? d.removed : null,
              files: typeof d.files === 'number' && Number.isInteger(d.files) ? d.files : null,
              held: d.held === true,
              choice: d.choice ? cleanSingleLine(d.choice, 24) || null : null,
              empty: d.empty === true,
              passed: typeof d.passedAt === 'number',
              stopped: typeof d.stoppedAt === 'number',
              checks: Array.isArray(d.checks)
                ? d.checks.slice(0, 8).map((c) => ({
                    name: cleanSingleLine(c.name, 60) || 'check',
                    ok: c.ok === true,
                    ...(typeof c.count === 'number' && Number.isInteger(c.count)
                      ? { count: c.count }
                      : {}),
                  }))
                : [],
              steps: Array.isArray(d.steps)
                ? d.steps.slice(0, 8).map((s) => ({
                    kind: cleanSingleLine(s.kind, 24) || 'step',
                    state: cleanSingleLine(s.state, 24) || 'todo',
                    ...(typeof s.pr === 'number' && Number.isInteger(s.pr) ? { pr: s.pr } : {}),
                    ...(s.into ? { into: cleanSingleLine(s.into, 80) } : {}),
                  }))
                : [],
            }
          : undefined
        const status =
          delivery?.choice ??
          (delivery?.held
            ? 'held'
            : delivery?.empty
              ? 'empty'
              : delivery?.passed
                ? 'passed'
                : 'ready')
        out.push({
          kind: 'bot_delivery',
          id,
          text: delivery?.summary || (projectName ? `${title} (${projectName})` : title),
          title,
          status,
          ...(requestId ? { requestId } : {}),
          ...(projectName ? { projectName } : {}),
          branch,
          sessionId,
          ...(delivery ? { delivery } : {}),
          at: null,
        })
        break
      }
      case 'bot_handoff': {
        const title = cleanSingleLine(entry.title || entry.botName, 140) || 'Handoff'
        const summary = cleanMultiline(entry.summary || entry.prompt, 400).trim()
        const handoffBotName = cleanSingleLine(entry.botName, 80)
        const handoffBotHandle = cleanSingleLine(entry.botHandle, 40)
        const sessionId =
          typeof entry.botSessionId === 'string' && !hasControlOrSurrogate(entry.botSessionId)
            ? entry.botSessionId
            : null
        out.push({
          kind: 'bot_handoff',
          id,
          text: summary || title,
          title,
          status: cleanSingleLine(entry.status, 32) || 'sent',
          ...(handoffBotName ? { handoffBotName } : {}),
          ...(handoffBotHandle ? { handoffBotHandle } : {}),
          sessionId,
          at: optNonNegInt(entry.endedAt),
        })
        break
      }
      case 'bot_receipt': {
        const rawJobs = Array.isArray(entry.jobs) ? entry.jobs : []
        const jobs: WireTranscriptReceiptJob[] = []
        for (const j of rawJobs.slice(0, 8)) {
          if (!j) continue
          const jTitle = cleanSingleLine(j.title, 120)
          if (!jTitle) continue
          jobs.push({
            title: jTitle,
            projectName: cleanSingleLine(j.projectName, 80),
            status: REQUEST_STATUSES.has(j.status) ? j.status : 'queued',
            sessionId:
              typeof j.sessionId === 'string' && !hasControlOrSurrogate(j.sessionId)
                ? j.sessionId
                : null,
          })
        }
        if (jobs.length > 0) {
          out.push({
            kind: 'bot_receipt',
            id,
            text: jobs.map((j) => j.title).join(' · '),
            title: 'Dispatched work',
            status: 'queued',
            jobs,
            at: null,
          })
        }
        break
      }
      case 'bot_notice': {
        const label = cleanSingleLine(entry.sourceLabel, 80)
        const asked = cleanSingleLine(entry.asked || entry.job?.title, 200)
        const text = label && asked ? `${label}: ${asked}` : asked || label || 'External trigger'
        out.push({ kind: 'notice', id, text, title: label || 'Trigger', at: null })
        break
      }
      case 'bot_event': {
        const verb = entry.event === 'paused' ? 'Paused' : 'Resumed'
        out.push({
          kind: 'notice',
          id,
          text: verb,
          status: entry.event,
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'bot_change': {
        const botName = cleanSingleLine(entry.bot?.name, 120) || 'Bot proposal'
        const handle = cleanSingleLine(entry.bot?.handle, 40) || null
        const op = cleanSingleLine(entry.action, 24) || 'update'
        const summary = cleanSingleLine(entry.bot?.description, 240) || null
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        const canEditCreate = entry.action === 'create' && entry.outcome === null
        out.push({
          kind: 'bot_change',
          id,
          text: summary || botName,
          title: botName,
          status: outcome ?? 'pending',
          botChange: {
            op,
            botName,
            handle,
            summary,
            outcome,
            ...(canEditCreate ? { canEditCreate: true } : {}),
          },
          at: null,
        })
        break
      }
      case 'bot_channel_reply': {
        const target =
          cleanSingleLine(entry.chatTitle || entry.channelTitle, 120) || 'Channel reply'
        const preview = sanitizeTranscriptText(entry.body || entry.error, 300, true)
        const pending = entry.state === 'waiting'
        out.push({
          kind: 'interactive',
          interactiveKind: 'bot_channel_reply',
          id,
          title: target,
          text: preview || target,
          status: cleanSingleLine(entry.state, 32) || 'waiting',
          ...(pending ? { needsFullSession: true } : {}),
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'memory': {
        const title = cleanSingleLine(entry.title, 120) || 'Memory'
        const detail = cleanSingleLine(entry.draft?.description || entry.action, 200)
        const pending = entry.status === 'proposed'
        out.push({
          kind: 'interactive',
          interactiveKind: 'memory',
          id,
          title,
          text: detail || title,
          status: cleanSingleLine(entry.status, 32) || 'written',
          ...(pending ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'routine_change': {
        const title = cleanSingleLine(entry.routine?.name, 120) || 'Routine'
        const detail = cleanSingleLine(entry.routine?.prompt || entry.action, 200)
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        out.push({
          kind: 'interactive',
          interactiveKind: 'routine_change',
          id,
          title,
          text: detail || title,
          status: outcome ?? 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'settings_change': {
        const first = entry.items?.[0]
        const title = cleanSingleLine(first?.name || first?.id, 120) || 'Settings change'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        const pending = entry.asked && entry.outcome === null
        out.push({
          kind: 'interactive',
          interactiveKind: 'settings_change',
          id,
          title,
          text: title,
          status: outcome ?? (pending ? 'pending' : 'done'),
          ...(pending ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'mcp_change': {
        const title =
          cleanSingleLine(entry.server?.title || entry.items?.[0]?.title, 120) || 'MCP change'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        out.push({
          kind: 'interactive',
          interactiveKind: 'mcp_change',
          id,
          title,
          text: title,
          status: outcome ?? 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'extension_change': {
        const title =
          cleanSingleLine(entry.install?.title || entry.items?.[0]?.title, 120) ||
          'Extension change'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        out.push({
          kind: 'interactive',
          interactiveKind: 'extension_change',
          id,
          title,
          text: title,
          status: outcome ?? 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'artifact': {
        const title = cleanSingleLine(entry.title, 140) || 'Artifact'
        out.push({
          kind: 'interactive',
          interactiveKind: 'artifact',
          id,
          title,
          text: title,
          status: cleanSingleLine(entry.action, 32) || 'update',
          at: null,
        })
        break
      }
      case 'genui': {
        const title = cleanSingleLine(entry.title, 140) || 'Interactive UI'
        const pending = entry.status === 'active' && entry.interaction === 'blocking'
        out.push({
          kind: 'interactive',
          interactiveKind: 'genui',
          id,
          title,
          text: title,
          status: cleanSingleLine(entry.status, 32) || 'active',
          ...(pending ? { needsFullSession: true } : {}),
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'decision': {
        const title = cleanSingleLine(entry.title, 140) || 'Decision'
        const detail = cleanSingleLine(entry.context, 220)
        const pending = entry.status === 'waiting'
        out.push({
          kind: 'interactive',
          interactiveKind: 'decision',
          id,
          title,
          text: detail || title,
          status: cleanSingleLine(entry.status, 32) || 'pending',
          ...(pending ? { needsFullSession: true } : {}),
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'browser_origin': {
        const title = cleanSingleLine(entry.origin, 140) || 'Website access'
        out.push({
          kind: 'interactive',
          interactiveKind: 'browser_origin',
          id,
          title,
          text: title,
          status: entry.decision ? cleanSingleLine(entry.decision, 32) : 'pending',
          ...(entry.decision === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'control_ask': {
        const title = cleanSingleLine(entry.target || entry.surface, 120) || 'Action required'
        const detail = cleanSingleLine(entry.reason, 220)
        out.push({
          kind: 'interactive',
          interactiveKind: 'control_ask',
          id,
          title,
          text: detail || title,
          status: entry.outcome ? cleanSingleLine(entry.outcome, 32) : 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'device_access': {
        const title = cleanSingleLine(entry.deviceName, 120) || 'Device access'
        out.push({
          kind: 'interactive',
          interactiveKind: 'device_access',
          id,
          title,
          text: title,
          status: entry.decision ? cleanSingleLine(entry.decision, 32) : 'pending',
          ...(entry.decision === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'surface_access': {
        const title = cleanSingleLine(entry.targetName || entry.surface, 120) || 'Surface access'
        out.push({
          kind: 'interactive',
          interactiveKind: 'surface_access',
          id,
          title,
          text: title,
          status: entry.decision ? cleanSingleLine(entry.decision, 32) : 'pending',
          ...(entry.decision === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'computer_app': {
        const title = cleanSingleLine(entry.appName, 120) || 'App access'
        out.push({
          kind: 'interactive',
          interactiveKind: 'computer_app',
          id,
          title,
          text: title,
          status: entry.decision ? cleanSingleLine(entry.decision, 32) : 'pending',
          ...(entry.decision === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'computer_setup': {
        const title = 'Computer use setup'
        const detail = Array.isArray(entry.steps) ? entry.steps.join(', ') : ''
        out.push({
          kind: 'interactive',
          interactiveKind: 'computer_setup',
          id,
          title,
          text: cleanSingleLine(detail, 200) || title,
          status: entry.outcome ? cleanSingleLine(entry.outcome, 32) : 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'file_access': {
        const title = 'File access'
        const detail = cleanSingleLine(entry.reason, 220)
        const pending = entry.source === 'tool' && entry.outcome === null
        out.push({
          kind: 'interactive',
          interactiveKind: 'file_access',
          id,
          title,
          text: detail || title,
          status: entry.outcome
            ? cleanSingleLine(entry.outcome, 32)
            : pending
              ? 'pending'
              : 'notice',
          ...(pending ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'project_mcp': {
        const title =
          cleanSingleLine(entry.servers?.[0]?.name || entry.files?.[0], 120) || 'Project MCP'
        const pending = !entry.notice && entry.decision === null
        out.push({
          kind: 'interactive',
          interactiveKind: 'project_mcp',
          id,
          title,
          text: title,
          status: entry.decision
            ? cleanSingleLine(entry.decision, 32)
            : pending
              ? 'pending'
              : 'notice',
          ...(pending ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'project_hooks': {
        const title = cleanSingleLine(entry.hooks?.[0]?.event, 120) || 'Project hooks'
        out.push({
          kind: 'interactive',
          interactiveKind: 'project_hooks',
          id,
          title,
          text: title,
          status: entry.decision ? cleanSingleLine(entry.decision, 32) : 'pending',
          ...(entry.decision === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'problem_report': {
        const title = cleanSingleLine(entry.title, 140) || 'Problem report'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        out.push({
          kind: 'interactive',
          interactiveKind: 'problem_report',
          id,
          title,
          text: cleanSingleLine(entry.details, 220) || title,
          status: outcome ?? 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: optNonNegInt(entry.at),
        })
        break
      }
      case 'market_publish': {
        const title =
          cleanSingleLine(entry.item.name || entry.item.slug, 140) || 'Marketplace publish'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        out.push({
          kind: 'interactive',
          interactiveKind: 'market_publish',
          id,
          title,
          text: title,
          status: outcome ?? 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'ssh_access': {
        const title =
          cleanSingleLine(entry.groupLabel || entry.targets?.[0]?.alias, 120) || 'SSH access'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        out.push({
          kind: 'interactive',
          interactiveKind: 'ssh_access',
          id,
          title,
          text: cleanSingleLine(entry.reason, 220) || title,
          status: outcome ?? 'pending',
          ...(entry.outcome === null ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'ssh_exec': {
        const title = cleanSingleLine(entry.targets?.[0]?.alias, 120) || 'SSH command'
        const outcome = entry.outcome ? cleanSingleLine(entry.outcome.kind, 32) : null
        const pending =
          entry.outcome === null &&
          (entry.phase === 'pending_exec' || entry.phase === 'pending_rollout')
        out.push({
          kind: 'interactive',
          interactiveKind: 'ssh_exec',
          id,
          title,
          text: cleanSingleLine(entry.command, 200) || title,
          status: outcome ?? cleanSingleLine(entry.phase, 32),
          ...(pending ? { needsFullSession: true } : {}),
          at: null,
        })
        break
      }
      case 'ssh_alert': {
        const title = cleanSingleLine(entry.alias || entry.endpoint, 120) || 'SSH alert'
        out.push({
          kind: 'interactive',
          interactiveKind: 'ssh_alert',
          id,
          title,
          text: cleanSingleLine(entry.alertKind, 60) || title,
          status: 'alert',
          needsFullSession: true,
          at: null,
        })
        break
      }
      case 'task_delivery': {
        const title = cleanSingleLine(entry.title, 140) || 'Task delivery'
        out.push({
          kind: 'interactive',
          interactiveKind: 'task_delivery',
          id,
          title,
          text: title,
          status: entry.status,
          at: null,
        })
        break
      }
      case 'remote_delegation': {
        const title = cleanSingleLine(entry.targetHostName, 120) || 'Remote delegation'
        out.push({
          kind: 'interactive',
          interactiveKind: 'remote_delegation',
          id,
          title,
          text:
            cleanSingleLine(entry.summary || entry.targetTitle || entry.promptPreview, 220) ||
            title,
          status: entry.outcome ?? 'running',
          at: null,
        })
        break
      }
      default:
        break
    }
  }
  return out
}

const SESSION_STATUSES = new Set<SessionStatus>([
  'starting',
  'running',
  'awaiting_permission',
  'ready',
  'closed',
  'failed',
  'auth_required',
])

function safeSessionStatus(status: unknown): SessionStatus {
  return typeof status === 'string' && SESSION_STATUSES.has(status as SessionStatus)
    ? (status as SessionStatus)
    : 'closed'
}

function projectTargets(raw: unknown): WireHostTarget[] {
  if (!Array.isArray(raw)) return []
  const out: WireHostTarget[] = []
  for (const item of raw.slice(0, 32)) {
    if (!isRecord(item)) continue
    const hostId =
      item.hostId === null
        ? null
        : typeof item.hostId === 'string' &&
            item.hostId.length > 0 &&
            !hasControlOrSurrogate(item.hostId)
          ? item.hostId
          : undefined
    if (hostId === undefined) continue
    const platform: Platform =
      item.platform === 'darwin' || item.platform === 'win32' || item.platform === 'linux'
        ? item.platform
        : 'linux'
    const projects: WireHostTargetProject[] = []
    if (Array.isArray(item.projects)) {
      for (const proj of item.projects.slice(0, 200)) {
        if (!isRecord(proj) || typeof proj.path !== 'string' || !proj.path) continue
        if (hasControlOrSurrogate(proj.path)) continue
        projects.push({
          path: proj.path,
          name: cleanSingleLine(proj.name, 120) || folderBasename(proj.path),
        })
      }
    }
    out.push({
      hostId,
      name: cleanSingleLine(item.name, 120) || (hostId === null ? 'This computer' : hostId),
      platform,
      online: item.online === true,
      self: item.self === true,
      projects,
    })
  }
  return out
}

function projectCommands(raw: unknown): WireSlashCommand[] {
  if (!Array.isArray(raw)) return []
  const out: WireSlashCommand[] = []
  const seen = new Set<string>()
  for (const item of raw.slice(0, MAX_COMMANDS)) {
    if (!isRecord(item) || typeof item.name !== 'string') continue
    const name = cleanSingleLine(item.name, 80)
    if (!name || seen.has(name)) continue
    seen.add(name)
    out.push({
      name,
      description: cleanSingleLine(item.description, 200),
    })
  }
  return out
}

export class BotsService {
  private readonly bots = new Map<string, WireBot>()
  private readonly rawBots = new Map<string, BotView>()
  private readonly botChannelKeys = new Map<string, Set<string>>()
  private readonly botHoldRefs = new Map<string, Map<string, BotGrantRef>>()
  private channelMeta = new Map<string, SanitizedChannelMeta>()
  private readonly requests = new Map<string, WireBotRequest>()
  private readonly sessionToBot = new Map<string, string>()
  private closing = false

  private readonly channels?: BotChannelSettings
  private readonly avatar: LiveBotAvatarService<WireBot>
  private readonly mentions: BotMentionsService
  private readonly remoteMentions = new Map<
    string,
    { generation: number; bots: Map<string, WireBot> }
  >()
  private unsubscribeMentions?: () => void
  private mentionEpoch = 0
  private readonly space: BotSpaceService
  private readonly options: BotsServiceOptions
  constructor(
    private readonly ctx: ServiceContext,
    channelSettings = false,
    options: BotsServiceOptions = {},
  ) {
    this.options = options
    this.space = new BotSpaceService(ctx)
    this.mentions = new BotMentionsService(ctx, {
      remote: !!options.remote,
      grantUploadPath: options.grantUploadPath,
      targetPort: (hostId, botId) => {
        const target = options.mentionHub?.workspacePort(hostId)
        const current = this.remoteMentions.get(hostId)
        if (!target || target.generation !== current?.generation || !current.bots.has(botId))
          throw new PreviewError('agent_unavailable')
        return target.port
      },
    })
    this.avatar = new LiveBotAvatarService<WireBot>({
      port: ctx.port,
      ...(options.localPort ? { localPort: options.localPort } : {}),
      targetHostId: options.targetHostId ?? (options.remote ? 'remote' : null),
      locale: () => this.locale(),
      ensureBot: (botId) => this.ensureBot(botId),
      trackBot: (updated) => this.trackBot(updated),
    })
    if (channelSettings)
      this.channels = new BotChannelSettings(ctx, (id) => !this.closing && this.bots.has(id))
  }

  private locale(): string {
    return typeof this.ctx.locale === 'function' ? this.ctx.locale() : 'en'
  }

  private trackBot(bot: BotView, options?: { resetPages?: boolean }): WireBot | null {
    const merged = options?.resetPages ? bot : mergeBotChatPages(this.rawBots.get(bot.id), bot)
    const holds = new Map<string, BotGrantRef>()
    const projected = projectBot(merged, this.channelMeta, holds)
    if (!projected) return null
    this.rawBots.set(projected.id, merged)
    this.bots.set(projected.id, projected)
    if (holds.size > 0) this.botHoldRefs.set(projected.id, holds)
    else this.botHoldRefs.delete(projected.id)
    const keys = new Set<string>()
    if (isRecord(merged.channels)) {
      for (const [key, binding] of Object.entries(merged.channels)) {
        if (isRecord(binding) && binding.enabled === true) keys.add(key)
      }
    }
    this.botChannelKeys.set(projected.id, keys)
    if (projected.mainSessionId) {
      this.sessionToBot.set(projected.mainSessionId, projected.id)
    }
    for (const chat of projected.chats) {
      if (chat.sessionId) this.sessionToBot.set(chat.sessionId, projected.id)
    }
    return projected
  }

  private trackRequest(req: BotRequest): WireBotRequest | null {
    const projected = projectRequest(req)
    if (!projected) return null
    this.requests.set(projected.id, projected)
    if (projected.sessionId) {
      this.sessionToBot.set(projected.sessionId, projected.botId)
    }
    return projected
  }

  private removeBot(botId: string): void {
    this.bots.delete(botId)
    this.rawBots.delete(botId)
    this.botChannelKeys.delete(botId)
    this.botHoldRefs.delete(botId)
    for (const [reqId, req] of this.requests) {
      if (req.botId === botId) this.requests.delete(reqId)
    }
    for (const [sessionId, owner] of this.sessionToBot) {
      if (owner === botId) this.sessionToBot.delete(sessionId)
    }
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    const { action } = data
    if (typeof action !== 'string') throw new PreviewError('invalid_request')

    switch (action) {
      case 'list':
        assertAllowedKeys(data, LIST_KEYS)
        return { action: 'list' }
      case 'get':
        assertAllowedKeys(data, GET_KEYS)
        return { action: 'get', botId: safeId(data.botId) }
      case 'agentOptions':
        assertAllowedKeys(data, AGENT_OPTIONS_KEYS)
        return { action: 'agentOptions' }
      case 'listResources': {
        assertAllowedKeys(data, LIST_RESOURCES_KEYS)
        const botId = data.botId === undefined ? undefined : safeId(data.botId)
        if (data.force !== undefined && typeof data.force !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'listResources',
          ...(botId !== undefined ? { botId } : {}),
          force: data.force === true,
        }
      }
      case 'create': {
        assertAllowedKeys(data, CREATE_KEYS)
        const name = parseName(data.name)
        const handle = parseHandle(data.handle)
        const description =
          data.description === undefined ? undefined : parseDescription(data.description)
        const avatarKind =
          data.avatarKind === undefined
            ? 'preset'
            : data.avatarKind === 'preset' || data.avatarKind === 'monogram'
              ? data.avatarKind
              : (() => {
                  throw new PreviewError('invalid_request')
                })()
        const palette = data.palette === undefined ? 'fox' : parsePalette(data.palette)
        const preset = data.preset === undefined ? 'fox' : parsePreset(data.preset)
        const monogramText =
          data.monogramText === undefined ? undefined : parseMonogramText(data.monogramText)
        if (!isRealAgent(data.agentId)) throw new PreviewError('invalid_request')
        const model = data.model === undefined ? undefined : parseOptionalModel(data.model)
        const effort = data.effort === undefined ? undefined : parseOptionalEffort(data.effort)
        const roleMarkdown =
          data.roleMarkdown === undefined ? '' : parseRoleMarkdown(data.roleMarkdown)
        const chatLevel: BotGrantLevel | null | undefined =
          data.chatLevel === undefined
            ? null
            : data.chatLevel === null
              ? null
              : parseGrantLevel(data.chatLevel)
        const projectGrants =
          data.projectGrants === undefined
            ? []
            : parseProjectGrants(data.projectGrants, (p) => this.ctx.project(p))
        const computerGrantLevel =
          data.computerGrantLevel === undefined
            ? undefined
            : data.computerGrantLevel === null
              ? null
              : parseGrantLevel(data.computerGrantLevel)
        const computerGrants =
          data.computerGrants === undefined ? [] : parseComputerGrants(data.computerGrants)
        const folderGrants =
          data.folderGrants === undefined ? [] : parseFolderGrants(data.folderGrants)
        const sshGrants = data.sshGrants === undefined ? [] : parseSshGrants(data.sshGrants)
        const mcpToolGrants =
          data.mcpToolGrants === undefined ? [] : parseMcpToolGrants(data.mcpToolGrants)
        const limits = data.limits === undefined ? undefined : parseLimits(data.limits)
        if (data.showWorkInProjects !== undefined && typeof data.showWorkInProjects !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.syncMode !== undefined && !isBotSyncMode(data.syncMode)) {
          throw new PreviewError('invalid_request')
        }
        const createdBy = data.createdBy === undefined ? undefined : parseCreatedBy(data.createdBy)
        return {
          action: 'create',
          name,
          handle,
          ...(description !== undefined ? { description } : {}),
          avatarKind,
          palette,
          preset,
          ...(monogramText !== undefined ? { monogramText } : {}),
          agentId: data.agentId,
          ...(model !== undefined ? { model } : {}),
          ...(effort !== undefined ? { effort } : {}),
          roleMarkdown,
          chatLevel,
          projectGrants,
          ...(computerGrantLevel !== undefined ? { computerGrantLevel } : {}),
          computerGrants,
          folderGrants,
          sshGrants,
          mcpToolGrants,
          ...(limits !== undefined ? { limits } : {}),
          ...(data.showWorkInProjects !== undefined
            ? { showWorkInProjects: data.showWorkInProjects }
            : {}),
          ...(data.syncMode !== undefined ? { syncMode: data.syncMode } : {}),
          ...(createdBy !== undefined ? { createdBy } : {}),
        }
      }
      case 'update': {
        assertAllowedKeys(data, UPDATE_KEYS)
        const botId = safeId(data.botId)
        const parsed: Extract<ParsedRequest, { action: 'update' }> = { action: 'update', botId }
        let hasChange = false
        if (data.name !== undefined) {
          parsed.name = parseName(data.name)
          hasChange = true
        }
        if (data.handle !== undefined) {
          parsed.handle = parseHandle(data.handle)
          hasChange = true
        }
        if (data.description !== undefined) {
          parsed.description = parseDescription(data.description)
          hasChange = true
        }
        if (data.avatarKind !== undefined) {
          if (data.avatarKind !== 'preset' && data.avatarKind !== 'monogram') {
            throw new PreviewError('invalid_request')
          }
          parsed.avatarKind = data.avatarKind
          hasChange = true
        }
        if (data.palette !== undefined) {
          parsed.palette = parsePalette(data.palette)
          hasChange = true
        }
        if (data.preset !== undefined) {
          parsed.preset = parsePreset(data.preset)
          hasChange = true
        }
        if (data.monogramText !== undefined) {
          parsed.monogramText = parseMonogramText(data.monogramText)
          hasChange = true
        }
        if (data.agentId !== undefined) {
          if (!isRealAgent(data.agentId)) throw new PreviewError('invalid_request')
          parsed.agentId = data.agentId
          hasChange = true
        }
        if (data.model !== undefined) {
          parsed.model = parseOptionalModel(data.model)
          hasChange = true
        }
        if (data.effort !== undefined) {
          parsed.effort = parseOptionalEffort(data.effort)
          hasChange = true
        }
        if (data.roleMarkdown !== undefined) {
          parsed.roleMarkdown = parseRoleMarkdown(data.roleMarkdown)
          // Require the roleHash observed at load time; never bypass conflict checks.
          if (
            typeof data.expectedRoleHash !== 'string' ||
            !ROLE_HASH_RE.test(data.expectedRoleHash)
          ) {
            throw new PreviewError('invalid_request')
          }
          parsed.expectedRoleHash = data.expectedRoleHash
          hasChange = true
        } else if (data.expectedRoleHash !== undefined) {
          throw new PreviewError('unexpected_field')
        }
        if (data.chatLevel !== undefined) {
          parsed.chatLevel = data.chatLevel === null ? null : parseGrantLevel(data.chatLevel)
          hasChange = true
        }
        if (data.grantChanges !== undefined) {
          parsed.grantChanges = parseGrantChanges(data.grantChanges, (p) => this.ctx.project(p))
          hasChange = true
        }
        if (data.limits !== undefined) {
          parsed.limits = parseLimits(data.limits)
          hasChange = true
        }
        if (data.notify !== undefined) {
          parsed.notify = parseNotify(data.notify)
          hasChange = true
        }
        if (data.collab !== undefined) {
          parsed.collab = parseCollab(data.collab)
          hasChange = true
        }
        if (data.showWorkInProjects !== undefined) {
          if (typeof data.showWorkInProjects !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          parsed.showWorkInProjects = data.showWorkInProjects
          hasChange = true
        }
        if (data.syncMode !== undefined) {
          if (!isBotSyncMode(data.syncMode)) throw new PreviewError('invalid_request')
          parsed.syncMode = data.syncMode
          hasChange = true
        }
        if (!hasChange) throw new PreviewError('invalid_request')
        return parsed
      }
      case 'delete': {
        assertAllowedKeys(data, DELETE_KEYS)
        if (data.keepSessions !== undefined && typeof data.keepSessions !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'delete',
          botId: safeId(data.botId),
          keepSessions: data.keepSessions ?? true,
        }
      }
      case 'setPaused':
        assertAllowedKeys(data, PAUSE_KEYS)
        if (typeof data.paused !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'setPaused', botId: safeId(data.botId), paused: data.paused }
      case 'newChat':
        assertAllowedKeys(data, NEW_CHAT_KEYS)
        return { action: 'newChat', botId: safeId(data.botId) }
      case 'renameChat': {
        assertAllowedKeys(data, RENAME_CHAT_KEYS)
        if (typeof data.title !== 'string' || hasControlOrSurrogate(data.title)) {
          throw new PreviewError('invalid_request')
        }
        const title = data.title.trim().replace(/\s+/g, ' ')
        if (!title || title.length > BOT_CHAT_TITLE_CHARS) throw new PreviewError('invalid_request')
        return {
          action: 'renameChat',
          botId: safeId(data.botId),
          chatId: safeId(data.chatId),
          title,
        }
      }
      case 'archiveChat':
        assertAllowedKeys(data, CHAT_ID_KEYS)
        return { action: 'archiveChat', botId: safeId(data.botId), chatId: safeId(data.chatId) }
      case 'restoreChat':
        assertAllowedKeys(data, CHAT_ID_KEYS)
        return { action: 'restoreChat', botId: safeId(data.botId), chatId: safeId(data.chatId) }
      case 'deleteChat':
        assertAllowedKeys(data, CHAT_ID_KEYS)
        return { action: 'deleteChat', botId: safeId(data.botId), chatId: safeId(data.chatId) }
      case 'setDefaultChat':
        assertAllowedKeys(data, CHAT_ID_KEYS)
        return { action: 'setDefaultChat', botId: safeId(data.botId), chatId: safeId(data.chatId) }
      case 'setChatLevel':
        assertAllowedKeys(data, SET_CHAT_LEVEL_KEYS)
        return {
          action: 'setChatLevel',
          botId: safeId(data.botId),
          chatId: safeId(data.chatId),
          level: parseGrantLevel(data.level),
        }
      case 'sendChat': {
        assertAllowedKeys(data, SEND_CHAT_KEYS)
        const botId = safeId(data.botId)
        const chatId = data.chatId === undefined ? undefined : safeId(data.chatId)
        const rawText = data.text === undefined ? '' : data.text
        if (typeof rawText !== 'string') throw new PreviewError('missing_text')
        if (rawText.length > MAX_CHAT_TEXT_CHARS) throw new PreviewError('text_too_long')
        if (hasMultilineForbidden(rawText)) throw new PreviewError('invalid_request')
        const text = rawText.trim()
        const attachments =
          data.attachments === undefined ? undefined : parseChatAttachments(data.attachments)
        if (!text && (!attachments || attachments.length === 0)) {
          throw new PreviewError('empty_text')
        }
        const start = data.start === undefined ? undefined : parseSendChatStart(data.start)
        const preparedId = data.preparedId === undefined ? undefined : safeId(data.preparedId)
        return {
          action: 'sendChat',
          botId,
          ...(chatId !== undefined ? { chatId } : {}),
          text,
          ...(attachments !== undefined ? { attachments } : {}),
          ...(start !== undefined && Object.keys(start).length > 0 ? { start } : {}),
          ...(preparedId !== undefined ? { preparedId } : {}),
        }
      }
      case 'cancelChat':
        assertAllowedKeys(data, CANCEL_CHAT_KEYS)
        return {
          action: 'cancelChat',
          botId: safeId(data.botId),
          sessionId: safeId(data.sessionId),
        }
      case 'respondPermission':
        assertAllowedKeys(data, RESPOND_PERM_KEYS)
        return {
          action: 'respondPermission',
          botId: safeId(data.botId),
          sessionId: safeId(data.sessionId),
          requestId: safeId(data.requestId),
          optionId: safeId(data.optionId),
        }
      case 'deliveryAction': {
        assertAllowedKeys(data, DELIVERY_ACTION_KEYS)
        if (!isBotDeliveryAction(data.deliveryAction)) throw new PreviewError('invalid_request')
        return {
          action: 'deliveryAction',
          botId: safeId(data.botId),
          requestId: safeId(data.requestId),
          deliveryAction: data.deliveryAction,
        }
      }
      case 'answerBotChange': {
        assertAllowedKeys(data, ANSWER_CHANGE_KEYS)
        if (data.decision !== 'confirm' && data.decision !== 'decline') {
          throw new PreviewError('invalid_request')
        }
        if (data.keepSessions !== undefined && typeof data.keepSessions !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'answerBotChange',
          botId: safeId(data.botId),
          sessionId: safeId(data.sessionId),
          entryId: safeId(data.entryId),
          decision: data.decision,
          ...(data.keepSessions !== undefined ? { keepSessions: data.keepSessions } : {}),
        }
      }
      case 'chatHistory':
        assertAllowedKeys(data, HISTORY_KEYS)
        return {
          action: 'chatHistory',
          botId: safeId(data.botId),
          sessionId: safeId(data.sessionId),
        }
      case 'cancelRequest':
        assertAllowedKeys(data, CANCEL_REQ_KEYS)
        return {
          action: 'cancelRequest',
          botId: safeId(data.botId),
          requestId: safeId(data.requestId),
        }
      case 'show': {
        assertAllowedKeys(data, SHOW_KEYS)
        const botId = data.botId === null ? null : safeId(data.botId)
        const chatSessionId =
          data.chatSessionId === undefined
            ? undefined
            : data.chatSessionId === null
              ? null
              : safeId(data.chatSessionId)
        if (data.opened !== undefined && typeof data.opened !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'show',
          botId,
          ...(chatSessionId !== undefined ? { chatSessionId } : {}),
          ...(data.opened !== undefined ? { opened: data.opened } : {}),
        }
      }
      case 'revealWorkspace':
        assertAllowedKeys(data, REVEAL_WORKSPACE_KEYS)
        return { action: 'revealWorkspace', botId: safeId(data.botId) }
      case 'checkFolder':
        assertAllowedKeys(data, CHECK_FOLDER_KEYS)
        return {
          action: 'checkFolder',
          hostId: parseOptionalHostId(data.hostId),
          path: parseFolderPath(data.path),
        }
      case 'listChats': {
        assertAllowedKeys(data, LIST_CHATS_KEYS)
        if (data.archived !== undefined && typeof data.archived !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const chatId = data.chatId === undefined ? undefined : safeId(data.chatId)
        const sessionId = data.sessionId === undefined ? undefined : safeId(data.sessionId)
        if (chatId !== undefined && sessionId !== undefined) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'listChats',
          botId: safeId(data.botId),
          archived: data.archived === true,
          before: parsePageCursor(data.before),
          limit: parsePageLimit(data.limit),
          ...(chatId !== undefined ? { chatId } : {}),
          ...(sessionId !== undefined ? { sessionId } : {}),
        }
      }
      case 'listRequests': {
        assertAllowedKeys(data, LIST_REQUESTS_KEYS)
        return {
          action: 'listRequests',
          botId: safeId(data.botId),
          before: parsePageCursor(data.before),
          limit: parsePageLimit(data.limit),
        }
      }
      case 'keptWork':
        assertAllowedKeys(data, KEPT_WORK_KEYS)
        return { action: 'keptWork', botId: safeId(data.botId) }
      case 'grantConfirm':
        assertAllowedKeys(data, GRANT_CONFIRM_KEYS)
        return { action: 'grantConfirm', botId: safeId(data.botId), holdId: safeId(data.holdId) }
      case 'moveHome':
        assertAllowedKeys(data, MOVE_HOME_KEYS)
        return { action: 'moveHome', botId: safeId(data.botId), hostId: safeId(data.hostId) }
      case 'resetMain':
        assertAllowedKeys(data, RESET_MAIN_KEYS)
        return { action: 'resetMain', botId: safeId(data.botId) }
      case 'prepareChat': {
        assertAllowedKeys(data, PREPARE_CHAT_KEYS)
        const botId = safeId(data.botId)
        const chatId = data.chatId === undefined ? undefined : safeId(data.chatId)
        const start = data.start === undefined ? undefined : parseSendChatStart(data.start)
        if (data.replace !== undefined && typeof data.replace !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'prepareChat',
          botId,
          ...(chatId !== undefined ? { chatId } : {}),
          ...(start !== undefined && Object.keys(start).length > 0 ? { start } : {}),
          replace: data.replace === true,
        }
      }
      case 'discardPrepared': {
        assertAllowedKeys(data, DISCARD_PREPARED_KEYS)
        const botId = safeId(data.botId)
        const preparedId = data.preparedId === undefined ? undefined : safeId(data.preparedId)
        return {
          action: 'discardPrepared',
          botId,
          ...(preparedId !== undefined ? { preparedId } : {}),
        }
      }
      case 'listCommands': {
        assertAllowedKeys(data, LIST_COMMANDS_KEYS)
        const botId = safeId(data.botId)
        let agentId: AgentId | undefined
        if (data.agentId !== undefined) {
          if (!isRealAgent(data.agentId)) throw new PreviewError('invalid_request')
          agentId = data.agentId
        }
        const model = data.model === undefined ? undefined : parseOptionalModel(data.model)
        return {
          action: 'listCommands',
          botId,
          ...(agentId !== undefined ? { agentId } : {}),
          ...(model !== undefined ? { model } : {}),
        }
      }
      case 'dispatch': {
        assertAllowedKeys(data, DISPATCH_KEYS)
        const botId = safeId(data.botId)
        const targetHostId = parseOptionalHostId(data.targetHostId)
        const projectPath =
          targetHostId === null
            ? (() => {
                try {
                  return this.ctx.project(data.projectPath)
                } catch (error) {
                  // Also allow dispatching to a local extra folder explicitly granted to this Bot.
                  const cachedBot = this.rawBots.get(botId)
                  if (
                    typeof data.projectPath === 'string' &&
                    cachedBot &&
                    Array.isArray(cachedBot.grants) &&
                    cachedBot.grants.some(
                      (g) =>
                        g &&
                        g.kind === 'folder' &&
                        g.hostId === null &&
                        g.path === data.projectPath,
                    )
                  ) {
                    return parseFolderPath(data.projectPath)
                  }
                  throw new PreviewError(toSafeErrorCode(error, 'project_unavailable'))
                }
              })()
            : parseFolderPath(data.projectPath)
        if (typeof data.title !== 'string' || hasControlOrSurrogate(data.title)) {
          throw new PreviewError('invalid_request')
        }
        const title = data.title.trim().replace(/\s+/g, ' ')
        if (!title || title.length > MAX_DISPATCH_TITLE_CHARS) {
          throw new PreviewError('invalid_request')
        }
        if (typeof data.prompt !== 'string' || hasMultilineForbidden(data.prompt)) {
          throw new PreviewError('invalid_request')
        }
        if (data.prompt.length > MAX_DISPATCH_PROMPT_CHARS) throw new PreviewError('text_too_long')
        const prompt = data.prompt.trim()
        if (!prompt) throw new PreviewError('empty_text')
        let agentId: AgentId | undefined
        if (data.agentId !== undefined) {
          if (!isRealAgent(data.agentId)) throw new PreviewError('invalid_request')
          agentId = data.agentId
        }
        const model = data.model === undefined ? undefined : parseOptionalModel(data.model)
        if (data.worktree !== undefined && typeof data.worktree !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'dispatch',
          botId,
          targetHostId,
          projectPath,
          title,
          prompt,
          ...(agentId !== undefined ? { agentId } : {}),
          ...(model !== undefined ? { model } : {}),
          ...(data.worktree !== undefined ? { worktree: data.worktree } : {}),
        }
      }
      case 'dismissIdle':
        assertAllowedKeys(data, DISMISS_IDLE_KEYS)
        return { action: 'dismissIdle', botIds: parseIdList(data.botIds, MAX_LIST_BOTS) }
      case 'answerGrantAsk': {
        assertAllowedKeys(data, ANSWER_GRANT_ASK_KEYS)
        const botId = safeId(data.botId)
        const sessionId = safeId(data.sessionId)
        const entryId = safeId(data.entryId)
        if (data.kind !== 'target' && data.kind !== 'ssh' && data.kind !== 'handoff') {
          throw new PreviewError('invalid_request')
        }
        if (
          data.decision !== 'allow_once' &&
          data.decision !== 'allow_permanent' &&
          data.decision !== 'decline'
        ) {
          throw new PreviewError('invalid_request')
        }
        const level = data.level === undefined ? undefined : parseGrantLevel(data.level)
        if (data.registerProject !== undefined && typeof data.registerProject !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.unregisterProject !== undefined && typeof data.unregisterProject !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        let projectMode: BotHostProjectMode | undefined
        if (data.projectMode !== undefined) {
          if (data.projectMode !== 'all_projects' && data.projectMode !== 'selected_projects') {
            throw new PreviewError('invalid_request')
          }
          projectMode = data.projectMode
        }
        let projectIndices: number[] | undefined
        if (data.projectIndices !== undefined) {
          if (!Array.isArray(data.projectIndices)) {
            throw new PreviewError('invalid_request')
          }
          projectIndices = [
            ...new Set(
              data.projectIndices.map((idx) => {
                if (typeof idx !== 'number' || !Number.isSafeInteger(idx) || idx < 0) {
                  throw new PreviewError('invalid_request')
                }
                return idx
              }),
            ),
          ]
        }
        return {
          action: 'answerGrantAsk',
          botId,
          sessionId,
          entryId,
          kind: data.kind,
          decision: data.decision,
          ...(level !== undefined ? { level } : {}),
          ...(data.registerProject === true ? { registerProject: true } : {}),
          ...(data.unregisterProject === true ? { unregisterProject: true } : {}),
          ...(projectMode !== undefined ? { projectMode } : {}),
          ...(projectIndices !== undefined ? { projectIndices } : {}),
        }
      }
      case 'editBotCreateProposal': {
        assertAllowedKeys(data, EDIT_CREATE_PROPOSAL_KEYS)
        return {
          action: 'editBotCreateProposal',
          botId: safeId(data.botId),
          sessionId: safeId(data.sessionId),
          entryId: safeId(data.entryId),
        }
      }
      case 'exportBot':
        assertAllowedKeys(data, EXPORT_BOT_KEYS)
        return { action: 'exportBot', botId: safeId(data.botId) }
      case 'retryPending':
        assertAllowedKeys(data, WORK_REQUEST_ID_KEYS)
        return {
          action: 'retryPending',
          botId: safeId(data.botId),
          requestId: safeId(data.requestId),
        }
      case 'moveToFront':
        assertAllowedKeys(data, WORK_REQUEST_ID_KEYS)
        return {
          action: 'moveToFront',
          botId: safeId(data.botId),
          requestId: safeId(data.requestId),
        }
      case 'archiveDone':
        assertAllowedKeys(data, WORK_ARCHIVE_DONE_KEYS)
        return { action: 'archiveDone', botId: safeId(data.botId) }
      case 'archiveRequests':
        assertAllowedKeys(data, WORK_REQUEST_IDS_KEYS)
        return {
          action: 'archiveRequests',
          botId: safeId(data.botId),
          requestIds: parseIdList(data.requestIds, MAX_LIST_REQUESTS),
        }
      case 'unarchiveRequests':
        assertAllowedKeys(data, WORK_REQUEST_IDS_KEYS)
        return {
          action: 'unarchiveRequests',
          botId: safeId(data.botId),
          requestIds: parseIdList(data.requestIds, MAX_LIST_REQUESTS),
        }
      case 'deleteRequests':
        assertAllowedKeys(data, WORK_REQUEST_IDS_KEYS)
        return {
          action: 'deleteRequests',
          botId: safeId(data.botId),
          requestIds: parseIdList(data.requestIds, MAX_LIST_REQUESTS),
        }
      case 'copyAsMySession':
        assertAllowedKeys(data, COPY_WORK_SESSION_KEYS)
        return {
          action: 'copyAsMySession',
          ...(data.botId !== undefined ? { botId: safeId(data.botId) } : {}),
          sessionId: safeId(data.sessionId),
        }
      case 'setBotWorkVisibility': {
        assertAllowedKeys(data, SET_BOT_WORK_VISIBILITY_KEYS)
        if (data.visibility !== 'bot_private' && data.visibility !== 'project') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'setBotWorkVisibility',
          sessionId: safeId(data.sessionId),
          visibility: data.visibility,
        }
      }
      case 'settleCreateProposal':
        assertAllowedKeys(data, SETTLE_CREATE_PROPOSAL_KEYS)
        return {
          action: 'settleCreateProposal',
          sessionId: safeId(data.sessionId),
          entryId: safeId(data.entryId),
          createdBotId: safeId(data.createdBotId),
        }
      case 'groups':
        assertAllowedKeys(data, GROUPS_KEYS)
        return { action: 'groups' }
      case 'createGroup': {
        assertAllowedKeys(data, CREATE_GROUP_KEYS)
        const name = parseBotGroupName(data.name)
        const botIds =
          data.botIds === undefined ? undefined : parseIdList(data.botIds, MAX_LIST_BOTS)
        return {
          action: 'createGroup',
          name,
          ...(botIds !== undefined ? { botIds } : {}),
        }
      }
      case 'renameGroup':
        assertAllowedKeys(data, RENAME_GROUP_KEYS)
        return {
          action: 'renameGroup',
          id: parseBotGroupId(data.id),
          name: parseBotGroupName(data.name),
        }
      case 'deleteGroup':
        assertAllowedKeys(data, DELETE_GROUP_KEYS)
        return {
          action: 'deleteGroup',
          id: parseBotGroupId(data.id),
        }
      case 'reorderGroups':
        assertAllowedKeys(data, REORDER_GROUPS_KEYS)
        return {
          action: 'reorderGroups',
          ids: parseBotGroupIdList(data.ids),
        }
      case 'setGroup':
        assertAllowedKeys(data, SET_GROUP_KEYS)
        return {
          action: 'setGroup',
          botId: safeId(data.botId),
          groupId: data.groupId === null ? null : parseBotGroupId(data.groupId),
        }
      case 'pin':
        assertAllowedKeys(data, PIN_BOT_KEYS)
        if (typeof data.pinned !== 'boolean') throw new PreviewError('invalid_request')
        return {
          action: 'pin',
          botId: safeId(data.botId),
          pinned: data.pinned,
        }
      case 'pinGroup':
        assertAllowedKeys(data, PIN_GROUP_KEYS)
        if (typeof data.pinned !== 'boolean') throw new PreviewError('invalid_request')
        return {
          action: 'pinGroup',
          id: parseBotGroupId(data.id),
          pinned: data.pinned,
        }
      case 'externalOptions':
        assertAllowedKeys(data, EXTERNAL_OPTIONS_KEYS)
        if (!isExternalProvider(data.provider)) throw new PreviewError('invalid_request')
        return { action: 'externalOptions', provider: data.provider }
      case 'externalConnect': {
        assertAllowedKeys(data, EXTERNAL_CONNECT_KEYS)
        if (!isExternalProvider(data.provider)) throw new PreviewError('invalid_request')
        const botId = data.botId === undefined ? undefined : safeId(data.botId)
        const name = data.name === undefined ? undefined : parseName(data.name)
        const color =
          data.color === undefined
            ? undefined
            : isExternalColor(data.color)
              ? data.color
              : (() => {
                  throw new PreviewError('invalid_request')
                })()
        let apiKey: string | undefined
        if (data.apiKey !== undefined) {
          if (typeof data.apiKey !== 'string') throw new PreviewError('invalid_request')
          const trimmed = data.apiKey.trim()
          if (!trimmed || trimmed.length > EXTERNAL_KEY_CHARS || hasControlOrSurrogate(trimmed)) {
            throw new PreviewError('invalid_request')
          }
          apiKey = trimmed
        }
        if (data.ownSignIn !== undefined && typeof data.ownSignIn !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'externalConnect',
          provider: data.provider,
          ...(botId !== undefined ? { botId } : {}),
          ...(name !== undefined ? { name } : {}),
          ...(color !== undefined ? { color } : {}),
          ...(apiKey !== undefined ? { apiKey } : {}),
          ...(data.ownSignIn === true ? { ownSignIn: true as const } : {}),
        }
      }
      case 'externalConnectCancel':
        assertAllowedKeys(data, EXTERNAL_CONNECT_CANCEL_KEYS)
        return {
          action: 'externalConnectCancel',
          connectId: safeId(data.connectId),
        }
      case 'externalRetry':
        assertAllowedKeys(data, EXTERNAL_RETRY_KEYS)
        return {
          action: 'externalRetry',
          botId: safeId(data.botId),
        }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private async ensureBot(botId: string): Promise<BotView> {
    try {
      const bot = await this.ctx.port.request('bots.get', { botId })
      const projected = this.trackBot(bot)
      if (!projected) throw new PreviewError('not_found')
      return bot
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'not_found'))
    }
  }

  private async validateFolderGrant(folder: ParsedProjectGrant): Promise<{
    hostId: string | null
    hostName?: string
    path: string
    name: string
    level: BotGrantLevel
  }> {
    let checked
    try {
      checked = await this.ctx.port.request('bots.checkFolder', {
        hostId: folder.hostId,
        path: folder.path,
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'invalid_path'))
    }
    if (!checked || checked.ok !== true) {
      throw new PreviewError('invalid_path')
    }
    return {
      hostId: folder.hostId,
      ...(folder.hostName ? { hostName: folder.hostName } : {}),
      path: checked.path,
      name: cleanSingleLine(checked.name, 120) || folder.name || folderBasename(checked.path),
      level: folder.level,
    }
  }

  private async readSshServerChoices(): Promise<WireSshServerChoice[]> {
    if (this.options.listSshServers) {
      try {
        const list = await this.options.listSshServers()
        return Array.isArray(list) ? list.slice(0, MAX_RESOURCES_SERVERS) : []
      } catch {
        return []
      }
    }
    let profile: string
    try {
      profile = this.ctx.profile
    } catch {
      return []
    }
    if (!profile) return []
    let raw: unknown
    try {
      raw = await readJsonFile(sshVaultFile(profile))
    } catch {
      return []
    }
    if (!isRecord(raw) || !Array.isArray(raw.servers)) return []
    const out: WireSshServerChoice[] = []
    for (const item of raw.servers.slice(0, MAX_RESOURCES_SERVERS)) {
      if (!isRecord(item)) continue
      if (
        typeof item.id !== 'string' ||
        !item.id ||
        hasControlOrSurrogate(item.id) ||
        typeof item.alias !== 'string' ||
        typeof item.host !== 'string' ||
        typeof item.username !== 'string'
      ) {
        continue
      }
      const port =
        typeof item.port === 'number' &&
        Number.isInteger(item.port) &&
        item.port >= 1 &&
        item.port <= 65535
          ? item.port
          : 22
      out.push({
        id: item.id,
        alias: cleanSingleLine(item.alias, 120) || item.id,
        host: cleanSingleLine(item.host, 200),
        port,
        username: cleanSingleLine(item.username, 120),
        tier: item.tier === 'production' ? 'production' : 'standard',
        remoteOs:
          typeof item.remoteOs === 'string' && !hasControlOrSurrogate(item.remoteOs)
            ? cleanSingleLine(item.remoteOs, 40) || null
            : null,
      })
    }
    return out
  }

  private async handleListResources(
    botId?: string,
    force = false,
  ): Promise<{
    action: 'listResources'
    targets: WireHostTarget[]
    sshServers: WireSshServerChoice[]
    mcpServers: WireMcpServerChoice[]
  }> {
    const [targetsRes, sshRes, mcpStatusRes, mcpInsightRes] = await Promise.allSettled([
      this.ctx.port.request('bots.listTargets', {
        ...(botId ? { botId } : {}),
        ...(force ? { force: true } : {}),
      }),
      this.readSshServerChoices(),
      this.ctx.port.request('mcp.status', undefined),
      this.ctx.port.request('market.mcpInsight', {}),
    ])

    const targets =
      targetsRes.status === 'fulfilled' ? projectTargets(targetsRes.value?.targets) : []
    const sshServers = sshRes.status === 'fulfilled' ? sshRes.value : []

    const mcpMap = new Map<string, WireMcpServerChoice>()
    if (mcpStatusRes.status === 'fulfilled' && Array.isArray(mcpStatusRes.value?.servers)) {
      for (const srv of mcpStatusRes.value.servers.slice(0, MAX_RESOURCES_SERVERS)) {
        if (!srv || typeof srv.name !== 'string' || !BOT_MCP_IDENTIFIER_RE.test(srv.name)) continue
        const tools: WireMcpToolChoice[] = []
        const seenTools = new Set<string>()
        for (const tool of Array.isArray(srv.tools) ? srv.tools.slice(0, MAX_RESOURCE_TOOLS) : []) {
          if (!tool || typeof tool.name !== 'string' || !BOT_MCP_IDENTIFIER_RE.test(tool.name)) {
            continue
          }
          if (seenTools.has(tool.name)) continue
          seenTools.add(tool.name)
          tools.push({
            name: tool.name,
            description: cleanSingleLine(tool.description, 160),
            readOnly: tool.readOnly === true,
          })
        }
        mcpMap.set(srv.name, {
          server: srv.name,
          title: cleanSingleLine(srv.title, 120) || srv.name,
          builtIn: srv.builtIn === true,
          running: srv.running === true,
          tools,
        })
      }
    }
    if (mcpInsightRes.status === 'fulfilled' && Array.isArray(mcpInsightRes.value)) {
      for (const ins of mcpInsightRes.value.slice(0, MAX_RESOURCES_SERVERS)) {
        if (!ins || typeof ins.serverId !== 'string' || !BOT_MCP_IDENTIFIER_RE.test(ins.serverId)) {
          continue
        }
        const existing = mcpMap.get(ins.serverId)
        const tools: WireMcpToolChoice[] = existing ? [...existing.tools] : []
        const seenTools = new Set(tools.map((t) => t.name))
        if (Array.isArray(ins.tools)) {
          for (const tool of ins.tools.slice(0, MAX_RESOURCE_TOOLS)) {
            if (!tool || typeof tool.name !== 'string' || !BOT_MCP_IDENTIFIER_RE.test(tool.name)) {
              continue
            }
            if (seenTools.has(tool.name)) continue
            seenTools.add(tool.name)
            tools.push({
              name: tool.name,
              description: cleanSingleLine(tool.summary, 160),
              readOnly: Array.isArray(tool.tags) && tool.tags.includes('read-only'),
            })
          }
        }
        mcpMap.set(ins.serverId, {
          server: ins.serverId,
          title: existing?.title ?? cleanSingleLine(ins.serverId, 120),
          builtIn: existing?.builtIn ?? false,
          running: existing?.running || (isRecord(ins.state) && ins.state.state === 'running'),
          tools,
        })
      }
    }

    return {
      action: 'listResources',
      targets,
      sshServers,
      mcpServers: [...mcpMap.values()],
    }
  }

  private remoteBot(host: { id: string; name: string }, raw: BotView): WireBot | null {
    const bot = projectBot(raw)
    return !bot || bot.relocatedTo
      ? null
      : {
          ...bot,
          id: scopedBotIdForHost(host.id, raw.id),
          name: bot.name + ' · ' + cleanSingleLine(host.name, 80),
        }
  }

  private emitMentions(error?: string): void {
    if (this.closing) return
    const bots = [...this.remoteMentions.values()].flatMap(({ bots }) => [...bots.values()])
    this.ctx.emit(0, {
      event: 'mentionTargets',
      ...(error ? { error } : {}),
      bots: bots.map(({ id, name, handle, avatar, agentId, paused, status, handoffs }) => ({
        id,
        name,
        handle,
        avatar,
        agentId,
        paused,
        status,
        handoffs,
      })),
    })
  }

  private refreshMentions(): void {
    const hub = this.options.mentionHub
    if (this.closing || !hub || this.options.remote) return
    this.unsubscribeMentions ??= hub.subscribe((event) => {
      if (event.type === 'event') {
        if (event.event.type !== 'bot.changed' && event.event.type !== 'bot.removed') return
        const current = this.remoteMentions.get(event.hostId)
        const host = hub.list().find((row) => row.id === event.hostId && row.online)
        if (current && host && current.generation === hub.settingsGeneration(host.id)) {
          if (event.event.type === 'bot.removed') {
            current.bots.delete(event.event.botId)
          } else {
            const raw = event.event.bot
            const bot = this.remoteBot(host, raw)
            if (bot) current.bots.set(raw.id, bot)
            else current.bots.delete(raw.id)
          }
          this.emitMentions()
          return
        }
      } else if (event.type === 'pairing') return
      this.refreshMentions()
    })
    const epoch = ++this.mentionEpoch
    const online = hub.list().filter((host) => host.online)
    for (const [id, state] of this.remoteMentions) {
      if (
        !online.some((host) => host.id === id) ||
        hub.settingsGeneration(id) !== state.generation
      ) {
        this.remoteMentions.delete(id)
      }
    }
    this.emitMentions()
    for (const host of online) {
      const refresh = async () => {
        const target = hub.workspacePort(host.id)
        const result = await target.port.request('bots.list', undefined)
        if (
          this.closing ||
          epoch !== this.mentionEpoch ||
          hub.settingsGeneration(host.id) !== target.generation
        )
          return
        const bots = new Map<string, WireBot>()
        for (const raw of result.bots.slice(0, MAX_LIST_BOTS)) {
          const bot = this.remoteBot(host, raw)
          if (bot) bots.set(raw.id, bot)
        }
        this.remoteMentions.set(host.id, { generation: target.generation, bots })
        this.emitMentions()
      }
      void refresh().catch((error: unknown) => {
        if (this.closing || epoch !== this.mentionEpoch) return
        this.remoteMentions.delete(host.id)
        this.emitMentions(classifyBotError(error, 'request_failed'))
      })
    }
  }

  private async readBotGroupsForList(): Promise<{
    botGroups: BotGroupsState
    botGroupsSupported: boolean
  }> {
    try {
      const raw = await this.ctx.port.request('bots.groups', undefined)
      return { botGroups: parseBotGroups(raw), botGroupsSupported: true }
    } catch {
      return { botGroups: { groups: [], members: {} }, botGroupsSupported: false }
    }
  }

  private async readBotGroupsState(): Promise<BotGroupsState> {
    try {
      const raw = await this.ctx.port.request('bots.groups', undefined)
      return parseBotGroups(raw)
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
  }

  private async handleList(): Promise<{
    action: 'list'
    bots: WireBot[]
    requests: WireBotRequest[]
    requestsBefore: Record<string, WirePageCursor | null>
    botGroups: BotGroupsState
    botGroupsSupported: boolean
  }> {
    let result
    try {
      result = await this.ctx.port.request('bots.list', undefined)
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const { botGroups, botGroupsSupported } = await this.readBotGroupsForList()
    this.bots.clear()
    this.rawBots.clear()
    this.botChannelKeys.clear()
    this.botHoldRefs.clear()
    this.requests.clear()
    this.sessionToBot.clear()
    this.channelMeta = sanitizeChannelViews(result.channels, this.locale())

    const bots: WireBot[] = []
    for (const rawBot of (Array.isArray(result.bots) ? result.bots : []).slice(0, MAX_LIST_BOTS)) {
      const projected = this.trackBot(rawBot, { resetPages: true })
      if (projected) bots.push(projected)
    }
    const requests: WireBotRequest[] = []
    for (const rawReq of (Array.isArray(result.requests) ? result.requests : []).slice(
      0,
      MAX_LIST_REQUESTS,
    )) {
      if (!this.bots.has(rawReq.botId)) continue
      const projected = this.trackRequest(rawReq)
      if (projected) requests.push(projected)
    }
    const requestsBefore: Record<string, WirePageCursor | null> = {}
    if (isRecord(result.olderRequests)) {
      for (const [botId, cursor] of Object.entries(result.olderRequests)) {
        if (!this.bots.has(botId)) continue
        requestsBefore[botId] = projectPageCursor(cursor)
      }
    }
    this.refreshMentions()
    return { action: 'list', bots, requests, requestsBefore, botGroups, botGroupsSupported }
  }

  private async handleGet(botId: string): Promise<{ action: 'get'; bot: WireBot }> {
    const raw = await this.ensureBot(botId)
    const bot = this.trackBot(raw)
    if (!bot) throw new PreviewError('not_found')
    return { action: 'get', bot }
  }

  private async handleAgentOptions(): Promise<{
    action: 'agentOptions'
    options: WireAgentOptions[]
  }> {
    let raw: AgentOptions[]
    try {
      raw = await this.ctx.port.request('agents.options', undefined)
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'agentOptions', options: projectAgentOptions(raw) }
  }

  private async handleCreate(
    req: Extract<ParsedRequest, { action: 'create' }>,
  ): Promise<{ action: 'create'; bot: WireBot }> {
    const grants: BotGrant[] = req.projectGrants.map((grant) => ({
      kind: 'project',
      hostId: grant.hostId,
      ...(grant.hostName ? { hostName: grant.hostName } : {}),
      path: grant.path,
      name: grant.name || folderBasename(grant.path),
      level: grant.level,
    }))
    const seenComputers = new Set<string>()
    for (const comp of req.computerGrants) {
      const key = comp.hostId ?? ''
      if (seenComputers.has(key)) continue
      seenComputers.add(key)
      grants.push({
        kind: 'computer',
        hostId: comp.hostId,
        ...(comp.hostName ? { hostName: comp.hostName } : {}),
        level: comp.level,
      })
    }
    if (req.computerGrantLevel && !seenComputers.has('')) {
      grants.push({
        kind: 'computer',
        hostId: null,
        level: req.computerGrantLevel,
      })
    }
    for (const folder of req.folderGrants) {
      const checked = await this.validateFolderGrant(folder)
      grants.push({
        kind: 'folder',
        hostId: checked.hostId,
        ...(checked.hostName ? { hostName: checked.hostName } : {}),
        path: checked.path,
        name: checked.name,
        level: checked.level,
      })
    }
    for (const ssh of req.sshGrants) {
      grants.push({
        kind: 'ssh',
        serverId: ssh.serverId,
        ...(ssh.name ? { name: ssh.name } : {}),
        level: ssh.level,
      })
    }
    for (const mcp of req.mcpToolGrants) {
      grants.push({
        kind: 'mcp_tool',
        server: mcp.server,
        tool: mcp.tool,
      })
    }
    const avatar: BotAvatar =
      req.avatarKind === 'monogram'
        ? {
            kind: 'monogram',
            text: req.monogramText ?? (req.name.slice(0, 1).toUpperCase() || 'B'),
            palette: req.palette,
          }
        : { kind: 'preset', preset: req.preset, palette: req.palette }

    const draft: BotDraft = {
      name: req.name,
      handle: req.handle,
      ...(req.description !== undefined ? { description: req.description } : {}),
      avatar,
      agentId: req.agentId,
      ...(req.model !== undefined ? { model: req.model } : {}),
      ...(req.effort !== undefined ? { effort: req.effort } : {}),
      grants,
      roleMarkdown: req.roleMarkdown,
      ...(req.chatLevel !== undefined && req.chatLevel !== null
        ? { chatLevel: req.chatLevel }
        : {}),
      ...(req.limits !== undefined ? { limits: req.limits } : {}),
      ...(req.showWorkInProjects === true ? { showWorkInProjects: true } : {}),
      ...(req.syncMode !== undefined ? { syncMode: req.syncMode } : {}),
      ...(req.createdBy !== undefined ? { createdBy: req.createdBy } : {}),
    }
    let created: BotView
    try {
      created = await this.ctx.port.request('bots.create', draft)
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'create_failed'))
    }
    const bot = this.trackBot(created)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'create', bot }
  }

  private async handleUpdate(
    req: Extract<ParsedRequest, { action: 'update' }>,
  ): Promise<{ action: 'update'; bot: WireBot }> {
    const current = await this.ensureBot(req.botId)
    const changes: BotChanges = {}
    if (req.name !== undefined) changes.name = req.name
    if (req.handle !== undefined) changes.handle = req.handle
    if (req.description !== undefined) changes.description = req.description
    if (
      req.avatarKind !== undefined ||
      req.palette !== undefined ||
      req.preset !== undefined ||
      req.monogramText !== undefined
    ) {
      const prevPalette: BotAvatarPalette =
        current.avatar.kind !== 'image' &&
        current.avatar.palette !== undefined &&
        PALETTE_SET.has(current.avatar.palette)
          ? current.avatar.palette
          : 'fox'
      const nextPalette = req.palette ?? prevPalette
      const targetKind =
        req.avatarKind ??
        (req.monogramText !== undefined
          ? 'monogram'
          : req.preset !== undefined
            ? 'preset'
            : current.avatar.kind === 'monogram'
              ? 'monogram'
              : 'preset')
      if (targetKind === 'monogram') {
        const prevText =
          current.avatar.kind === 'monogram'
            ? cleanSingleLine(current.avatar.text, 2)
            : cleanSingleLine(current.name, 2).slice(0, 1).toUpperCase() || 'B'
        changes.avatar = {
          kind: 'monogram',
          text: req.monogramText ?? prevText,
          palette: nextPalette,
        }
      } else {
        const prevPreset: BotAvatarPreset =
          current.avatar.kind === 'preset'
            ? (botAvatarPreset(current.avatar.preset) ?? 'fox')
            : 'fox'
        changes.avatar = {
          kind: 'preset',
          preset: req.preset ?? prevPreset,
          palette: nextPalette,
        }
      }
    }
    if (req.agentId !== undefined) changes.agentId = req.agentId
    if (req.model !== undefined) changes.model = req.model
    if (req.effort !== undefined) changes.effort = req.effort
    if (req.roleMarkdown !== undefined) {
      changes.roleMarkdown = req.roleMarkdown
      changes.expectedRoleHash = req.expectedRoleHash!
    }
    if (req.chatLevel !== undefined) changes.chatLevel = req.chatLevel
    if (req.limits !== undefined) changes.limits = req.limits
    if (req.notify !== undefined) changes.notify = req.notify
    if (req.collab !== undefined) changes.collab = req.collab
    if (req.showWorkInProjects !== undefined) changes.showWorkInProjects = req.showWorkInProjects
    if (req.syncMode !== undefined) changes.syncMode = req.syncMode
    if (req.grantChanges !== undefined) {
      // Apply explicit project/folder/computer (local & remote), SSH server, and MCP tool deltas;
      // preserve all untouched grants across all kinds.
      const pathKey = (hostId: string | null, p: string) => `${hostId ?? ''}\0${p}`
      const hostKey = (hostId: string | null) => hostId ?? ''
      const mcpKey = (server: string, tool: string) => `${server}\0${tool}`

      const removeProjectKeys = new Set(
        req.grantChanges.remove.map((r) => pathKey(r.hostId, r.path)),
      )
      const setProjectMap = new Map(req.grantChanges.set.map((g) => [pathKey(g.hostId, g.path), g]))
      const removeFolderKeys = new Set(
        req.grantChanges.removeFolders.map((r) => pathKey(r.hostId, r.path)),
      )
      const validatedFolders: Array<{
        hostId: string | null
        hostName?: string
        path: string
        name: string
        level: BotGrantLevel
      }> = []
      for (const folder of req.grantChanges.setFolders) {
        validatedFolders.push(await this.validateFolderGrant(folder))
      }
      const setFolderMap = new Map(validatedFolders.map((g) => [pathKey(g.hostId, g.path), g]))

      const setComputerMap = new Map(
        req.grantChanges.setComputers.map((c) => [hostKey(c.hostId), c]),
      )
      const removeComputerKeys = new Set(req.grantChanges.removeComputers.map(hostKey))
      if (req.grantChanges.computerLevel !== undefined) {
        if (req.grantChanges.computerLevel === null) {
          removeComputerKeys.add('')
          setComputerMap.delete('')
        } else {
          setComputerMap.set('', { hostId: null, level: req.grantChanges.computerLevel })
          removeComputerKeys.delete('')
        }
      }

      const setSshMap = new Map(req.grantChanges.setSsh.map((s) => [s.serverId, s]))
      const removeSshSet = new Set(req.grantChanges.removeSsh)
      const setMcpMap = new Map(
        req.grantChanges.setMcpTools.map((m) => [mcpKey(m.server, m.tool), m]),
      )
      const removeMcpKeys = new Set(
        req.grantChanges.removeMcpTools.map((m) => mcpKey(m.server, m.tool)),
      )

      const nextGrants: BotGrant[] = []
      const appliedProjects = new Set<string>()
      const appliedFolders = new Set<string>()
      const appliedComputers = new Set<string>()
      const appliedSsh = new Set<string>()
      const appliedMcp = new Set<string>()

      for (const existing of Array.isArray(current.grants) ? current.grants : []) {
        if (existing.kind === 'project') {
          const key = pathKey(existing.hostId, existing.path)
          if (removeProjectKeys.has(key)) continue
          const replacement = setProjectMap.get(key)
          if (replacement) {
            nextGrants.push({
              kind: 'project',
              hostId: replacement.hostId,
              ...(replacement.hostName || existing.hostName
                ? { hostName: replacement.hostName ?? existing.hostName }
                : {}),
              path: replacement.path,
              name: replacement.name || existing.name || folderBasename(replacement.path),
              level: replacement.level,
            })
            appliedProjects.add(key)
          } else {
            nextGrants.push(existing)
          }
        } else if (existing.kind === 'folder') {
          const key = pathKey(existing.hostId, existing.path)
          if (removeFolderKeys.has(key)) continue
          const replacement = setFolderMap.get(key)
          if (replacement) {
            nextGrants.push({
              kind: 'folder',
              hostId: replacement.hostId,
              ...(replacement.hostName || existing.hostName
                ? { hostName: replacement.hostName ?? existing.hostName }
                : {}),
              path: replacement.path,
              name: replacement.name,
              level: replacement.level,
            })
            appliedFolders.add(key)
          } else {
            nextGrants.push(existing)
          }
        } else if (existing.kind === 'computer') {
          const key = hostKey(existing.hostId)
          if (removeComputerKeys.has(key)) continue
          const replacement = setComputerMap.get(key)
          if (replacement) {
            nextGrants.push({
              kind: 'computer',
              hostId: replacement.hostId,
              ...(replacement.hostName || existing.hostName
                ? { hostName: replacement.hostName ?? existing.hostName }
                : {}),
              level: replacement.level,
            })
            appliedComputers.add(key)
          } else {
            nextGrants.push(existing)
          }
        } else if (existing.kind === 'ssh') {
          if (removeSshSet.has(existing.serverId)) continue
          const replacement = setSshMap.get(existing.serverId)
          if (replacement) {
            nextGrants.push({
              kind: 'ssh',
              serverId: replacement.serverId,
              ...(replacement.name || existing.name
                ? { name: replacement.name ?? existing.name }
                : {}),
              level: replacement.level,
            })
            appliedSsh.add(existing.serverId)
          } else {
            nextGrants.push(existing)
          }
        } else if (existing.kind === 'mcp_tool') {
          const key = mcpKey(existing.server, existing.tool)
          if (removeMcpKeys.has(key)) continue
          if (setMcpMap.has(key)) appliedMcp.add(key)
          nextGrants.push(existing)
        } else {
          nextGrants.push(existing)
        }
      }

      for (const [key, comp] of setComputerMap) {
        if (!appliedComputers.has(key)) {
          nextGrants.push({
            kind: 'computer',
            hostId: comp.hostId,
            ...(comp.hostName ? { hostName: comp.hostName } : {}),
            level: comp.level,
          })
        }
      }
      for (const grant of req.grantChanges.set) {
        const key = pathKey(grant.hostId, grant.path)
        if (!appliedProjects.has(key)) {
          nextGrants.push({
            kind: 'project',
            hostId: grant.hostId,
            ...(grant.hostName ? { hostName: grant.hostName } : {}),
            path: grant.path,
            name: grant.name || folderBasename(grant.path),
            level: grant.level,
          })
        }
      }
      for (const folder of validatedFolders) {
        const key = pathKey(folder.hostId, folder.path)
        if (!appliedFolders.has(key)) {
          nextGrants.push({
            kind: 'folder',
            hostId: folder.hostId,
            ...(folder.hostName ? { hostName: folder.hostName } : {}),
            path: folder.path,
            name: folder.name,
            level: folder.level,
          })
        }
      }
      for (const ssh of req.grantChanges.setSsh) {
        if (!appliedSsh.has(ssh.serverId)) {
          nextGrants.push({
            kind: 'ssh',
            serverId: ssh.serverId,
            ...(ssh.name ? { name: ssh.name } : {}),
            level: ssh.level,
          })
        }
      }
      for (const mcp of req.grantChanges.setMcpTools) {
        const key = mcpKey(mcp.server, mcp.tool)
        if (!appliedMcp.has(key)) {
          nextGrants.push({
            kind: 'mcp_tool',
            server: mcp.server,
            tool: mcp.tool,
          })
        }
      }
      changes.grants = nextGrants
    }

    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.update', { botId: req.botId, changes })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'update', bot }
  }

  private async handleDelete(
    botId: string,
    keepSessions: boolean,
  ): Promise<{ action: 'delete'; botId: string }> {
    await this.ensureBot(botId)
    try {
      await this.ctx.port.request('bots.delete', { botId, keepSessions })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    this.removeBot(botId)
    return { action: 'delete', botId }
  }

  private async handleSetPaused(
    botId: string,
    paused: boolean,
  ): Promise<{ action: 'setPaused'; bot: WireBot }> {
    await this.ensureBot(botId)
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.setPaused', { botId, paused })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'setPaused', bot }
  }

  private async handleNewChat(
    botId: string,
  ): Promise<{ action: 'newChat'; chatId: string; bot: WireBot }> {
    await this.ensureBot(botId)
    let res: { chatId: string; bot: BotView }
    try {
      res = await this.ctx.port.request('bots.newChat', { botId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(res.bot)
    if (!bot || typeof res.chatId !== 'string' || !res.chatId) {
      throw new PreviewError('request_failed')
    }
    return { action: 'newChat', chatId: res.chatId, bot }
  }

  private async handleRenameChat(
    botId: string,
    chatId: string,
    title: string,
  ): Promise<{ action: 'renameChat'; botId: string; chatId: string; bot: WireBot }> {
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.renameChat', { botId, chatId, title })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'renameChat', botId: bot.id, chatId, bot }
  }

  private async handleArchiveChat(
    botId: string,
    chatId: string,
  ): Promise<{ action: 'archiveChat'; botId: string; chatId: string; bot: WireBot }> {
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.archiveChat', { botId, chatId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'archiveChat', botId: bot.id, chatId, bot }
  }

  private async handleRestoreChat(
    botId: string,
    chatId: string,
  ): Promise<{ action: 'restoreChat'; botId: string; chatId: string; bot: WireBot }> {
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.restoreChat', { botId, chatId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'restoreChat', botId: bot.id, chatId, bot }
  }

  private async handleDeleteChat(
    botId: string,
    chatId: string,
  ): Promise<{ action: 'deleteChat'; botId: string; chatId: string; bot: WireBot }> {
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.deleteChat', { botId, chatId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'deleteChat', botId: bot.id, chatId, bot }
  }

  private async handleSetDefaultChat(
    botId: string,
    chatId: string,
  ): Promise<{ action: 'setDefaultChat'; botId: string; chatId: string; bot: WireBot }> {
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.setDefaultChat', { botId, chatId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'setDefaultChat', botId: bot.id, chatId, bot }
  }

  private async handleSetChatLevel(
    botId: string,
    chatId: string,
    level: BotGrantLevel,
  ): Promise<{ action: 'setChatLevel'; botId: string; chatId: string; bot: WireBot }> {
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.setChatLevel', { botId, chatId, level })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'setChatLevel', botId: bot.id, chatId, bot }
  }

  private validateChatStartMode(
    bot: BotView | undefined,
    chatId: string | undefined,
    start: BotChatStart | undefined,
  ): void {
    if (!start?.mode) return
    const agentId = start.agentId ?? bot?.agentId
    if (!agentId) return
    const chat = bot && chatId ? botChats(bot).find((c) => c.id === chatId) : undefined
    const ceiling =
      bot && chat?.kind === 'channel' && chat.channel ? botChatCeiling(bot, chat) : 'full'
    if (!botModeAllowedByCeiling(agentId, start.mode, ceiling)) {
      throw new PreviewError('operation_restricted')
    }
  }

  private async stageChatAttachments(
    attachments: readonly ParsedChatAttachment[],
  ): Promise<UserContent[]> {
    const blocks: UserContent[] = []
    for (const item of attachments) {
      let staged: Attachment
      try {
        if (item.kind === 'picture') {
          const buf = Buffer.from(item.dataBase64, 'base64')
          if (buf.byteLength === 0 || buf.byteLength > IMAGE_BYTES) {
            throw new PreviewError('invalid_request')
          }
          const bytes = buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength)
          staged = await this.ctx.port.request('attachments.add', {
            source: { bytes, mimeType: item.mimeType, name: item.name },
            thumb: null,
          })
        } else if (item.kind === 'folder') {
          staged = await this.ctx.port.request('attachments.add', {
            source: { folderPath: item.path },
            thumb: null,
          })
        } else {
          staged = await this.ctx.port.request('attachments.add', {
            source: { filePath: item.path },
            thumb: null,
          })
        }
      } catch (error) {
        if (error instanceof PreviewError) throw error
        throw new PreviewError(classifyBotError(error, 'prompt_failed'))
      }
      blocks.push({ type: 'ref', ref: { kind: 'attachment', attachment: staged } })
    }
    return blocks
  }

  private async handleSendChat(req: Extract<ParsedRequest, { action: 'sendChat' }>): Promise<{
    action: 'sendChat'
    botId: string
    chatId: string | null
    sessionId: string
    bot: WireBot
  }> {
    const cachedRaw = this.rawBots.get(req.botId)
    if (cachedRaw?.paused) throw new PreviewError('operation_restricted')
    this.validateChatStartMode(cachedRaw, req.chatId, req.start)
    const knownChat =
      req.chatId !== undefined && cachedRaw
        ? botChats(cachedRaw).find((c) => c.id === req.chatId)
        : undefined
    let content: UserContent[] | undefined
    if (req.attachments && req.attachments.length > 0) {
      const staged = await this.stageChatAttachments(req.attachments)
      content = req.text ? [...staged, { type: 'text', text: req.text }] : staged
    }
    let res: { sessionId: string; bot: BotView }
    try {
      if (req.chatId === undefined || knownChat?.kind === 'main') {
        res = await this.ctx.port.request('bots.sendMain', {
          botId: req.botId,
          text: req.text,
          ...(content ? { content } : {}),
          ...(req.start ? { start: req.start } : {}),
          ...(req.preparedId ? { preparedId: req.preparedId } : {}),
        })
      } else {
        // For both personal and channel chats (including older paged chats), `bots.sendChat`
        // writes strictly inside Kettu's session and never pushes outbound messages.
        res = await this.ctx.port.request('bots.sendChat', {
          botId: req.botId,
          chatId: req.chatId,
          text: req.text,
          ...(content ? { content } : {}),
          ...(req.start ? { start: req.start } : {}),
          ...(req.preparedId ? { preparedId: req.preparedId } : {}),
        })
      }
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'prompt_failed'))
    }
    const bot = this.trackBot(res.bot)
    if (!bot || typeof res.sessionId !== 'string' || !res.sessionId) {
      throw new PreviewError('prompt_failed')
    }
    this.sessionToBot.set(res.sessionId, bot.id)
    const resolvedChatId =
      req.chatId ?? bot.chats.find((c) => c.sessionId === res.sessionId)?.id ?? bot.defaultChatId
    return {
      action: 'sendChat',
      botId: bot.id,
      chatId: resolvedChatId,
      sessionId: res.sessionId,
      bot,
    }
  }

  private async assertSessionOwnedByBot(botId: string, sessionId: string): Promise<void> {
    if (this.sessionToBot.get(sessionId) === botId) return
    const raw = this.rawBots.get(botId) ?? (await this.ensureBot(botId))
    if (raw.mainSessionId === sessionId || botChats(raw).some((c) => c.sessionId === sessionId)) {
      this.sessionToBot.set(sessionId, botId)
      return
    }
    try {
      const located = await this.ctx.port.request('bots.chats', { botId, sessionId })
      if (Array.isArray(located?.chats) && located.chats.some((c) => c?.sessionId === sessionId)) {
        this.sessionToBot.set(sessionId, botId)
        return
      }
    } catch {
      // Fall through to work-request check.
    }
    if ([...this.requests.values()].some((r) => r.botId === botId && r.sessionId === sessionId)) {
      this.sessionToBot.set(sessionId, botId)
      return
    }
    throw new PreviewError('operation_restricted')
  }

  private async handleCancelChat(
    botId: string,
    sessionId: string,
  ): Promise<{ action: 'cancelChat'; botId: string; sessionId: string }> {
    await this.assertSessionOwnedByBot(botId, sessionId)
    try {
      await this.ctx.port.request('sessions.cancel', { sessionId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'cancelChat', botId, sessionId }
  }

  private async handleRespondPermission(
    botId: string,
    sessionId: string,
    requestId: string,
    optionId: string,
  ): Promise<{ action: 'respondPermission'; botId: string; sessionId: string; requestId: string }> {
    await this.assertSessionOwnedByBot(botId, sessionId)
    try {
      await this.ctx.port.request('permissions.respond', { sessionId, requestId, optionId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'respondPermission', botId, sessionId, requestId }
  }

  private async handleDeliveryAction(
    botId: string,
    requestId: string,
    deliveryAction: BotDeliveryAction,
  ): Promise<{ action: 'deliveryAction'; botId: string; request: WireBotRequest }> {
    const existing = this.requests.get(requestId)
    if (existing && existing.botId !== botId) {
      throw new PreviewError('not_found')
    }
    let updated: BotRequest
    try {
      updated = await this.ctx.port.request('bots.deliveryAction', {
        requestId,
        action: deliveryAction,
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const request = this.trackRequest(updated)
    if (!request) throw new PreviewError('request_failed')
    return { action: 'deliveryAction', botId: request.botId, request }
  }

  private async handleAnswerBotChange(
    botId: string,
    sessionId: string,
    entryId: string,
    decision: 'confirm' | 'decline',
    keepSessions?: boolean,
  ): Promise<{
    action: 'answerBotChange'
    botId: string
    sessionId: string
    entryId: string
  }> {
    await this.assertSessionOwnedByBot(botId, sessionId)
    try {
      await this.ctx.port.request('bots.answerChange', {
        sessionId,
        entryId,
        decision,
        ...(keepSessions !== undefined ? { keepSessions } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'answerBotChange', botId, sessionId, entryId }
  }

  private async handleChatHistory(
    botId: string,
    sessionId: string,
  ): Promise<{
    action: 'chatHistory'
    botId: string
    sessionId: string
    readOnly: boolean
    status: SessionStatus
    entries: WireTranscriptEntry[]
  }> {
    let cachedRaw = this.rawBots.get(botId)
    let matchedChat = cachedRaw
      ? botChats(cachedRaw).find((c) => c.sessionId === sessionId)
      : undefined
    let ownsChat = cachedRaw?.mainSessionId === sessionId || matchedChat !== undefined
    if (!ownsChat) {
      const current = await this.ensureBot(botId)
      cachedRaw = this.rawBots.get(botId) ?? current
      matchedChat = botChats(cachedRaw).find((c) => c.sessionId === sessionId)
      ownsChat = cachedRaw.mainSessionId === sessionId || matchedChat !== undefined
    }
    if (!ownsChat) {
      // Locate older paged chats on demand via bots.chats({ botId, sessionId }).
      try {
        const located = await this.ctx.port.request('bots.chats', { botId, sessionId })
        const found = Array.isArray(located?.chats)
          ? located.chats.find((c) => c && c.sessionId === sessionId)
          : undefined
        if (found) {
          matchedChat = found
          ownsChat = true
          if (cachedRaw) {
            const merged = addBotChats(cachedRaw, { chats: [found], before: null })
            this.rawBots.set(botId, merged)
            const projected = projectBot(merged, this.channelMeta)
            if (projected) this.bots.set(botId, projected)
          }
        }
      } catch {
        // Fall through to work-request ownership lookup.
      }
    }
    const isArchivedChat = matchedChat?.archived === true
    let ownsWork = false
    if (!ownsChat) {
      const knownReq = [...this.requests.values()].find(
        (r) => r.botId === botId && r.sessionId === sessionId && !r.remoteHost,
      )
      if (knownReq) {
        ownsWork = true
      } else {
        try {
          const locatedReqs = await this.ctx.port.request('bots.requests', { botId, sessionId })
          if (Array.isArray(locatedReqs?.requests)) {
            for (const rawReq of locatedReqs.requests) {
              const projected = this.trackRequest(rawReq)
              if (
                projected &&
                projected.botId === botId &&
                projected.sessionId === sessionId &&
                !projected.remoteHost
              ) {
                ownsWork = true
              }
            }
          }
        } catch {
          // Fall back to full list refresh if host does not support sessionId filter.
        }
        if (!ownsWork) {
          const listed = await this.handleList()
          ownsWork = listed.requests.some(
            (r) => r.botId === botId && r.sessionId === sessionId && !r.remoteHost,
          )
        }
      }
    }
    if (!ownsChat && !ownsWork) throw new PreviewError('operation_restricted')

    let snap: SessionSnapshot
    try {
      snap = await this.ctx.port.request('sessions.snapshot', { sessionId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'snapshot_failed'))
    }
    const session = snap.session
    if (
      !session ||
      session.id !== sessionId ||
      session.bot?.botId !== botId ||
      (session.origin !== 'bot_main' && session.origin !== 'bot_work')
    ) {
      throw new PreviewError('operation_restricted')
    }
    this.sessionToBot.set(sessionId, botId)
    return {
      action: 'chatHistory',
      botId,
      sessionId,
      readOnly: session.origin === 'bot_work' || isArchivedChat,
      status: safeSessionStatus(session.status),
      entries: projectTranscriptEntries(Array.isArray(snap.entries) ? snap.entries : []),
    }
  }

  private async handleCancelRequest(
    botId: string,
    requestId: string,
  ): Promise<{ action: 'cancelRequest'; request: WireBotRequest }> {
    const existing = this.requests.get(requestId)
    if (existing && existing.botId !== botId) {
      throw new PreviewError('not_found')
    }
    let cancelled: BotRequest
    try {
      cancelled = await this.ctx.port.request('bots.cancelRequest', { requestId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'cancel_failed'))
    }
    const projected = this.trackRequest(cancelled)
    if (!projected) throw new PreviewError('cancel_failed')
    return { action: 'cancelRequest', request: projected }
  }

  private async handleShow(
    botId: string | null,
    chatSessionId?: string | null,
    opened?: boolean,
  ): Promise<{ action: 'show' }> {
    try {
      await this.ctx.port.request('bots.show', {
        botId,
        ...(chatSessionId !== undefined ? { chatSessionId } : {}),
        ...(opened !== undefined ? { opened } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'show' }
  }

  private async handleRevealWorkspace(
    botId: string,
  ): Promise<{ action: 'revealWorkspace'; ok: boolean }> {
    await this.ensureBot(botId)
    try {
      const res = await this.ctx.port.request('bots.workspaceReveal', { botId })
      return { action: 'revealWorkspace', ok: res?.ok === true }
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
  }

  private async handleCheckFolder(
    hostId: string | null,
    folderPath: string,
  ): Promise<{
    action: 'checkFolder'
    hostId: string | null
    ok: boolean
    path?: string
    name?: string
    code?: string
  }> {
    let res
    try {
      res = await this.ctx.port.request('bots.checkFolder', { hostId, path: folderPath })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'invalid_path'))
    }
    if (res?.ok) {
      return {
        action: 'checkFolder',
        hostId,
        ok: true,
        path: res.path,
        name: cleanSingleLine(res.name, 120) || folderBasename(res.path),
      }
    }
    return {
      action: 'checkFolder',
      hostId,
      ok: false,
      code: cleanSingleLine(res?.code, 40) || 'invalid_path',
    }
  }

  private async handleListChats(req: Extract<ParsedRequest, { action: 'listChats' }>): Promise<{
    action: 'listChats'
    botId: string
    archived: boolean
    chats: WireBotChat[]
    before: WirePageCursor | null
    chatId?: string
    sessionId?: string
  }> {
    const { botId, archived, before, limit, chatId, sessionId } = req
    const cachedRaw = this.rawBots.get(botId)
    const defaultChatId =
      (cachedRaw ? botDefaultChat(cachedRaw)?.id : null) ??
      this.bots.get(botId)?.defaultChatId ??
      null
    let res: { chats: BotChat[]; before: BotPageCursor | null }
    try {
      res = await this.ctx.port.request(
        'bots.chats',
        chatId !== undefined
          ? { botId, chatId }
          : sessionId !== undefined
            ? { botId, sessionId }
            : { botId, archived, ...(before ? { before } : {}), limit },
      )
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const rawChats = Array.isArray(res?.chats) ? res.chats.slice(0, 100) : []
    if (cachedRaw) {
      let nextRaw = cachedRaw
      if (rawChats.length > 0 || before !== null) {
        nextRaw = addBotChats(
          cachedRaw,
          { chats: rawChats, before: res?.before ?? null },
          chatId === undefined && sessionId === undefined && before !== null
            ? { list: archived ? 'archived' : 'open', from: before }
            : undefined,
        )
      } else if (chatId !== undefined && cachedRaw.chats?.some((c) => c.id === chatId)) {
        nextRaw = { ...cachedRaw, chats: cachedRaw.chats.filter((c) => c.id !== chatId) }
      }
      this.rawBots.set(botId, nextRaw)
      const projected = projectBot(nextRaw, this.channelMeta)
      if (projected) this.bots.set(botId, projected)
    }
    const chats: WireBotChat[] = []
    for (const chat of rawChats) {
      if (!chat) continue
      if (typeof chat.id !== 'string' || !chat.id || hasControlOrSurrogate(chat.id)) continue
      const isChannel = chat.kind === 'channel'
      const chatSessionId =
        typeof chat.sessionId === 'string' &&
        chat.sessionId &&
        !hasControlOrSurrogate(chat.sessionId)
          ? chat.sessionId
          : null
      if (chatSessionId) this.sessionToBot.set(chatSessionId, botId)
      const isArchived = chat.archived === true
      const channelMetaTitle =
        isChannel && chat.channel
          ? cleanSingleLine(
              chat.channel.keyTitle ||
                chat.channel.chatTitle ||
                this.channelMeta.get(chat.channel.channelKey)?.title ||
                '',
              120,
            )
          : ''
      const ceiling =
        cachedRaw && isChannel && chat.channel ? botChatCeiling(cachedRaw, chat) : 'full'
      chats.push({
        id: chat.id,
        kind: isChannel ? 'channel' : chat.kind === 'main' ? 'main' : 'user',
        sessionId: chatSessionId,
        title: cleanSingleLine(chat.title, BOT_CHAT_TITLE_CHARS),
        isDefault: !isChannel && !isArchived && defaultChatId === chat.id,
        archived: isArchived,
        level: isBotGrantLevel(chat.level) ? chat.level : null,
        createdAt: nonNegInt(chat.createdAt),
        updatedAt: nonNegInt(chat.updatedAt),
        ...(isChannel && channelMetaTitle ? { channelTitle: channelMetaTitle } : {}),
        ...(isChannel && chat.channel ? { channelDirect: chat.channel.direct === true } : {}),
        ...(ceiling !== 'full' ? { ceiling } : {}),
      })
    }
    return {
      action: 'listChats',
      botId,
      archived,
      chats,
      before: projectPageCursor(res?.before),
      ...(chatId !== undefined ? { chatId } : {}),
      ...(sessionId !== undefined ? { sessionId } : {}),
    }
  }

  private async handleListRequests(
    botId: string,
    before: WirePageCursor | null,
    limit: number,
  ): Promise<{
    action: 'listRequests'
    botId: string
    requests: WireBotRequest[]
    before: WirePageCursor | null
  }> {
    await this.ensureBot(botId)
    let res: { requests: BotRequest[]; before: BotPageCursor | null }
    try {
      res = await this.ctx.port.request('bots.requests', {
        botId,
        ...(before ? { before } : {}),
        limit,
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const requests: WireBotRequest[] = []
    for (const rawReq of Array.isArray(res?.requests) ? res.requests.slice(0, 100) : []) {
      if (!rawReq || rawReq.botId !== botId) continue
      const projected = this.trackRequest(rawReq)
      if (projected) requests.push(projected)
    }
    return {
      action: 'listRequests',
      botId,
      requests,
      before: projectPageCursor(res?.before),
    }
  }

  private async handleKeptWork(
    botId: string,
  ): Promise<{ action: 'keptWork'; botId: string; sessions: number; projects: string[] }> {
    await this.ensureBot(botId)
    try {
      const res = await this.ctx.port.request('bots.keptWork', { botId })
      const projects = Array.isArray(res?.projects)
        ? res.projects
            .map((p) => cleanSingleLine(p, 120))
            .filter((p) => p.length > 0)
            .slice(0, 50)
        : []
      return {
        action: 'keptWork',
        botId,
        sessions: nonNegInt(res?.sessions),
        projects,
      }
    } catch {
      // Fallback for older hosts without bots.keptWork: summarize cached local requests.
      const seenSessions = new Set<string>()
      const projects: string[] = []
      for (const req of this.requests.values()) {
        if (req.botId !== botId || req.workspace || !req.sessionId) continue
        seenSessions.add(req.sessionId)
        if (req.projectName && !projects.includes(req.projectName)) {
          projects.push(req.projectName)
        }
      }
      return {
        action: 'keptWork',
        botId,
        sessions: seenSessions.size,
        projects: projects.slice(0, 50),
      }
    }
  }

  private async handleGrantConfirm(
    botId: string,
    holdId: string,
  ): Promise<{ action: 'grantConfirm'; bot: WireBot }> {
    let grant = this.botHoldRefs.get(botId)?.get(holdId)
    if (!grant) {
      await this.ensureBot(botId)
      grant = this.botHoldRefs.get(botId)?.get(holdId)
    }
    if (!grant) throw new PreviewError('not_found')
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.grantConfirm', { botId, grant })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'grantConfirm', bot }
  }

  private async handleMoveHome(
    botId: string,
    hostId: string,
  ): Promise<{ action: 'moveHome'; botId: string; hostId: string }> {
    await this.ensureBot(botId)
    const targetsRes = await this.ctx.port
      .request('bots.listTargets', { botId, force: true })
      .catch(() => ({ targets: [] as BotHostTarget[] }))
    const target = (targetsRes?.targets ?? []).find(
      (t) => t.hostId === hostId && t.online && !t.self,
    )
    if (!target) throw new PreviewError('conflict')
    try {
      await this.ctx.port.request('bots.moveHome', { botId, hostId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    this.removeBot(botId)
    return { action: 'moveHome', botId, hostId }
  }

  private async handleResetMain(botId: string): Promise<{ action: 'resetMain'; bot: WireBot }> {
    await this.ensureBot(botId)
    let updated: BotView
    try {
      updated = await this.ctx.port.request('bots.resetMain', { botId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const bot = this.trackBot(updated)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'resetMain', bot }
  }

  private async handlePrepareChat(req: Extract<ParsedRequest, { action: 'prepareChat' }>): Promise<{
    action: 'prepareChat'
    botId: string
    preparedId: string | null
    commands: WireSlashCommand[]
  }> {
    const rawBot = await this.ensureBot(req.botId)
    this.validateChatStartMode(rawBot, req.chatId, req.start)
    let res: { preparedId: string | null; commands?: SlashCommand[] }
    try {
      res = await this.ctx.port.request('bots.prepareChat', {
        botId: req.botId,
        ...(req.chatId ? { chatId: req.chatId } : {}),
        ...(req.start ? { start: req.start } : {}),
        ...(req.replace ? { replace: true } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const preparedId =
      typeof res?.preparedId === 'string' &&
      res.preparedId &&
      !hasControlOrSurrogate(res.preparedId)
        ? res.preparedId
        : null
    return {
      action: 'prepareChat',
      botId: req.botId,
      preparedId,
      commands: projectCommands(res?.commands),
    }
  }

  private async handleDiscardPrepared(
    botId: string,
    preparedId?: string,
  ): Promise<{ action: 'discardPrepared'; botId: string }> {
    try {
      await this.ctx.port.request('bots.discardPrepared', {
        botId,
        ...(preparedId ? { preparedId } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'discardPrepared', botId }
  }

  private async handleListCommands(
    req: Extract<ParsedRequest, { action: 'listCommands' }>,
  ): Promise<{ action: 'listCommands'; botId: string; commands: WireSlashCommand[] }> {
    await this.ensureBot(req.botId)
    let res: { commands: SlashCommand[] }
    try {
      res = await this.ctx.port.request('bots.listCommands', {
        botId: req.botId,
        ...(req.agentId !== undefined ? { agentId: req.agentId } : {}),
        ...(req.model !== undefined ? { model: req.model } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return {
      action: 'listCommands',
      botId: req.botId,
      commands: projectCommands(res?.commands),
    }
  }

  private async handleDispatch(
    req: Extract<ParsedRequest, { action: 'dispatch' }>,
  ): Promise<{ action: 'dispatch'; request: WireBotRequest }> {
    const current = await this.ensureBot(req.botId)
    if (current.paused) throw new PreviewError('operation_restricted')
    let created: BotRequest
    try {
      created = await this.ctx.port.request('bots.dispatch', {
        botId: req.botId,
        targetHostId: req.targetHostId,
        projectPath: req.projectPath,
        title: req.title,
        prompt: req.prompt,
        ...(req.agentId !== undefined ? { agentId: req.agentId } : {}),
        ...(req.model !== undefined ? { model: req.model } : {}),
        ...(req.worktree !== undefined ? { worktree: req.worktree } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const request = this.trackRequest(created)
    if (!request) throw new PreviewError('request_failed')
    return { action: 'dispatch', request }
  }

  private async handleDismissIdle(
    botIds: string[],
  ): Promise<{ action: 'dismissIdle'; dismissed: number }> {
    let res: { dismissed: number }
    try {
      res = await this.ctx.port.request('bots.dismissIdle', { botIds })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    for (const id of botIds) {
      const bot = this.bots.get(id)
      if (bot) bot.idleEligible = false
    }
    return { action: 'dismissIdle', dismissed: nonNegInt(res?.dismissed) }
  }

  private async handleAnswerGrantAsk(
    req: Extract<ParsedRequest, { action: 'answerGrantAsk' }>,
  ): Promise<{ action: 'answerGrantAsk'; bot: WireBot }> {
    const current = await this.ensureBot(req.botId)
    const ask: BotGrantAsk | undefined = (current.grantAsks ?? []).find(
      (a) => a.sessionId === req.sessionId && a.entryId === req.entryId,
    )
    if (req.kind === 'ssh' || ask?.ssh) {
      const decision: BotSshAccessDecision = req.decision
      try {
        await this.ctx.port.request('sessions.answerBotSshAccess', {
          sessionId: req.sessionId,
          entryId: req.entryId,
          decision,
          ...(decision === 'decline' ? {} : { level: 'exec' as const }),
        })
      } catch (error) {
        throw new PreviewError(classifyBotError(error, 'request_failed'))
      }
    } else {
      const decision: BotTargetAccessDecision = req.decision
      let entry: Extract<ThreadEntry, { kind: 'bot_target_access' }> | undefined
      if (decision !== 'decline') {
        try {
          const snap = await this.ctx.port.request('sessions.snapshot', {
            sessionId: req.sessionId,
          })
          const found = Array.isArray(snap?.entries)
            ? snap.entries.find((e) => e && e.kind === 'bot_target_access' && e.id === req.entryId)
            : undefined
          if (found && found.kind === 'bot_target_access') {
            entry = found
          }
        } catch (error) {
          throw new PreviewError(classifyBotError(error, 'request_failed'))
        }
        if (!entry) throw new PreviewError('not_found')
      }
      const isHandoff = req.kind === 'handoff' || Boolean(entry?.handoff || ask?.handoff)
      const isRegisterOnly = req.registerProject === true || entry?.registerProjectOnly === true
      const isUnregisterOnly =
        req.unregisterProject === true || entry?.unregisterProjectOnly === true
      const requestedPath = entry?.requestedProjectPath ?? null
      const effectiveLevel =
        req.level ??
        (entry && isBotGrantLevel(entry.level)
          ? entry.level
          : ask && isBotGrantLevel(ask.level)
            ? ask.level
            : 'read')

      let params: {
        sessionId: string
        entryId: string
        decision: BotTargetAccessDecision
        projectMode?: BotHostProjectMode
        projectPaths?: string[]
        level?: BotGrantLevel
        registerProject?: boolean
        unregisterProject?: boolean
      }

      if (decision === 'decline') {
        params = { sessionId: req.sessionId, entryId: req.entryId, decision: 'decline' }
      } else if (isHandoff) {
        if (decision !== 'allow_once') {
          throw new PreviewError('invalid_request')
        }
        params = {
          sessionId: req.sessionId,
          entryId: req.entryId,
          decision: 'allow_once',
          projectMode: 'all_projects',
          projectPaths: [],
        }
      } else if (isRegisterOnly) {
        if (decision !== 'allow_permanent' || !requestedPath) {
          throw new PreviewError('invalid_request')
        }
        params = {
          sessionId: req.sessionId,
          entryId: req.entryId,
          decision: 'allow_permanent',
          projectMode: 'selected_projects',
          projectPaths: [requestedPath],
          level: effectiveLevel,
          registerProject: true,
        }
      } else if (isUnregisterOnly) {
        if (decision !== 'allow_permanent') {
          throw new PreviewError('invalid_request')
        }
        let projectPaths: string[] = []
        if (requestedPath) {
          projectPaths = [requestedPath]
        } else if (req.projectIndices && entry && Array.isArray(entry.availableProjects)) {
          for (const idx of req.projectIndices) {
            const proj = entry.availableProjects[idx]
            if (!proj) throw new PreviewError('invalid_request')
            projectPaths.push(proj.path)
          }
        }
        if (projectPaths.length === 0) {
          throw new PreviewError('invalid_request')
        }
        params = {
          sessionId: req.sessionId,
          entryId: req.entryId,
          decision: 'allow_permanent',
          projectMode: 'selected_projects',
          projectPaths,
          unregisterProject: true,
        }
      } else if (requestedPath) {
        params = {
          sessionId: req.sessionId,
          entryId: req.entryId,
          decision,
          projectMode: 'selected_projects',
          projectPaths: [requestedPath],
          level: effectiveLevel,
        }
      } else if (req.projectMode === 'all_projects') {
        params = {
          sessionId: req.sessionId,
          entryId: req.entryId,
          decision,
          projectMode: 'all_projects',
          projectPaths: [],
          level: effectiveLevel,
        }
      } else if (
        req.projectMode === 'selected_projects' &&
        req.projectIndices &&
        req.projectIndices.length > 0 &&
        entry &&
        Array.isArray(entry.availableProjects)
      ) {
        const projectPaths: string[] = []
        for (const idx of req.projectIndices) {
          const proj = entry.availableProjects[idx]
          if (!proj) throw new PreviewError('invalid_request')
          projectPaths.push(proj.path)
        }
        params = {
          sessionId: req.sessionId,
          entryId: req.entryId,
          decision,
          projectMode: 'selected_projects',
          projectPaths,
          level: effectiveLevel,
        }
      } else {
        throw new PreviewError('invalid_request')
      }

      try {
        await this.ctx.port.request('sessions.answerBotTargetAccess', params)
      } catch (error) {
        throw new PreviewError(classifyBotError(error, 'request_failed'))
      }
    }
    const refreshed = await this.ensureBot(req.botId)
    const bot = this.trackBot(refreshed)
    if (!bot) throw new PreviewError('request_failed')
    return { action: 'answerGrantAsk', bot }
  }

  private async handleExportBot(
    botId: string,
  ): Promise<{ action: 'exportBot'; botId: string; fileName: string; base64: string }> {
    await this.ensureBot(botId)
    let res: { fileName: string; bytes: ArrayBuffer | Uint8Array }
    try {
      res = await this.ctx.port.request('bots.export', { botId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const view =
      res.bytes instanceof Uint8Array
        ? res.bytes
        : res.bytes instanceof ArrayBuffer
          ? new Uint8Array(res.bytes)
          : null
    if (!view || view.byteLength === 0 || view.byteLength > MAX_EXPORT_BYTES) {
      throw new PreviewError('request_failed')
    }
    const rawName = cleanSingleLine(res.fileName, 120).replace(/[\\/:"*?<>|]/g, '_')
    const fileName = rawName.endsWith('.zip') ? rawName : `${rawName || 'bot'}.zip`
    return {
      action: 'exportBot',
      botId,
      fileName,
      base64: Buffer.from(view).toString('base64'),
    }
  }

  private async handleRetryPending(
    botId: string,
    requestId: string,
  ): Promise<{ action: 'retryPending'; request: WireBotRequest }> {
    const existing = this.requests.get(requestId)
    if (existing && existing.botId !== botId) throw new PreviewError('not_found')
    let updated: BotRequest
    try {
      updated = await this.ctx.port.request('bots.retryPending', { requestId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const request = this.trackRequest(updated)
    if (!request) throw new PreviewError('request_failed')
    return { action: 'retryPending', request }
  }

  private async handleMoveToFront(
    botId: string,
    requestId: string,
  ): Promise<{ action: 'moveToFront'; request: WireBotRequest }> {
    const existing = this.requests.get(requestId)
    if (existing && existing.botId !== botId) throw new PreviewError('not_found')
    let updated: BotRequest
    try {
      updated = await this.ctx.port.request('bots.moveToFront', { requestId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const request = this.trackRequest(updated)
    if (!request) throw new PreviewError('request_failed')
    return { action: 'moveToFront', request }
  }

  private async handleArchiveDone(
    botId: string,
  ): Promise<{ action: 'archiveDone'; botId: string; archived: number }> {
    let res: { archived: number }
    try {
      res = await this.ctx.port.request('bots.archiveDone', { botId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    for (const req of this.requests.values()) {
      if (
        req.botId === botId &&
        !req.archived &&
        ['delivered', 'failed', 'cancelled', 'expired'].includes(req.status)
      ) {
        req.archived = true
      }
    }
    return { action: 'archiveDone', botId, archived: nonNegInt(res?.archived) }
  }

  private async handleArchiveRequests(
    botId: string,
    requestIds: string[],
  ): Promise<{ action: 'archiveRequests'; botId: string; requests: WireBotRequest[] }> {
    let res: { requests: BotRequest[] }
    try {
      res = await this.ctx.port.request('bots.archiveRequests', { requestIds })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const requests: WireBotRequest[] = []
    for (const rawReq of Array.isArray(res?.requests) ? res.requests : []) {
      const projected = this.trackRequest(rawReq)
      if (projected) requests.push(projected)
    }
    return { action: 'archiveRequests', botId, requests }
  }

  private async handleUnarchiveRequests(
    botId: string,
    requestIds: string[],
  ): Promise<{ action: 'unarchiveRequests'; botId: string; requests: WireBotRequest[] }> {
    let res: { requests: BotRequest[] }
    try {
      res = await this.ctx.port.request('bots.unarchiveRequests', { requestIds })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const requests: WireBotRequest[] = []
    for (const rawReq of Array.isArray(res?.requests) ? res.requests : []) {
      const projected = this.trackRequest(rawReq)
      if (projected) requests.push(projected)
    }
    return { action: 'unarchiveRequests', botId, requests }
  }

  private async handleDeleteRequests(
    botId: string,
    requestIds: string[],
  ): Promise<{
    action: 'deleteRequests'
    botId: string
    deletedRequestIds: string[]
    deletedSessionIds: string[]
  }> {
    let res: { deletedRequestIds: string[]; deletedSessionIds: string[] }
    try {
      res = await this.ctx.port.request('bots.deleteRequests', { requestIds })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const deletedRequestIds = Array.isArray(res?.deletedRequestIds)
      ? res.deletedRequestIds.filter(
          (id): id is string => typeof id === 'string' && !!id && !hasControlOrSurrogate(id),
        )
      : []
    const deletedSessionIds = Array.isArray(res?.deletedSessionIds)
      ? res.deletedSessionIds.filter(
          (id): id is string => typeof id === 'string' && !!id && !hasControlOrSurrogate(id),
        )
      : []
    for (const id of deletedRequestIds) this.requests.delete(id)
    for (const sid of deletedSessionIds) this.sessionToBot.delete(sid)
    return { action: 'deleteRequests', botId, deletedRequestIds, deletedSessionIds }
  }

  private async handleCopyAsMySession(
    botId: string | undefined,
    sessionId: string,
  ): Promise<{ action: 'copyAsMySession'; botId?: string; sessionId: string }> {
    let copied
    try {
      copied = await this.ctx.port.request('bots.copyAsMySession', { sessionId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const newId =
      typeof copied?.session?.id === 'string' && !hasControlOrSurrogate(copied.session.id)
        ? copied.session.id
        : ''
    if (!newId) throw new PreviewError('request_failed')
    return { action: 'copyAsMySession', ...(botId ? { botId } : {}), sessionId: newId }
  }

  private async handleSetBotWorkVisibility(
    sessionId: string,
    visibility: 'bot_private' | 'project',
  ): Promise<{
    action: 'setBotWorkVisibility'
    sessionId: string
    visibility: 'bot_private' | 'project'
  }> {
    try {
      await this.ctx.port.request('sessions.setBotWorkVisibility', { sessionId, visibility })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'setBotWorkVisibility', sessionId, visibility }
  }

  private async handleEditBotCreateProposal(
    botId: string,
    sessionId: string,
    entryId: string,
  ): Promise<{
    action: 'editBotCreateProposal'
    prefill: WireBotCreateProposalPrefill
  }> {
    await this.assertSessionOwnedByBot(botId, sessionId)
    let snap: SessionSnapshot
    try {
      snap = await this.ctx.port.request('sessions.snapshot', { sessionId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const entry = Array.isArray(snap?.entries)
      ? snap.entries.find((e) => e && e.kind === 'bot_change' && e.id === entryId)
      : undefined
    if (!entry || entry.kind !== 'bot_change') {
      throw new PreviewError('not_found')
    }
    if (entry.action !== 'create' || entry.outcome !== null) {
      throw new PreviewError('operation_restricted')
    }
    const rawAvatar = entry.bot.avatar
    const avatar: WireBotCreateProposalPrefill['avatar'] =
      rawAvatar?.kind === 'monogram'
        ? { kind: 'monogram', text: rawAvatar.text, palette: rawAvatar.palette }
        : rawAvatar?.kind === 'preset'
          ? { kind: 'preset', preset: rawAvatar.preset, palette: rawAvatar.palette }
          : { kind: 'preset', preset: 'fox', palette: 'fox' }
    const prefill: WireBotCreateProposalPrefill = {
      sessionId,
      entryId,
      name: entry.bot.name,
      handle: entry.bot.handle,
      description: entry.bot.description ?? '',
      avatar,
      agentId: entry.bot.agentId,
      model: entry.bot.model ?? null,
      effort: entry.bot.effort ?? null,
      roleMarkdown: entry.bot.roleMarkdown ?? '',
      grants: Array.isArray(entry.bot.grants) ? entry.bot.grants : [],
      limits: entry.bot.limits ?? { ...DEFAULT_BOT_LIMITS },
      showWorkInProjects: entry.bot.showWorkInProjects === true,
      ...(entry.proposer?.createdBy ? { createdBy: entry.proposer.createdBy } : {}),
    }
    return { action: 'editBotCreateProposal', prefill }
  }

  private async handleSettleCreateProposal(
    sessionId: string,
    entryId: string,
    createdBotId: string,
  ): Promise<{
    action: 'settleCreateProposal'
    ok: true
    botId: string
    sessionId: string
    entryId: string
  }> {
    await this.ensureBot(createdBotId)
    try {
      await this.ctx.port.request('bots.answerChange', {
        sessionId,
        entryId,
        decision: 'confirm',
        createdBotId,
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return {
      action: 'settleCreateProposal',
      ok: true,
      botId: createdBotId,
      sessionId,
      entryId,
    }
  }

  private async handleGroups(): Promise<{
    action: 'groups'
    state: BotGroupsState
    supported: boolean
  }> {
    try {
      const raw = await this.ctx.port.request('bots.groups', undefined)
      return { action: 'groups', state: parseBotGroups(raw), supported: true }
    } catch (error) {
      if (isUnknownMethodError(error)) {
        return { action: 'groups', state: { groups: [], members: {} }, supported: false }
      }
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
  }

  private async handleCreateGroup(
    name: string,
    botIds: string[] | undefined,
  ): Promise<{ action: 'createGroup'; group: BotGroup; state: BotGroupsState }> {
    let raw: BotGroup
    try {
      raw = await this.ctx.port.request('bots.createGroup', {
        name,
        ...(botIds !== undefined ? { botIds } : {}),
      })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const sanitized = parseBotGroups({ groups: [raw], members: {} }).groups[0]
    if (!sanitized) throw new PreviewError('request_failed')
    const state = await this.readBotGroupsState()
    const group = state.groups.find((entry) => entry.id === sanitized.id) ?? sanitized
    return { action: 'createGroup', group, state }
  }

  private async handleRenameGroup(
    id: string,
    name: string,
  ): Promise<{ action: 'renameGroup'; group: BotGroup; state: BotGroupsState }> {
    let raw: BotGroup
    try {
      raw = await this.ctx.port.request('bots.renameGroup', { id, name })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const sanitized = parseBotGroups({ groups: [raw], members: {} }).groups[0]
    if (!sanitized || sanitized.id !== id) throw new PreviewError('conflict')
    const state = await this.readBotGroupsState()
    const group = state.groups.find((entry) => entry.id === id) ?? sanitized
    return { action: 'renameGroup', group, state }
  }

  private async handleDeleteGroup(
    id: string,
  ): Promise<{ action: 'deleteGroup'; id: string; state: BotGroupsState }> {
    try {
      await this.ctx.port.request('bots.deleteGroup', { id })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const state = await this.readBotGroupsState()
    return { action: 'deleteGroup', id, state }
  }

  private async handleReorderGroups(
    ids: string[],
  ): Promise<{ action: 'reorderGroups'; groups: BotGroup[]; state: BotGroupsState }> {
    try {
      await this.ctx.port.request('bots.reorderGroups', { ids })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const state = await this.readBotGroupsState()
    return { action: 'reorderGroups', groups: state.groups, state }
  }

  private async handleSetGroup(
    botId: string,
    groupId: string | null,
  ): Promise<{ action: 'setGroup'; botId: string; groupId: string | null; state: BotGroupsState }> {
    try {
      await this.ctx.port.request('bots.setGroup', { botId, groupId })
    } catch (error) {
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const state = await this.readBotGroupsState()
    return { action: 'setGroup', botId, groupId, state }
  }

  private sanitizeExternalConnectState(raw: ExternalConnectState): ExternalConnectState | null {
    if (
      !raw ||
      typeof raw.connectId !== 'string' ||
      !raw.connectId ||
      hasControlOrSurrogate(raw.connectId)
    ) {
      return null
    }
    const connectId = raw.connectId
    switch (raw.phase) {
      case 'preparing':
        return {
          connectId,
          phase: 'preparing',
          percent:
            typeof raw.percent === 'number' && Number.isFinite(raw.percent)
              ? Math.max(0, Math.min(100, Math.round(raw.percent)))
              : null,
        }
      case 'waiting': {
        let safeUrl: string | null = null
        if (typeof raw.url === 'string' && raw.url.length <= 2048) {
          try {
            const parsed = new URL(raw.url)
            if (parsed.protocol === 'https:' || parsed.protocol === 'http:') {
              safeUrl = parsed.toString()
            }
          } catch {
            safeUrl = null
          }
        }
        return { connectId, phase: 'waiting', url: safeUrl }
      }
      case 'checking':
        return { connectId, phase: 'checking' }
      case 'connected':
        if (typeof raw.botId !== 'string' || !raw.botId || hasControlOrSurrogate(raw.botId)) {
          return null
        }
        return { connectId, phase: 'connected', botId: raw.botId }
      case 'duplicate':
        if (typeof raw.botId !== 'string' || !raw.botId || hasControlOrSurrogate(raw.botId)) {
          return null
        }
        return { connectId, phase: 'duplicate', botId: raw.botId }
      case 'failed':
        return {
          connectId,
          phase: 'failed',
          reason: raw.reason,
          message: cleanSingleLine(raw.message, 320),
        }
      case 'cancelled':
        return { connectId, phase: 'cancelled' }
      default:
        return null
    }
  }

  private async handleExternalOptions(provider: ExternalProvider): Promise<{
    action: 'externalOptions'
    provider: ExternalProvider
    options: ExternalConnectOptions
  }> {
    let raw: ExternalConnectOptions
    try {
      raw = await this.ctx.port.request('bots.externalOptions', { provider })
    } catch (error) {
      if (isUnknownMethodError(error)) throw new PreviewError('unsupported_op')
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    const options: ExternalConnectOptions = {}
    if (raw.muse) {
      options.muse = {
        available: raw.muse.available === true,
        installed: raw.muse.installed === true,
        version: cleanSingleLine(raw.muse.version, 40),
      }
    }
    if (raw.dots) {
      options.dots = {
        codex:
          raw.dots.codex === 'signed_in' || raw.dots.codex === 'signed_out'
            ? raw.dots.codex
            : 'missing',
        email: raw.dots.email ? cleanSingleLine(raw.dots.email, 160) : null,
      }
    }
    return { action: 'externalOptions', provider, options }
  }

  private async handleExternalConnect(
    req: Extract<ParsedRequest, { action: 'externalConnect' }>,
  ): Promise<{ action: 'externalConnect'; provider: ExternalProvider; connectId: string }> {
    const payload: ExternalConnectRequest = {
      provider: req.provider,
      ...(req.botId !== undefined ? { botId: req.botId } : {}),
      ...(req.name !== undefined ? { name: req.name } : {}),
      ...(req.color !== undefined ? { color: req.color } : {}),
      ...(req.apiKey !== undefined ? { apiKey: req.apiKey } : {}),
      ...(req.ownSignIn === true ? { ownSignIn: true as const } : {}),
    }
    let res: { connectId: string }
    try {
      res = await this.ctx.port.request('bots.externalConnect', payload)
    } catch (error) {
      if (isUnknownMethodError(error)) throw new PreviewError('unsupported_op')
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    if (!res || typeof res.connectId !== 'string' || !res.connectId) {
      throw new PreviewError('request_failed')
    }
    return { action: 'externalConnect', provider: req.provider, connectId: res.connectId }
  }

  private async handleExternalConnectCancel(
    connectId: string,
  ): Promise<{ action: 'externalConnectCancel'; connectId: string }> {
    try {
      await this.ctx.port.request('bots.externalConnectCancel', { connectId })
    } catch (error) {
      if (!isUnknownMethodError(error)) {
        throw new PreviewError(classifyBotError(error, 'request_failed'))
      }
    }
    return { action: 'externalConnectCancel', connectId }
  }

  private async handleExternalRetry(
    botId: string,
  ): Promise<{ action: 'externalRetry'; botId: string }> {
    try {
      await this.ctx.port.request('bots.externalRetry', { botId })
    } catch (error) {
      if (isUnknownMethodError(error)) throw new PreviewError('unsupported_op')
      throw new PreviewError(classifyBotError(error, 'request_failed'))
    }
    return { action: 'externalRetry', botId }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (isRecord(data) && isBotAvatarAction(data.action)) {
      return this.avatar.handle(data)
    }
    if (isRecord(data) && typeof data.action === 'string' && data.action.startsWith('space.')) {
      return this.space.handle(id, token, data)
    }
    if (isRecord(data) && data.action === 'mention.handoff') {
      return this.mentions.handle(id, token, data)
    }
    if (isRecord(data) && data.action === 'cancelBotPairing') {
      if (!this.channels) throw new PreviewError('operation_restricted')
      return this.channels.cancelPairing(data)
    }
    if (isRecord(data) && data.action === 'channelSettings') {
      if (!this.channels) throw new PreviewError('operation_restricted')
      return this.channels.handle(data)
    }
    const req = this.parseRequest(data)
    switch (req.action) {
      case 'list':
        return this.handleList()
      case 'get':
        return this.handleGet(req.botId)
      case 'agentOptions':
        return this.handleAgentOptions()
      case 'listResources':
        return this.handleListResources(req.botId, req.force)
      case 'create':
        return this.handleCreate(req)
      case 'update':
        return this.handleUpdate(req)
      case 'delete':
        return this.handleDelete(req.botId, req.keepSessions)
      case 'setPaused':
        return this.handleSetPaused(req.botId, req.paused)
      case 'newChat':
        return this.handleNewChat(req.botId)
      case 'renameChat':
        return this.handleRenameChat(req.botId, req.chatId, req.title)
      case 'archiveChat':
        return this.handleArchiveChat(req.botId, req.chatId)
      case 'restoreChat':
        return this.handleRestoreChat(req.botId, req.chatId)
      case 'deleteChat':
        return this.handleDeleteChat(req.botId, req.chatId)
      case 'setDefaultChat':
        return this.handleSetDefaultChat(req.botId, req.chatId)
      case 'setChatLevel':
        return this.handleSetChatLevel(req.botId, req.chatId, req.level)
      case 'sendChat':
        return this.handleSendChat(req)
      case 'cancelChat':
        return this.handleCancelChat(req.botId, req.sessionId)
      case 'respondPermission':
        return this.handleRespondPermission(req.botId, req.sessionId, req.requestId, req.optionId)
      case 'deliveryAction':
        return this.handleDeliveryAction(req.botId, req.requestId, req.deliveryAction)
      case 'answerBotChange':
        return this.handleAnswerBotChange(
          req.botId,
          req.sessionId,
          req.entryId,
          req.decision,
          req.keepSessions,
        )
      case 'chatHistory':
        return this.handleChatHistory(req.botId, req.sessionId)
      case 'cancelRequest':
        return this.handleCancelRequest(req.botId, req.requestId)
      case 'show':
        return this.handleShow(req.botId, req.chatSessionId, req.opened)
      case 'revealWorkspace':
        return this.handleRevealWorkspace(req.botId)
      case 'checkFolder':
        return this.handleCheckFolder(req.hostId, req.path)
      case 'listChats':
        return this.handleListChats(req)
      case 'listRequests':
        return this.handleListRequests(req.botId, req.before, req.limit)
      case 'keptWork':
        return this.handleKeptWork(req.botId)
      case 'grantConfirm':
        return this.handleGrantConfirm(req.botId, req.holdId)
      case 'moveHome':
        return this.handleMoveHome(req.botId, req.hostId)
      case 'resetMain':
        return this.handleResetMain(req.botId)
      case 'prepareChat':
        return this.handlePrepareChat(req)
      case 'discardPrepared':
        return this.handleDiscardPrepared(req.botId, req.preparedId)
      case 'listCommands':
        return this.handleListCommands(req)
      case 'dispatch':
        return this.handleDispatch(req)
      case 'dismissIdle':
        return this.handleDismissIdle(req.botIds)
      case 'answerGrantAsk':
        return this.handleAnswerGrantAsk(req)
      case 'editBotCreateProposal':
        return this.handleEditBotCreateProposal(req.botId, req.sessionId, req.entryId)
      case 'exportBot':
        return this.handleExportBot(req.botId)
      case 'retryPending':
        return this.handleRetryPending(req.botId, req.requestId)
      case 'moveToFront':
        return this.handleMoveToFront(req.botId, req.requestId)
      case 'archiveDone':
        return this.handleArchiveDone(req.botId)
      case 'archiveRequests':
        return this.handleArchiveRequests(req.botId, req.requestIds)
      case 'unarchiveRequests':
        return this.handleUnarchiveRequests(req.botId, req.requestIds)
      case 'deleteRequests':
        return this.handleDeleteRequests(req.botId, req.requestIds)
      case 'copyAsMySession':
        return this.handleCopyAsMySession(req.botId, req.sessionId)
      case 'setBotWorkVisibility':
        return this.handleSetBotWorkVisibility(req.sessionId, req.visibility)
      case 'settleCreateProposal':
        return this.handleSettleCreateProposal(req.sessionId, req.entryId, req.createdBotId)
      case 'groups':
        return this.handleGroups()
      case 'createGroup':
        return this.handleCreateGroup(req.name, req.botIds)
      case 'renameGroup':
        return this.handleRenameGroup(req.id, req.name)
      case 'deleteGroup':
        return this.handleDeleteGroup(req.id)
      case 'reorderGroups':
        return this.handleReorderGroups(req.ids)
      case 'setGroup':
        return this.handleSetGroup(req.botId, req.groupId)
      case 'pin':
        await this.ctx.port.request('bots.pin', { botId: req.botId, pinned: req.pinned })
        return { action: 'pin', botId: req.botId, pinned: req.pinned }
      case 'pinGroup': {
        const group = await this.ctx.port.request('bots.pinGroup', {
          id: req.id,
          pinned: req.pinned,
        })
        return { action: 'pinGroup', group }
      }
      case 'externalOptions':
        return this.handleExternalOptions(req.provider)
      case 'externalConnect':
        return this.handleExternalConnect(req)
      case 'externalConnectCancel':
        return this.handleExternalConnectCancel(req.connectId)
      case 'externalRetry':
        return this.handleExternalRetry(req.botId)
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    this.space.receive(event)
    switch (event.type) {
      case 'bot.changed': {
        const bot = this.trackBot(event.bot)
        if (bot) this.ctx.emit(0, { event: 'botChanged', bot })
        break
      }
      case 'bot.removed': {
        if (typeof event.botId === 'string' && event.botId && !hasControlOrSurrogate(event.botId)) {
          this.removeBot(event.botId)
          this.ctx.emit(0, { event: 'botRemoved', botId: event.botId })
        }
        break
      }
      case 'bot.request': {
        const request = this.trackRequest(event.request)
        if (request) this.ctx.emit(0, { event: 'requestChanged', request })
        break
      }
      case 'bot.requestsRemoved': {
        if (
          typeof event.botId === 'string' &&
          event.botId &&
          !hasControlOrSurrogate(event.botId) &&
          Array.isArray(event.requestIds)
        ) {
          const requestIds = event.requestIds.filter(
            (id): id is string => typeof id === 'string' && !!id && !hasControlOrSurrogate(id),
          )
          for (const id of requestIds) this.requests.delete(id)
          if (requestIds.length > 0) {
            this.ctx.emit(0, { event: 'requestsRemoved', botId: event.botId, requestIds })
          }
        }
        break
      }
      case 'session.summary': {
        const summary = event.summary
        const botId = summary.bot?.botId ?? this.sessionToBot.get(summary.id)
        if (botId && this.bots.has(botId) && !hasControlOrSurrogate(summary.id)) {
          this.sessionToBot.set(summary.id, botId)
          this.ctx.emit(0, {
            event: 'chatUpdated',
            botId,
            sessionId: summary.id,
            status: safeSessionStatus(summary.status),
          })
        }
        break
      }
      case 'bot.channelsChanged': {
        // Project only safe read-only connection states; strip all credentials, pairing codes,
        // owner IDs, allowed chat IDs, and raw error details before caching or emitting.
        this.channelMeta = sanitizeChannelViews(event.channels, this.locale())
        const byBot: Record<string, WireBotChannelStatus[]> = {}
        for (const [botId, bot] of this.bots) {
          const boundKeys = this.botChannelKeys.get(botId) ?? new Set<string>()
          const keys = new Set<string>(boundKeys)
          for (const [key, meta] of this.channelMeta) {
            if (meta.perBot.has(botId)) keys.add(key)
          }
          const statuses: WireBotChannelStatus[] = []
          for (const key of keys) {
            const meta = this.channelMeta.get(key)
            if (!meta) continue
            const bound = boundKeys.has(key)
            if (meta.mode === 'connections') {
              const conn = meta.perBot.get(botId)
              if (!conn && !bound) continue
              statuses.push({
                shortLabel: meta.shortLabel,
                title: meta.title,
                state: conn ? conn.state : 'off',
                enabled: conn ? conn.active : false,
                conflict: conn ? conn.conflict : false,
              })
            } else if (bound) {
              statuses.push({
                shortLabel: meta.shortLabel,
                title: meta.title,
                state: meta.sharedEnabled ? meta.sharedState : 'off',
                enabled: meta.sharedEnabled,
                conflict: false,
              })
            }
            if (statuses.length >= 16) break
          }
          bot.channels = statuses
          byBot[botId] = statuses
        }
        if (Object.keys(byBot).length > 0) {
          this.ctx.emit(0, { event: 'channelStates', byBot })
        }
        break
      }
      case 'bot.groupsChanged': {
        this.ctx.emit(0, { event: 'botGroupsChanged', state: parseBotGroups(event.state) })
        break
      }
      case 'bot.externalConnect': {
        const state = this.sanitizeExternalConnectState(event.state)
        if (state) this.ctx.emit(0, { event: 'externalConnect', state })
        break
      }
      default:
        break
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.space.close()
    this.mentions.close()
    this.unsubscribeMentions?.()
    this.remoteMentions.clear()
    this.channels?.close()
    this.bots.clear()
    this.rawBots.clear()
    this.botChannelKeys.clear()
    this.botHoldRefs.clear()
    this.channelMeta.clear()
    this.requests.clear()
    this.sessionToBot.clear()
  }
}
