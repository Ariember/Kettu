import type { BigIntStats } from 'node:fs'
import { lstat, mkdir, mkdtemp, realpath, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import { redactLogText } from '@shared/log/process-log'
import { DIFF_SIDE_LIMIT, readFileDiff } from '../../../src/agent-host/git/details'

export interface WireFileChange {
  path: string
  created: boolean
  additions: number
  deletions: number
  preview: string
}

export type WireWorkingDiff =
  { kind: 'failed' | 'same' | 'large' | 'binary' } | { kind: 'text'; change: WireFileChange }

export interface WorkingProject {
  readonly dir: string
  readonly project: string
}

type Identity = Pick<BigIntStats, 'dev' | 'ino' | 'birthtimeNs'>
const roots = new WeakMap<WorkingProject, { dir: Identity; project: Identity }>()

function identity({ dev, ino, birthtimeNs }: BigIntStats): Identity {
  if (ino === 0n) throw new Error('Missing preview file identity')
  return { dev, ino, birthtimeNs }
}

// The only way to obtain a readable root is to create it here. A project path
// supplied by a session, a test double or stdin is never a filesystem capability.
export async function createWorkingProject(): Promise<WorkingProject> {
  const base = await realpath(os.tmpdir())
  const dir = await mkdtemp(path.join(base, 'kettu-gpui-preview-'))
  const parent = identity(await directory(dir))
  try {
    const project = path.join(dir, 'project')
    await mkdir(project, { mode: 0o700 })
    const root = identity(await directory(project))
    await verifyFolder(dir, parent)
    const working = Object.freeze({ dir, project })
    roots.set(working, { dir: parent, project: root })
    return working
  } catch (error) {
    await verifyFolder(dir, parent)
    await rm(dir, { recursive: true, force: true })
    throw error
  }
}

export async function disposeWorkingProject(working: WorkingProject): Promise<void> {
  const pinned = roots.get(working)
  if (!pinned) throw new Error('Unknown preview folder')
  roots.delete(working)
  await verifyFolder(working.dir, pinned.dir)
  await verifyFolder(working.project, pinned.project)
  await rm(working.dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  if (await lookup(working.dir)) throw new Error('Preview folder still exists')
}

// Reject aliases even on systems where they would be ordinary file names.
const DEVICE = /^(?:con|prn|aux|nul|conin\$|conout\$|com[0-9¹²³]|lpt[0-9¹²³])(?: *\.|$)/iu
export function workingPath(value: unknown): value is string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > 4096 ||
    /[\p{Cc}\p{Cs}<>:"|?*]/u.test(value) ||
    redactLogText(value) !== value
  )
    return false
  return value
    .split(/[\\/]/)
    .every(
      (part) =>
        part.length > 0 &&
        part.length <= 255 &&
        !part.endsWith('.') &&
        !part.endsWith(' ') &&
        !DEVICE.test(part) &&
        !/^(\.git|git~[0-9]+)$/i.test(part),
    )
}

export function workingKey(value: string): string {
  return process.platform === 'win32' ? value.replaceAll('\\', '/').toLowerCase() : value
}

async function directory(file: string): Promise<BigIntStats> {
  const stat = await lstat(file, { bigint: true })
  if (
    !stat.isDirectory() ||
    stat.isSymbolicLink() ||
    workingKey(await realpath(file)) !== workingKey(file)
  ) {
    throw new Error('Invalid preview folder')
  }
  return stat
}

async function verifyFolder(file: string, expected: Identity): Promise<BigIntStats> {
  const stat = await directory(file)
  if (!isDeepStrictEqual(identity(stat), expected)) throw new Error('Replaced preview folder')
  return stat
}

async function lookup(file: string): Promise<BigIntStats | null> {
  try {
    return await lstat(file, { bigint: true })
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null
    throw error
  }
}

// readFileDiff treats some stat errors as an absent file and represents symlinks
// by their targets. Only compare ordinary files, and confirm genuine absence.
async function inspect(working: WorkingProject, relative: string) {
  const pinned = roots.get(working)
  if (!pinned) throw new Error('Unknown preview folder')
  await verifyFolder(working.dir, pinned.dir)
  let file = working.project
  let stat = await verifyFolder(file, pinned.project)
  const stamps = []
  const parts = relative.split('/')
  for (const part of parts) {
    if (!stat.isDirectory() || (await lookup(path.join(file, '.git')))) {
      throw new Error('Unexpected preview folder')
    }
    stamps.push({ ...identity(stat), ctime: stat.ctimeNs, mtime: stat.mtimeNs })
    file = path.join(file, part)
    const child = await lookup(file)
    if (child === null) return { stamps, size: null }
    if (
      child.isSymbolicLink() ||
      child.dev !== pinned.project.dev ||
      workingKey(await realpath(file)) !== workingKey(file)
    )
      throw new Error('Invalid preview path')
    stat = child
  }
  if (!stat.isFile() || stat.nlink !== 1n) throw new Error('Invalid preview file')
  stamps.push({ ...identity(stat), ctime: stat.ctimeNs, mtime: stat.mtimeNs })
  return { stamps, size: Number(stat.size) }
}

const MAX_LINES = 300

/** Keep the same display limits, spacing and Unicode boundaries as the tool card. */
export function patchPreview(body: string[]): string {
  let remaining = 32 * 1024
  let truncated = false
  const lines: string[] = []
  for (const line of body) {
    if (remaining <= 0 || lines.length >= MAX_LINES) {
      truncated = true
      break
    }
    const text = /^[+ -]/.test(line) ? line[0] + ' ' + line.slice(1) : line
    if (text.length > remaining) {
      // A cut through the middle of a surrogate pair is invalid on the Rust side.
      const last = text.charCodeAt(remaining - 1)
      if (last >= 0xd800 && last <= 0xdbff) remaining--
      truncated = true
    }
    lines.push(text.slice(0, remaining))
    remaining -= text.length + 1
  }
  if (truncated) lines.push('…')
  return lines.join('\n')
}

function lineCount(text: string): number {
  let count = text && !text.endsWith('\n') ? 1 : 0
  for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) count++
  return count
}

// With no HEAD the entire file is new. Count all lines but never construct
// a full patch for a file that could have a million lines.
function newFile(file: string, text: string): WireFileChange {
  const additions = lineCount(text)
  const safe = redactLogText(text).replaceAll('\r\n', '\n')
  const lines: string[] = []
  if (additions) {
    lines.push('@@ -0,0 +1,' + additions + ' @@')
    for (const line of safe.replace(/\n$/, '').split('\n', MAX_LINES)) lines.push('+' + line)
    if (!safe.endsWith('\n')) lines.push('\\ No newline at end of file')
  }
  return { path: file, created: true, additions, deletions: 0, preview: patchPreview(lines) }
}

async function noExec(): Promise<never> {
  throw new Error('Commands are disabled in the preview')
}

export async function workingDiff(working: WorkingProject, file: string): Promise<WireWorkingDiff> {
  try {
    if (!workingPath(file)) return { kind: 'failed' }
    const relative = file.replaceAll('\\', '/')
    const before = await inspect(working, relative)
    const diff = await readFileDiff(noExec, working.project, relative, null, null, true)
    const after = await inspect(working, relative)
    if (!roots.has(working) || !isDeepStrictEqual(before, after) || diff.oldText !== null)
      return { kind: 'failed' }
    if (before.size === null) {
      return { kind: diff.newText === null && !diff.binary && !diff.tooLarge ? 'same' : 'failed' }
    }
    if (diff.tooLarge) return { kind: before.size > DIFF_SIDE_LIMIT ? 'large' : 'failed' }
    if (diff.binary) return { kind: 'binary' }
    if (diff.newText === null || Buffer.byteLength(diff.newText) !== before.size)
      return { kind: 'failed' }
    return { kind: 'text', change: newFile(file, diff.newText) }
  } catch {
    // Never serialize filesystem errors: they can carry user data paths.
    return { kind: 'failed' }
  }
}
