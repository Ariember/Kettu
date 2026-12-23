// Local-only Settings actions. Ordinary settings patches and AgentHost reads
// never expose executable paths or allow a program to be set.
import { stat } from 'node:fs/promises'
import path from 'node:path'
import { isHarnessId, isRetiredHarness, type HarnessId } from '@shared/agents'
import type { GitTools } from '@shared/git'
import type { Platform } from '@shared/platform'
import type { SettingsFile } from '@shared/settings'
import { isDesktopAppBinary } from '../../../src/agent-host/desktop-app-binary'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import { isExecutableFile } from '../../../src/host-services/executable'
import {
  mergeSettings,
  validateSettingsPatch,
  withAgentBinary,
  withShellPath,
} from '../../../src/host-services/settings-schema'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

const MAX_PROGRAM_PATH_CHARS = 32_767

interface DeveloperPaths {
  shellPath: string | null
  worktreeRoot: string | null
}

export type AgentBinaryMap = Partial<Record<HarnessId, string>>

export function developerPaths(settings: SettingsFile): DeveloperPaths {
  return {
    shellPath: settings.terminal.shellPath ?? null,
    worktreeRoot: settings.git.worktreeRoot,
  }
}

export function agentBinaries(settings: SettingsFile): AgentBinaryMap {
  const out: AgentBinaryMap = {}
  for (const [key, entry] of Object.entries(settings.agents)) {
    if (!isHarnessId(key) || isRetiredHarness(key) || key === 'fake-agent') continue
    if (typeof entry?.binaryPath === 'string' && entry.binaryPath.length > 0) {
      out[key] = entry.binaryPath
    }
  }
  return out
}

export function stripAgentBinaries(agents: SettingsFile['agents']): SettingsFile['agents'] {
  const out: SettingsFile['agents'] = {}
  for (const [key, entry] of Object.entries(agents)) {
    if (!entry) continue
    const rest = { ...entry }
    delete rest.binaryPath
    if (Object.keys(rest).length > 0) {
      out[key as HarnessId] = rest
    }
  }
  return out
}

function checkedAbsolutePath(
  raw: unknown,
  platform: Platform,
  maxChars: number,
  errorCode: 'invalid_request' | 'invalid_path',
): string | null {
  if (raw === null) return null
  if (
    typeof raw !== 'string' ||
    raw.length === 0 ||
    raw.length > maxChars ||
    /[\p{Cc}\ud800-\udfff]/u.test(raw) ||
    !isAbsolutePath(raw, platform) ||
    raw.split(/[\\/]/).includes('..')
  ) {
    throw new PreviewError(errorCode)
  }
  return (platform === 'win32' ? path.win32 : path.posix).resolve(raw)
}

function checkedPath(raw: unknown): string | null {
  return checkedAbsolutePath(raw, process.platform, 4096, 'invalid_request')
}

export function loadAgentBinaries(
  settings: SettingsFile,
  raw: unknown,
  platform: Platform = process.platform,
): SettingsFile {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new PreviewError('host_start_failed')
  }
  let next = settings
  try {
    for (const [key, value] of Object.entries(raw)) {
      if (!isHarnessId(key) || isRetiredHarness(key) || key === 'fake-agent') {
        throw new PreviewError('host_start_failed')
      }
      const resolved = checkedAbsolutePath(value, platform, MAX_PROGRAM_PATH_CHARS, 'invalid_path')
      if (resolved === null) throw new PreviewError('host_start_failed')
      next = withAgentBinary(next, key, resolved)
    }
  } catch {
    throw new PreviewError('host_start_failed')
  }
  return next
}

export async function validateAgentProgramPath(
  rawPath: unknown,
  platform: Platform = process.platform,
): Promise<string> {
  const resolved = checkedAbsolutePath(rawPath, platform, MAX_PROGRAM_PATH_CHARS, 'invalid_path')
  if (resolved === null) throw new PreviewError('invalid_path')
  if (
    !(await isExecutableFile(resolved, platform, { allowNodeScripts: true })) ||
    (await isDesktopAppBinary(resolved, platform))
  ) {
    throw new PreviewError('invalid_path')
  }
  return resolved
}

export function withSelectedAgentBinary(
  settings: SettingsFile,
  harnessId: HarnessId,
  binaryPath: string,
): SettingsFile {
  return withAgentBinary(settings, harnessId, binaryPath)
}

export function withClearedAgentBinary(settings: SettingsFile, harnessId: HarnessId): SettingsFile {
  return mergeSettings(
    settings,
    validateSettingsPatch({ agents: { [harnessId]: { binaryPath: null } } }),
  )
}

function withPath(
  settings: SettingsFile,
  field: keyof DeveloperPaths,
  path: string | null,
): SettingsFile {
  if (field === 'shellPath' && path !== null) return withShellPath(settings, path)
  return mergeSettings(
    settings,
    validateSettingsPatch(
      field === 'shellPath' ? { terminal: { shellPath: null } } : { git: { worktreeRoot: path } },
    ),
  )
}

// A removable drive may be disconnected on startup. Re-check availability
// when actually starting a shell or creating a worktree, not on profile load.
export function loadDeveloperPaths(settings: SettingsFile, raw: unknown): SettingsFile {
  if (
    !raw ||
    typeof raw !== 'object' ||
    !('shellPath' in raw) ||
    !('worktreeRoot' in raw) ||
    Object.keys(raw).length !== 2
  ) {
    throw new PreviewError('host_start_failed')
  }
  try {
    return withPath(
      withPath(settings, 'shellPath', checkedPath(raw.shellPath)),
      'worktreeRoot',
      checkedPath(raw.worktreeRoot),
    )
  } catch {
    throw new PreviewError('host_start_failed')
  }
}

export async function pickDeveloperPath(
  settings: LiveSettings,
  data: Record<string, unknown>,
): Promise<DeveloperPaths> {
  const { field } = data
  if (
    Object.keys(data).length !== 3 ||
    !Object.hasOwn(data, 'path') ||
    (field !== 'shellPath' && field !== 'worktreeRoot')
  ) {
    throw new PreviewError('invalid_request')
  }
  const path = checkedPath(data.path)
  if (path !== null) {
    if (field === 'shellPath') {
      if (
        !(await isExecutableFile(path, process.platform)) ||
        (await isDesktopAppBinary(path, process.platform))
      ) {
        throw new PreviewError('invalid_request')
      }
    } else {
      const info = await stat(path).catch(() => {
        throw new PreviewError('not_found')
      })
      if (!info.isDirectory()) throw new PreviewError('invalid_request')
    }
  }
  await settings.mutate((current) => withPath(current, field, path))
  return developerPaths(await settings.readTrustedSnapshot())
}

// Limit the response to display fields. In particular never send arbitrary
// command output, executable paths, or the other CLI's per-host accounts.
export function projectGitTools({ git, gh }: GitTools) {
  if (
    typeof git?.found !== 'boolean' ||
    !['not-installed', 'signed-out', 'ready'].includes(gh?.state)
  ) {
    throw new PreviewError('request_failed')
  }
  return {
    gitFound: git.found,
    gitVersion:
      git.found && typeof git.version === 'string' && /^\d[\w.+-]{0,63}$/.test(git.version)
        ? git.version
        : null,
    ghState: gh.state,
    ghVersion:
      gh.state === 'ready' && typeof gh.version === 'string' && /^\d[\w.+-]{0,63}$/.test(gh.version)
        ? gh.version
        : null,
    ghAccount:
      gh.state === 'ready' &&
      typeof gh.account === 'string' &&
      /^[a-zA-Z0-9][a-zA-Z0-9-]{0,38}$/.test(gh.account)
        ? gh.account
        : null,
  }
}
