// Only these operations cross the local desktop pipe. No generic host RPC.
import { platform } from 'node:process'
import { hasActiveBackgroundWork, type Project, type SessionSummary } from '@shared/agent-host'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import type { LiveAgent } from './live-agents'
import type { SideRequest } from './side'
import { parseAttachments, type LiveMessage } from './live-attachments'
import {
  parseAdapterObject,
  parseEntryId,
  parseSessionIndex,
  parseU32,
  PreviewError,
  type AdapterRequest,
  type AdapterResponse,
  type SafeErrorCode,
} from './protocol'

type SessionOp = 'cancel' | 'page' | 'choose' | 'unqueue' | 'sendnow' | 'resume'
export type PanelRequest = SideRequest | Extract<AdapterRequest, { op: 'requests' | 'context' }>

const services = [
  'usage',
  'settings',
  'account',
  'files',
  'git',
  'terminal',
  'projects',
  'sessions',
  'search',
  'options',
] as const
export type ServiceName = (typeof services)[number]

export type ServiceRequest = {
  op: 'service'
  id: number
  service: ServiceName
  token: number
  data: unknown
}

export type LiveRequest =
  | ServiceRequest
  | PanelRequest
  | Extract<AdapterRequest, { op: SessionOp }>
  | (Extract<AdapterRequest, { op: 'prompt' | 'queue' }> & LiveMessage)
  | { op: 'addproject'; id: number; path: string }
  | {
      op: 'checkagent'
      id: number
      token: number
      project: string
      agent: string
      preview?: boolean
      accept?: number
      model?: string
    }
  | { op: 'open'; id: number; epoch: number; session: string }
  | { op: 'detach'; id: number; epoch: number }
  | { op: 'retry'; id: number; epoch: number }
  | (LiveMessage & {
      op: 'create'
      id: number
      epoch: number
      project: string
      agent: string
      model?: string
      mode?: string
    })

type LiveProject = Pick<Project, 'path' | 'name' | 'missing' | 'pinnedAt'> & {
  handle?: string
  git?: boolean
}
type LiveSummary = Pick<
  SessionSummary,
  | 'id'
  | 'agentId'
  | 'projectPath'
  | 'title'
  | 'status'
  | 'createdAt'
  | 'updatedAt'
  | 'permissionCount'
  | 'pinnedAt'
  | 'pinScope'
  | 'archivedAt'
> & { child: boolean; background: boolean; scratch?: true; handle?: string }

export type LiveResponse =
  | (Omit<ServiceRequest, 'data'> & { v: 1 } & ({ data: unknown } | { error: SafeErrorCode }))
  | { v: 1; op: 'accepted'; id: number }
  | { v: 1; op: 'catalog'; projects: LiveProject[]; sessions: LiveSummary[] }
  | { v: 1; op: 'agents'; agents: LiveAgent[]; discovering?: true; defaultAgent?: string }
  | { v: 1; op: 'project'; id: number; project: LiveProject }
  | { v: 1; op: 'agent'; id: number; token: number; agent: LiveAgent }
  | { v: 1; op: 'created'; id: number; session: LiveSummary }
  | { v: 1; op: 'summary'; session: LiveSummary }
  | {
      v: 1
      op: 'failure'
      action: LiveRequest['op'] | 'snapshot'
      id: number
      error: SafeErrorCode
      token?: number
      epoch?: number
      entry?: string
    }
  | (Extract<AdapterResponse, { op: 'thread' | 'side' | 'sideack' | 'context' | 'requests' }> & {
      epoch: number
    })
  | (Extract<AdapterResponse, { op: 'queued' }> & { entry?: string })
  | Extract<AdapterResponse, { op: 'error' | 'removed' }>

export function liveProject(
  project: Pick<Project, 'path' | 'name' | 'missing' | 'pinnedAt' | 'repositories'> & {
    handle?: string
    git?: boolean
  },
): LiveProject {
  const { path, name, missing, pinnedAt, handle } = project
  const git =
    project.git !== undefined
      ? project.git
      : project.repositories
        ? project.repositories.some((repo) => repo.git)
        : undefined
  return {
    path,
    name,
    missing,
    ...(pinnedAt !== undefined && { pinnedAt, handle }),
    ...(git !== undefined && { git }),
  }
}

export function liveSummary(session: SessionSummary): LiveSummary {
  const { id, agentId, projectPath, title, status, createdAt, updatedAt, permissionCount } = session
  const scratch = session.scratch === true
  return {
    id,
    agentId,
    projectPath: scratch ? '' : projectPath,
    title,
    status,
    createdAt,
    updatedAt,
    permissionCount,
    pinnedAt: session.pinnedAt,
    ...(session.pinScope === 'project' && { pinScope: session.pinScope }),
    archivedAt: session.archivedAt,
    child: session.parentId != null,
    background: hasActiveBackgroundWork(session) || session.workPending === true,
    ...(scratch && { scratch: true as const }),
  }
}

function optionalProjectPath(value: unknown): string {
  return value === '' ? '' : projectPath(value)
}

export function projectPath(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length > 32_768 ||
    !isAbsolutePath(value, platform) ||
    /[\p{Cc}\ud800-\udfff]/u.test(value)
  )
    throw new PreviewError('invalid_path')
  return value
}

function identifier(value: unknown): string {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) throw new PreviewError('invalid_request')
  return id
}

function numberKey(value: unknown): number {
  const key = parseU32(value)
  if (key === undefined) throw new PreviewError('invalid_token')
  return key
}

function liveMessage(id: number, data: Record<string, unknown>): LiveMessage {
  const attachments =
    data.attachments === undefined ? undefined : parseAttachments(data.attachments)
  if (attachments && data.text === '') return { text: '', attachments }
  const prompt = parseAdapterObject({ v: 1, id, op: 'prompt', text: data.text })
  if (!prompt.ok) throw new PreviewError(prompt.error)
  if (prompt.request.op !== 'prompt' || /[\ud800-\udfff]/u.test(prompt.request.text))
    throw new PreviewError('invalid_request')
  return { text: prompt.request.text, ...(attachments && { attachments }) }
}

export function parseLiveRequest(line: string): LiveRequest {
  let value: unknown
  try {
    value = JSON.parse(line)
  } catch {
    throw new PreviewError('invalid_json')
  }
  if (typeof value !== 'object' || !value || Array.isArray(value))
    throw new PreviewError('invalid_request')
  const data = value as Record<string, unknown>
  const { op, v } = data
  if (v !== 1) throw new PreviewError('unsupported_version')
  const id = parseSessionIndex(data.id)
  if (id === undefined) throw new PreviewError('invalid_session_id')
  function fields(...keys: string[]): void {
    const allowed = ['v', 'op', 'id', ...keys]
    if (Object.keys(data).some((key) => !allowed.includes(key)))
      throw new PreviewError('unexpected_field')
  }
  switch (op) {
    case 'service': {
      fields('service', 'token', 'data')
      const service = services.find((name) => name === data.service)
      if (!service) throw new PreviewError('unsupported_op')
      const token = numberKey(data.token)
      // Token zero is reserved for unsolicited host events.
      if (!token) throw new PreviewError('invalid_token')
      return { op, id, service, token, data: data.data }
    }
    case 'addproject':
      fields('path')
      return { op, id, path: projectPath(data.path) }
    case 'checkagent':
      fields('token', 'project', 'agent', 'preview', 'accept', 'model')
      if (
        (data.preview !== undefined && typeof data.preview !== 'boolean') ||
        (data.preview && data.accept !== undefined) ||
        (data.model !== undefined && data.accept === undefined)
      )
        throw new PreviewError('invalid_request')
      return {
        op,
        id,
        token: numberKey(data.token),
        project: optionalProjectPath(data.project),
        agent: identifier(data.agent),
        ...(data.preview === true && { preview: true }),
        ...(data.accept === undefined ? {} : { accept: numberKey(data.accept) }),
        ...(data.model === undefined ? {} : { model: identifier(data.model) }),
      }
    case 'open':
      fields('session', 'epoch')
      return { op, id, epoch: numberKey(data.epoch), session: identifier(data.session) }
    case 'retry':
    case 'detach':
      fields('epoch')
      return { op, id, epoch: numberKey(data.epoch) }
    case 'create': {
      fields('epoch', 'project', 'agent', 'model', 'mode', 'text', 'attachments')
      return {
        op,
        id,
        epoch: numberKey(data.epoch),
        project: optionalProjectPath(data.project),
        agent: identifier(data.agent),
        ...(data.model === undefined ? {} : { model: identifier(data.model) }),
        ...(data.mode === undefined ? {} : { mode: identifier(data.mode) }),
        ...liveMessage(id, data),
      }
    }
    case 'prompt':
      fields('text', 'attachments')
      return { v, op, id, ...liveMessage(id, data) }
    case 'queue': {
      fields('text', 'now', 'token', 'attachments')
      const token = numberKey(data.token)
      if (typeof data.now !== 'boolean') throw new PreviewError('invalid_now')
      return { v, op, id, token, now: data.now, ...liveMessage(id, data) }
    }
    default: {
      const parsed = parseAdapterObject(data, op === 'choose')
      if (!parsed.ok) throw new PreviewError(parsed.error)
      const req = parsed.request
      switch (req.op) {
        case 'sideask':
        case 'sidestop':
        case 'sideunqueue':
        case 'sideclear':
        case 'context':
        case 'requests':
        case 'choose':
          return req
        case 'page':
        case 'cancel':
        case 'resume':
          fields()
          return req
        case 'sendnow':
        case 'unqueue':
          fields('entry')
          return req
        default:
          throw new PreviewError('unsupported_op')
      }
    }
  }
}
