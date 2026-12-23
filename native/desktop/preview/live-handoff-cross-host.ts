// Cross-host delegation helpers for GPUI live handoff service (#2581):
// filters paired computers from RemoteHub, loads target host projects/agents
// over bounded per-host ports, builds an opt-in editable origin context preview,
// composes confirmed prompts, and dispatches via `sessions.dispatchRemote`
// (which records `sessions.recordRemoteDelegation` on the origin host).
import { hostname } from 'node:os'
import { clearTimeout, setTimeout } from 'node:timers'
import {
  resolveTargetAgentState,
  type TargetAgentAvailabilityState,
} from '@shared/agent-availability'
import type { AgentStatus, Project, SessionSummary } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import type { RemoteDispatchParams } from '@shared/host-dispatch'
import type { Platform } from '@shared/platform'
import {
  foldedHost,
  hostDisplayName,
  type HostConnection,
  type HostStatus,
} from '@shared/remote/hosts'
import { kettuEventFrom, sessionReportFrom, type SessionSnapshot } from '@shared/thread'
import type { RemoteEvent } from './live-remote-hub'
import { PreviewError, type SafeErrorCode } from './protocol'
import type { HostRequester } from './replica'

export const CROSS_HOST_PROBE_TIMEOUT_MS = 5_000
export const MAX_CROSS_HOST_CONTEXT_CHARS = 16 * 1024
export const MAX_CROSS_HOST_TASK_CHARS = 64 * 1024
const DEFAULT_CONTEXT_PREVIEW_CHARS = 3_000
const MAX_PREVIEW_MESSAGES = 8
const MAX_SINGLE_MESSAGE_CHARS = 600
const MAX_NAME_CHARS = 120
const MAX_PATH_CHARS = 1024
const MAX_HOST_PROJECTS = 200
const MAX_HOST_AGENTS = 100

/** Narrow structural subset of RemoteHub used for read-only paired-host discovery. */
export interface CrossHostRemoteHub {
  knownHosts(): HostStatus[]
  port(hostId: string): HostRequester
  on?(listener: (event: RemoteEvent) => void): () => void
}

export interface HandoffCrossHostOptions {
  /** Shared outbound RemoteHub; never auto-started by HandoffService. */
  remoteHub?: CrossHostRemoteHub
  /** Optional current Kettu account id for folding other-account paired hosts. */
  accountId?: () => string | null
  /** Optional local computer display name for context headers. */
  selfName?: () => string
  /** Optional per-host target probe timeout (ms) for tests. */
  probeTimeoutMs?: number
}

export type WireCrossHostAvailability =
  'online' | 'connecting' | 'offline' | 'update_client' | 'update_host'

export interface WireCrossHostTarget {
  hostId: string
  name: string
  platform: string
  availability: WireCrossHostAvailability
  selectable: boolean
}

export interface WireCrossHostProject {
  path: string
  name: string
  missing: boolean
}

export type WireCrossHostAgentState = TargetAgentAvailabilityState

export interface WireCrossHostAgent {
  id: string
  name: string
  harnessId: string
  harnessName: string
  state: WireCrossHostAgentState
  selectable: boolean
}

export type CrossHostUnavailableReason =
  | 'no_hosts'
  | 'all_offline'
  | 'rewound'
  | 'archived'
  | 'not_user_session'
  | 'nested_session'
  | 'unsupported'

export interface WireCrossHostSection {
  canDelegate: boolean
  reason: CrossHostUnavailableReason | null
  hosts: WireCrossHostTarget[]
  contextPreview: string
}

export interface WireCrossHostTargetDataResult {
  action: 'crossHostTarget'
  hostId: string
  projects: WireCrossHostProject[]
  agents: WireCrossHostAgent[]
  defaultAgentId: string | null
  loadError?: SafeErrorCode
}

export interface WireCrossHostDelegateResult {
  action: 'crossHostDelegate'
  delegationId: string
  targetHostId: string
  targetHostName: string
  targetSessionId: string
  targetProjectPath: string | null
  targetProjectName: string | null
  targetAgentId: string
  targetAgentName: string
  targetTitle: string
}

export interface CachedCrossHostTargetData {
  hostId: string
  projects: Map<string, { name: string; missing: boolean }>
  agents: Map<AgentId, { name: string; selectable: boolean }>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isDisallowedControl(code: number): boolean {
  return (code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0d) || code === 0x7f
}

export function sanitizeCrossHostDisplay(value: string, maxChars: number): string {
  let out = ''
  let chunkStart = 0
  for (let i = 0; i < value.length; i += 1) {
    if (isDisallowedControl(value.charCodeAt(i))) {
      out += value.slice(chunkStart, i) + ' '
      chunkStart = i + 1
    }
  }
  const cleaned = (chunkStart === 0 ? value : out + value.slice(chunkStart)).trim()
  if (cleaned.length <= maxChars) return cleaned
  return cleaned.slice(0, maxChars - 1).trimEnd() + '…'
}

export function normalizeDispatchPlatform(raw: string | null | undefined): Platform | undefined {
  if (typeof raw !== 'string') return undefined
  const lower = raw.trim().toLowerCase()
  if (!lower) return undefined
  if (lower === 'darwin' || lower.includes('mac') || lower.includes('osx')) return 'darwin'
  if (lower === 'win32' || lower.includes('win')) return 'win32'
  if (
    lower === 'linux' ||
    lower.includes('ubuntu') ||
    lower.includes('debian') ||
    lower.includes('fedora')
  ) {
    return 'linux'
  }
  return undefined
}

function availabilityOf(connection: HostConnection): WireCrossHostAvailability {
  switch (connection.state) {
    case 'online':
      return 'online'
    case 'connecting':
      return 'connecting'
    case 'stopped':
      if (connection.reason === 'update_client') return 'update_client'
      if (connection.reason === 'update_host') return 'update_host'
      return 'offline'
    default:
      return 'offline'
  }
}

/**
 * Projects paired remote computers from RemoteHub, excluding removed or other-account hosts
 * and sorting online selectable computers first (matching upstream `pairedHostTargets`).
 */
export function projectCrossHostTargets(
  hosts: readonly HostStatus[],
  currentAccountId: string | null,
): WireCrossHostTarget[] {
  if (currentAccountId === null) return []
  const targets: WireCrossHostTarget[] = []
  for (const host of hosts) {
    if (!host || typeof host.id !== 'string' || !host.id.trim()) continue
    if (host.removed) continue
    if (
      host.connection.state === 'stopped' &&
      (host.connection.reason === 'removed' || host.connection.reason === 'other_account')
    ) {
      continue
    }
    if (foldedHost(host, currentAccountId)) continue
    // Require verified same-account ownership so unpaired or non-account hosts are excluded.
    if (host.account !== currentAccountId) continue

    const availability = availabilityOf(host.connection)
    targets.push({
      hostId: host.id,
      name: sanitizeCrossHostDisplay(hostDisplayName(host), MAX_NAME_CHARS),
      platform: sanitizeCrossHostDisplay(host.platform || '', 64),
      availability,
      selectable: availability === 'online',
    })
  }
  return targets.sort((a, b) => {
    if (a.selectable !== b.selectable) return a.selectable ? -1 : 1
    return a.name.localeCompare(b.name)
  })
}

function isDelegatableRemoteAgent(status: AgentStatus): boolean {
  if (!isRecord(status) || !isAgentId(status.id) || harnessOf(status.id) === 'fake-agent') {
    return false
  }
  if (status.hidden || status.disabled || status.uninstalled) return false
  if (status.state === 'not-installed') return false
  if (status.package && !status.package.installed) return false
  return true
}

export function projectCrossHostAgents(rawAgents: readonly AgentStatus[]): WireCrossHostAgent[] {
  const result: WireCrossHostAgent[] = []
  for (const status of rawAgents) {
    if (result.length >= MAX_HOST_AGENTS) break
    if (!isDelegatableRemoteAgent(status)) continue
    const state = resolveTargetAgentState(status)
    result.push({
      id: status.id,
      name: sanitizeCrossHostDisplay(
        typeof status.name === 'string' && status.name ? status.name : status.id,
        MAX_NAME_CHARS,
      ),
      harnessId: status.harnessId,
      harnessName: sanitizeCrossHostDisplay(
        typeof status.harnessName === 'string' && status.harnessName
          ? status.harnessName
          : harnessOf(status.id),
        MAX_NAME_CHARS,
      ),
      state,
      selectable: state === 'ready' || state === 'needs_sign_in',
    })
  }
  return result
}

export function defaultCrossHostAgentId(
  agents: readonly WireCrossHostAgent[],
  preferredAgentId?: AgentId,
): string | null {
  const preferredHarness = preferredAgentId ? harnessOf(preferredAgentId) : null
  if (preferredAgentId) {
    const exactReady = agents.find((a) => a.id === preferredAgentId && a.state === 'ready')
    if (exactReady) return exactReady.id
  }
  if (preferredHarness) {
    const sameHarnessReady = agents.find(
      (a) => a.harnessId === preferredHarness && a.state === 'ready',
    )
    if (sameHarnessReady) return sameHarnessReady.id
  }
  const firstReady = agents.find((a) => a.state === 'ready')
  if (firstReady) return firstReady.id
  return agents.find((a) => a.selectable)?.id ?? null
}

export function projectCrossHostProjects(rawProjects: readonly Project[]): WireCrossHostProject[] {
  const out: WireCrossHostProject[] = []
  for (const project of rawProjects) {
    if (out.length >= MAX_HOST_PROJECTS) break
    if (!isRecord(project)) continue
    if (project.archivedAt != null) continue
    if (
      typeof project.path !== 'string' ||
      !project.path.trim() ||
      project.path.length > MAX_PATH_CHARS
    ) {
      continue
    }
    const name =
      typeof project.name === 'string' && project.name.trim()
        ? sanitizeCrossHostDisplay(project.name, MAX_NAME_CHARS)
        : sanitizeCrossHostDisplay(project.path, MAX_NAME_CHARS)
    out.push({
      path: project.path,
      name,
      missing: project.missing === true,
    })
  }
  return out
}

function trimText(text: string, maxChars: number): string {
  const normalized = text.trim()
  if (normalized.length <= maxChars) return normalized
  return `${normalized.slice(0, maxChars - 1).trimEnd()}…`
}

/**
 * Builds an editable, opt-in context preview from a SessionSnapshot (matching upstream
 * `buildOriginContextPreview`). Never sent automatically; only populates the editable
 * context textarea when the user checks "Include context from this session".
 */
export function buildCrossHostContextPreview(
  snapshot: SessionSnapshot | null | undefined,
  options: {
    sessionTitle: string
    projectName: string | null
    maxChars?: number
  },
): string {
  const maxChars = options.maxChars ?? DEFAULT_CONTEXT_PREVIEW_CHARS
  const headerParts = [
    `Origin session: ${sanitizeCrossHostDisplay(options.sessionTitle, MAX_NAME_CHARS)}`,
  ]
  if (options.projectName) {
    headerParts.push(
      `Origin project: ${sanitizeCrossHostDisplay(options.projectName, MAX_NAME_CHARS)}`,
    )
  }
  const snippets: string[] = []
  const entries = snapshot?.entries
  if (Array.isArray(entries)) {
    for (let i = entries.length - 1; i >= 0 && snippets.length < MAX_PREVIEW_MESSAGES; i -= 1) {
      const entry = entries[i]
      if (!entry) continue
      if (entry.kind === 'user') {
        if (entry.approval || kettuEventFrom(entry) || sessionReportFrom(entry)) continue
        const text = Array.isArray(entry.content)
          ? entry.content
              .flatMap((part) => (part.type === 'text' ? [part.text] : []))
              .join('\n')
              .trim()
          : ''
        if (!text) continue
        snippets.push(`User: ${trimText(text, MAX_SINGLE_MESSAGE_CHARS)}`)
      } else if (entry.kind === 'agent') {
        const text = typeof entry.markdown === 'string' ? entry.markdown.trim() : ''
        if (!text) continue
        snippets.push(`Assistant: ${trimText(text, MAX_SINGLE_MESSAGE_CHARS)}`)
      }
    }
  }
  snippets.reverse()
  const body =
    snippets.length > 0 ? [...headerParts, '', ...snippets].join('\n') : headerParts.join('\n')
  return trimText(body, maxChars)
}

/**
 * Composes the exact prompt text sent to the target computer from the user's confirmed task
 * and (only when explicitly opted in and non-empty) their reviewed/edited context.
 */
export function composeCrossHostPrompt(input: {
  task: string
  includeContext: boolean
  contextText: string
  originHostName: string
  originSessionTitle: string
}): string {
  const task = input.task.trim()
  if (!task) return ''
  const context = input.includeContext ? input.contextText.trim() : ''
  if (!context) return task
  const hostName = sanitizeCrossHostDisplay(input.originHostName, MAX_NAME_CHARS) || 'This computer'
  const title = sanitizeCrossHostDisplay(input.originSessionTitle, MAX_NAME_CHARS) || 'Session'
  return `${task}\n\n---\nShared context from ${hostName} (${title}):\n${context}`
}

export function defaultLocalHostName(): string {
  try {
    return sanitizeCrossHostDisplay(hostname(), MAX_NAME_CHARS) || 'This computer'
  } catch {
    return 'This computer'
  }
}

function withTimeout<T>(promise: Promise<T>, timeoutMs: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new PreviewError('request_failed')), timeoutMs)
    timer.unref?.()
    promise.then(
      (value) => {
        clearTimeout(timer)
        resolve(value)
      },
      (error: unknown) => {
        clearTimeout(timer)
        reject(error)
      },
    )
  })
}

export async function inspectCrossHostTarget(input: {
  remoteHub: CrossHostRemoteHub
  hostId: string
  originAgentId: AgentId
  currentAccountId: string | null
  timeoutMs?: number
  mapError: (error: unknown, fallback: SafeErrorCode) => SafeErrorCode
}): Promise<{
  wire: WireCrossHostTargetDataResult
  cached: CachedCrossHostTargetData
}> {
  const targets = projectCrossHostTargets(input.remoteHub.knownHosts(), input.currentAccountId)
  const matched = targets.find((item) => item.hostId === input.hostId)
  if (!matched) throw new PreviewError('not_found')
  if (!matched.selectable) throw new PreviewError('agent_unavailable')

  const timeoutMs = input.timeoutMs ?? CROSS_HOST_PROBE_TIMEOUT_MS
  const port = input.remoteHub.port(matched.hostId)

  const [projectsRes, agentsRes] = await Promise.allSettled([
    withTimeout(port.request('projects.list', undefined), timeoutMs),
    withTimeout(port.request('agents.list', undefined), timeoutMs),
  ])

  let loadError: SafeErrorCode | undefined
  const rawProjects =
    projectsRes.status === 'fulfilled' && Array.isArray(projectsRes.value)
      ? projectsRes.value
      : ((loadError ??= input.mapError(
          projectsRes.status === 'rejected'
            ? projectsRes.reason
            : new PreviewError('request_failed'),
          'request_failed',
        )),
        [])
  const rawAgents =
    agentsRes.status === 'fulfilled' && Array.isArray(agentsRes.value)
      ? agentsRes.value
      : ((loadError ??= input.mapError(
          agentsRes.status === 'rejected' ? agentsRes.reason : new PreviewError('request_failed'),
          'request_failed',
        )),
        [])

  const projects = projectCrossHostProjects(rawProjects)
  const agents = projectCrossHostAgents(rawAgents)
  const defaultAgentId = defaultCrossHostAgentId(agents, input.originAgentId)

  const projectMap = new Map<string, { name: string; missing: boolean }>()
  for (const project of projects) {
    projectMap.set(project.path, { name: project.name, missing: project.missing })
  }
  const agentMap = new Map<AgentId, { name: string; selectable: boolean }>()
  for (const agent of agents) {
    if (isAgentId(agent.id)) {
      agentMap.set(agent.id, { name: agent.name, selectable: agent.selectable })
    }
  }

  return {
    wire: {
      action: 'crossHostTarget',
      hostId: matched.hostId,
      projects,
      agents,
      defaultAgentId,
      ...(loadError ? { loadError } : {}),
    },
    cached: {
      hostId: matched.hostId,
      projects: projectMap,
      agents: agentMap,
    },
  }
}

export function buildCrossHostDispatchParams(input: {
  originSessionId: string
  originHostName: string
  originSessionTitle: string
  targetHost: WireCrossHostTarget
  targetProjectPath: string | null
  targetProjectName: string | null
  targetAgentId: AgentId
  targetAgentName: string
  taskText: string
  includeContext: boolean
  contextText: string
  mode: 'default' | 'full-access'
  worktree: boolean
  language: string
}): RemoteDispatchParams {
  const promptText = composeCrossHostPrompt({
    task: input.taskText,
    includeContext: input.includeContext,
    contextText: input.contextText,
    originHostName: input.originHostName,
    originSessionTitle: input.originSessionTitle,
  })
  if (!promptText) throw new PreviewError('empty_text')
  const platform = normalizeDispatchPlatform(input.targetHost.platform)
  return {
    originSessionId: input.originSessionId,
    targetHostId: input.targetHost.hostId,
    targetHostName: input.targetHost.name,
    ...(platform ? { targetHostPlatform: platform } : {}),
    targetProjectPath: input.targetProjectPath,
    targetProjectName: input.targetProjectPath !== null ? input.targetProjectName : null,
    targetAgentId: input.targetAgentId,
    targetAgentName: input.targetAgentName,
    taskText: input.taskText.trim(),
    promptText,
    ...(input.mode === 'full-access' ? { mode: 'full-access' } : {}),
    ...(input.worktree && input.targetProjectPath !== null ? { worktree: true } : {}),
    language: input.language,
  }
}

export function buildCrossHostSection(input: {
  summary: SessionSummary
  rewound: boolean
  remoteHub?: CrossHostRemoteHub
  currentAccountId: string | null
  contextPreview: string
}): WireCrossHostSection {
  const hosts = input.remoteHub
    ? projectCrossHostTargets(input.remoteHub.knownHosts(), input.currentAccountId)
    : []
  let reason: CrossHostUnavailableReason | null = null
  if (input.summary.archivedAt != null) {
    reason = 'archived'
  } else if (input.summary.origin === 'subagent') {
    reason = 'not_user_session'
  } else if (input.summary.parentId != null) {
    reason = 'nested_session'
  } else if (input.rewound) {
    reason = 'rewound'
  } else if (!input.remoteHub) {
    reason = 'unsupported'
  } else if (hosts.length === 0) {
    reason = 'no_hosts'
  } else if (!hosts.some((host) => host.selectable)) {
    reason = 'all_offline'
  }

  return {
    canDelegate: reason === null,
    reason,
    hosts,
    contextPreview: input.contextPreview,
  }
}
