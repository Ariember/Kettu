// Keep a native directory pick on the host. A later add can refer to that
// selection only for its original harness, after a second identity check.
import { randomBytes } from 'node:crypto'
import { lstat, realpath, rename, stat } from 'node:fs/promises'
import { homedir } from 'node:os'
import { dirname, isAbsolute, join, relative, resolve, sep } from 'node:path'
import {
  addedAgentId,
  harnessOf,
  isAgentId,
  isHarnessId,
  MULTI_AGENT_HARNESSES,
  type AgentId,
  type HarnessId,
} from '@shared/agents'
import {
  agentAgyConfigDir,
  detachSharedAgyConfig,
  ensureSharedAgyConfig,
  isSharedAgyConfigLinked,
} from '@shared/antigravity-config-link'
import { isAgentColor, type SettingsFile } from '@shared/settings'
import { redactLogText } from '@shared/log/process-log'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import {
  AgentFolderDraft,
  removeManagedAgentFolder,
} from '../../../src/host-services/agent-folders'
import {
  agentName,
  withAddedAgent,
  withAgentColor,
  withAgentSharedConfig,
  withoutAgent,
} from '../../../src/host-services/settings-schema'
import { withAgentProxy } from './live-network-preferences'
import type { LiveSettings } from './live-settings'
import type { HostRequester } from './replica'
import { PreviewError } from './protocol'
import { TRASH_FAILED, TRASH_TOO_LARGE, trashLocalPaths } from './live-file-actions'

interface AgentFolderActions {
  prepareAgentRemove?: (id: AgentId, release: boolean) => Promise<void>
  trash?: (folder: string) => Promise<string | null>
  platform?: NodeJS.Platform
  trashRetryDelaysMs?: readonly number[]
}

interface RemovalTarget {
  agentId: AgentId
  path: string
  device: bigint
  inode: bigint
  created: bigint
}

function sameTarget(a: RemovalTarget | undefined, b: RemovalTarget | null): boolean {
  return (
    !!a &&
    !!b &&
    a.agentId === b.agentId &&
    a.path === b.path &&
    a.device === b.device &&
    a.inode === b.inode &&
    a.created === b.created
  )
}

class RecycleFailure extends Error {}

function containsFolder(parent: string, child: string): boolean {
  const rel = relative(parent, child)
  return !isAbsolute(rel) && rel !== '..' && !rel.startsWith('..' + sep)
}

interface Selected {
  key: string
  harness: HarnessId
  path: string
  device: bigint
  inode: bigint
}

async function selectedPath(raw: unknown) {
  if (
    typeof raw !== 'string' ||
    raw.length > 4096 ||
    !isAbsolutePath(raw, process.platform) ||
    raw.split(/[\\/]/).includes('..') ||
    /[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]/u.test(raw)
  ) {
    throw new PreviewError('invalid_request')
  }
  const path = await realpath(resolve(raw))
  const status = await stat(path, { bigint: true })
  if (!status.isDirectory()) throw new PreviewError('invalid_request')
  return { path, device: status.dev, inode: status.ino }
}

async function optionalStat(path: string) {
  try {
    return await lstat(path)
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null
    throw error
  }
}

// A nested link to another account must never turn an isolated login into a
// write to that account's credentials. The optional config link is separate.
async function checkIsolation(path: string, harness: HarnessId, homeDir: string) {
  const children =
    harness === 'antigravity'
      ? ['.gemini', '.gemini/antigravity-cli']
      : harness === 'zcode'
        ? ['.zcode', '.zcode/v2']
        : []
  for (const part of ['', ...children]) {
    const info = await optionalStat(join(path, part))
    if (info && (!info.isDirectory() || info.isSymbolicLink()))
      throw new PreviewError('operation_restricted')
  }
  if (
    harness === 'antigravity' &&
    (await optionalStat(agentAgyConfigDir(path)))?.isSymbolicLink() &&
    !(await isSharedAgyConfigLinked(path, { homeDir }))
  )
    throw new PreviewError('operation_restricted')
}

function validHarness(id: unknown): id is HarnessId {
  return isHarnessId(id) && id !== 'fake-agent' && MULTI_AGENT_HARNESSES.includes(id)
}

/**
 * Registers an existing isolated config directory as an independent Kettu agent
 * without writing or copying files into it (`readOnlyExisting: true`).
 *
 * Reusable helper for host `settingsCall { kind: 'addAgent', harnessId, name, configDir }`
 * in `LiveSettings` and `LiveDesktopCalls`.
 */
export async function registerExistingAgentFolder(
  settings: Pick<LiveSettings, 'snapshot' | 'changeAgentFolders'>,
  input: { harnessId: unknown; name: unknown; configDir: unknown },
  options?: { homeDir?: string; root?: string },
): Promise<AgentId> {
  const { harnessId, configDir } = input
  if (!validHarness(harnessId)) {
    throw new PreviewError('invalid_request')
  }
  let shown: string
  try {
    shown = agentName(input.name)
  } catch {
    throw new PreviewError('invalid_request')
  }
  const homeDir = options?.homeDir ?? homedir()
  const root = options?.root ?? join(homeDir, '.kettu', 'agents')
  const chosen = await selectedPath(configDir)
  await checkIsolation(chosen.path, harnessId, homeDir)
  let registeredId: AgentId | undefined
  await settings.changeAgentFolders(async (current, save) => {
    const draft = new AgentFolderDraft(root, homeDir)
    draft.remember(chosen.path)
    const agent = await draft.prepare(current, harnessId, shown, chosen.path, {
      readOnlyExisting: true,
    })
    registeredId = agent.id
    await save(withAddedAgent(current, agent))
  })
  if (!registeredId) throw new PreviewError('request_failed')
  return registeredId
}

export class LiveAgentFolders {
  private selected?: Selected
  private readonly root: string
  private failedTrash?: RemovalTarget

  constructor(
    private readonly port: HostRequester,
    private readonly settings: Pick<LiveSettings, 'snapshot' | 'changeAgentFolders'>,
    private readonly homeDir = homedir(),
    private readonly actions: AgentFolderActions = {},
  ) {
    this.root = join(homeDir, '.kettu', 'agents')
  }

  private async removalTarget(
    current: SettingsFile,
    agentId: AgentId,
  ): Promise<RemovalTarget | null> {
    const agent = current.addedAgents.find((a) => a.id === agentId)
    const path = join(this.root, agentId)
    if (
      !agent?.created ||
      !validHarness(harnessOf(agentId)) ||
      isHarnessId(agentId) ||
      !isAbsolutePath(agent.configDir, process.platform) ||
      agent.configDir.split(/[\\/]/).includes('..') ||
      relative(path, agent.configDir) !== ''
    ) {
      throw new PreviewError('operation_restricted')
    }
    for (const parent of [dirname(this.root), this.root]) {
      const info = await optionalStat(parent)
      if (!info) return null
      if (info.isSymbolicLink() || !info.isDirectory())
        throw new PreviewError('operation_restricted')
    }
    const info = await lstat(path, { bigint: true }).catch((error: NodeJS.ErrnoException) => {
      if (error.code === 'ENOENT') return null
      throw error
    })
    if (!info) return null
    if (info.isSymbolicLink() || !info.isDirectory()) throw new PreviewError('operation_restricted')
    const canonical = await realpath(path)
    const expected = join(await realpath(this.homeDir), '.kettu', 'agents', agentId)
    if (relative(expected, canonical) !== '') throw new PreviewError('operation_restricted')
    // A user may have picked a nested directory for a different account.
    const otherFolders = [
      ...current.addedAgents.filter((a) => a.id !== agentId).map((a) => a.configDir),
      ...Object.values(current.agents).map((a) => a?.configDir),
    ]
    for (const other of otherFolders) {
      if (!other) continue
      const resolved = await realpath(other).catch((error: NodeJS.ErrnoException) => {
        if (error.code === 'ENOENT') return resolve(other)
        throw error
      })
      if (containsFolder(path, other) || containsFolder(canonical, resolved))
        throw new PreviewError('operation_restricted')
    }
    await checkIsolation(path, harnessOf(agentId), this.homeDir)
    return { agentId, path, device: info.dev, inode: info.ino, created: info.birthtimeNs }
  }

  async remove(agentId: AgentId, data: Record<string, unknown>): Promise<void> {
    if (
      Object.keys(data).some(
        (key) => !['action', 'agentId', 'trashFolder', 'permanent'].includes(key),
      )
    )
      throw new PreviewError('unexpected_field')
    if (
      data.action !== 'agentRemove' ||
      data.agentId !== agentId ||
      !isAgentId(agentId) ||
      harnessOf(agentId) === 'fake-agent' ||
      (Object.hasOwn(data, 'trashFolder') && data.trashFolder !== true) ||
      (Object.hasOwn(data, 'permanent') && (data.permanent !== true || data.trashFolder !== true))
    )
      throw new PreviewError('invalid_request')
    const trashFolder = Object.hasOwn(data, 'trashFolder') && data.trashFolder === true
    const permanent = Object.hasOwn(data, 'permanent') && data.permanent === true
    if (permanent && !trashFolder) throw new PreviewError('invalid_request')
    await this.settings.changeAgentFolders(async (current, save) => {
      const failed = this.failedTrash
      this.failedTrash = undefined
      const next = withoutAgent(current, agentId)
      if (!trashFolder) return save(next)
      const target = await this.removalTarget(current, agentId)
      if (permanent && !sameTarget(failed, target)) throw new PreviewError('operation_restricted')
      if (!target) return save(next)
      const prepare = this.actions.prepareAgentRemove
      if (!prepare) throw new PreviewError('operation_restricted')
      const checkTarget = async () => {
        if (!sameTarget(target, await this.removalTarget(current, agentId)))
          throw new PreviewError('conflict')
      }
      let detached = false
      let removed = false
      try {
        await prepare(agentId, false)
        await checkTarget()
        if (harnessOf(agentId) === 'antigravity')
          detached = await detachSharedAgyConfig(target.path)
        await removeManagedAgentFolder(
          target.path,
          permanent,
          async (folder) => {
            const reason = this.actions.trash
              ? await this.actions.trash(folder)
              : await trashLocalPaths([folder])
            if (reason === TRASH_FAILED || reason === TRASH_TOO_LARGE)
              throw new RecycleFailure(reason)
            if (reason !== null) throw new PreviewError('request_failed')
          },
          {
            platform: this.actions.platform,
            trashRetryDelaysMs: this.actions.trashRetryDelaysMs,
            beforeAttempt: async () => {
              await checkTarget()
              if (
                harnessOf(agentId) === 'antigravity' &&
                (await optionalStat(agentAgyConfigDir(target.path)))?.isSymbolicLink()
              )
                throw new PreviewError('conflict')
            },
            retryable: (error) =>
              permanent || (error instanceof RecycleFailure && error.message === TRASH_FAILED),
          },
        )
        if (await optionalStat(target.path)) throw new PreviewError('conflict')
        removed = true
        await save(next)
      } catch (error) {
        try {
          if (!removed && (detached || error instanceof RecycleFailure)) {
            await checkTarget()
            if (detached) await ensureSharedAgyConfig(target.path, { homeDir: this.homeDir })
          }
        } finally {
          await prepare(agentId, true)
        }
        // Only an actual recycle failure can authorize a subsequent permanent-delete confirmation.
        if (!permanent && !removed && error instanceof RecycleFailure) {
          this.failedTrash = target
          throw new PreviewError('agent_trash_failed')
        }
        throw error
      }
    })
  }

  private async assertAllowed(harness: HarnessId) {
    const status = (await this.port.request('agents.list', undefined)).find((a) => a.id === harness)
    if (
      !status ||
      status.uninstalled ||
      status.harnessId !== harness ||
      (harness === 'antigravity' && status.isolation?.supported === false)
    ) {
      throw new PreviewError('agent_unavailable')
    }
  }

  private async probe(path: string, harness: HarnessId) {
    if (harness !== 'antigravity') return null
    const result = await this.port.request('agents.probeAgyFolder', { folder: path })
    const email =
      result.email &&
      result.email.length <= 254 &&
      !/[\p{Cc}\s]/u.test(result.email) &&
      redactLogText(result.email) === result.email
        ? result.email
        : null
    return { usable: result.usable === true, email }
  }

  async pick(data: Record<string, unknown>) {
    const harness = data.harnessId
    if (!validHarness(harness) || Object.keys(data).length !== 3)
      throw new PreviewError('invalid_request')
    this.selected = undefined
    await this.assertAllowed(harness)
    const chosen = await selectedPath(data.path)
    const draft = new AgentFolderDraft(this.root, this.homeDir)
    await draft.assertFree(this.settings.snapshot(), harness, chosen.path)
    await checkIsolation(chosen.path, harness, this.homeDir)
    const probe = await this.probe(chosen.path, harness)
    const key = randomBytes(24).toString('hex')
    this.selected = { ...chosen, harness, key }
    return { key, probe }
  }

  private async applyShared(
    current: SettingsFile,
    id: AgentId,
    shared: boolean,
    save: (next: SettingsFile) => Promise<void>,
  ) {
    const next = withAgentSharedConfig(current, id, shared)
    const agent = next.addedAgents.find((a) => a.id === id)!
    const path = agent.configDir
    await checkIsolation(path, 'antigravity', this.homeDir)
    const before = await isSharedAgyConfigLinked(path, { homeDir: this.homeDir })
    if (before === shared) return save(next)
    const draft = new AgentFolderDraft(this.root, this.homeDir)
    const { backupPath } = await draft.setSharedConfig(current, id, shared)
    try {
      await save(next)
    } catch (error) {
      // Restore the previous link or isolated directory if the host rejects
      // the patch or the profile write fails. Never delete the shared target.
      if (before) await ensureSharedAgyConfig(path, { homeDir: this.homeDir })
      else {
        await detachSharedAgyConfig(path)
        if (backupPath) await rename(backupPath, agentAgyConfigDir(path))
      }
      throw error
    }
  }

  async share(data: Record<string, unknown>) {
    const { agentId, shared } = data
    if (
      !isAgentId(agentId) ||
      harnessOf(agentId) !== 'antigravity' ||
      agentId === 'antigravity' ||
      typeof shared !== 'boolean' ||
      Object.keys(data).length !== 3
    )
      throw new PreviewError('invalid_request')
    await this.settings.changeAgentFolders((current, save) =>
      this.applyShared(current, agentId, shared, save),
    )
  }

  async add(data: Record<string, unknown>) {
    const { harnessId: harness, folderKey, color, sharedConfig } = data
    if (
      !validHarness(harness) ||
      data.mode !== 'new' ||
      Object.keys(data).some(
        (key) =>
          ![
            'action',
            'harnessId',
            'mode',
            'name',
            'folderKey',
            'sharedConfig',
            'color',
            'proxy',
          ].includes(key),
      ) ||
      (color !== undefined && !isAgentColor(color)) ||
      (sharedConfig !== undefined &&
        (typeof sharedConfig !== 'boolean' || harness !== 'antigravity'))
    ) {
      throw new PreviewError('invalid_request')
    }
    let name: string
    try {
      name = agentName(data.name)
    } catch {
      throw new PreviewError('invalid_request')
    }
    const chosen = folderKey === undefined ? undefined : this.selected
    if (
      folderKey !== undefined &&
      (!chosen || chosen.key !== folderKey || chosen.harness !== harness)
    ) {
      throw new PreviewError('operation_restricted')
    }
    await this.assertAllowed(harness)
    let id: AgentId | undefined
    let login = false
    await this.settings.changeAgentFolders(async (current, save) => {
      const draft = new AgentFolderDraft(this.root, this.homeDir)
      const candidate = addedAgentId(
        harness,
        name,
        current.addedAgents.map((a) => a.id),
      )
      const base =
        data.proxy === undefined ? current : withAgentProxy(current, candidate, data.proxy)
      let folder: string | null = null
      if (chosen) {
        const check = await selectedPath(chosen.path)
        if (
          this.selected !== chosen ||
          check.path !== chosen.path ||
          check.inode !== chosen.inode ||
          check.device !== chosen.device
        ) {
          throw new PreviewError('conflict')
        }
        folder = chosen.path
        draft.remember(folder)
      }
      const path = folder ?? join(this.root, candidate)
      await draft.assertFree(current, harness, path)
      await checkIsolation(path, harness, this.homeDir)
      login = harness === 'antigravity' && (!folder || !(await this.probe(folder, harness))?.usable)
      const agent = await draft.prepare(current, harness, name, folder)
      id = agent.id
      let next = withAddedAgent(base, agent)
      if (color) next = withAgentColor(next, agent.id, color)
      if (harness === 'antigravity')
        await this.applyShared(next, agent.id, sharedConfig === true, save)
      else await save(next)
    })
    if (!id) throw new PreviewError('request_failed')
    if (chosen && this.selected === chosen) this.selected = undefined
    return { agentId: id, login }
  }

  /** Registers an existing isolated folder for host `settingsCall { kind: 'addAgent' }`. */
  registerExisting(harnessId: unknown, name: unknown, configDir: unknown): Promise<AgentId> {
    return registerExistingAgentFolder(
      this.settings,
      { harnessId, name, configDir },
      { homeDir: this.homeDir, root: this.root },
    )
  }
}
