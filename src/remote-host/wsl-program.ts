import path from 'node:path'
import { decodeNativeWslOutput } from './native-wsl'

// Let process creation report ENOENT rather than looking up a project-local wsl.exe.
export function resolveWslExecutable(env: NodeJS.ProcessEnv = process.env): string {
  const systemRoot = env.SystemRoot?.trim() || env.WINDIR?.trim() || 'C:\\Windows'
  return path.win32.join(systemRoot, 'System32', 'wsl.exe')
}

/**
 * Decodes raw stdout/stderr from `wsl.exe`, which emits UTF-16LE by default on Windows unless
 * `WSL_UTF8=1` is honored by a modern Store WSL build.
 */
export function decodeWslOutput(data: Buffer | string): string {
  if (typeof data === 'string') {
    return data
      .replace(/^\uFEFF/, '')
      .replaceAll('\0', '')
      .replace(/\r\n?/g, '\n')
  }
  if (data.length === 0) return ''
  return decodeNativeWslOutput(data)
}
