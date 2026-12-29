// Fixed projections for the main client's settings host selector. No command,
// path, host-admin method or replacement list can come from the renderer.
import { randomBytes } from 'node:crypto'
import { isDeepStrictEqual } from 'node:util'
import {
  COMPUTER_BLOCKED_APPS_SINCE,
  sameComputerAppId,
  type ComputerApp,
} from '@shared/computer-use'
import { hostIsSince } from '@shared/project-menu'
import { redactLogText } from '@shared/log/process-log'
import { platformOfSystem } from '@shared/remote/discovery'
import {
  assertRemoteSettingsPatchAllowed,
  readOnlyHostKeys,
  splitSettingsPatch,
  withHostSettings,
  type HostSettingsPart,
} from '@shared/remote/host-admin'
import { DEFAULT_SETTINGS } from '@shared/settings'
import type { SettingId } from '@shared/settings-catalog'
import { validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { addAppBlock, removeAppBlock } from './live-blocked-apps'
import { projectGitTools } from './live-developer-tools'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError, toSafeErrorCode } from './protocol'

const ALLOWED_APPS = 'computer-use.allowed-apps'
const BLOCKED_APPS = 'computer-use.blocked-apps'
const REVIEW_MS = 5 * 60 * 1000
type TextProjection = (value: unknown, limit: number) => string | null
export type HostOption = {
  key: SettingId
  item?: string
  label?: string
  display?: string
  value: boolean | string
  editable: boolean
}

type AppReview = {
  generation: number
  started: number
  apps: ComputerApp[]
  blocked: ComputerApp[]
  items: Map<string, { key: string; index: number }>
}
const reviews = new WeakMap<RemoteHub, Map<string, AppReview>>()

function connected(hub: RemoteHub, hostId: string, generation: number) {
  const port = hub.settingsPort(hostId)
  if (port.generation !== generation) throw new PreviewError('session_closed')
  return port
}

async function info(hub: RemoteHub, hostId: string, generation: number) {
  const port = hub.updatesPort(hostId)
  if (port.generation !== generation) throw new PreviewError('session_closed')
  const result = await port.info()
  connected(hub, hostId, generation)
  if (!result || typeof result !== 'object') throw new PreviewError('request_failed')
  return result
}

function displayable(value: string | null): value is string {
  if (
    !value ||
    /[\p{Cc}\p{Cf}\p{Cs}:@/\\=?#]|\b(?:bearer|basic)\s+|(?:github_pat_|gh[opsur]_|sk-[a-z0-9_-]{12,})/iu.test(
      value,
    ) ||
    redactLogText(value) !== value
  )
    return false
  return true
}

function display(value: string | null, text: TextProjection): string | undefined {
  return displayable(value) ? (text(value, 512) ?? undefined) : undefined
}

function program(shell: string, text: TextProjection) {
  if (
    shell.length > 4096 ||
    !/^(?:[a-z]:[\\/]|\/)/i.test(shell) ||
    /[\p{Cc}\p{Cf}\p{Cs}@=?#]|:\/\//u.test(shell)
  )
    return undefined
  const name = shell.split(/[\\/]/).at(-1)
  if (
    !name ||
    !/^[\p{L}\p{N}_+.-][\p{L}\p{N} _+().-]{0,126}$/u.test(name) ||
    /^\.{1,2}$/.test(name)
  )
    return undefined
  return display(name, text)
}

function status(key: SettingId, value: string, label?: string): HostOption {
  return { key, value, editable: false, ...(label ? { display: label } : {}) }
}

async function developerOptions(
  hub: RemoteHub,
  hostId: string,
  generation: number,
  part: HostSettingsPart,
  text: TextProjection,
): Promise<HostOption[]> {
  const rows: HostOption[] = []
  const host = await info(hub, hostId, generation)
  if (part.git) {
    try {
      // The existing tools service caches status and owns all CLI interaction.
      const tools = projectGitTools(await hub.port(hostId).request('git.tools', undefined))
      rows.push(
        status('git.git', tools.gitFound ? 'found' : 'missing', display(tools.gitVersion, text)),
        status('git.gh', tools.ghState, display(tools.ghAccount, text)),
      )
    } catch {
      rows.push(status('git.git', 'unavailable'), status('git.gh', 'unavailable'))
    }
    connected(hub, hostId, generation)
  }
  if (part.terminal) {
    const shell = part.terminal.shellPath
    if (shell) {
      const name = typeof shell === 'string' ? program(shell, text) : undefined
      rows.push(status('terminal.shell', name ? 'custom' : 'unavailable', name))
    } else {
      const platform = typeof host.system === 'string' ? platformOfSystem(host.system) : ''
      rows.push(
        status(
          'terminal.shell',
          platform === 'win32' ? 'windows' : platform ? 'login' : 'unavailable',
        ),
      )
    }
  }
  return rows
}

function checkedApps(part: HostSettingsPart, blocked = false): ComputerApp[] {
  const key = blocked ? 'blockedApps' : 'allowedApps'
  const apps = part?.computerUse?.[key]
  if (!Array.isArray(apps)) throw new PreviewError('request_failed')
  try {
    // Reject duplicate identities and malformed entries instead of dropping
    // entries during a later replacement of the host's list.
    validateSettingsPatch({ computerUse: { [key]: apps } })
  } catch {
    throw new PreviewError('request_failed')
  }
  return structuredClone(apps)
}

export async function readHostOptions(
  hub: RemoteHub,
  hostId: string,
  generation: number,
  section: string,
  part: HostSettingsPart,
  text: TextProjection,
): Promise<HostOption[]> {
  if (section !== 'permissions' && section !== 'devtools') return []
  try {
    connected(hub, hostId, generation)
    if (section === 'devtools') return await developerOptions(hub, hostId, generation, part, text)
    const hosts = reviews.get(hub) ?? new Map<string, AppReview>()
    reviews.set(hub, hosts)
    const review: AppReview = {
      generation,
      started: Date.now(),
      apps: [],
      blocked: [],
      items: new Map(),
    }
    hosts.set(hostId, review)
    const host = await info(hub, hostId, generation)
    if (hosts.get(hostId) !== review) throw new PreviewError('operation_restricted')
    if (host.computerUse !== true || !part.computerUse) return []
    const rows: HostOption[] = []
    const token = (key: string, index: number, editable: boolean) => {
      const item = randomBytes(16).toString('hex')
      if (editable) review.items.set(item, { key, index })
      return item
    }
    const project = (apps: ComputerApp[], key: SettingId, editable: boolean) => {
      apps.forEach((app, index) => {
        const id = display(app.id, text)
        if (!id) throw new PreviewError('request_failed')
        rows.push({
          key,
          value: true,
          editable,
          item: token(key, index, editable),
          label: display(app.name, text) ?? id,
          display: id,
        })
      })
    }
    review.apps = checkedApps(part)
    project(review.apps, ALLOWED_APPS, true)
    if (!rows.length) rows.push({ key: ALLOWED_APPS, value: false, editable: false })
    if (host.version) {
      const present = part.computerUse.blockedApps !== undefined
      const editable = present && hostIsSince(host.version, COMPUTER_BLOCKED_APPS_SINCE)
      if (present) review.blocked = checkedApps(part, true)
      rows.push({
        key: BLOCKED_APPS,
        item: token(BLOCKED_APPS, -1, editable),
        value: false,
        editable,
      })
      project(review.blocked, BLOCKED_APPS, editable)
    }
    return rows
  } catch (error) {
    throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
  }
}

export function revokeHostApp(
  hub: RemoteHub,
  hostId: string,
  generation: number,
  rawEdit: unknown,
): Promise<HostSettingsPart> {
  return editApp(hub, hostId, generation, rawEdit, ALLOWED_APPS)
}

export function editHostBlockedApp(
  hub: RemoteHub,
  hostId: string,
  generation: number,
  rawEdit: unknown,
): Promise<HostSettingsPart> {
  return editApp(hub, hostId, generation, rawEdit, BLOCKED_APPS)
}

async function editApp(
  hub: RemoteHub,
  hostId: string,
  generation: number,
  raw: unknown,
  key: typeof BLOCKED_APPS | typeof ALLOWED_APPS,
): Promise<HostSettingsPart> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw))
    throw new PreviewError('invalid_request')
  const edit = raw as Record<string, unknown>
  const blocked = key === BLOCKED_APPS
  const add = blocked && edit.value === true
  const keys = ['generation', 'key', 'item', 'before', 'value']
  if (add) keys.push('id', 'name')
  if (Object.keys(edit).length !== keys.length || !keys.every((k) => Object.hasOwn(edit, k)))
    throw new PreviewError('unexpected_field')
  if (
    edit.generation !== generation ||
    edit.key !== key ||
    edit.before !== !add ||
    edit.value !== add ||
    typeof edit.item !== 'string' ||
    !/^[a-f0-9]{32}$/.test(edit.item)
  )
    throw new PreviewError('operation_restricted')
  const hosts = reviews.get(hub)
  const review = hosts?.get(hostId)
  const target = review?.items.get(edit.item)
  if (
    !hosts ||
    !review ||
    review.generation !== generation ||
    target?.key !== key ||
    (add ? target.index !== -1 : target.index < 0)
  )
    throw new PreviewError('operation_restricted')
  if (add && (typeof edit.id !== 'string' || !displayable(edit.id.trim())))
    throw new PreviewError('invalid_request')
  const { index } = target
  // Consume the whole displayed snapshot before the first await. A second
  // removal needs the list returned by the first, including after an error.
  review.items.clear()
  const check = () => {
    const age = Date.now() - review.started
    if (hosts.get(hostId) !== review || age < 0 || age >= REVIEW_MS)
      throw new PreviewError('operation_restricted')
    return connected(hub, hostId, generation)
  }
  try {
    check()
    const remote = await info(hub, hostId, generation)
    if (
      remote.computerUse !== true ||
      (blocked && !hostIsSince(remote.version, COMPUTER_BLOCKED_APPS_SINCE))
    )
      throw new PreviewError('operation_restricted')
    const part = await check().get()
    check()
    const apps = checkedApps(part)
    if (!isDeepStrictEqual(apps, review.apps)) throw new PreviewError('operation_restricted')
    if (blocked && !isDeepStrictEqual(checkedApps(part, true), review.blocked))
      throw new PreviewError('operation_restricted')
    const next = blocked
      ? add
        ? addAppBlock(review.blocked, edit.id, edit.name)
        : removeAppBlock(review.blocked, review.blocked[index]?.id)
      : apps.filter((_, i) => i !== index)
    const patch = validateSettingsPatch({
      computerUse: { [blocked ? 'blockedApps' : 'allowedApps']: next },
    })
    const { host, client } = splitSettingsPatch(patch)
    if (!host || client || readOnlyHostKeys({ ...patch }).length)
      throw new PreviewError('operation_restricted')
    assertRemoteSettingsPatchAllowed(withHostSettings(DEFAULT_SETTINGS, part), { ...host })
    // Older hosts ignore the comparison field. Never retry unconditionally.
    const result = await check().update(host, blocked ? undefined : apps)
    connected(hub, hostId, generation)
    if (
      !isDeepStrictEqual(checkedApps(result, blocked), next) ||
      (add &&
        checkedApps(result).some((app) => sameComputerAppId(app.id, next[next.length - 1]!.id)))
    )
      throw new PreviewError('request_failed')
    return result
  } catch (error) {
    throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
  } finally {
    if (hosts.get(hostId) === review) hosts.delete(hostId)
  }
}
