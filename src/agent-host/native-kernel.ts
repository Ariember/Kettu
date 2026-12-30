import { createRequire } from 'node:module'
import { basename, dirname, resolve } from 'node:path'
import type { ClipboardText } from '@shared/remote-desktop-clipboard'
import type { NativeStateFileKernel } from '../host-services/json-file'
import type { NativeExportWriteKernel } from '../host-services/native-export-write'
import type { NativeRemoteCodecKernel } from '../remote-host/native-codec'
import type { NativeInboxKernel } from '../remote-host/native-inbox'
import type { NativeSshKernel } from '../remote-host/native-ssh'
import type { NativeStreamKernel } from '../remote-host/native-stream'
import type { NativeTransferKernel } from '../remote-host/native-transfer'
import type { NativeWslKernel } from '../remote-host/native-wsl'
import type { NativeZipStreamKernel } from '../remote-host/native-zip-stream'
import type { NativeTerminalProcessKernel } from '../terminal-host/native-process'
import type { SendLedgerKernel } from './native-send-ledger'
import type { SendRecoveryKernel } from './native-send-recovery'
import type { TurnDispatchKernel } from './native-turn-dispatch'
import type { TurnLifecycleKernel } from './native-turn-lifecycle'
import type { NativeAgyMetadataKernel } from './acp/agy-proto'
import type { PorcelainStatusSnapshot } from './git/parse'
import type { NativeMcpConfigKernel } from './marketplace/mcp-config'
import type { NativeArchiveKernel } from './native-archive'
import type { NativeExecKernel } from './native-exec'
import type { NativeFileIoKernel } from './native-file-io'
import type { NativeSqliteKernel } from './native-sqlite'
import type { NativeTurnUndoKernel } from './native-turn-undo'
import type { NativeWatchKernel } from './native-watch'
import type { NativeZipKernel } from './native-zip'
import type { NativeZipWriteKernel } from './native-zip-write'
import type { NativeMessageDiffKernel } from './search/native-diff'
import type { NativeSearchKernel } from './search/native-search'
import type { RegistryEnvironment } from './shell-env'
import type { NativeCommandKernel } from './ssh/native-command'
import type { CompactDiffOptions } from './threads/native-diff'
import type { NativeUsageKernel } from './usage/native-lines'
import type { NativeUsageRecordsKernel } from './usage/native-records'
import type { NativeUsageStatsKernel } from './usage/native-stats'
import type { NativeWorktreeKernel } from './worktrees/native'

// Test bundles and Windows development hosts load an immutable build outside
// their disposable directories. Shipped hosts always load the adjacent addon.
declare const __KETTU_KERNEL_FILE__: string

interface PtyHandle {
  readonly pid: number
  readonly ptsName?: string | null
  readonly process?: string | null
  listen(listener: (event: Uint8Array | number) => void): void
  write(text: string): void
  resize(cols: number, rows: number): void
  pause(): void
  resume(): void
  kill(): void
}

export interface AgentDecoder {
  // A null record marks the point where a single oversized message was dropped.
  push(bytes: Uint8Array): (string | null)[]
  finish(): (string | null)[]
}

export interface ScreenHandle {
  readonly base: number
  write(text: string): string[]
  resize(cols: number, rows: number): void
  page(start: number, count: number, styled: boolean): string
}

export interface HostKernel
  extends
    NativeAgyMetadataKernel,
    SendLedgerKernel,
    SendRecoveryKernel,
    TurnDispatchKernel,
    TurnLifecycleKernel,
    NativeArchiveKernel,
    NativeZipKernel,
    NativeZipWriteKernel,
    NativeZipStreamKernel,
    NativeExportWriteKernel,
    NativeExecKernel,
    NativeFileIoKernel,
    NativeTurnUndoKernel,
    NativeWorktreeKernel,
    NativeStateFileKernel,
    NativeSqliteKernel,
    NativeWatchKernel,
    NativeMessageDiffKernel,
    NativeSearchKernel,
    NativeMcpConfigKernel,
    NativeUsageKernel,
    NativeUsageRecordsKernel,
    NativeUsageStatsKernel,
    NativeSshKernel,
    NativeStreamKernel,
    NativeTransferKernel,
    NativeInboxKernel,
    NativeRemoteCodecKernel,
    NativeWslKernel,
    NativeTerminalProcessKernel,
    NativeCommandKernel {
  lockProfile(file: string): Promise<{ close(): Promise<void> } | null>
  runTask(method: string, input: string, stdout?: string, numstat?: string | null): Promise<string>
  parseStatus(output: string, fingerprintLimit?: number): Promise<PorcelainStatusSnapshot>
  sha256(data: Buffer): Promise<string>
  crc32Update(crc: number, chunk: Uint8Array): number
  windowsCodePages(): number[]
  windowsEnvironment(): Promise<RegistryEnvironment>
  monitorPower(listener: (state: 'suspend' | 'resume') => void): { close(): void }
  setIdleSleepBlocked(active: boolean): void
  remoteDesktopClipboard(
    text?: string,
    signal?: AbortSignal,
  ): Promise<ClipboardText | { kind: 'busy' } | { kind: 'written' }>
  dpapiProtect(data: Buffer): Promise<Buffer>
  dpapiUnprotect(data: Buffer): Promise<Buffer>
  encodeEntryJson(json: string): string | null
  decodeEntryJson(raw: string): string | null
  compactEdit(before: string, after: string): Promise<string | null>
  compactEditSync(before: string, after: string, options?: CompactDiffOptions): string | null
  diffCounts(before: string, after: string): { added: number; removed: number } | null
  pdfPreview(bytes: Buffer): Promise<{
    version: string
    encrypted: boolean
    pageCount: number
    title: string[]
    author: string[]
    pages: string[][]
    truncated: boolean
  } | null>
  fileDiffPreview(
    before: string,
    after: string,
    context: number,
    maxHunks: number,
    maxLines: number,
  ): Promise<string | null>
  spawnPty(
    file: string,
    args: string[],
    cwd: string,
    env: Record<string, string>,
    cols: number,
    rows: number,
  ): Promise<PtyHandle>
  NativeAgentDecoder: new (protocol: 'jsonl' | 'acp' | 'sse', maxBytes: number) => AgentDecoder
  NativeScreen: new (cols: number, rows: number, history: number) => ScreenHandle
}

let binding: HostKernel | undefined

export function hostKernel(): HostKernel {
  if (!binding) {
    const file = typeof __filename === 'string' ? __filename : import.meta.filename
    const dir = dirname(file)
    const root = basename(dir) === 'chunks' ? dirname(dir) : dir
    const name =
      typeof __KETTU_KERNEL_FILE__ === 'string' ? __KETTU_KERNEL_FILE__ : 'kettu-host.node'
    binding = createRequire(file)(resolve(root, name)) as HostKernel
  }
  return binding
}

export function normalizeProcessEnv(env?: NodeJS.ProcessEnv): Record<string, string> | null {
  // Inherit in Rust so the host environment needn't cross the JS boundary.
  if (!env || env === process.env) return null
  const out: Record<string, string> = Object.create(null)
  for (const [key, value] of Object.entries(env)) {
    // Windows can inherit hidden drive-directory entries such as "=C:".
    // They are not variables that Rust's Command::env can set.
    if (value === undefined || (process.platform === 'win32' && key.startsWith('='))) continue
    out[key] = value
  }
  return out
}

// Pass large NUL-delimited stdout verbatim. JSON escaping each record on the
// main thread can cost more than the actual parsing.
export function nativeTask<T>(
  method: string,
  input: unknown,
  stdout?: string,
  numstat?: string | null,
): Promise<T> {
  return hostKernel()
    .runTask(method, JSON.stringify(input), stdout, numstat)
    .then((json) => JSON.parse(json) as T)
}
