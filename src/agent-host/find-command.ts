// Finding executables on PATH, the way the platform's shell does, without spawning one.

import { constants } from 'node:fs'
import { access, readdir, stat } from 'node:fs/promises'
import path from 'node:path'
import type { Platform } from '@shared/platform'
import { nativeTask } from './native-kernel'

export type Env = Record<string, string | undefined>

/** Reads an environment variable; names are case-insensitive on Windows. */
export function getEnv(env: Env, name: string, platform: Platform): string | undefined {
  if (platform !== 'win32') return env[name]
  if (env[name] !== undefined) return env[name]
  const upper = name.toUpperCase()
  for (const [key, value] of Object.entries(env)) {
    if (key.toUpperCase() === upper) return value
  }
  return undefined
}

/** Removes every case variant of a name on Windows, the exact name elsewhere. */
export function deleteEnv(env: Env, name: string, platform: Platform): void {
  if (platform !== 'win32') {
    delete env[name]
    return
  }
  const upper = name.toUpperCase()
  for (const key of Object.keys(env)) {
    if (key.toUpperCase() === upper) delete env[key]
  }
}

export function pathEntries(env: Env, platform: Platform): string[] {
  const value = getEnv(env, 'PATH', platform) ?? ''
  const separator = platform === 'win32' ? ';' : ':'
  return value
    .split(separator)
    .map((entry) => (platform === 'win32' ? entry.replace(/^"(.*)"$/, '$1') : entry))
    .filter((entry) => entry !== '')
}

const DEFAULT_PATHEXT = '.COM;.EXE;.BAT;.CMD'

function pathExtensions(env: Env): string[] {
  const value = getEnv(env, 'PATHEXT', 'win32') || DEFAULT_PATHEXT
  return value
    .split(';')
    .map((ext) => ext.trim())
    .filter((ext) => ext.startsWith('.'))
}

/** The names to try for `command` in one directory. */
export function candidateNames(command: string, env: Env, platform: Platform): string[] {
  if (platform !== 'win32') return [command]
  const extensions = pathExtensions(env)
  const ext = path.win32.extname(command).toLowerCase()
  const hasKnownExt = ext !== '' && extensions.some((known) => known.toLowerCase() === ext)
  return hasKnownExt ? [command] : extensions.map((known) => command + known.toLowerCase())
}

export interface FindCommandOptions {
  platform: Platform
  env: Env
  /** Whether a file exists and can be executed; injected so tests run on any OS. */
  isExecutable(file: string): Promise<boolean>
}

interface CandidateProbe {
  path: string
  allowScript: boolean
}

interface ScanResult {
  commands: Record<string, string[]>
  candidates: (string | null)[]
  executables: boolean[]
}

type Probe = FindCommandOptions['isExecutable']
type Lookup = (
  command: string,
  candidates: CandidateProbe[],
  env: Env,
  limit?: number,
) => Promise<string[]>

// Only probes created for the actual host opt in. An injected filesystem or a
// simulated platform must never cause a native read of the user's filesystem.
const nativeLookups = new WeakMap<Probe, Lookup>()

function lookupInputs(env: Env, platform: Platform) {
  const p = platform === 'win32' ? path.win32 : path.posix
  return {
    platform,
    pathDirs: pathEntries(env, platform)
      .filter((dir) => p.isAbsolute(dir))
      .map((dir) => p.normalize(dir)),
    pathExts: platform === 'win32' ? pathExtensions(env) : undefined,
  }
}

function singleLookup(platform: Platform): Lookup {
  return async (command, candidates, env, limit) => {
    const result = await nativeTask<{ matches: string[]; candidates: (string | null)[] }>(
      'detect.find_commands',
      { ...lookupInputs(env, platform), command, candidates, limit },
    )
    return result.matches.concat(result.candidates.filter((file) => file !== null))
  }
}

function nativeFindCommands(command: string, options: FindCommandOptions, limit?: number) {
  if (options.platform !== process.platform) return null
  return nativeLookups.get(options.isExecutable)?.(command, [], options.env, limit) ?? null
}

/** PATH hits precede fixed locations. A JS entry point can run via its interpreter. */
export function resolveCommandCandidates(
  command: string,
  candidates: readonly string[],
  options: FindCommandOptions,
): Promise<string[]> | null {
  if (options.platform !== process.platform) return null
  const lookup = nativeLookups.get(options.isExecutable)
  if (!lookup) return null
  return lookup(
    command,
    candidates.map((path) => ({ path, allowScript: /\.(?:cjs|mjs|js)$/i.test(path) })),
    options.env,
  )
}

/**
 * Resolves a command to an absolute path: a path is checked as is, a bare name is looked
 * up on PATH, trying each PATHEXT extension on Windows. The current directory is never
 * searched, unlike cmd.exe, so a project folder cannot shadow `npx`.
 */
export async function findCommand(
  command: string,
  options: FindCommandOptions,
): Promise<string | null> {
  const native = await nativeFindCommands(command, options, 1)
  if (native !== null) return native[0] ?? null
  for await (const file of findCommandsJs(command, options)) return file
  return null
}

/**
 * Every file `command` resolves to, in the order the shell would try them: the one each PATH
 * folder would run, a folder listed twice once. Looked up only as far as the caller reads.
 */
export async function* findCommands(
  command: string,
  options: FindCommandOptions,
): AsyncGenerator<string> {
  const native = await nativeFindCommands(command, options)
  if (native !== null) {
    for (const file of native) yield file
    return
  }
  yield* findCommandsJs(command, options)
}

async function* findCommandsJs(
  command: string,
  options: FindCommandOptions,
): AsyncGenerator<string> {
  const { platform, env } = options
  const p = platform === 'win32' ? path.win32 : path.posix
  const names = candidateNames(command, env, platform)
  if (p.isAbsolute(command)) {
    for (const name of names) {
      if (await options.isExecutable(name)) {
        yield name
        return
      }
    }
    return
  }
  if (command.includes('/') || (platform === 'win32' && command.includes('\\'))) return
  const seen = new Set<string>()
  for (const dir of pathEntries(env, platform)) {
    if (!p.isAbsolute(dir)) continue
    for (const name of names) {
      const file = p.join(dir, name)
      if (!(await options.isExecutable(file))) continue
      const key = platform === 'win32' ? file.toLowerCase() : file
      if (!seen.has(key)) {
        seen.add(key)
        yield file
      }
      break
    }
  }
}

/** A regular file that the user may execute; on Windows the extension decides, so any file. */
export async function isExecutableFile(file: string, platform: Platform): Promise<boolean> {
  if (platform === process.platform) {
    const { results } = await nativeTask<{ results: boolean[] }>('detect.check_executables', {
      platform,
      paths: [file],
    })
    return results[0]!
  }
  // Cross-platform fixtures exercise the target platform's permission rules.
  try {
    if (!(await stat(file)).isFile()) return false
    if (platform !== 'win32') await access(file, constants.X_OK)
    return true
  } catch {
    return false
  }
}

/** Host filesystem executable probe that opts real-OS lookups into the native `detect` kernel. */
export function executableProbe(platform: Platform): Probe {
  const probe: Probe = (file) => isExecutableFile(file, platform)
  if (platform === process.platform) nativeLookups.set(probe, singleLookup(platform))
  return probe
}

/**
 * Coalesce only the requests detection actually makes, including direct binary
 * overrides. Keep the results for this pass alone. No pre-scan of disabled agents.
 */
export function pathProbe(env: Env, platform: Platform): Probe {
  if (platform !== process.platform) {
    return platform === 'win32' ? windowsPathProbe(env) : (file) => isExecutableFile(file, platform)
  }
  const inputs = lookupInputs(env, platform)
  const path = getEnv(env, 'PATH', platform)
  const ext = getEnv(env, 'PATHEXT', platform)
  const lookup = singleLookup(platform)
  const commands = new Map<string, Promise<string[]>>()
  const candidates = new Map<string, Promise<string | null>>()
  const executables = new Map<string, Promise<boolean>>()

  function schedule() {
    const request = {
      ...inputs,
      commands: [] as string[],
      candidates: [] as CandidateProbe[],
      executables: [] as string[],
    }
    const result = Promise.resolve().then(() => {
      pending = undefined
      return nativeTask<ScanResult>('detect.scan_batch', request)
    })
    return { request, result }
  }
  let pending: ReturnType<typeof schedule> | undefined

  const probe: Probe = (file) => {
    let hit = executables.get(file)
    if (!hit) {
      const { request, result } = (pending ??= schedule())
      const i = request.executables.push(file) - 1
      hit = result.then((scan) => scan.executables[i]!)
      executables.set(file, hit)
    }
    return hit
  }
  nativeLookups.set(probe, async (command, specs, current, limit) => {
    if (
      getEnv(current, 'PATH', platform) !== path ||
      getEnv(current, 'PATHEXT', platform) !== ext
    ) {
      return lookup(command, specs, current, limit)
    }
    let matches = commands.get(command)
    if (!matches) {
      const { request, result } = (pending ??= schedule())
      request.commands.push(command)
      matches = result.then((scan) => scan.commands[command]!)
      commands.set(command, matches)
    }
    const fixed = specs.map((spec) => {
      let hit = candidates.get(spec.path)
      if (!hit) {
        const { request, result } = (pending ??= schedule())
        const i = request.candidates.push(spec) - 1
        hit = result.then((scan) => scan.candidates[i]!)
        candidates.set(spec.path, hit)
      }
      return hit
    })
    const [found, extra] = await Promise.all([matches, Promise.all(fixed)])
    return found.concat(extra.filter((file) => file !== null)).slice(0, limit)
  })
  return probe
}

/** Share negative directory lookups for a single JavaScript detection pass. */
export function windowsPathProbe(
  env: Env,
  list: (dir: string) => Promise<string[]> = readdir,
  check: (file: string) => Promise<boolean> = (file) => isExecutableFile(file, 'win32'),
): FindCommandOptions['isExecutable'] {
  const paths = new Set(
    pathEntries(env, 'win32')
      .filter((dir) => path.win32.isAbsolute(dir))
      .map((dir) => path.win32.resolve(dir)),
  )
  const directories = new Map<string, Promise<Set<string> | null>>()
  return async (file) => {
    const dir = path.win32.dirname(file)
    if (!paths.has(dir)) return check(file)
    let entries = directories.get(dir)
    if (!entries) {
      entries = list(dir).then(
        (names) => new Set(names.map((name) => name.toLowerCase())),
        (error: NodeJS.ErrnoException) =>
          error.code === 'ENOENT' || error.code === 'ENOTDIR' ? new Set<string>() : null,
      )
      directories.set(dir, entries)
    }
    const names = await entries
    if (names && !names.has(path.win32.basename(file).toLowerCase())) return false
    return check(file)
  }
}

/** Node.js refuses to spawn these without a shell (CVE-2024-27980). */
export function needsShell(file: string, platform: Platform): boolean {
  if (platform !== 'win32') return false
  const ext = path.win32.extname(file).toLowerCase()
  return ext === '.cmd' || ext === '.bat'
}
