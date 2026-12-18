import { createHmac, randomBytes } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import { clearTimeout, setTimeout } from 'node:timers'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { isSpeedOption } from '@shared/speed-option'
import { isConfigValue, type ConfigOption } from '@shared/thread'
import { selectChoices } from './live-agents'
import type { ServiceContext } from './live-services'
import { parseEntryId, parseU32, PreviewError, toSafeErrorCode } from './protocol'
import type { ActiveOptions } from './replica'

type Kind = 'model' | 'mode' | 'effort' | 'speed'
interface Group {
  kind: Kind
  optionId: string
  value?: string | boolean
  pending?: string
  disabled: boolean
  choices: { id: string | boolean; name: string; fullAccess?: boolean }[]
}

interface PickRequest {
  index: number
  revision: string
  confirmed: boolean
}

type Request =
  | { action: 'list'; epoch: number }
  | ({ action: 'set'; epoch: number; kind: Kind } & PickRequest)
  | { action: 'draft'; model?: string }
  | ({ action: 'setDraft'; model?: string } & PickRequest)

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
    if (action === 'draft') {
      fields('model')
      return { action, model }
    }
    fields('model', 'index', 'revision')
    return { action, model, ...pick() }
  }
  if (action !== 'list' && action !== 'set') throw new PreviewError('unsupported_op')
  const epoch = parseU32(raw.epoch)
  if (!epoch) throw new PreviewError('invalid_request')
  if (action === 'list') {
    fields('epoch')
    return { action, epoch }
  }
  fields('epoch', 'kind', 'index', 'revision', 'confirmed')
  if (kind !== 'mode' && kind !== 'model' && kind !== 'effort' && kind !== 'speed')
    throw new PreviewError('invalid_request')
  const request = pick()
  // Even an unfamiliar mode may grant more authority than the current one.
  if (request.confirmed !== (kind === 'mode')) throw new PreviewError('operation_restricted')
  return { action, epoch, kind, ...request }
}

function kindOf(option: ConfigOption): Kind | undefined {
  if (option.type === 'select') {
    if (option.category === 'model' || option.category === 'mode') return option.category
    if (option.category === 'thought_level') return 'effort'
  }
  if (
    isSpeedOption(option) &&
    ['service-tier', 'service_tier', 'fast-mode', 'fast_mode', 'fast'].includes(option.id)
  )
    return 'speed'
}

function groupsOf(session: ActiveOptions, zh: boolean): Group[] {
  const groups: Group[] = []
  const busy = session.status === 'running' || session.status === 'awaiting_permission'
  for (const option of session.config) {
    const kind = kindOf(option)
    if (!kind) continue
    if (
      groups.some((group) => group.kind === kind) ||
      session.config.some((other) => other !== option && other.id === option.id)
    )
      throw new PreviewError('operation_restricted')
    const choices =
      option.type === 'boolean'
        ? [
            { id: false, name: zh ? '标准' : 'Standard' },
            { id: true, name: zh ? '快速' : 'Fast' },
            ...('defaultValue' in option ? [{ id: 'default', name: zh ? '默认' : 'Default' }] : []),
          ]
        : selectChoices(session.agentId, option)
    groups.push({
      kind,
      optionId: option.id,
      value: option.value,
      pending: option.pending?.value,
      disabled: (busy && !!option.idleOnly) || option.pending?.wait === 'restarting',
      choices,
    })
  }
  return groups
}

// Expose only display names and positions. Raw option ids, values and agent metadata
// stay on the host side of the pipe, including for unrecognized ACP agents.
function menu(revision: string, groups: Group[]) {
  return {
    revision,
    groups: groups.map(({ kind, disabled, value, pending, choices }) => ({
      kind,
      disabled,
      choices: choices.map(({ id, name, fullAccess }) => ({
        name,
        selected: id === value,
        pending: id === pending,
        ...(fullAccess && { fullAccess }),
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

  private active(id: number, epoch: number): ActiveOptions {
    const sessionId = this.ctx.session(id)
    this.ctx.sessionDirectory.checkRow(id, 'options')
    const known = this.ctx.sessionDirectory.get(sessionId)
    const session = this.ctx.activeOptions(id, epoch)
    if (!session) throw new PreviewError('session_not_started')
    if (
      !known ||
      !this.ctx.listed(sessionId) ||
      session.id !== sessionId ||
      session.origin !== 'user' ||
      !isAgentId(session.agentId) ||
      harnessOf(session.agentId) === 'fake-agent' ||
      session.agentId !== known.agentId ||
      session.projectPath !== known.projectPath ||
      session.createdAt !== known.createdAt ||
      session.heldOutside
    )
      throw new PreviewError('operation_restricted')
    if (session.status === 'auth_required') throw new PreviewError('auth_required')
    if (
      session.switchingProvider ||
      !['ready', 'closed', 'running', 'awaiting_permission'].includes(session.status)
    )
      throw new PreviewError('session_busy')
    return session
  }

  private draft(id: number, req: Extract<Request, { action: 'draft' | 'setDraft' }>) {
    const draft = this.ctx.draftOptions(id)
    if (!draft) throw new PreviewError('agent_unavailable')
    const effort = draft.draftEffort(req.model)
    if (req.action === 'setDraft') {
      if (!effort || req.revision !== effort.revision) throw new PreviewError('conflict')
      const choice = effort.choices[req.index]
      if (!choice) throw new PreviewError('invalid_request')
      effort.picked = choice.id
    }
    if (!effort) return menu('', [])
    return menu(effort.revision, [
      {
        kind: 'effort',
        optionId: effort.optionId,
        value: effort.picked ?? effort.value,
        disabled: false,
        choices: effort.choices,
      },
    ])
  }

  receive(event: HostEvent): void {
    const waiting = this.waiting
    if (!waiting) return
    if (
      (event.type === 'session.patches' &&
        event.batch.sessionId === waiting.sessionId &&
        event.batch.patches.some((p) => p.op === 'session.update' && p.changes.config)) ||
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
      const current = this.active(id, epoch)
      if (current.id !== sessionId) throw new PreviewError('conflict')
      const option = current.config.find((o) => o.id === group.optionId)
      if (!option || kindOf(option) !== group.kind) throw new PreviewError('conflict')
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
