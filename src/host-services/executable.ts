import { extname } from 'node:path'
import type { Platform } from '@shared/platform'
import { isExecutableFile as canExecute } from '../agent-host/find-command'

const WINDOWS_PROGRAMS = new Set(['.exe', '.com', '.cmd', '.bat'])

/** Whether a path picked in a file dialog is a program this platform can start. */
export async function isExecutableFile(path: string, platform: Platform): Promise<boolean> {
  if (platform === 'win32' && !WINDOWS_PROGRAMS.has(extname(path).toLowerCase())) return false
  return canExecute(path, platform)
}
