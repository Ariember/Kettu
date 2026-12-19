// Local-only Settings actions. Ordinary settings patches and AgentHost reads
// never expose executable paths or allow a program to be set.
import { stat } from 'node:fs/promises'
import { resolve } from 'node:path'
import type { GitTools } from '@shared/git'
import type { SettingsFile } from '@shared/settings'
import { isDesktopAppBinary } from '../../../src/agent-host/desktop-app-binary'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import { isExecutableFile } from '../../../src/host-services/executable'
import {
  mergeSettings,
  validateSettingsPatch,
  withShellPath,
} from '../../../src/host-services/settings-schema'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

interface DeveloperPaths {
  shellPath: string | null
  worktreeRoot: string | null
}

export function developerPaths(settings: SettingsFile): DeveloperPaths {
  return {
    shellPath: settings.terminal.shellPath ?? null,
    worktreeRoot: settings.git.worktreeRoot,
  }
}

function checkedPath(path: unknown): string | null {
  if (path === null) return null
  if (
    typeof path !== 'string' ||
    path.length > 4096 ||
    /[\p{Cc}\ud800-\udfff]/u.test(path) ||
    !isAbsolutePath(path, process.platform) ||
    path.split(/[\\/]/).includes('..')
  ) {
    throw new PreviewError('invalid_request')
  }
  return resolve(path)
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
