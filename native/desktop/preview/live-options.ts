import { createHmac, randomBytes } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import { clearTimeout, setTimeout } from 'node:timers'
import type { HostEvent } from '@shared/agent-host'
import type { ModelOrigin } from '@shared/provider-model-display'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { booleanConfigValue, isConfigValue, type ConfigOption } from '@shared/thread'
import { controlKind, selectChoices, type ControlKind, type ModeLook } from './live-agents'
import type { ServiceContext } from './live-services'
import { parseEntryId, parseU32, PreviewError, toSafeErrorCode } from './protocol'
import type { ActiveOptions } from './replica'

type Kind = 'model' | 'mode' | ControlKind
interface Group {
  kind: Kind
  optionId: string
  value?: string | boolean
  pending?: string
  toggle?: boolean
  disabled: boolean
  locked?: boolean
  choices: {
    id: string | boolean
    name: string
    origin?: ModelOrigin
    fullAccess?: boolean
    look?: ModeLook
  }[]
}

interface PickRequest {
  index: number
  revision: string
  confirmed: boolean
}

type Request =
  | { action: 'list'; epoch: number }
  | ({ action: 'set'; epoch: number; kind: Kind } & PickRequest)
  | { action: 'draft'; model?: string; preview?: number }
  | ({ action: 'setDraft'; model?: string; preview?: number; kind: ControlKind } & PickRequest)

function isControl(kind: unknown): kind is ControlKind {
  return (
    kind === 'collaboration' ||
    kind === 'speed' ||
    kind === 'effort' ||
    kind === 'ultracode' ||
    kind === 'context' ||
    kind === 'thinking' ||
    kind === 'preset'
  )
}

function parse(data: unknown): Request {
  if (!data || typeof data !== 'object' || Array.isArray(data))
    throw new PreviewError('invalid_request')
  const raw = data as Record<string, unknown>
  const { action, kind, revision, confirmed } = raw
  const fields = (...keys: string[]): void => {
    if (Object.keys(raw).some((key) => key !== 'action' && !keys.includes(key)))
      throw new PreviewError('unexpected_field')
  }
  const pick = (): PickRequest => {
    const index = parseU32(raw.index)
    if (index === undefined || typeof revision !== 'string' || !revision || revision.length > 64)
      throw new PreviewError('invalid_request')
    if (confirmed !== undefined && confirmed !== true) throw new PreviewError('invalid_request')
    return { index, revision, confirmed: confirmed === true }
  }
  if (action === 'draft' || action === 'setDraft') {
    const model = parseEntryId(raw.model)
    if (raw.model !== undefined && (!model || /[\ud800-\udfff]/u.test(model)))
      throw new PreviewError('invalid_request')
    const preview = parseU32(raw.preview)
    if (raw.preview !== undefined && !preview) throw new PreviewError('invalid_request')
    if (action === 'draft') {
      fields('model', 'preview')
      return { action, model, preview }
    }
    fields('model', 'preview', 'index', 'revision', 'kind')
    if (kind !== undefined && !isControl(kind)) throw new PreviewError('invalid_request')
    return { action, model, preview, kind: kind ?? 'effort', ...pick() }
  }
  if (action !== 'list' && action !== 'set') throw new PreviewError('unsupported_op')
  const epoch = parseU32(raw.epoch)
  if (!epoch) throw new PreviewError('invalid_request')
  if (action === 'list') {
    fields('epoch')
    return { action, epoch }
  }
  fields('epoch', 'kind', 'index', 'revision', 'confirmed')
  if (kind !== 'mode' && kind !== 'model' && !isControl(kind))
    throw new PreviewError('invalid_request')
  const request = pick()
  // Even an unfamiliar mode may grant more authority than the current one.
  if (request.confirmed !== (kind === 'mode')) throw new PreviewError('operation_restricted')
  return { action, epoch, kind, ...request }
}

function kindOf(agentId: AgentId, option: ConfigOption): Kind | undefined {
  if (option.type === 'select') {
    if (option.category === 'model' || option.category === 'mode') return option.category
  }
  return controlKind(agentId, option)
}

function groupOf(
  agent: AgentId,
  kind: Kind,
  option: ConfigOption,
  zh: boolean,
  disabled: boolean,
  value: ConfigOption['value'] | undefined,
): Group {
  const speed = kind === 'speed'
  const choices =
    option.type === 'boolean'
      ? [
          { id: false, name: speed ? (zh ? '标准' : 'Standard') : zh ? '关闭' : 'Off' },
          { id: true, name: speed ? (zh ? '快速' : 'Fast') : zh ? '开启' : 'On' },
          ...('defaultValue' in option ? [{ id: 'default', name: zh ? '默认' : 'Default' }] : []),
        ]
      : selectChoices(agent, option)
  return {
    kind,
    optionId: option.id,
    value,
    pending: option.pending?.value,
    disabled: disabled || option.locked === true,
    ...(option.locked && { locked: true }),
    choices,
    ...(option.type === 'boolean' && {
      toggle: typeof value === 'boolean' ? value : booleanConfigValue(option) === true,
    }),
  }
}

function groupsOf(session: ActiveOptions, zh: boolean): Group[] {
  const groups: Group[] = []
  const busy = session.status === 'running' || session.status === 'awaiting_permission'
  for (const option of session.config) {
    const kind = kindOf(session.agentId, option)
    if (!kind) continue
    if (
      groups.some((group) => group.kind === kind) ||
      session.config.some((other) => other !== option && other.id === option.id)
    )
      throw new PreviewError('operation_restricted')
    groups.push(
      groupOf(
        session.agentId,
        kind,
        option,
        zh,
        (busy && !!option.idleOnly) || option.pending?.wait === 'restarting',
        option.value,
      ),
    )
  }
  return groups
}

// Only Codex's two known collaboration labels are translated by the desktop.
// Keep arbitrary option ids, values and agent metadata on the host.
function menu(revision: string, groups: Group[]) {
  return {
    revision,
    groups: groups.map(({ kind, disabled, locked, value, pending, choices, toggle }) => ({
      ...(locked && { locked: true }),
      ...(toggle !== undefined && { toggle }),
      kind,
      disabled,
      choices: choices.map(({ id, name, fullAccess, look, origin }) => ({
        name: kind === 'collaboration' ? String(id) : name,
        selected: id === value,
        pending: id === pending,
        ...(fullAccess && { fullAccess }),
        ...(kind === 'mode' && look && { look }),
        ...(kind === 'model' && origin && { origin }),
      })),
    })),
  }
}

export class OptionsService {
  // A new snapshot or config patch replaces this array. Obsolete menus must
  // not stay valid when an agent later offers the same values again.
  private readonly menus = new WeakMap<ActiveOptions['config'], Uint8Array>()
  private waiting?: { sessionId: string; wake(): void }

  constructor(private readonly ctx: ServiceContext) {}

  private active(id: number, epoch: number, allowStarting = false): ActiveOptions {
    const sessionId = this.ctx.session(id)
    this.ctx.sessionDirectory.checkRow(id, 'options')
    const known = this.ctx.sessionDirectory.get(sessionId)
    const expectedProjectPath =
      this.ctx.sessionDirectory.hostProjectPath?.(sessionId) ?? known?.projectPath
    const session = this.ctx.activeOptions(id, epoch)
    if (!session) throw new PreviewError('session_not_started')
    if (
      !known ||
      !expectedProjectPath ||
      !this.ctx.listed(sessionId) ||
      session.id !== sessionId ||
      session.origin !== (known.origin ?? 'user') ||
      !isAgentId(session.agentId) ||
      harnessOf(session.agentId) === 'fake-agent' ||
      session.agentId !== known.agentId ||
      session.projectPath !== expectedProjectPath ||
      session.createdAt !== known.createdAt ||
      session.heldOutside
    )
      throw new PreviewError('operation_restricted')
    if (session.status === 'auth_required') throw new PreviewError('auth_required')
    const allowedStatuses = allowStarting
      ? ['ready', 'closed', 'starting', 'running', 'awaiting_permission']
      : ['ready', 'closed', 'running', 'awaiting_permission']
    if (session.switchingProvider || !allowedStatuses.includes(session.status))
      throw new PreviewError('session_busy')
    return session
  }

  private draft(id: number, req: Extract<Request, { action: 'draft' | 'setDraft' }>) {
    const draft = this.ctx.draftOptions(id, req.preview)
    if (!draft) throw new PreviewError('agent_unavailable')
    const read = () => {
      const { revision, controls, pick, agentId } = draft.draftSettings(req.model)
      const zh = this.ctx.locale() === 'zh-CN'
      const groups = controls.map(({ kind, option, value }) =>
        groupOf(agentId, kind, option, zh, false, value),
      )
      return { revision, groups, pick }
    }
    let settings = read()
    if (req.action === 'setDraft') {
      if (req.revision !== settings.revision) throw new PreviewError('conflict')
      const choice = settings.groups.find((g) => g.kind === req.kind)?.choices[req.index]
      if (!choice) throw new PreviewError('invalid_request')
      settings.pick(req.kind, choice.id)
      settings = read()
    }
    return menu(settings.groups.length ? settings.revision : '', settings.groups)
  }

  receive(event: HostEvent): void {
    const waiting = this.waiting
    if (!waiting) return
    if (
      (event.type === 'session.patches' &&
        event.batch.sessionId === waiting.sessionId &&
        event.batch.patches.some(
          (p) => p.op === 'session.update' && (p.changes.config || p.changes.status !== undefined),
        )) ||
      (event.type === 'session.removed' && event.sessionId === waiting.sessionId)
    )
      waiting.wake()
  }

  private async verify(
    id: number,
    epoch: number,
    sessionId: string,
    group: Group,
    value: string | boolean,
  ) {
    const read = () => {
      const current = this.active(id, epoch, true)
      if (current.id !== sessionId) throw new PreviewError('conflict')
      if (current.status === 'starting') return undefined
      const option = current.config.find((o) => o.id === group.optionId)
      if (!option || kindOf(current.agentId, option) !== group.kind)
        throw new PreviewError('conflict')
      if (option.pending?.value === value) return { queued: true }
      if (option.value === value && !option.pending) {
        const queued =
          group.kind === 'effort' && current.config.some((o) => o.category === 'model' && o.pending)
        return { queued }
      }
    }
    // The void RPC can resolve before the host's batched config patch. Unrelated
    // updates must neither end nor extend the wait, and we never repeat the write.
    const deadline = performance.now() + 2_000
    for (;;) {
      const result = read()
      if (result) return result
      const remaining = deadline - performance.now()
      if (remaining <= 0) throw new PreviewError('conflict')
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, remaining)
        this.waiting = {
          sessionId,
          wake() {
            clearTimeout(timer)
            resolve()
          },
        }
      })
      this.waiting = undefined
    }
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    const req = parse(data)
    try {
      if (req.action === 'draft' || req.action === 'setDraft') return this.draft(id, req)
      const session = this.active(id, req.epoch)
      const groups = groupsOf(session, this.ctx.locale() === 'zh-CN')
      if (req.action === 'list') this.menus.set(session.config, randomBytes(32))
      const key = this.menus.get(session.config)
      if (!key) throw new PreviewError('conflict')
      // Bind indices to this connection, row, subscription and exact choices. Rebuild
      // on every pick so reordered options or a model-dependent effort cannot drift.
      const revision = createHmac('sha256', key)
        .update(
          JSON.stringify([id, req.epoch, session.id, session.agentId, session.status, groups]),
        )
        .digest('base64url')
      if (req.action === 'list') return menu(revision, groups)
      if (revision !== req.revision) throw new PreviewError('conflict')
      const group = groups.find((g) => g.kind === req.kind)
      const choice = group?.choices[req.index]
      if (!group || !choice) throw new PreviewError('invalid_request')
      if (group.locked) throw new PreviewError('operation_restricted')
      if (group.disabled) throw new PreviewError('session_busy')
      const option = session.config.find((o) => o.id === group.optionId)
      const value = choice.id
      if (!option || !isConfigValue(option, value)) throw new PreviewError('invalid_request')
      if (value === (group.pending ?? group.value)) throw new PreviewError('conflict')
      this.menus.delete(session.config)
      await this.ctx.port.request('sessions.setConfigOption', {
        sessionId: session.id,
        optionId: group.optionId,
        value,
      })
      return await this.verify(id, req.epoch, session.id, group, value)
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }
}
