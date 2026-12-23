import { stat } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import { isExecutableFile as canExecute } from '../agent-host/find-command'

const WINDOWS_PROGRAMS = new Set(['.exe', '.com', '.cmd', '.bat'])
const NODE_SCRIPT_EXTENSIONS = new Set(['.cjs', '.js', '.mjs'])

export interface ExecutableFileOptions {
  /** Allow Node.js CLI entry scripts (`.cjs`, `.js`, `.mjs`), including 0644 files without `+x`. */
  allowNodeScripts?: boolean
}

function extensionOf(file: string, platform: Platform): string {
  return (platform === 'win32' ? path.win32 : path.posix).extname(file).toLowerCase()
}

/** Whether `file` ends with a Node.js script extension (`.cjs`, `.js`, `.mjs`). */
export function isNodeScriptPath(file: string, platform: Platform = process.platform): boolean {
  return NODE_SCRIPT_EXTENSIONS.has(extensionOf(file, platform))
}

/** Whether a path picked in a file dialog is a program this platform can start. */
export async function isExecutableFile(
  file: string,
  platform: Platform,
  options?: ExecutableFileOptions,
): Promise<boolean> {
  try {
    if (options?.allowNodeScripts && isNodeScriptPath(file, platform)) {
      return (await stat(file)).isFile()
    }
    if (platform === 'win32' && !WINDOWS_PROGRAMS.has(extensionOf(file, platform))) {
      return false
    }
    return await canExecute(file, platform)
  } catch {
    return false
  }
}
