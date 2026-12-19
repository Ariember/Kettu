// Only the local settings bridge owns plugin update reviews. Neither the
// current package revision nor any raw MCP configuration is sent to GPUI.
import { randomBytes } from 'node:crypto'
import { redactLogText } from '@shared/log/process-log'
import { describePermission, PLUGIN_ID, type InstalledKettuPlugin } from '@shared/plugins'
import { pluginUpdateReview } from '../../../src/agent-host/plugins/update-review'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

const REVIEW_MS = 5 * 60_000
type Mode = 'update' | 'rollback'
interface Review {
  row: number
  handle: string
  expires: number
  pluginId: string
  expectedUpdate: string
  mode: Mode
  blocked: boolean
  target: string
}

function version(label: string | null, revision: string | null) {
  if (label && /^[0-9a-z][\w.+-]{0,47}$/iu.test(label) && redactLogText(label) === label)
    return label
  if (revision && /^[0-9a-f]{40,64}$/i.test(revision)) return revision.slice(0, 12)
  throw new PreviewError('operation_restricted')
}

function access(plugin: InstalledKettuPlugin, mode: Mode) {
  const held = mode === 'update' ? plugin.held : null
  const permissions: { permission: string; risk: 'normal' | 'caution' | 'high' }[] = []
  const servers: { name: string; host: string; change: 'added' | 'changed' }[] = []
  let blocked = !!held?.native
  for (const item of held?.permissions ?? []) {
    const info = typeof item === 'string' ? describePermission(item) : null
    if (!info || permissions.length >= 32 || item.length > 256 || redactLogText(item) !== item) {
      blocked = true
      continue
    }
    permissions.push({ permission: info.permission, risk: info.risk })
  }
  for (const server of held?.servers ?? []) {
    const url = URL.parse(server.runs)
    if (
      !server.digest ||
      !/^[a-f0-9]{64}$/.test(server.digest) ||
      (server.type !== 'streamable-http' && server.type !== 'sse') ||
      (server.change !== 'added' && server.change !== 'changed') ||
      !url ||
      url.protocol !== 'https:' ||
      !url.host ||
      url.username ||
      url.password ||
      url.host.length > 256 ||
      redactLogText(url.host) !== url.host ||
      servers.length >= 16 ||
      !/^[\w.-]{1,80}$/u.test(server.name) ||
      redactLogText(server.name) !== server.name
    ) {
      blocked = true
      continue
    }
    servers.push({ name: server.name, host: url.host, change: server.change })
  }
  return { script: !!held?.script, permissions, servers, blocked }
}

export class PluginUpdates {
  private staged?: Review
  private closed = false
  constructor(
    private readonly ctx: ServiceContext,
    private readonly now: () => number = () => performance.now(),
  ) {}

  close() {
    this.closed = true
    this.staged = undefined
  }

  private async installed(pluginId: string) {
    const { plugins } = await this.ctx.port.request('plugins.list', undefined)
    const plugin = plugins.find((p) => p.id === pluginId)
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!plugin) throw new PreviewError('not_found')
    if (
      plugin.development ||
      plugin.contents.native ||
      (plugin.source.kind !== 'kettu' && plugin.source.kind !== 'github')
    ) {
      throw new PreviewError('operation_restricted')
    }
    return plugin
  }

  async handle(row: number, data: Record<string, unknown>) {
    if (this.closed) throw new PreviewError('operation_restricted')
    const operation = data.operation
    const exact = (...fields: string[]) => {
      if (Object.keys(data).some((k) => !['action', 'operation', ...fields].includes(k)))
        throw new PreviewError('unexpected_field')
    }
    if (operation === 'prepare' || operation === 'check') {
      exact('pluginId', ...(operation === 'prepare' ? ['mode'] : []))
      const { pluginId } = data
      if (typeof pluginId !== 'string' || !PLUGIN_ID.test(pluginId))
        throw new PreviewError('invalid_request')
      const mode = data.mode
      if (operation === 'prepare' && mode !== 'rollback' && mode !== 'update')
        throw new PreviewError('invalid_request')
      this.staged = undefined
      const plugin = await this.installed(pluginId)
      if (operation === 'check') {
        if (plugin.source.kind === 'kettu' && !this.ctx.cloud())
          throw new PreviewError('operation_restricted')
        const { plugins } = await this.ctx.port.request('plugins.checkUpdates', { pluginId })
        const next = plugins.find((item) => item.id === pluginId)
        if (!next || next.updateError) throw new PreviewError('request_failed')
        return {
          checked: true,
          available: !!(next.held || next.availableUpdate),
          updated: next.revision !== plugin.revision,
        }
      }
      if (mode !== 'rollback' && mode !== 'update') throw new PreviewError('invalid_request')
      const target = mode === 'rollback' ? plugin.previous : (plugin.held ?? plugin.availableUpdate)
      if (!target?.revision) throw new PreviewError('conflict')
      const current = version(plugin.contents.version, plugin.revision)
      const next = version(target.version, target.revision)
      const details = access(plugin, mode)
      const handle = 'update_' + randomBytes(16).toString('hex')
      this.staged = {
        row,
        mode,
        handle,
        pluginId,
        expectedUpdate: pluginUpdateReview(plugin),
        blocked: details.blocked,
        target: target.revision,
        expires: this.now() + REVIEW_MS,
      }
      return { mode, handle, current, next, ...details }
    }
    if (operation !== 'apply' && operation !== 'decline' && operation !== 'cancel')
      throw new PreviewError('invalid_request')
    exact('handle', ...(operation === 'cancel' ? [] : ['confirmed']))
    const review = this.staged
    if (!review || review.row !== row || data.handle !== review.handle)
      throw new PreviewError('operation_restricted')
    this.staged = undefined
    if (operation === 'cancel') return { cancelled: true }
    if (
      data.confirmed !== true ||
      review.expires <= this.now() ||
      (operation === 'apply' ? review.blocked : review.mode === 'rollback')
    )
      throw new PreviewError('operation_restricted')
    const { pluginId, expectedUpdate } = review
    const current = await this.installed(pluginId)
    if (pluginUpdateReview(current) !== expectedUpdate || review.expires <= this.now())
      throw new PreviewError('conflict')
    const method =
      operation === 'decline'
        ? 'plugins.declineUpdate'
        : review.mode === 'rollback'
          ? 'plugins.rollBack'
          : 'plugins.applyUpdate'
    if (method === 'plugins.applyUpdate' && current.source.kind === 'kettu' && !this.ctx.cloud())
      throw new PreviewError('operation_restricted')
    const result = await this.ctx.port.request(method, { pluginId, expectedUpdate })
    if (
      result.id !== pluginId ||
      (operation === 'decline'
        ? !!(result.held || result.availableUpdate)
        : result.revision !== review.target)
    )
      throw new PreviewError('request_failed')
    return { completed: operation === 'decline' ? 'decline' : review.mode }
  }
}
