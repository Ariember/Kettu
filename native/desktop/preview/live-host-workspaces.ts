// Client-local saved multi-host workspace management for GPUI Settings > Computers.
// Delegated from LiveSettings as a 'settings' service subdomain; never forwards
// hostWorkspaces to remote hosts or exposes unrelated settings fields.
import {
  addHostWorkspace,
  isHostWorkspaceHostId,
  isHostWorkspaceId,
  MAX_HOST_WORKSPACE_HOSTS,
  MAX_HOST_WORKSPACES,
  normalizeHostWorkspaceHostIds,
  normalizeHostWorkspaceName,
  removeHostWorkspace,
  renameHostWorkspace,
  sanitizeHostWorkspaces,
  toggleHostWorkspaceMember,
  type HostWorkspace,
} from '@shared/host-workspaces'
import type { SettingsFile } from '@shared/settings'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { PreviewError, type SafeErrorCode } from './protocol'

export const WORKSPACE_ACTIONS = [
  'hostWorkspaces',
  'hostWorkspaceCreate',
  'hostWorkspaceRename',
  'hostWorkspaceToggleMember',
  'hostWorkspaceSetMembers',
  'hostWorkspaceReorder',
  'hostWorkspaceDelete',
] as const

export type WorkspaceAction = (typeof WORKSPACE_ACTIONS)[number]

const WORKSPACE_ACTION_SET: ReadonlySet<string> = new Set(WORKSPACE_ACTIONS)

export function isWorkspaceAction(action: unknown): action is WorkspaceAction {
  return typeof action === 'string' && WORKSPACE_ACTION_SET.has(action)
}

export interface WorkspacesSettingsPort {
  readTrustedSnapshot(): Promise<SettingsFile>
  mutate(transform: (current: SettingsFile) => SettingsFile | Promise<SettingsFile>): Promise<void>
}

export interface WireWorkspacesSnapshot {
  revision: number
  workspaces: HostWorkspace[]
  addedId?: string
  removedId?: string
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function only(data: Record<string, unknown>, allowed: readonly string[]): void {
  for (const key of Object.keys(data)) {
    if (key !== 'action' && !allowed.includes(key)) {
      throw new PreviewError('unexpected_field')
    }
  }
}

function requireWorkspaceId(value: unknown): string {
  if (!isHostWorkspaceId(value)) throw new PreviewError('invalid_request')
  return value
}

function requireWorkspaceName(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const normalized = normalizeHostWorkspaceName(value)
  if (!normalized) throw new PreviewError('invalid_request')
  return normalized
}

function requireHostId(value: unknown): string {
  if (!isHostWorkspaceHostId(value)) throw new PreviewError('invalid_request')
  return value
}

function requireNonEmptyHostIds(value: unknown): string[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > MAX_HOST_WORKSPACE_HOSTS) {
    throw new PreviewError('invalid_request')
  }
  const raw: string[] = []
  for (const item of value) {
    raw.push(requireHostId(item))
  }
  const normalized = normalizeHostWorkspaceHostIds(raw)
  if (normalized.length === 0 || normalized.length > MAX_HOST_WORKSPACE_HOSTS) {
    throw new PreviewError('invalid_request')
  }
  return normalized
}

function parseOptionalRevision(value: unknown): number | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function projectWorkspaces(settings: SettingsFile): HostWorkspace[] {
  return sanitizeHostWorkspaces(settings.hostWorkspaces).map((ws) => ({
    id: ws.id,
    name: ws.name,
    hostIds: [...ws.hostIds],
  }))
}

function applyWorkspacesPatch(current: SettingsFile, workspaces: HostWorkspace[]): SettingsFile {
  return mergeSettings(current, validateSettingsPatch({ hostWorkspaces: workspaces }))
}

const PASSTHROUGH_ERROR_CODES: ReadonlySet<SafeErrorCode> = new Set([
  'operation_restricted',
  'conflict',
  'not_found',
  'invalid_request',
  'unexpected_field',
  'request_failed',
])

function toPreviewError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  if (error instanceof Error && error.name === 'PreviewError') {
    const code = (error as { code?: unknown }).code
    if (typeof code === 'string' && PASSTHROUGH_ERROR_CODES.has(code as SafeErrorCode)) {
      return new PreviewError(code as SafeErrorCode)
    }
  }
  return new PreviewError('request_failed')
}

export class WorkspacesService {
  private revision = 1
  private lastDigest: string | null = null

  constructor(private readonly settings: WorkspacesSettingsPort) {}

  private snapshotFrom(
    settings: SettingsFile,
    extra?: { addedId?: string; removedId?: string },
  ): WireWorkspacesSnapshot {
    const workspaces = projectWorkspaces(settings)
    const digest = JSON.stringify(workspaces)
    if (this.lastDigest !== null && this.lastDigest !== digest) {
      this.revision += 1
    }
    this.lastDigest = digest
    return {
      revision: this.revision,
      workspaces,
      ...(extra?.addedId ? { addedId: extra.addedId } : {}),
      ...(extra?.removedId ? { removedId: extra.removedId } : {}),
    }
  }

  private async readSnapshot(extra?: {
    addedId?: string
    removedId?: string
  }): Promise<WireWorkspacesSnapshot> {
    try {
      const current = await this.settings.readTrustedSnapshot()
      return this.snapshotFrom(current, extra)
    } catch (error) {
      throw toPreviewError(error)
    }
  }

  private async mutateWorkspaces(
    transform: (current: HostWorkspace[]) => HostWorkspace[] | null,
  ): Promise<void> {
    try {
      await this.settings.mutate((settings) => {
        const latest = projectWorkspaces(settings)
        const next = transform(latest)
        if (!next) return settings
        return applyWorkspacesPatch(settings, next)
      })
    } catch (error) {
      throw toPreviewError(error)
    }
  }

  async handle(data: unknown): Promise<WireWorkspacesSnapshot> {
    if (!isPlainRecord(data) || !isWorkspaceAction(data.action)) {
      throw new PreviewError('invalid_request')
    }
    switch (data.action) {
      case 'hostWorkspaces': {
        only(data, [])
        return this.readSnapshot()
      }
      case 'hostWorkspaceCreate': {
        only(data, ['name', 'hostIds'])
        const name = requireWorkspaceName(data.name)
        const hostIds = requireNonEmptyHostIds(data.hostIds)
        let addedId: string | undefined
        await this.mutateWorkspaces((latest) => {
          if (latest.length >= MAX_HOST_WORKSPACES) {
            throw new PreviewError('operation_restricted')
          }
          const created = addHostWorkspace(latest, { name, hostIds })
          if (!created) throw new PreviewError('invalid_request')
          addedId = created.added.id
          return created.workspaces
        })
        return this.readSnapshot({ addedId })
      }
      case 'hostWorkspaceRename': {
        only(data, ['id', 'name'])
        const id = requireWorkspaceId(data.id)
        const name = requireWorkspaceName(data.name)
        await this.mutateWorkspaces((latest) => {
          if (!latest.some((ws) => ws.id === id)) {
            throw new PreviewError('not_found')
          }
          const next = renameHostWorkspace(latest, id, name)
          if (!next) throw new PreviewError('invalid_request')
          return next.some((item, index) => item !== latest[index]) ? next : null
        })
        return this.readSnapshot()
      }
      case 'hostWorkspaceToggleMember': {
        only(data, ['id', 'hostId', 'included'])
        const id = requireWorkspaceId(data.id)
        const hostId = requireHostId(data.hostId)
        if (typeof data.included !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const included = data.included
        await this.mutateWorkspaces((latest) => {
          const existing = latest.find((ws) => ws.id === id)
          if (!existing) throw new PreviewError('not_found')
          if (
            included &&
            !existing.hostIds.includes(hostId) &&
            existing.hostIds.length >= MAX_HOST_WORKSPACE_HOSTS
          ) {
            throw new PreviewError('operation_restricted')
          }
          const next = toggleHostWorkspaceMember(latest, id, hostId, included)
          const updated = next.find((ws) => ws.id === id)
          if (!updated || (!included && updated.hostIds.length === 0)) {
            throw new PreviewError('operation_restricted')
          }
          return next.some((item, index) => item !== latest[index]) ? next : null
        })
        return this.readSnapshot()
      }
      case 'hostWorkspaceSetMembers': {
        only(data, ['id', 'hostIds'])
        const id = requireWorkspaceId(data.id)
        const hostIds = requireNonEmptyHostIds(data.hostIds)
        await this.mutateWorkspaces((latest) => {
          const existing = latest.find((ws) => ws.id === id)
          if (!existing) throw new PreviewError('not_found')
          if (
            existing.hostIds.length === hostIds.length &&
            existing.hostIds.every((entry, idx) => entry === hostIds[idx])
          ) {
            return null
          }
          return latest.map((ws) => (ws.id === id ? { ...ws, hostIds } : ws))
        })
        return this.readSnapshot()
      }
      case 'hostWorkspaceReorder': {
        only(data, ['ids'])
        if (!Array.isArray(data.ids) || data.ids.length > MAX_HOST_WORKSPACES) {
          throw new PreviewError('invalid_request')
        }
        const ids: string[] = []
        const seen = new Set<string>()
        for (const item of data.ids) {
          const id = requireWorkspaceId(item)
          if (seen.has(id)) throw new PreviewError('invalid_request')
          seen.add(id)
          ids.push(id)
        }
        await this.mutateWorkspaces((latest) => {
          if (ids.length !== latest.length) throw new PreviewError('conflict')
          const byId = new Map(latest.map((ws) => [ws.id, ws]))
          const next: HostWorkspace[] = []
          for (const id of ids) {
            const found = byId.get(id)
            if (!found) throw new PreviewError('conflict')
            next.push(found)
          }
          return next.every((item, index) => item.id === latest[index]?.id) ? null : next
        })
        return this.readSnapshot()
      }
      case 'hostWorkspaceDelete': {
        only(data, ['id', 'confirmed', 'expectedRevision'])
        const id = requireWorkspaceId(data.id)
        const expectedRevision = parseOptionalRevision(data.expectedRevision)
        if (data.confirmed !== true) {
          throw new PreviewError('operation_restricted')
        }
        await this.mutateWorkspaces((latest) => {
          if (expectedRevision !== undefined && expectedRevision !== this.revision) {
            throw new PreviewError('conflict')
          }
          if (!latest.some((ws) => ws.id === id)) {
            throw new PreviewError('not_found')
          }
          return removeHostWorkspace(latest, id)
        })
        return this.readSnapshot({ removedId: id })
      }
    }
  }
}
