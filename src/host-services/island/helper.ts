// Adapted from Kettu upstream src/main/island/helper.ts (https://github.com/KettuAI/kettu).
// Copyright (c) KettuAI contributors. Licensed under the project LICENSE.
//
// macOS Dynamic Island native Swift helper launcher (Tier 3 plugin `sh.kettu.dynamic-island`).
// Runs strictly from the managed versioned directory resolved by `ClientNativePluginHost`;
// returns null on non-macOS platforms, when uninstalled, or when the binary is not executable.
// Environment variables are stripped to a minimal macOS allowlist so user/agent secrets never leak.

import { spawn } from 'node:child_process'
import { constants } from 'node:fs'
import { access } from 'node:fs/promises'
import process from 'node:process'
import { sanitizedNativeEnv } from '../native-plugins/host'
import type { HelperProcess } from './bridge'

export interface SpawnIslandHelperOptions {
  /**
   * Managed binary resolver injected by `ClientNativePluginHost`.
   * Returning null (not installed or uninstalled) refuses launch immediately.
   */
  resolveBinary: () => string | null
  /** Target platform override for isolated tests; defaults to `process.platform`. */
  platform?: NodeJS.Platform
  /** Only allow `KETTU_ISLAND_DEBUG` passthrough in non-packaged development builds. */
  allowDebugEnv?: boolean
  /** Test-only override for checking executable permissions. */
  accessCheck?: (file: string) => Promise<void>
  /** Test-only override for `child_process.spawn`. */
  spawnProcess?: typeof spawn
}

function helperEnv(allowDebugEnv: boolean): NodeJS.ProcessEnv {
  return sanitizedNativeEnv({
    platform: 'darwin',
    allowDebugEnvKeys: allowDebugEnv ? ['KETTU_ISLAND_DEBUG'] : [],
  })
}

/**
 * Spawns the managed Dynamic Island native helper on macOS.
 * Returns null on non-macOS platforms, when no binary is installed, or when access fails.
 */
export async function spawnIslandHelper(
  options: SpawnIslandHelperOptions,
): Promise<HelperProcess | null> {
  const platform = options.platform ?? process.platform
  if (platform !== 'darwin') return null
  const file = options.resolveBinary()
  if (!file) return null
  try {
    if (options.accessCheck) {
      await options.accessCheck(file)
    } else {
      await access(file, constants.X_OK)
    }
  } catch {
    return null
  }
  const spawnFn = options.spawnProcess ?? spawn
  const child = spawnFn(file, [], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: helperEnv(options.allowDebugEnv === true),
  })
  const exits: ((code: number | null, signal: string | null) => void)[] = []
  let exited = false
  const exit = (code: number | null, signal: string | null): void => {
    if (exited) return
    exited = true
    for (const listener of exits) listener(code, signal)
  }
  child.on('exit', (code, signal) => exit(code, signal))
  // A binary that cannot start emits `error` rather than `exit`.
  child.on('error', () => exit(null, 'error'))
  // Suppress broken-pipe errors if a write races with helper exit.
  child.stdin.on('error', () => undefined)
  child.stderr.setEncoding('utf8')
  return {
    write: (line) => {
      if (!child.stdin.destroyed) child.stdin.write(line)
    },
    unread: () => child.stdin.writableLength,
    onStdout: (listener) => {
      child.stdout.on('data', (chunk: Buffer) => listener(chunk))
    },
    onStderr: (listener) => {
      child.stderr.on('data', (text: string) => listener(text))
    },
    onExit: (listener) => {
      exits.push(listener)
    },
    kill: () => {
      if (!exited) child.kill('SIGKILL')
    },
  }
}
