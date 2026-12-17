// Only these operations cross the local desktop pipe. No generic host RPC.
import { platform } from 'node:process'
import type { Project, SessionSummary } from '@shared/agent-host'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import type { LiveAgent } from './live-agents'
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

type SessionOp =
  'prompt' | 'cancel' | 'page' | 'choose' | 'queue' | 'unqueue' | 'sendnow' | 'resume'

const services = ['usage', 'settings', 'account', 'files', 'git', 'terminal'] as const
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
  | Extract<AdapterRequest, { op: SessionOp }>
  | { op: 'addproject'; id: number; path: string }
  | { op: 'checkagent'; id: number; token: number; project: string; agent: string }
  | { op: 'open'; id: number; epoch: number; session: string }
  | { op: 'detach'; id: number; epoch: number }
  | { op: 'retry'; id: number; epoch: number }
  | {
      op: 'create'
      id: number
      epoch: number
      project: string
      agent: string
      model?: string
      mode?: string
      text: string
    }

type LiveProject = Pick<Project, 'path' | 'name' | 'missing'>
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
>

export type LiveResponse =
  | (Omit<ServiceRequest, 'data'> & { v: 1 } & ({ data: unknown } | { error: SafeErrorCode }))
  | { v: 1; op: 'accepted'; id: number }
  | { v: 1; op: 'catalog'; projects: LiveProject[]; sessions: LiveSummary[]; agents: LiveAgent[] }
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
  | (Extract<AdapterResponse, { op: 'thread' }> & { epoch: number })
  | Extract<AdapterResponse, { op: 'error' | 'queued' | 'removed' }>

export function liveProject({ path, name, missing }: Project): LiveProject {
  return { path, name, missing }
}

export function liveSummary(session: SessionSummary): LiveSummary {
  const { id, agentId, projectPath, title, status, createdAt, updatedAt, permissionCount } = session
  return { id, agentId, projectPath, title, status, createdAt, updatedAt, permissionCount }
}

function projectPath(value: unknown): string {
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
      fields('token', 'project', 'agent')
      return {
        op,
        id,
        token: numberKey(data.token),
        project: projectPath(data.project),
        agent: identifier(data.agent),
      }
    case 'open':
      fields('session', 'epoch')
      return { op, id, epoch: numberKey(data.epoch), session: identifier(data.session) }
    case 'retry':
    case 'detach':
      fields('epoch')
      return { op, id, epoch: numberKey(data.epoch) }
    case 'create': {
      fields('epoch', 'project', 'agent', 'model', 'mode', 'text')
      const prompt = parseAdapterObject({ v, id, op: 'prompt', text: data.text })
      if (!prompt.ok) throw new PreviewError(prompt.error)
      if (prompt.request.op !== 'prompt' || /[\ud800-\udfff]/u.test(prompt.request.text))
        throw new PreviewError('invalid_request')
      return {
        op,
        id,
        epoch: numberKey(data.epoch),
        project: projectPath(data.project),
        agent: identifier(data.agent),
        ...(data.model === undefined ? {} : { model: identifier(data.model) }),
        ...(data.mode === undefined ? {} : { mode: identifier(data.mode) }),
        text: prompt.request.text,
      }
    }
    default: {
      const parsed = parseAdapterObject(data)
      if (!parsed.ok) throw new PreviewError(parsed.error)
      const req = parsed.request
      switch (req.op) {
        case 'prompt':
        case 'queue':
          fields(...(req.op === 'queue' ? ['text', 'now', 'token'] : ['text']))
          if (/[\ud800-\udfff]/u.test(req.text)) throw new PreviewError('invalid_request')
          return req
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
