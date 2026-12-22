// Whether a terminal's program waits for a password. Programs that read one (sudo, ssh, git) turn
// the terminal's echo off and keep canonical input on, while full-screen programs and the shell's
// own line editor turn both off; this is how iTerm2 tells a password prompt too. Windows has no
// such modes, so there the prompt's own words are all there is to go by.

import type { Platform } from '@shared/platform'
import { hostKernel } from '../agent-host/native-kernel'
import type { NativeTerminalProcessKernel } from './native-process'

export interface TtyModes {
  echo: boolean
  icanon: boolean
}

export function readsPassword(modes: TtyModes): boolean {
  return !modes.echo && modes.icanon
}

const PROMPT = /(?:\b(?:password|passphrase|pass phrase)\b|密码|口令)[^\n]{0,80}[:：]\s*$/i

/** Whether the line the cursor waits on reads as a password prompt. */
export function looksLikePasswordPrompt(line: string): boolean {
  return PROMPT.test(line)
}

/** Reads a pty's modes from its device through the native host kernel; null when unavailable. */
export async function readTtyModes(
  platform: Platform,
  device: string,
  kernel?: Pick<NativeTerminalProcessKernel, 'readTtyModes'>,
): Promise<TtyModes | null> {
  if (platform === 'win32' || !device.startsWith('/dev/')) return null
  return await (kernel ?? hostKernel()).readTtyModes(device)
}
