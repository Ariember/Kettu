import { createRequire } from 'node:module'
import { basename, dirname, join } from 'node:path'
import type { NativeSshKernel } from '../remote-host/native-ssh'
import type { NativeStreamKernel } from '../remote-host/native-stream'
import type { PorcelainStatusSnapshot } from './git/parse'
import type { NativeSqliteKernel } from './native-sqlite'
import type { NativeWatchKernel } from './native-watch'
import type { NativeCommandKernel } from './ssh/native-command'

// Set only by the desktop live build. Source tests, the daemon and isolated
// previews have no native dependency. A broken desktop bundle must fail loudly.
declare const __KETTU_HOST_KERNEL__: boolean
declare const __KETTU_DEV_KERNEL__: boolean
export const nativeHost = typeof __KETTU_HOST_KERNEL__ !== 'undefined' && __KETTU_HOST_KERNEL__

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

export interface ScreenHandle {
  readonly base: number
  write(text: string): string[]
  resize(cols: number, rows: number): void
  page(start: number, count: number, styled: boolean): string
}

export interface HostKernel
  extends
    NativeSqliteKernel,
    NativeWatchKernel,
    NativeSshKernel,
    NativeStreamKernel,
    NativeCommandKernel {
  lockProfile(file: string): Promise<{ close(): Promise<void> } | null>
  runTask(method: string, input: string, stdout?: string): Promise<string>
  parseStatus(output: string, fingerprintLimit?: number): Promise<PorcelainStatusSnapshot>
  compactEdit(before: string, after: string): Promise<string | null>
  compactEditSync(before: string, after: string): string | null
  spawnPty(
    file: string,
    args: string[],
    cwd: string,
    env: Record<string, string>,
    cols: number,
    rows: number,
  ): Promise<PtyHandle>
  NativeScreen: new (cols: number, rows: number, history: number) => ScreenHandle
}

let binding: HostKernel | undefined

export function hostKernel(): HostKernel {
  if (!nativeHost) throw new Error('The native host kernel is not bundled with this host')
  if (!binding) {
    // Both entry points and lazy chunks live in the same immutable bundle.
    const root = basename(__dirname) === 'chunks' ? dirname(__dirname) : __dirname
    const dev = typeof __KETTU_DEV_KERNEL__ !== 'undefined' && __KETTU_DEV_KERNEL__
    binding = createRequire(__filename)(
      join(root, dev ? 'kettu-host.cjs' : 'kettu-host.node'),
    ) as HostKernel
  }
  return binding
}

export function normalizeProcessEnv(env?: NodeJS.ProcessEnv): Record<string, string> | null {
  // Inherit in Rust so the host environment needn't cross the JS boundary.
  if (!env || env === process.env) return null
  const out: Record<string, string> = Object.create(null)
  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) continue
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
): Promise<T> | undefined {
  if (!nativeHost) return undefined
  return hostKernel()
    .runTask(method, JSON.stringify(input), stdout)
    .then((json) => JSON.parse(json) as T)
}
