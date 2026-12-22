// Discovers local WSL distributions on Windows via `wsl.exe` for Add host's WSL tab.
// Handles both UTF-16LE (default wsl.exe output) and UTF-8, localized headers/states,
// distribution names with spaces, and filters internal container runtime distros.

import {
  sameWslDistro,
  type KnownHost,
  type WslDistro,
  type WslDistros,
} from '@shared/remote/hosts'
import {
  execNativeWslProbe,
  parseNativeWslQuietList,
  parseNativeWslVerboseOutput,
  WSL_PROBE_MAX_BUFFER,
} from '../remote-host/native-wsl'
import { decodeWslOutput, resolveWslExecutable } from '../remote-host/wsl-program'

/** How long a single `wsl.exe` discovery query may run before timing out. */
export const WSL_LIST_TIMEOUT_MS = 10_000

/** Internal runtime distributions (Docker/Rancher) that are not user development environments. */
const INTERNAL_DISTROS: ReadonlySet<string> = new Set([
  'docker-desktop',
  'docker-desktop-data',
  'rancher-desktop',
  'rancher-desktop-data',
])

export function isInternalWslDistro(name: string): boolean {
  return INTERNAL_DISTROS.has(name.trim().toLowerCase())
}

/** Parses `wsl.exe --list --quiet` output into trimmed non-empty distro names. */
export function parseWslQuietList(text: string): string[] {
  return parseNativeWslQuietList(text)
}

/**
 * Parses `wsl.exe --list --verbose` output across locales and distro names containing spaces.
 * Optionally cross-references `runningNames` (from `wsl.exe --list --running --quiet`) so
 * non-English Windows state words are classified accurately as `running` vs `stopped`.
 */
export function parseWslVerboseOutput(
  text: string,
  runningNames?: ReadonlySet<string>,
): WslDistro[] {
  return parseNativeWslVerboseOutput(text, runningNames)
}

export interface WslExecResult {
  code: number | null
  stdout: Buffer
  stderr: Buffer
  missing?: boolean
  timedOut?: boolean
  cancelled?: boolean
  maxBufferExceeded?: boolean
  spawnErrorMessage?: string
}

export type WslExecFn = (args: string[], timeoutMs: number) => Promise<WslExecResult>

function defaultExec(program: string, signal?: AbortSignal): WslExecFn {
  return (args, timeoutMs) =>
    execNativeWslProbe({
      program,
      args,
      timeoutMs,
      maxBuffer: WSL_PROBE_MAX_BUFFER,
      signal,
    })
}

const NO_DISTRO_PATTERNS = [
  /has no installed distributions/i,
  /没有已安装的分发/,
  /沒有已安裝的發佈版本/,
  /インストールされているディストリビューションはありません/,
  /설치된 배포판이 없습니다/,
]

const WSL_NOT_INSTALLED_PATTERNS = [
  /not recognized as an internal or external command/i,
  /wsl is not installed/i,
  /windows subsystem for linux has no/i,
  /0x8007019e/i, // WSL optional component not enabled
  /0x80040326/i, // WSL service not installed
]

export interface ListWslDistrosOptions {
  platform?: NodeJS.Platform
  known?: readonly KnownHost[]
  exec?: WslExecFn
  program?: string
  signal?: AbortSignal
}

/**
 * Discovers local WSL distributions on Windows and annotates any that are already managed as
 * Kettu WSL hosts.
 */
export async function listWslDistros(options: ListWslDistrosOptions = {}): Promise<WslDistros> {
  const platform = options.platform ?? process.platform
  if (platform !== 'win32') {
    return { state: 'failed', reason: 'unsupported_platform' }
  }
  if (options.signal?.aborted) {
    return { state: 'failed', reason: 'failed', detail: 'WSL discovery cancelled' }
  }

  const exec =
    options.exec ?? defaultExec(options.program ?? resolveWslExecutable(), options.signal)
  const verbose = await exec(['--list', '--verbose'], WSL_LIST_TIMEOUT_MS)
  if (verbose.missing) {
    return { state: 'failed', reason: 'wsl_missing' }
  }
  if (verbose.cancelled || options.signal?.aborted) {
    return { state: 'failed', reason: 'failed', detail: 'WSL discovery cancelled' }
  }

  const stdoutText = decodeWslOutput(verbose.stdout)
  const stderrText = decodeWslOutput(verbose.stderr)
  const combined = `${stdoutText}\n${stderrText}`.trim()

  if (verbose.timedOut) {
    return {
      state: 'failed',
      reason: 'failed',
      detail: (combined || 'Timed out waiting for wsl.exe').slice(0, 512),
    }
  }
  if (verbose.maxBufferExceeded) {
    return {
      state: 'failed',
      reason: 'failed',
      detail: (combined || 'wsl.exe output exceeded limit').slice(0, 512),
    }
  }

  if (verbose.code !== 0) {
    if (NO_DISTRO_PATTERNS.some((re) => re.test(combined))) {
      return { state: 'ok', distros: [] }
    }
    if (WSL_NOT_INSTALLED_PATTERNS.some((re) => re.test(combined))) {
      return { state: 'failed', reason: 'wsl_missing', detail: combined.slice(0, 512) }
    }
    const detail = (combined || verbose.spawnErrorMessage || '').slice(0, 512)
    return {
      state: 'failed',
      reason: 'failed',
      ...(detail ? { detail } : {}),
    }
  }

  if (NO_DISTRO_PATTERNS.some((re) => re.test(stdoutText))) {
    return { state: 'ok', distros: [] }
  }

  let distros = parseWslVerboseOutput(stdoutText)
  if (distros.some((d) => d.state === 'other')) {
    const running = await exec(['--list', '--running', '--quiet'], WSL_LIST_TIMEOUT_MS)
    if (running.cancelled || options.signal?.aborted) {
      return { state: 'failed', reason: 'failed', detail: 'WSL discovery cancelled' }
    }
    if (!running.timedOut && !running.maxBufferExceeded && running.code === 0) {
      const runningNames = new Set(
        parseWslQuietList(decodeWslOutput(running.stdout)).map((n) => n.toLowerCase()),
      )
      distros = parseWslVerboseOutput(stdoutText, runningNames)
    }
  }

  const knownWsl = (options.known ?? []).filter(
    (host): host is KnownHost & { wsl: NonNullable<KnownHost['wsl']> } =>
      !host.removed && host.wsl !== undefined,
  )

  const annotated: WslDistro[] = distros
    .map((distro) => {
      const existing = knownWsl.find((host) => sameWslDistro(host.wsl, { distro: distro.name }))
      return existing ? { ...distro, hostId: existing.id } : distro
    })
    .sort((a, b) => {
      if (a.isDefault !== b.isDefault) return a.isDefault ? -1 : 1
      if (a.version !== b.version) return b.version - a.version
      if ((a.state === 'running') !== (b.state === 'running')) {
        return a.state === 'running' ? -1 : 1
      }
      return a.name.localeCompare(b.name)
    })

  return { state: 'ok', distros: annotated }
}
