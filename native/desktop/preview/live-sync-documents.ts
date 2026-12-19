// Only the profile's own top-level commands, roles and user workflows can be
// synchronized. A failed read is not a local deletion.
import { randomUUID } from 'node:crypto'
import { constants } from 'node:fs'
import { link, lstat, mkdir, open, readdir, unlink } from 'node:fs/promises'
import { join } from 'node:path'
import { USER_COMMANDS_DIR } from '../../../src/agent-host/commands/service'
import { USER_ROLES_DIR } from '../../../src/agent-host/roles/service'
import type { SyncConflictCopy } from '@shared/config-sync'
import type { SyncApplyBatch } from '../../../src/host-services/sync/manager'
import {
  MAX_COMMAND_ROLE_BYTES,
  MAX_WORKFLOW_SYNC_BYTES,
  type LocalCommandRoleInput,
  type LocalWorkflowInput,
} from '../../../src/host-services/sync/provider'
import { PreviewError } from './protocol'

function invalid(): never {
  throw new PreviewError('operation_restricted')
}
function safeStem(stem: string): boolean {
  return (
    /^[a-zA-Z0-9_-][a-zA-Z0-9._-]{0,119}$/.test(stem) &&
    !/^(?:con|aux|prn|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(stem)
  )
}
async function entry(path: string, folder: boolean) {
  const stat = await lstat(path).catch((e: unknown) => {
    if (e && typeof e === 'object' && 'code' in e && e.code === 'ENOENT') return
    throw e
  })
  if (stat && (folder ? !stat.isDirectory() : !stat.isFile() || stat.nlink !== 1)) invalid()
  return stat
}
async function content(path: string, limit: number): Promise<string> {
  const expected = await entry(path, false)
  if (!expected || expected.size > limit) invalid()
  const file = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0))
  try {
    const actual = await file.stat()
    if (
      !actual.isFile() ||
      actual.nlink !== 1 ||
      actual.dev !== expected.dev ||
      actual.ino !== expected.ino ||
      actual.size !== expected.size
    )
      invalid()
    const bytes = Buffer.alloc(actual.size + 1)
    let count = 0
    while (count < bytes.length) {
      const { bytesRead } = await file.read(bytes, count, bytes.length - count, count)
      if (!bytesRead) break
      count += bytesRead
    }
    if (count !== actual.size) invalid()
    const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(
      bytes.subarray(0, count),
    )
    if (text.includes('\0')) invalid()
    return text
  } finally {
    await file.close()
  }
}

export async function readCommands(profile: string): Promise<LocalCommandRoleInput[]> {
  const out: LocalCommandRoleInput[] = []
  if (!(await entry(join(profile, 'marketplace'), true))) return out
  for (const kind of ['command', 'role'] as const) {
    const dir = join(profile, kind === 'command' ? USER_COMMANDS_DIR : USER_ROLES_DIR)
    if (!(await entry(dir, true))) continue
    for (const file of await readdir(dir)) {
      if (!file.endsWith('.md')) continue
      const id = file.slice(0, -3)
      if (!safeStem(id)) continue
      out.push({
        kind,
        id,
        name: id,
        content: await content(join(dir, file), MAX_COMMAND_ROLE_BYTES),
      })
    }
  }
  return out
}

async function readPluginIds(profile: string, pluginIds: readonly string[]) {
  const ids = new Set(pluginIds.map((id) => id.toLowerCase()))
  const state = join(profile, 'state', 'workflows.json')
  if ((await entry(join(profile, 'state'), true)) && (await entry(state, false))) {
    const input: unknown = JSON.parse(
      (await content(state, 16 * 1024 * 1024)).replace(/^\uFEFF/, ''),
    )
    if (!input || typeof input !== 'object' || Array.isArray(input)) invalid()
    if ('entries' in input && input.entries && typeof input.entries === 'object') {
      for (const [id, value] of Object.entries(input.entries) as [string, unknown][]) {
        if (!value || typeof value !== 'object') continue
        if (
          ('source' in value && value.source === 'plugin') ||
          ('origin' in value &&
            value.origin &&
            typeof value.origin === 'object' &&
            'kind' in value.origin &&
            value.origin.kind === 'plugin')
        )
          ids.add(id.toLowerCase())
      }
    }
  }
  return ids
}

export async function readWorkflows(
  profile: string,
  pluginIds: readonly string[],
): Promise<LocalWorkflowInput[]> {
  const protectedIds = await readPluginIds(profile, pluginIds)
  const dir = join(profile, 'workflows')
  if (!(await entry(dir, true))) return []
  const rank = (name: string) => (name.endsWith('.yaml') ? 0 : name.endsWith('.yml') ? 1 : 2)
  const entries = (await readdir(dir)).sort((a, b) => rank(a) - rank(b) || a.localeCompare(b))
  const out: LocalWorkflowInput[] = []
  for (const file of entries) {
    if (!/\.(?:ya?ml|md)$/.test(file)) continue
    const id = file.replace(/\.(?:ya?ml|md)$/, '')
    const normalized = id.toLowerCase()
    if (!safeStem(id) || protectedIds.has(normalized)) continue
    protectedIds.add(normalized)
    out.push({
      id,
      name: id,
      content: await content(join(dir, file), MAX_WORKFLOW_SYNC_BYTES),
      source: { kind: 'custom' },
    })
  }
  return out
}

// “Keep both” publishes a new sibling without replacing an existing file. The
// original retains its local content and approvals. A new workflow must pass
// the ordinary workflow approval checks before it can be used.
export async function keepBothDocuments(
  profile: string,
  conflict: SyncConflictCopy,
  pluginIds: readonly string[],
  check: () => void,
): Promise<void> {
  const { domain, itemId, remoteValue: value } = conflict
  if (domain !== 'workflows' && domain !== 'commands-roles') invalid()
  await checkDocuments(
    profile,
    { settings: {}, upserts: [{ domain, itemId, value }], deletes: [] },
    pluginIds,
  )
  if (
    !value ||
    typeof value !== 'object' ||
    !('content' in value) ||
    typeof value.content !== 'string'
  )
    invalid()
  const workflow = domain === 'workflows'
  const role = itemId.startsWith('role:')
  const base = workflow ? itemId : itemId.slice(itemId.indexOf(':') + 1)
  const copy = base.slice(0, 94) + '-conflict-' + randomUUID().slice(0, 12)
  const kind = role ? 'role' : 'command'
  const next = { ...value, id: copy, name: copy }
  const verify = await checkDocuments(
    profile,
    {
      settings: {},
      upserts: [{ domain, itemId: workflow ? copy : kind + ':' + copy, value: next }],
      deletes: [],
    },
    pluginIds,
  )
  check()
  const dir = join(profile, workflow ? 'workflows' : role ? USER_ROLES_DIR : USER_COMMANDS_DIR)
  await mkdir(dir, { recursive: true })
  check()
  if (!workflow) await entry(join(profile, 'marketplace'), true)
  await entry(dir, true)
  const file = join(dir, copy + (workflow ? '.yaml' : '.md'))
  const staged = file + '.tmp'
  const output = await open(staged, 'wx', 0o600)
  try {
    try {
      await output.writeFile(value.content, 'utf8')
      await output.sync()
    } finally {
      await output.close()
    }
    check()
    await link(staged, file)
  } finally {
    await unlink(staged)
  }
  check()
  await verify()
}

// Validate both the destination and the temporary files used by atomic writes.
// Reject malformed IDs instead of silently mapping them onto a different file.
export async function checkDocuments(
  profile: string,
  batch: SyncApplyBatch,
  pluginIds: readonly string[],
): Promise<() => Promise<void>> {
  const targets = new Map<
    string,
    { file: string; folder: string; workflow: boolean; expected?: string }
  >()
  const directoryNames = new Map<string, Set<string>>()
  const protectedIds =
    batch.upserts.some((v) => v.domain === 'workflows') ||
    batch.deletes.some((v) => v.domain === 'workflows')
      ? await readPluginIds(profile, pluginIds)
      : new Set<string>()
  for (const item of [...batch.upserts, ...batch.deletes]) {
    if (item.domain !== 'commands-roles' && item.domain !== 'workflows') continue
    const workflow = item.domain === 'workflows'
    const role = item.itemId.startsWith('role:')
    const kind = role ? 'role' : 'command'
    const id = workflow ? item.itemId : item.itemId.slice(kind.length + 1)
    if (
      !safeStem(id) ||
      (!workflow && item.itemId !== kind + ':' + id) ||
      (workflow && protectedIds.has(id.toLowerCase()))
    )
      invalid()
    let expected: string | undefined
    if ('value' in item) {
      const value = item.value
      if (
        !value ||
        typeof value !== 'object' ||
        !('id' in value) ||
        value.id !== id ||
        (!workflow &&
          (!('name' in value) || value.name !== id || !('kind' in value) || value.kind !== kind)) ||
        !('content' in value) ||
        typeof value.content !== 'string' ||
        value.content.includes('\0') ||
        Buffer.byteLength(value.content) >
          (workflow ? MAX_WORKFLOW_SYNC_BYTES : MAX_COMMAND_ROLE_BYTES)
      )
        invalid()
      expected = value.content
    }
    if (!workflow) await entry(join(profile, 'marketplace'), true)
    const dir = join(profile, workflow ? 'workflows' : role ? USER_ROLES_DIR : USER_COMMANDS_DIR)
    await entry(dir, true)
    for (const suffix of workflow ? ['.yaml', '.yml', '.md'] : ['.md']) {
      const file = join(dir, id + suffix)
      const key = file.toLowerCase()
      if (targets.has(key)) invalid()
      targets.set(key, {
        file,
        folder: dir,
        workflow,
        expected: !workflow || suffix === '.yaml' ? expected : undefined,
      })
      // On a case-insensitive volume a differently cased item ID would
      // otherwise replace a local file without showing it as a conflict.
      if (await entry(file, false)) {
        let names = directoryNames.get(dir)
        if (!names) {
          names = new Set(await readdir(dir))
          directoryNames.set(dir, names)
        }
        if (!names.has(id + suffix)) invalid()
      }
      await entry(file + '.tmp', false)
    }
  }
  // The shared adapter treats removal of legacy .md/.yml files as best effort.
  // Never advance the reviewed sync cursor over an unsuccessful local change.
  return async () => {
    for (const { file, folder, workflow, expected } of targets.values()) {
      if (!workflow) await entry(join(profile, 'marketplace'), true)
      await entry(folder, true)
      if (expected === undefined) {
        if (await entry(file, false)) throw new PreviewError('conflict')
      } else {
        const actual = await content(
          file,
          workflow ? MAX_WORKFLOW_SYNC_BYTES : MAX_COMMAND_ROLE_BYTES,
        )
        if (actual !== expected) throw new PreviewError('conflict')
      }
    }
  }
}
