// Reaching a local WSL 2 distribution on Windows through `wsl.exe`, mirroring `ssh.ts`:
// short setup/install scripts run via `wsl.exe -d <distro> --cd ~ --exec sh -s`, each encrypted
// channel bridges stdio to the daemon's 127.0.0.1 loopback listener via `kettu bridge <port>`,
// and `WslKeepalive` holds one lightweight hidden `wsl.exe` handle per active distribution so
// Windows WSLService does not idle-stop the distribution when terminals close.

import { rm } from 'node:fs/promises'
import path from 'node:path'
import { MAX_FAILURE_DETAIL } from '@shared/remote/hosts'
import type { DirectAddress } from '@shared/remote/protocol'
import type { Transport } from '@shared/remote/transport'
import { quotePosix } from '../agent-host/quote'
import { downloadVerifiedPackage } from '../daemon/package-download'
import { signedChecksums, type SignedRequests } from '../daemon/signed-release'
import { checksumForFile, RELEASES_ENV, releaseSources } from '../daemon/update'
import {
  buildNativeWslExecArgs,
  classifyNativeWslProblem,
  connectNativeWslForward,
  createNativeWslKeepalive,
  isNativeWslUnsupportedInstallOutput,
  parseNativeWslSystemdFlag,
  pipeNativeFileToWsl,
  runNativeWslScript,
  WSL_DEFAULT_MAX_OUTPUT,
  type NativeWslKeepaliveHandle,
  type NativeWslKeepaliveSpawn,
} from './native-wsl'
import {
  INSTALL_TIMEOUT_MS,
  isRemoteDownloadFailure,
  lastLines,
  localArchiveInstallRun,
  parseSetupReport,
  parseTransferredArchive,
  remotePackageFile,
  setupScript,
  SETUP_TIMEOUT_MS,
  transferArchiveCommand,
  type SshDevice,
  type SshSetupReport,
} from './ssh'
import { decodeWslOutput, resolveWslExecutable } from './wsl-program'

/** The program run as wsl.exe, and arguments before Kettu's own; tests inject a node fake. */
export interface WslProgram {
  command: string
  args: string[]
  env?: NodeJS.ProcessEnv
}

export function defaultWslProgram(env: NodeJS.ProcessEnv = process.env): WslProgram {
  return { command: resolveWslExecutable(env), args: [] }
}

export const decodeWslBuffer = decodeWslOutput

export type WslProblem =
  'missing' | 'not_found' | 'uninitialized' | 'unsupported_version' | 'refused'

export function wslProblem(output: string): WslProblem | null {
  return classifyNativeWslProblem(output)
}

const WSL_MARK = 'kettu-wsl'
const CLEANUP_TIMEOUT_MS = 10_000
const FORWARD_STDERR_CHARS = MAX_FAILURE_DETAIL * 4
const FORWARD_STDERR_BYTES = FORWARD_STDERR_CHARS * 2

export interface WslRun {
  code: number | null
  stdout: string
  stderr: string
  problem: WslProblem | null
}

/**
 * Builds `wsl.exe` arguments that bypass the distribution's default shell via `--exec`.
 * Passing `--` instead of `--exec` hands the command line to the default Linux shell, which
 * re-expands double-quoted `$var` references inside `sh -c "..."` before `/bin/sh` runs.
 */
export function wslExecArgs(
  program: Pick<WslProgram, 'args'>,
  distro: string,
  command: readonly string[],
): string[] {
  return buildNativeWslExecArgs(program.args, distro, command)
}

/** Runs a POSIX shell script inside a local WSL distribution via `wsl.exe -d <distro> --cd ~ --exec sh -s`. */
export function runWsl(
  program: WslProgram,
  distro: string,
  script: string,
  options: { timeoutMs: number; signal?: AbortSignal },
): Promise<WslRun | null> {
  return runNativeWslScript({
    program,
    distro,
    script,
    timeoutMs: options.timeoutMs,
    maxOutputBytes: WSL_DEFAULT_MAX_OUTPUT,
    ...(options.signal ? { signal: options.signal } : {}),
  })
}

export interface WslSetupReport extends SshSetupReport {
  /** Whether systemd is active as PID 1 inside the WSL distribution (`/run/systemd/system`). */
  systemd: boolean | null
}

/**
 * Probes system, systemd availability, installed `kettu` version, and runs `kettu ssh-setup`
 * inside a local WSL distribution.
 */
export function wslSetupScript(device: SshDevice | null): string {
  return [
    'cd "$HOME" 2>/dev/null || true',
    `if [ -d /run/systemd/system ]; then printf '${WSL_MARK} systemd 1\\n'; else printf '${WSL_MARK} systemd 0\\n'; fi`,
    setupScript(device),
  ].join('\n')
}

export function parseWslSetupReport(stdout: string): WslSetupReport {
  const base = parseSetupReport(stdout)
  const systemd = parseNativeWslSystemdFlag(stdout)
  return { ...base, systemd }
}

/** Attempts to start an already-installed `kettu.service` user unit inside a systemd WSL distro. */
export function startSystemdServiceScript(): string {
  return [
    'cd "$HOME" 2>/dev/null || true',
    'uid=$(id -u 2>/dev/null || true)',
    'if [ -z "${XDG_RUNTIME_DIR:-}" ] && [ -n "$uid" ] && [ -d "/run/user/$uid" ]; then',
    '  export XDG_RUNTIME_DIR="/run/user/$uid"',
    'fi',
    'if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ] && [ -n "${XDG_RUNTIME_DIR:-}" ] && [ -S "$XDG_RUNTIME_DIR/bus" ]; then',
    '  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"',
    'fi',
    'if command -v systemctl >/dev/null 2>&1; then',
    '  systemctl --user start kettu.service 2>/dev/null || true',
    'fi',
    '',
  ].join('\n')
}

/** Whether a failed WSL `install.sh` failed on unsupported libc/arch/system. */
export function isWslUnsupportedInstallOutput(output: string): boolean {
  return isNativeWslUnsupportedInstallOutput(output)
}

function pipeFileToWsl(
  program: WslProgram,
  distro: string,
  command: string,
  filePath: string,
  options: { timeoutMs: number; signal?: AbortSignal },
): Promise<WslRun | null> {
  return pipeNativeFileToWsl({
    program,
    distro,
    shellCommand: command,
    filePath,
    timeoutMs: options.timeoutMs,
    maxOutputBytes: WSL_DEFAULT_MAX_OUTPUT,
    ...(options.signal ? { signal: options.signal } : {}),
  })
}

export interface RelayWslInstallOptions {
  program: WslProgram
  distro: string
  version: string
  system: SshSetupReport['system']
  noService?: boolean
  requests: SignedRequests
  checksums?: string
  env?: NodeJS.ProcessEnv
  timeoutMs?: number
  signal: AbortSignal
  log?: (level: 'info' | 'warn', message: string) => void
  tmpDir?: string
}

/**
 * Fallback installer for WSL distributions whose Linux network cannot directly download packages
 * (for example, Windows-only proxy setups): downloads & SHA-256-verifies on Windows, streams the
 * archive via `wsl.exe` stdin, and runs `install.sh --local-archive`.
 */
export async function relayInstallOverWsl(options: RelayWslInstallOptions): Promise<WslRun | null> {
  const {
    program,
    distro,
    version,
    requests,
    noService,
    env = process.env,
    timeoutMs = INSTALL_TIMEOUT_MS,
    signal,
    log,
    tmpDir,
  } = options
  if (signal.aborted) return null

  const fileName = remotePackageFile(options.system)
  if (!fileName) {
    const desc = options.system ? `${options.system.os} ${options.system.arch}`.trim() : 'unknown'
    return {
      code: 1,
      stdout: '',
      stderr: `kettu install: The Kettu daemon has no package for WSL system (${desc})\n`,
      problem: null,
    }
  }

  const sources = releaseSources(env[RELEASES_ENV])
  let checksums = options.checksums
  if (!checksums) {
    try {
      checksums = await signedChecksums(requests, sources, version)
    } catch (error) {
      return signal.aborted
        ? null
        : { code: 1, stdout: '', stderr: (error as Error).message, problem: null }
    }
  }
  const expectedSha256 = checksumForFile(checksums, fileName)
  if (!expectedSha256) {
    return {
      code: 1,
      stdout: '',
      stderr: `kettu install: Signed checksums do not list ${fileName}\n`,
      problem: null,
    }
  }

  let downloaded: Awaited<ReturnType<typeof downloadVerifiedPackage>> | null = null
  let remoteDir: string | null = null
  try {
    log?.('info', `WSL direct download failed; relaying verified ${fileName} from Windows`)
    downloaded = await downloadVerifiedPackage({
      version,
      fileName,
      expectedSha256,
      sources,
      userAgent: requests.userAgent,
      fetch: requests.fetch,
      signal,
      ...(tmpDir ? { tmpDir } : {}),
    })
    if (signal.aborted) return null

    // `transferArchiveCommand` wraps `sh -c '...'`, strip outer wrapper since pipeFileToWsl runs `sh -c`.
    const wrapped = transferArchiveCommand(fileName, expectedSha256)
    const inner =
      wrapped.startsWith("sh -c '") && wrapped.endsWith("'") ? wrapped.slice(7, -1) : wrapped
    const transfer = await pipeFileToWsl(program, distro, inner, downloaded.filePath, {
      timeoutMs,
      signal,
    })
    if (!transfer) return null
    if (transfer.code !== 0) return transfer

    const remoteArchive = parseTransferredArchive(transfer.stdout)
    if (!remoteArchive) {
      return {
        code: 1,
        stdout: transfer.stdout,
        stderr: transfer.stderr || 'kettu install: Could not confirm transferred archive in WSL\n',
        problem: null,
      }
    }
    remoteDir = path.posix.dirname(remoteArchive)
    const script = localArchiveInstallRun(version, checksums, remoteArchive, remoteDir, {
      noService,
    })
    const result = await runWsl(program, distro, script, { timeoutMs, signal })
    remoteDir = null
    return result
  } catch (error) {
    if (signal.aborted) return null
    return { code: 1, stdout: '', stderr: (error as Error).message, problem: null }
  } finally {
    if (downloaded) {
      await rm(downloaded.stageDir, { recursive: true, force: true }).catch(() => {})
    }
    if (remoteDir) {
      await runWsl(program, distro, `rm -rf -- ${quotePosix(remoteDir)}\n`, {
        timeoutMs: CLEANUP_TIMEOUT_MS,
      }).catch(() => {})
    }
  }
}

export function isWslDownloadFailure(run: WslRun): boolean {
  return isRemoteDownloadFailure({
    code: run.code,
    stdout: run.stdout,
    stderr: run.stderr,
    problem: null,
  })
}

export type WslPidListener = (pid: number, alive: boolean) => void

/**
 * Each encrypted channel to a local WSL 2 daemon via `wsl.exe -d <distro> --cd ~ --exec sh -c "... bridge <port>"`.
 * Direct twin of `SshForward`, speaking the same 2-byte length-prefixed `streamTransport`.
 */
export class WslForward {
  private stderr = ''
  private liveStderr: (() => string) | null = null
  private exitCode: number | null = null

  constructor(
    private readonly program: WslProgram,
    private readonly distro: string,
    private readonly onPid?: WslPidListener,
  ) {}

  private currentStderr(): string {
    const raw = this.liveStderr ? this.liveStderr() : this.stderr
    return raw.length > FORWARD_STDERR_CHARS ? raw.slice(-FORWARD_STDERR_CHARS) : raw
  }

  problem(): WslProblem | null {
    if (this.exitCode === -1) return 'missing'
    const text = this.currentStderr()
    if (text) return wslProblem(text)
    return null
  }

  detail(): string {
    return lastLines(this.currentStderr())
  }

  readonly connect = (address: DirectAddress, signal: AbortSignal): Promise<Transport> => {
    this.stderr = ''
    this.liveStderr = null
    this.exitCode = null
    return connectNativeWslForward({
      program: this.program,
      distro: this.distro,
      address,
      signal,
      maxStderrBytes: FORWARD_STDERR_BYTES,
      ...(this.onPid ? { onPid: this.onPid } : {}),
      onLiveStderr: (reader) => {
        this.liveStderr = reader
      },
      onExit: (status) => {
        this.exitCode = status.code
        this.stderr =
          status.stderr.length > FORWARD_STDERR_CHARS
            ? status.stderr.slice(-FORWARD_STDERR_CHARS)
            : status.stderr
      },
      onMissing: () => {
        this.exitCode = -1
      },
    })
  }
}

export const WSL_CIRCUIT_WINDOW_MS = 30_000
export const WSL_CIRCUIT_MAX_EXITS = 3
export const WSL_KEEPALIVE_STOP_TIMEOUT_MS = 5_000

export interface WslKeepaliveOptions {
  program: WslProgram
  distro: string
  /** True when the distribution has no systemd and Kettu directly supervises `kettu run`. */
  managedRun: boolean
  onPid?: WslPidListener
  /** Called once when the keepalive exits unexpectedly (not via `stop()`). */
  onUnexpectedExit?: (code: number | null, circuitTripped: boolean) => void
  now?: () => number
  platform?: NodeJS.Platform
}

interface GenerationTracking {
  pid: number
  aliveDelivered: boolean
  deadDelivered: boolean
  exited: boolean
}

/**
 * Maintains one lightweight hidden `wsl.exe` handle for an active local WSL 2 distribution:
 * - With systemd: `--exec /bin/sleep infinity` (prevents WSLService idle shutdown when terminals close).
 * - Without systemd (`managedRun`): `--exec sh -c "... exec \"$k\" run"` (supervises the daemon and keeps WSL alive).
 *
 * Stopping only kills this instance's own child process tree -- never `wsl --shutdown` / `--terminate`.
 * Includes an external-termination circuit breaker (3 unexpected exits within 30s).
 */
export class WslKeepalive {
  private readonly native: NativeWslKeepaliveHandle
  private readonly pending = new Map<number, Promise<void>>()
  private readonly generations = new Map<number, GenerationTracking>()

  constructor(private readonly options: WslKeepaliveOptions) {
    this.native = createNativeWslKeepalive(
      {
        program: options.program,
        distro: options.distro,
        managedRun: options.managedRun,
        circuitWindowMs: WSL_CIRCUIT_WINDOW_MS,
        circuitMaxExits: WSL_CIRCUIT_MAX_EXITS,
        useExternalClock: options.now !== undefined,
        ...(options.platform ? { platform: options.platform } : {}),
      },
      (event) => this.handleSpawn(event),
    )
  }

  get active(): boolean {
    return this.native.active
  }

  get isManagedRun(): boolean {
    return this.native.isManagedRun
  }

  get hasLiveChildren(): boolean {
    return this.native.hasLiveChildren
  }

  setManagedRun(managedRun: boolean): void {
    const generation = this.native.setManagedRun(managedRun)
    if (generation !== null) this.launch(generation)
  }

  /** Clears circuit-breaker history (called on explicit user wake or OS resume). */
  resetCircuit(): void {
    this.native.resetCircuit()
  }

  /** Ensures the keepalive handle is spawned and running. */
  ensure(): void {
    const generation = this.native.beginEnsure()
    if (generation !== null) this.launch(generation)
  }

  /** Releases ONLY Kettu's own `wsl.exe` keepalive process tree; never shuts down WSL. */
  stop(): void {
    this.native.stop()
  }

  /**
   * Stops the active keepalive handle (if any) and waits for all live child processes owned by
   * this instance to exit, bounded by `timeoutMs` so callers never hang.
   */
  async stopAndWait(timeoutMs: number = WSL_KEEPALIVE_STOP_TIMEOUT_MS): Promise<void> {
    this.stop()
    const snapshot = [...this.pending.values()]
    if (
      (snapshot.length === 0 && !this.native.hasLiveChildren) ||
      timeoutMs <= 0 ||
      Number.isNaN(timeoutMs)
    ) {
      return
    }
    const bounded = Number.isFinite(timeoutMs) ? Math.min(Math.trunc(timeoutMs), 0xffff_ffff) : null
    const drained = await this.native.waitForLiveExits(bounded)
    if (drained && snapshot.length > 0) {
      await Promise.all(snapshot)
    }
  }

  /** Resolves once every currently live child handle has exited. */
  async waitForLiveExits(): Promise<void> {
    const snapshot = [...this.pending.values()]
    if (snapshot.length === 0 && !this.native.hasLiveChildren) return
    await this.native.waitForLiveExits(null)
    if (snapshot.length > 0) {
      await Promise.all(snapshot)
    }
  }

  private handleSpawn(event: NativeWslKeepaliveSpawn): void {
    const state = this.generations.get(event.generation)
    if (!state || state.exited || state.aliveDelivered || event.pid <= 0) return
    state.pid = event.pid
    state.aliveDelivered = true
    this.options.onPid?.(event.pid, true)
  }

  private launch(generation: number): void {
    const state: GenerationTracking = {
      pid: 0,
      aliveDelivered: false,
      deadDelivered: false,
      exited: false,
    }
    this.generations.set(generation, state)
    const done = this.native.runGeneration(generation).then(
      (exit) => {
        state.exited = true
        if (exit.reportedAlive && exit.pid > 0) {
          state.pid = exit.pid
          if (!state.aliveDelivered) {
            state.aliveDelivered = true
            this.options.onPid?.(exit.pid, true)
          }
          if (!state.deadDelivered) {
            state.deadDelivered = true
            this.options.onPid?.(exit.pid, false)
          }
        }
        this.generations.delete(generation)
        this.pending.delete(generation)
        if (exit.unexpected) {
          const tripped = this.options.now
            ? this.native.recordUnexpectedExit(this.options.now())
            : exit.circuitTripped
          this.options.onUnexpectedExit?.(exit.code, tripped)
        }
      },
      () => {
        state.exited = true
        if (state.aliveDelivered && !state.deadDelivered && state.pid > 0) {
          state.deadDelivered = true
          this.options.onPid?.(state.pid, false)
        }
        this.generations.delete(generation)
        this.pending.delete(generation)
      },
    )
    this.pending.set(generation, done)
  }
}

export { SETUP_TIMEOUT_MS, INSTALL_TIMEOUT_MS }
