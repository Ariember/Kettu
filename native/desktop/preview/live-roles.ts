// Live roles service for GPUI --live mode. Translates validated Settings > Roles actions into
// real host `roles.listEditable`, `roles.save`, and `roles.delete` calls, checks user-role
// ownership and duplicate slugs before writing, preserves existing role dependencies on partial
// edits, requires explicit confirmation before deleting, and projects path-free payloads.
import { lstat, mkdir, realpath } from 'node:fs/promises'
import path from 'node:path'
import type {
  EditableKettuRole,
  RoleNeeds,
  RoleSuggests,
  SaveKettuRoleParams,
} from '@shared/agent-host'
import { PLUGIN_ITEM_NAME } from '@shared/plugins'
import type { ServiceContext } from './live-services'
import { revealLocalPath } from './live-file-actions'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const ROLE_FILE_BYTES = 32 * 1024
const ROLE_SLUG_MAX_CHARS = 64
const ROLE_TITLE_CHARS = 100
const ROLE_DESCRIPTION_CHARS = 500
const ROLE_SUGGESTION_CHARS = 200
const ROLE_NEEDS_LIMIT = 20
const ROLE_NEED_ITEM_CHARS = 200

const LIST_KEYS = new Set(['action'])
const SHOW_KEYS = new Set(['action', 'slug'])
const SAVE_KEYS = new Set([
  'action',
  'mode',
  'slug',
  'previousSlug',
  'title',
  'description',
  'suggests',
  'needs',
  'body',
])
const DELETE_KEYS = new Set(['action', 'slug', 'confirmed'])
const SUGGESTS_KEYS = new Set(['agent', 'model', 'effort'])
const NEEDS_KEYS = new Set(['skills', 'mcp'])

export interface WireRoleOrigin {
  kind: 'user' | 'plugin'
  pluginId?: string
  pluginName?: string
  pluginTitle?: string
}

export interface WireRole {
  ref: string
  slug: string
  title: string
  description: string
  suggests: RoleSuggests
  needs: RoleNeeds
  body: string
  origin: WireRoleOrigin
  editable: boolean
}

export interface WireRoleListResult {
  roles: WireRole[]
}

export type WireRoleSaveResult =
  | {
      role: WireRole
      roles: WireRole[]
      refreshed: true
    }
  | {
      role: WireRole
      refreshed: false
      refreshError: SafeErrorCode
    }

export type WireRoleDeleteResult =
  | {
      deletedSlug: string
      roles: WireRole[]
      refreshed: true
    }
  | {
      deletedSlug: string
      refreshed: false
      refreshError: SafeErrorCode
    }

type ParsedRequest =
  | { action: 'list' }
  | { action: 'show'; slug?: string }
  | {
      action: 'save'
      mode: 'create' | 'edit'
      slug: string
      previousSlug?: string
      title: string
      description?: string
      suggests?: RoleSuggests
      needs?: RoleNeeds
      body: string
    }
  | { action: 'delete'; slug: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasForbiddenControl(value: string, allowNewline = false): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code === 0x7f) return true
    if (code < 0x20) {
      if (allowNewline && (code === 0x09 || code === 0x0a || code === 0x0d)) continue
      return true
    }
  }
  return false
}

function normalizeSingleLine(value: string): string {
  return value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
}

function parseSlug(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (
    trimmed.length === 0 ||
    trimmed.length > ROLE_SLUG_MAX_CHARS ||
    !PLUGIN_ITEM_NAME.test(trimmed) ||
    trimmed.includes('..')
  ) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseRequiredTitle(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('missing_text')
  if (hasForbiddenControl(value)) throw new PreviewError('invalid_request')
  const clean = normalizeSingleLine(value)
  if (clean.length === 0) throw new PreviewError('empty_text')
  if (clean.length > ROLE_TITLE_CHARS) throw new PreviewError('text_too_long')
  return clean
}

function parseOptionalDescription(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  if (hasForbiddenControl(value)) throw new PreviewError('invalid_request')
  const clean = normalizeSingleLine(value)
  if (clean.length > ROLE_DESCRIPTION_CHARS) throw new PreviewError('text_too_long')
  return clean
}

function parseOptionalSuggests(value: unknown): RoleSuggests | undefined {
  if (value === undefined) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  assertAllowedKeys(value, SUGGESTS_KEYS)
  const out: RoleSuggests = {}
  for (const key of ['agent', 'model', 'effort'] as const) {
    const raw = value[key]
    if (raw === undefined || raw === null) continue
    if (typeof raw !== 'string') throw new PreviewError('invalid_request')
    if (hasForbiddenControl(raw)) throw new PreviewError('invalid_request')
    const clean = normalizeSingleLine(raw)
    if (clean.length > ROLE_SUGGESTION_CHARS) throw new PreviewError('text_too_long')
    if (clean.length > 0) out[key] = clean
  }
  return out
}

function parseNeedArray(value: unknown): string[] {
  if (value === undefined || value === null) return []
  if (!Array.isArray(value) || value.length > ROLE_NEEDS_LIMIT) {
    throw new PreviewError('invalid_request')
  }
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of value) {
    if (typeof item !== 'string' || hasForbiddenControl(item)) {
      throw new PreviewError('invalid_request')
    }
    const clean = normalizeSingleLine(item)
    if (clean.length === 0) throw new PreviewError('invalid_request')
    if (clean.length > ROLE_NEED_ITEM_CHARS) throw new PreviewError('text_too_long')
    if (!seen.has(clean)) {
      seen.add(clean)
      out.push(clean)
    }
  }
  return out
}

function parseOptionalNeeds(value: unknown): RoleNeeds | undefined {
  if (value === undefined) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  assertAllowedKeys(value, NEEDS_KEYS)
  return {
    skills: parseNeedArray(value.skills),
    mcp: parseNeedArray(value.mcp),
  }
}

function parseBody(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('missing_text')
  if (hasForbiddenControl(value, true)) throw new PreviewError('invalid_request')
  const normalized = value.replace(/\r\n?/g, '\n').trim()
  if (normalized.length === 0) throw new PreviewError('empty_text')
  if (Buffer.byteLength(normalized, 'utf8') > ROLE_FILE_BYTES) {
    throw new PreviewError('text_too_long')
  }
  return normalized
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'show':
      assertAllowedKeys(data, SHOW_KEYS)
      return { action: 'show', ...(data.slug !== undefined && { slug: parseSlug(data.slug) }) }
    case 'list':
      assertAllowedKeys(data, LIST_KEYS)
      return { action: 'list' }

    case 'save': {
      assertAllowedKeys(data, SAVE_KEYS)
      const mode = data.mode
      if (mode !== 'create' && mode !== 'edit') {
        throw new PreviewError('invalid_request')
      }
      const slug = parseSlug(data.slug)
      let previousSlug: string | undefined
      if (mode === 'edit') {
        previousSlug = parseSlug(data.previousSlug)
      } else if (data.previousSlug !== undefined) {
        throw new PreviewError('invalid_request')
      }
      const title = parseRequiredTitle(data.title)
      const description = parseOptionalDescription(data.description)
      const suggests = parseOptionalSuggests(data.suggests)
      const needs = parseOptionalNeeds(data.needs)
      const body = parseBody(data.body)
      return {
        action: 'save',
        mode,
        slug,
        ...(previousSlug !== undefined ? { previousSlug } : {}),
        title,
        ...(description !== undefined ? { description } : {}),
        ...(suggests !== undefined ? { suggests } : {}),
        ...(needs !== undefined ? { needs } : {}),
        body,
      }
    }

    case 'delete': {
      assertAllowedKeys(data, DELETE_KEYS)
      if (data.confirmed !== true) {
        throw new PreviewError('operation_restricted')
      }
      return {
        action: 'delete',
        slug: parseSlug(data.slug),
      }
    }

    default:
      throw new PreviewError('invalid_request')
  }
}

function projectSuggests(raw: unknown): RoleSuggests {
  if (!isRecord(raw)) return {}
  const out: RoleSuggests = {}
  for (const key of ['agent', 'model', 'effort'] as const) {
    const val = raw[key]
    if (typeof val === 'string') {
      const clean = normalizeSingleLine(val).slice(0, ROLE_SUGGESTION_CHARS)
      if (clean.length > 0) out[key] = clean
    }
  }
  return out
}

function projectNeedList(raw: unknown): string[] {
  if (!Array.isArray(raw)) return []
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (typeof item !== 'string') continue
    const clean = normalizeSingleLine(item).slice(0, ROLE_NEED_ITEM_CHARS)
    if (clean.length > 0 && !seen.has(clean)) {
      seen.add(clean)
      out.push(clean)
      if (out.length >= ROLE_NEEDS_LIMIT) break
    }
  }
  return out
}

function projectOrigin(raw: unknown): WireRoleOrigin {
  if (!isRecord(raw) || typeof raw.kind !== 'string') {
    throw new PreviewError('request_failed')
  }
  if (raw.kind === 'user') {
    return { kind: 'user' }
  }
  if (raw.kind === 'plugin') {
    if (
      typeof raw.id !== 'string' ||
      typeof raw.name !== 'string' ||
      typeof raw.title !== 'string'
    ) {
      throw new PreviewError('request_failed')
    }
    return {
      kind: 'plugin',
      pluginId: normalizeSingleLine(raw.id).slice(0, 128),
      pluginName: normalizeSingleLine(raw.name).slice(0, 128),
      pluginTitle: normalizeSingleLine(raw.title).slice(0, 128),
    }
  }
  throw new PreviewError('request_failed')
}

function projectRole(raw: unknown): WireRole {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  if (
    typeof raw.ref !== 'string' ||
    typeof raw.slug !== 'string' ||
    typeof raw.title !== 'string' ||
    typeof raw.body !== 'string'
  ) {
    throw new PreviewError('request_failed')
  }
  const slug = raw.slug.trim()
  if (
    slug.length === 0 ||
    slug.length > ROLE_SLUG_MAX_CHARS ||
    !PLUGIN_ITEM_NAME.test(slug) ||
    slug.includes('..')
  ) {
    throw new PreviewError('request_failed')
  }
  const ref = normalizeSingleLine(raw.ref)
  if (ref.length === 0 || ref.length > 200) {
    throw new PreviewError('request_failed')
  }
  const origin = projectOrigin(raw.origin)
  const title = normalizeSingleLine(raw.title).slice(0, ROLE_TITLE_CHARS) || slug
  const description =
    typeof raw.description === 'string'
      ? normalizeSingleLine(raw.description).slice(0, ROLE_DESCRIPTION_CHARS)
      : ''
  const needsRaw = isRecord(raw.needs) ? raw.needs : {}
  const body = raw.body.replace(/\r\n?/g, '\n')
  if (Buffer.byteLength(body, 'utf8') > ROLE_FILE_BYTES) {
    throw new PreviewError('request_failed')
  }
  // Intentionally omit `file` and `rolesDir` so host filesystem paths never cross to the UI.
  return {
    ref,
    slug,
    title,
    description,
    suggests: projectSuggests(raw.suggests),
    needs: {
      skills: projectNeedList(needsRaw.skills),
      mcp: projectNeedList(needsRaw.mcp),
    },
    body,
    origin,
    editable: origin.kind === 'user',
  }
}

function projectListEnvelope(raw: unknown): WireRole[] {
  if (!isRecord(raw) || !Array.isArray(raw.roles)) {
    throw new PreviewError('request_failed')
  }
  return raw.roles.map((item) => projectRole(item))
}

export class RolesService {
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly reveal = revealLocalPath,
  ) {}

  // Resolve inside the local profile, never from a renderer path or a plugin's file name.
  // The folder may not exist until the first role has been saved.
  private async show(slug: string | undefined): Promise<void> {
    const profile = this.ctx.profile
    if (!path.isAbsolute(profile)) throw new PreviewError('operation_restricted')
    const entry = await this.ctx.port.request('roles.listEditable', undefined)
    const directory = path.join(profile, 'marketplace', 'roles')
    if (typeof entry?.rolesDir !== 'string' || path.resolve(entry.rolesDir) !== directory) {
      throw new PreviewError('operation_restricted')
    }
    if (
      slug !== undefined &&
      !projectListEnvelope(entry).some((role) => role.origin.kind === 'user' && role.slug === slug)
    )
      throw new PreviewError('not_found')

    let parent = await realpath(profile)
    for (const part of ['marketplace', 'roles']) {
      const child = path.join(parent, part)
      if (!slug) await mkdir(child, { recursive: true })
      const stat = await lstat(child)
      if (!stat.isDirectory() || stat.isSymbolicLink())
        throw new PreviewError('operation_restricted')
      parent = child
    }
    const target = slug === undefined ? parent : path.join(parent, `${slug}.md`)
    if (slug && !(await lstat(target)).isFile()) throw new PreviewError('operation_restricted')
    if (!(await this.reveal(target, !slug))) throw new PreviewError('request_failed')
  }

  private async fetchList(): Promise<WireRole[]> {
    let raw: unknown
    try {
      raw = await this.ctx.port.request('roles.listEditable', undefined)
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    return projectListEnvelope(raw)
  }

  private async readBackList(): Promise<
    { refreshed: true; roles: WireRole[] } | { refreshed: false; refreshError: SafeErrorCode }
  > {
    try {
      const roles = await this.fetchList()
      return { refreshed: true, roles }
    } catch (error: unknown) {
      return { refreshed: false, refreshError: toSafeErrorCode(error, 'request_failed') }
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('request_failed')
    const req = parseRequest(data)

    switch (req.action) {
      case 'show': {
        try {
          await this.show(req.slug)
          return { shown: true }
        } catch (error) {
          throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
        }
      }
      case 'list': {
        const roles = await this.fetchList()
        return { roles } satisfies WireRoleListResult
      }

      case 'save': {
        const current = await this.fetchList()
        const userRoles = current.filter((r) => r.origin.kind === 'user')
        const pluginRoles = current.filter((r) => r.origin.kind === 'plugin')

        let inheritedNeeds: RoleNeeds | undefined
        let previousSlugForHost: string | undefined

        if (req.mode === 'create') {
          if (userRoles.some((r) => r.slug === req.slug)) {
            throw new PreviewError('conflict')
          }
        } else {
          const targetPrev = req.previousSlug!
          const existing = userRoles.find((r) => r.slug === targetPrev)
          if (!existing) {
            if (pluginRoles.some((r) => r.slug === targetPrev)) {
              throw new PreviewError('operation_restricted')
            }
            throw new PreviewError('not_found')
          }
          if (req.slug !== targetPrev && userRoles.some((r) => r.slug === req.slug)) {
            throw new PreviewError('conflict')
          }
          if (req.slug !== targetPrev) {
            previousSlugForHost = targetPrev
          }
          // Preserve existing dependencies when omitted from an edit payload.
          inheritedNeeds = {
            skills: [...existing.needs.skills],
            mcp: [...existing.needs.mcp],
          }
        }

        const effectiveNeeds = req.needs ?? inheritedNeeds
        const saveParams: SaveKettuRoleParams = {
          slug: req.slug,
          ...(previousSlugForHost !== undefined ? { previousSlug: previousSlugForHost } : {}),
          title: req.title,
          ...(req.description !== undefined && req.description.length > 0
            ? { description: req.description }
            : {}),
          ...(req.suggests !== undefined && Object.keys(req.suggests).length > 0
            ? { suggests: req.suggests }
            : {}),
          ...(effectiveNeeds !== undefined &&
          (effectiveNeeds.skills.length > 0 || effectiveNeeds.mcp.length > 0)
            ? { needs: effectiveNeeds }
            : {}),
          body: req.body,
        }

        let savedRaw: { role?: EditableKettuRole }
        try {
          savedRaw = (await this.ctx.port.request('roles.save', saveParams)) as {
            role?: EditableKettuRole
          }
        } catch (error: unknown) {
          throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
        }
        if (!isRecord(savedRaw) || !isRecord(savedRaw.role)) {
          throw new PreviewError('request_failed')
        }
        const role = projectRole(savedRaw.role)
        if (role.origin.kind !== 'user' || role.slug !== req.slug) {
          throw new PreviewError('request_failed')
        }

        const readBack = await this.readBackList()
        if (readBack.refreshed) {
          return { role, roles: readBack.roles, refreshed: true } satisfies WireRoleSaveResult
        }
        return {
          role,
          refreshed: false,
          refreshError: readBack.refreshError,
        } satisfies WireRoleSaveResult
      }

      case 'delete': {
        const current = await this.fetchList()
        const existing = current.find((r) => r.origin.kind === 'user' && r.slug === req.slug)
        if (!existing) {
          if (current.some((r) => r.origin.kind === 'plugin' && r.slug === req.slug)) {
            throw new PreviewError('operation_restricted')
          }
          throw new PreviewError('not_found')
        }

        try {
          await this.ctx.port.request('roles.delete', { slug: req.slug })
        } catch (error: unknown) {
          throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
        }
        const readBack = await this.readBackList()
        if (readBack.refreshed) {
          return {
            deletedSlug: req.slug,
            roles: readBack.roles,
            refreshed: true,
          } satisfies WireRoleDeleteResult
        }
        return {
          deletedSlug: req.slug,
          refreshed: false,
          refreshError: readBack.refreshError,
        } satisfies WireRoleDeleteResult
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
  }
}
