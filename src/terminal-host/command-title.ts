// A terminal's title from the program in its foreground: its command line as a person would have
// typed it, read from the system's process table, since the PTY gives only the program's name.

import type { Platform } from '@shared/platform'
import { MAX_TERMINAL_NAME } from '@shared/terminal-host'
import { hostKernel } from '../agent-host/native-kernel'
import { isValidOsPid, type NativeTerminalProcessKernel } from './native-process'

// Programs that run a script named by their first argument, which then names the command.
const INTERPRETERS = /^(node|nodejs|bun|deno|python[\d.]*|ruby|perl|php|sh|bash|zsh|dash)$/
const SCRIPT_EXTENSIONS = /\.(c|m)?js$|\.ts$|\.py$|\.rb$|\.pl$|\.sh$/

function lastPart(arg: string): string {
  if (!/[\\/]/.test(arg) || arg.endsWith('/')) return arg
  return arg.slice(Math.max(arg.lastIndexOf('/'), arg.lastIndexOf('\\')) + 1)
}

/**
 * A command line as a tab shows it: `node /usr/local/bin/pnpm dev` as `pnpm dev`, paths as their
 * last part, cut at the length of a tab's name. Null for no arguments.
 */
export function commandTitle(argv: readonly string[]): string | null {
  const args = argv.filter((arg) => arg.length > 0)
  if (args.length === 0) return null
  let program = lastPart(args[0]!).replace(/^-/, '')
  let rest = args.slice(1)
  // An interpreter running a script by its path, as a package manager's shim does, is the script.
  if (INTERPRETERS.test(program) && rest[0] && !rest[0].startsWith('-') && /[\\/]/.test(rest[0])) {
    program = lastPart(rest[0]).replace(SCRIPT_EXTENSIONS, '')
    rest = rest.slice(1)
  }
  const title = [program, ...rest.map(lastPart)].join(' ')
  return title.length > MAX_TERMINAL_NAME ? `${title.slice(0, MAX_TERMINAL_NAME - 1)}…` : title
}

/** The first line of a command an agent or a reply ran, as the tab's first title. */
export function typedTitle(command: string): string {
  const line = command.trim().split(/\r?\n/, 1)[0] ?? ''
  return line.length > MAX_TERMINAL_NAME ? `${line.slice(0, MAX_TERMINAL_NAME - 1)}…` : line
}

/**
 * The arguments of the foreground process group's leader on the terminal whose shell is `pid`,
 * read through the native host kernel; null when they cannot be read, as on Windows.
 */
export async function readCommandLine(
  platform: Platform,
  pid: number,
  _ptsName?: string,
  kernel?: Pick<NativeTerminalProcessKernel, 'readForegroundCommandLine'>,
): Promise<string[] | null> {
  if (platform !== 'linux' && platform !== 'darwin') return null
  if (!isValidOsPid(pid)) return null
  return await (kernel ?? hostKernel()).readForegroundCommandLine(pid)
}
