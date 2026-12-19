// The SSH vault resolves the file for the saved server. Never use the shell
// association of arbitrary included files: a config can be extensionless.
import { spawn } from 'node:child_process'
import { lstat, open, realpath } from 'node:fs/promises'
import { join } from 'node:path'
import { isBlockedExecutablePath } from '../../../src/host-services/executable-path'
import { revealLocalPath, validateLocalActionPath } from './live-file-actions'
import { PreviewError } from './protocol'

export interface ConfigActions {
  edit(path: string): Promise<boolean>
  reveal(path: string): Promise<boolean>
}

function editors(file: string): string[][] {
  if (process.platform === 'win32') {
    const root = validateLocalActionPath(
      process.env.SystemRoot ?? process.env.WINDIR ?? 'C:\\Windows',
    )
    return root ? [[join(root, 'System32', 'notepad.exe'), file]] : []
  }
  if (process.platform === 'darwin') return [['/usr/bin/open', '-e', '--', file]]
  if (process.platform !== 'linux') return []
  return ['gnome-text-editor', 'gedit', 'kate', 'mousepad'].map((name) => [
    '/usr/bin/' + name,
    '--',
    file,
  ])
}

const desktop: ConfigActions = {
  async edit(file) {
    for (const [program, ...args] of editors(file)) {
      if (!program) continue
      const launched = await new Promise<boolean>((resolve) => {
        const child = spawn(program, args, { shell: false, stdio: 'ignore' })
        child.once('error', () => resolve(false))
        child.once('spawn', () => {
          child.unref()
          resolve(true)
        })
      })
      if (launched) return true
    }
    return false
  },
  reveal: (file) => revealLocalPath(file, false),
}

async function verifiedFile(path: string): Promise<string> {
  const denied = new PreviewError('operation_restricted')
  if (!validateLocalActionPath(path) || isBlockedExecutablePath(path, process.platform))
    throw denied
  const original = await lstat(path)
  if (!original.isFile() || original.isSymbolicLink() || original.nlink !== 1) throw denied
  const file = await realpath(path)
  if (!validateLocalActionPath(file) || isBlockedExecutablePath(file, process.platform))
    throw denied
  const handle = await open(file, 'r')
  try {
    const info = await handle.stat()
    if (
      !info.isFile() ||
      info.dev !== original.dev ||
      info.ino !== original.ino ||
      (process.platform !== 'win32' && (info.mode & 0o111) !== 0)
    )
      throw denied
    // Inspect only the header. Its contents are never projected to the UI.
    const header = Buffer.alloc(4096)
    try {
      const { bytesRead } = await handle.read(header, 0, header.length, 0)
      if (header.subarray(0, bytesRead).includes(0)) throw denied
    } finally {
      header.fill(0)
    }
    return file
  } finally {
    await handle.close()
  }
}

export async function openVerifiedSshConfig(
  path: string,
  current: () => boolean,
  actions: ConfigActions = desktop,
): Promise<{ result: 'opened' | 'revealed' }> {
  let file: string
  try {
    file = await verifiedFile(path)
  } catch {
    throw new PreviewError('operation_restricted')
  }
  if (!current()) throw new PreviewError('conflict')
  try {
    if (await actions.edit(file)) return { result: 'opened' }
    // Re-open and revalidate the same file before revealing it if no editor
    // could be launched. A rejected path must never reach the file manager.
    if (
      current() &&
      (await verifiedFile(path)) === file &&
      current() &&
      (await actions.reveal(file))
    )
      return { result: 'revealed' }
  } catch {
    throw new PreviewError('request_failed')
  }
  throw new PreviewError('request_failed')
}
