// GPUI live-service support for macOS file access permissions: Full Disk Access probing in a
// fresh child process, startup failure recovery classification, confined protected-attachment
// copying, single-file picker copy into per-session storage, and reopen manifest persistence.

import { execFile, spawn } from 'node:child_process'
import { access, readlink } from 'node:fs/promises'
import { homedir } from 'node:os'
import path from 'node:path'
import { promisify } from 'node:util'
import {
  isFileAccessCopiedFile,
  isFileAccessReopenItem,
  type FileAccessCopiedFile,
  type FileAccessReopenItem,
  type FileAccessStatus,
  type StartAccessRecovery,
} from '@shared/file-access'
import {
  copyFileToSessionAttachments,
  copyProtectedFileToDir,
  sessionCopiesRoot,
} from '../../../src/agent-host/file-access/copy'
import { probeFullDiskAccess as defaultProbeFullDiskAccess } from '../../../src/agent-host/file-access/probe'
import {
  clearFileAccessReopen,
  saveFileAccessReopen,
} from '../../../src/agent-host/file-access/reopen'
import { startAccessRecovery } from '../../../src/agent-host/file-access/start-recovery'

const execFileAsync = promisify(execFile)

export const FULL_DISK_ACCESS_PANE =
  'x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles'

const MAX_PATH_CHARS = 4_096
const MAX_SESSION_ID_CHARS = 128
const MAX_ERROR_CHARS = 240
const PICK_TIMEOUT_MS = 10 * 60_000
const OPEN_SETTINGS_TIMEOUT_MS = 15_000

const MAC_CHOOSE_FILE_SCRIPT = [
  'on run argv',
  '  set defaultPath to item 1 of argv',
  '  if defaultPath is not "" then',
  '    try',
  '      set pickedFile to choose file default location (POSIX file defaultPath)',
  '      return POSIX path of pickedFile',
  '    on error errMsg number errNum',
  '      if errNum is -128 then error errMsg number -128',
  '    end try',
  '  end if',
  '  set pickedFile to choose file',
  '  return POSIX path of pickedFile',
  'end run',
].join('\n')

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

function isSafeBoundedString(value: unknown, maxLen: number): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= maxLen &&
    !hasControlChars(value)
  )
}

export function sanitizeFileAccessError(raw: unknown, fallback: string): string {
  const message = raw instanceof Error ? raw.message : typeof raw === 'string' ? raw : ''
  const singleLine = message.replace(/[\r\n\t]+/g, ' ').trim()
  if (!singleLine || hasControlChars(singleLine)) return fallback
  return singleLine.length > MAX_ERROR_CHARS ? singleLine.slice(0, MAX_ERROR_CHARS) : singleLine
}

/** Normalizes a macOS executable path to its enclosing outermost `.app` bundle path, or null. */
export function kettuAppBundlePath(
  execPath: string = process.execPath,
  platform: NodeJS.Platform = process.platform,
): string | null {
  if (platform !== 'darwin' || !isSafeBoundedString(execPath, MAX_PATH_CHARS)) return null
  const normalized = path.posix.normalize(execPath.replace(/\\/g, '/'))
  const marker = normalized.toLowerCase().indexOf('.app/')
  if (marker >= 0) {
    return normalized.slice(0, marker + 4)
  }
  return normalized.toLowerCase().endsWith('.app') ? normalized : null
}

/** Opens macOS System Settings directly at Privacy & Security > Full Disk Access. */
export async function openFullDiskAccessSettings(deps?: {
  platform?: NodeJS.Platform
  openUrl?: (url: string) => Promise<void>
}): Promise<void> {
  const platform = deps?.platform ?? process.platform
  if (platform !== 'darwin') return
  if (deps?.openUrl) {
    await deps.openUrl(FULL_DISK_ACCESS_PANE)
    return
  }
  await execFileAsync('/usr/bin/open', [FULL_DISK_ACCESS_PANE], {
    timeout: OPEN_SETTINGS_TIMEOUT_MS,
  })
}

export interface PickFileOutcome {
  pickedPath?: string
  cancelled?: boolean
  error?: string
}

export interface PickAndCopyResult {
  copied?: FileAccessCopiedFile
  cancelled?: boolean
  error?: string
}

export interface LiveFileAccessHandlers {
  probe(): Promise<FileAccessStatus>
  pickAndCopy(params: {
    sessionId: string
    defaultPath: string
    signal?: AbortSignal
  }): Promise<PickAndCopyResult>
  copyProtected(params: {
    sourcePath: string
    destDir: string
  }): Promise<{ copiedPath: string | null; error?: string }>
  reopen(item: FileAccessReopenItem): Promise<{ ok: boolean; error?: string }>
}

export interface LiveFileAccessOptions {
  userDataPath: string
  platform?: NodeJS.Platform
  homeDir?: string
  execPath?: string
  probeFullDiskAccess?: () => Promise<FileAccessStatus>
  pickFile?: (options: { defaultPath: string; signal?: AbortSignal }) => Promise<PickFileOutcome>
  copyFileToSession?: typeof copyFileToSessionAttachments
  copyProtectedFile?: typeof copyProtectedFileToDir
  saveReopen?: typeof saveFileAccessReopen
  clearReopen?: typeof clearFileAccessReopen
  reopenApp?: (bundlePath: string | null) => Promise<boolean> | boolean
  readlink?: (target: string) => Promise<string>
  accessPath?: (target: string) => Promise<void>
  spawnDetached?: (command: string, args: readonly string[]) => boolean
}

function defaultSpawnDetached(command: string, args: readonly string[]): boolean {
  try {
    const child = spawn(command, [...args], {
      detached: true,
      stdio: 'ignore',
    })
    child.unref()
    return true
  } catch {
    return false
  }
}

async function defaultMacPickFile(options: {
  defaultPath: string
  signal?: AbortSignal
}): Promise<PickFileOutcome> {
  try {
    const { stdout } = await execFileAsync(
      '/usr/bin/osascript',
      ['-e', MAC_CHOOSE_FILE_SCRIPT, '--', options.defaultPath],
      {
        timeout: PICK_TIMEOUT_MS,
        encoding: 'utf8',
        signal: options.signal,
      },
    )
    const pickedPath = stdout.trim()
    if (!pickedPath) return { cancelled: true }
    return { pickedPath }
  } catch (error) {
    const err = error as NodeJS.ErrnoException & { stderr?: string; killed?: boolean }
    const detail = `${err.stderr ?? ''} ${err.message ?? ''}`
    if (
      err.name === 'AbortError' ||
      err.code === 'ABORT_ERR' ||
      /\(-128\)|User canceled/i.test(detail)
    ) {
      return { cancelled: true }
    }
    return { error: sanitizeFileAccessError(error, 'Could not open file chooser.') }
  }
}

function isConfinedDestDir(userDataPath: string, destDir: string): boolean {
  if (!isSafeBoundedString(destDir, MAX_PATH_CHARS) || !path.isAbsolute(destDir)) return false
  const allowedRoot = path.resolve(userDataPath, 'attachments', 'sent')
  const resolvedDest = path.resolve(destDir)
  return resolvedDest === allowedRoot || resolvedDest.startsWith(`${allowedRoot}${path.sep}`)
}

/**
 * Coordinates macOS Full Disk Access status, recovery classification, confined protected-file
 * copying, single-file picker copy, and reopen persistence for a live GPUI desktop profile.
 */
export class LiveFileAccess {
  private readonly userDataPath: string
  private readonly platform: NodeJS.Platform
  private readonly homeDir: string
  private readonly execPath: string
  private readonly probeFn: () => Promise<FileAccessStatus>
  private readonly pickFileFn: (options: {
    defaultPath: string
    signal?: AbortSignal
  }) => Promise<PickFileOutcome>
  private readonly copyFileToSessionFn: typeof copyFileToSessionAttachments
  private readonly copyProtectedFileFn: typeof copyProtectedFileToDir
  private readonly saveReopenFn: typeof saveFileAccessReopen
  private readonly clearReopenFn: typeof clearFileAccessReopen
  private readonly reopenAppFn?: (bundlePath: string | null) => Promise<boolean> | boolean
  private readonly readlinkFn: (target: string) => Promise<string>
  private readonly accessPathFn: (target: string) => Promise<void>
  private readonly spawnDetachedFn: (command: string, args: readonly string[]) => boolean
  private grantedThisRun = false

  constructor(options: LiveFileAccessOptions) {
    if (!isSafeBoundedString(options.userDataPath, MAX_PATH_CHARS)) {
      throw new Error('Invalid userDataPath for LiveFileAccess')
    }
    this.userDataPath = path.resolve(options.userDataPath)
    this.platform = options.platform ?? process.platform
    this.homeDir = options.homeDir ?? homedir()
    this.execPath = options.execPath ?? process.execPath
    this.probeFn =
      options.probeFullDiskAccess ??
      (() => defaultProbeFullDiskAccess({ platform: this.platform, homeDir: this.homeDir }))
    this.pickFileFn = options.pickFile ?? defaultMacPickFile
    this.copyFileToSessionFn = options.copyFileToSession ?? copyFileToSessionAttachments
    this.copyProtectedFileFn = options.copyProtectedFile ?? copyProtectedFileToDir
    this.saveReopenFn = options.saveReopen ?? saveFileAccessReopen
    this.clearReopenFn = options.clearReopen ?? clearFileAccessReopen
    this.reopenAppFn = options.reopenApp
    this.readlinkFn = options.readlink ?? ((target) => readlink(target))
    this.accessPathFn = options.accessPath ?? ((target) => access(target))
    this.spawnDetachedFn = options.spawnDetached ?? defaultSpawnDetached
  }

  /** Whether Full Disk Access was observed granted earlier in this process run. */
  wasGrantedThisRun(): boolean {
    return this.grantedThisRun
  }

  /** Probes macOS Full Disk Access from a freshly spawned child process. */
  async probeFullDiskAccess(): Promise<FileAccessStatus> {
    if (this.platform !== 'darwin') return 'unknown'
    try {
      const status = await this.probeFn()
      if (status === 'granted') {
        this.grantedThisRun = true
        return 'granted'
      }
      if (status === 'denied') return 'denied'
      return 'unknown'
    } catch {
      return 'unknown'
    }
  }

  /** What fixes an agent start that failed with `error`; null when macOS privacy did not block it. */
  recoveryForFailedStart(error: string): Promise<StartAccessRecovery | null> {
    return startAccessRecovery(error, {
      platform: this.platform,
      homeDir: this.homeDir,
      readlink: this.readlinkFn,
      status: () => this.probeFullDiskAccess(),
      grantedBefore: () => this.grantedThisRun,
    })
  }

  private async resolveDefaultPath(targetPath: string): Promise<string> {
    if (!targetPath || !isSafeBoundedString(targetPath, MAX_PATH_CHARS)) {
      return this.homeDir
    }
    const reachable = await this.accessPathFn(targetPath).then(
      () => true,
      () => false,
    )
    if (reachable) return targetPath
    let current = path.dirname(targetPath)
    for (let i = 0; i < 6 && current && current !== '/' && current !== path.dirname(current); i++) {
      const ok = await this.accessPathFn(current).then(
        () => true,
        () => false,
      )
      if (ok) return current
      current = path.dirname(current)
    }
    return this.homeDir
  }

  /**
   * Opens the native single-file chooser near `defaultPath` and copies the selected file into
   * the session's confined attachment storage directory.
   */
  async pickAndCopyFile(options: {
    sessionId: string
    defaultPath: string
    signal?: AbortSignal
  }): Promise<PickAndCopyResult> {
    if (this.platform !== 'darwin') {
      return { error: 'Only available on macOS.' }
    }
    if (!isSafeBoundedString(options.sessionId, MAX_SESSION_ID_CHARS)) {
      return { error: 'Invalid session id.' }
    }
    const resolvedDefault = await this.resolveDefaultPath(options.defaultPath)
    if (options.signal?.aborted) return { cancelled: true }

    let picked: PickFileOutcome
    try {
      picked = await this.pickFileFn({
        defaultPath: resolvedDefault,
        signal: options.signal,
      })
    } catch (error) {
      return { error: sanitizeFileAccessError(error, 'Could not open file chooser.') }
    }
    if (options.signal?.aborted || picked.cancelled) {
      return { cancelled: true }
    }
    if (picked.error) {
      return { error: sanitizeFileAccessError(picked.error, 'Could not open file chooser.') }
    }
    const pickedPath = picked.pickedPath
    if (!isSafeBoundedString(pickedPath, MAX_PATH_CHARS) || !path.isAbsolute(pickedPath)) {
      return { cancelled: true }
    }
    try {
      const copied = await this.copyFileToSessionFn({
        sourcePath: pickedPath,
        userDataPath: this.userDataPath,
        sessionId: options.sessionId,
      })
      if (!isFileAccessCopiedFile(copied)) {
        return { error: 'Could not copy selected file.' }
      }
      return { copied }
    } catch (error) {
      return { error: sanitizeFileAccessError(error, 'Could not copy selected file.') }
    }
  }

  /** Copies a protected path-only attachment into the profile's confined sent directory. */
  async copyProtectedAttachment(
    sourcePath: string,
    destDir: string,
  ): Promise<{ copiedPath: string | null; error?: string }> {
    if (
      !isSafeBoundedString(sourcePath, MAX_PATH_CHARS) ||
      !path.isAbsolute(sourcePath) ||
      !isConfinedDestDir(this.userDataPath, destDir)
    ) {
      return { copiedPath: null, error: 'Invalid protected attachment copy target.' }
    }
    try {
      const result = await this.copyProtectedFileFn({ sourcePath, destDir })
      return { copiedPath: result.copiedPath }
    } catch (error) {
      return {
        copiedPath: null,
        error: sanitizeFileAccessError(error, 'Could not copy protected file.'),
      }
    }
  }

  /**
   * Atomically persists `file-access-reopen.json` into the profile and triggers app reopen on
   * macOS. Rolls back the persisted file when relaunch is unavailable or fails.
   */
  async reopenForFileAccess(item: FileAccessReopenItem): Promise<{ ok: boolean; error?: string }> {
    if (this.platform !== 'darwin') {
      return { ok: false, error: 'Only available on macOS.' }
    }
    if (!isFileAccessReopenItem(item)) {
      return { ok: false, error: 'Invalid reopen request.' }
    }
    try {
      const saved = await this.saveReopenFn(this.userDataPath, [item])
      if (!saved) {
        return { ok: false, error: 'Could not save reopen state.' }
      }
    } catch (error) {
      return {
        ok: false,
        error: sanitizeFileAccessError(error, 'Could not save reopen state.'),
      }
    }

    const bundlePath = kettuAppBundlePath(this.execPath, this.platform)
    try {
      let ok = false
      if (this.reopenAppFn) {
        ok = (await this.reopenAppFn(bundlePath)) === true
      } else if (bundlePath) {
        const exists = await this.accessPathFn(bundlePath).then(
          () => true,
          () => false,
        )
        if (exists) {
          ok = this.spawnDetachedFn('/usr/bin/open', ['-n', '-a', bundlePath])
        }
      }
      if (!ok) {
        await this.clearReopenFn(this.userDataPath).catch(() => {})
        return {
          ok: false,
          error: 'Restart Kettu manually to apply Full Disk Access.',
        }
      }
      return { ok: true }
    } catch (error) {
      await this.clearReopenFn(this.userDataPath).catch(() => {})
      return {
        ok: false,
        error: sanitizeFileAccessError(error, 'Could not reopen Kettu.'),
      }
    }
  }

  /** Returns the confined per-session copy root under this profile (useful for diagnostics/tests). */
  copiesRoot(): string {
    return sessionCopiesRoot(this.userDataPath)
  }

  /** Adapts this instance to `LiveDesktopCallsOptions['fileAccess']`. */
  asDesktopHandlers(): LiveFileAccessHandlers {
    return {
      probe: () => this.probeFullDiskAccess(),
      pickAndCopy: (params) => this.pickAndCopyFile(params),
      copyProtected: ({ sourcePath, destDir }) => this.copyProtectedAttachment(sourcePath, destDir),
      reopen: (item) => this.reopenForFileAccess(item),
    }
  }
}
