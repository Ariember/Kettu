// Finds a command on Windows without the working-directory-first search of CreateProcess,
// so a git.exe inside a repository is never run in place of the installed one.

import { win32 } from 'node:path'
import { getEnv } from '../find-command'
import { nativeTask } from '../native-kernel'

// Only native executables can be launched directly. Never use a shell for batch files.
const RUNNABLE_EXTENSIONS = ['.com', '.exe']

/**
 * Looks `name` up in the directories of `PATH`, trying the extensions of `PATHEXT` that can
 * be started directly, and returns the full path or null. Relative `PATH` entries are skipped.
 */
export async function findWindowsExecutable(
  name: string,
  env: NodeJS.ProcessEnv,
): Promise<string | null> {
  const pathext = (getEnv(env, 'PATHEXT', 'win32') ?? '.COM;.EXE')
    .split(';')
    .map((extension) => extension.trim().toLowerCase())
  // A fully specified executable also works with an empty PATHEXT.
  const ext = win32.extname(name).toLowerCase()
  const pathExts = RUNNABLE_EXTENSIONS.includes(ext)
    ? [ext]
    : RUNNABLE_EXTENSIONS.filter((extension) => pathext.includes(extension))
  if (!pathExts.length) return null
  const pathDirs = win32.isAbsolute(name)
    ? []
    : (getEnv(env, 'PATH', 'win32') ?? '')
        .split(';')
        .map((entry) => entry.trim().replace(/^"(.*)"$/, '$1'))
        .filter((entry) => win32.isAbsolute(entry))
        .map((entry) => win32.normalize(entry))
  const { matches } = await nativeTask<{ matches: string[] }>('detect.find_commands', {
    platform: 'win32',
    command: name,
    pathDirs,
    pathExts,
    limit: 1,
  })
  return matches[0] ?? null
}
