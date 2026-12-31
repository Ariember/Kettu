// Local OS file actions for GPUI desktop (native system trash and file manager reveal).
// Passes paths strictly through stdin/protocol data on Windows and macOS, uses trusted
// absolute system tool paths, hides Windows helper windows, never opens or executes files,
// and never falls back to rm/unlink or silent permanent deletion.
import { execFile } from 'node:child_process'
import { constants as fsConstants } from 'node:fs'
import { access, lstat } from 'node:fs/promises'
import path from 'node:path'

import trashScripts from '../../host-kernel/core/src/desktop/files/trash-scripts.json'

export const TRASH_UNAVAILABLE = 'This computer has no trash that Oinas can use.'
export const INVALID_TRASH_PATHS = 'Not a list of absolute paths.'
export const TRASH_FAILED = 'Could not move the item to the system trash.'
export const TRASH_TIMED_OUT = 'Moving the item to the system trash timed out.'
export const TRASH_TOO_LARGE = 'This item is too large for the system trash.'
export const TRASH_NOT_FOUND = 'The item could not be found.'

export const MAX_TRASH_PATHS = 256
export const MAX_LOCAL_PATH_LENGTH = 4096
export const WINDOWS_TRASH_MAX_PATH_LENGTH = 248
export const DEFAULT_TRASH_TIMEOUT_MS = 30_000
export const DEFAULT_REVEAL_TIMEOUT_MS = 10_000

const MAX_COMMAND_OUTPUT_BYTES = 64 * 1024
const TRASH_OK_SENTINEL = 'KETTU_TRASH_OK'
const REVEAL_OK_SENTINEL = 'KETTU_REVEAL_OK'
const OPEN_OK_SENTINEL = 'KETTU_OPEN_OK'
const ERROR_PREFIX = 'KETTU_ERR:'

const WINDOWS_DRIVE_PREFIX_RE = /^[A-Za-z]:[\\/]/
const WINDOWS_FORBIDDEN_SEGMENT_CHAR_RE = /[:*?"<>|]/
const WINDOWS_RESERVED_NAME_RE =
  /^(?:CON|PRN|AUX|NUL|COM[1-9\u00b2\u00b3\u00b9]|LPT[1-9\u00b2\u00b3\u00b9])(?:\..*)?$/i
const SAFE_FILE_URI_RE = /^file:\/\/\/[A-Za-z0-9._~:/%+-]+$/
const LINUX_GIO_CANDIDATES = ['/usr/bin/gio', '/bin/gio'] as const
const LINUX_GDBUS_CANDIDATES = ['/usr/bin/gdbus', '/bin/gdbus'] as const
const LINUX_XDG_OPEN_CANDIDATES = ['/usr/bin/xdg-open', '/bin/xdg-open'] as const
const DARWIN_OSASCRIPT_PATH = '/usr/bin/osascript'
export const DEFAULT_OPEN_TIMEOUT_MS = 10_000

// Executable, script, shortcut, and binary-loader extensions are never launched via default app.
export const BLOCKED_OPEN_EXTENSIONS: ReadonlySet<string> = new Set([
  '.app',
  '.appimage',
  '.applescript',
  '.bat',
  '.bash',
  '.bin',
  '.cmd',
  '.com',
  '.command',
  '.cpl',
  '.csh',
  '.desktop',
  '.dll',
  '.dmg',
  '.dylib',
  '.exe',
  '.hta',
  '.inf',
  '.ins',
  '.isp',
  '.jar',
  '.jse',
  '.js',
  '.ksh',
  '.lnk',
  '.mjs',
  '.msc',
  '.msi',
  '.msp',
  '.mst',
  '.pkg',
  '.pif',
  '.ps1',
  '.psm1',
  '.reg',
  '.run',
  '.scr',
  '.scpt',
  '.sh',
  '.so',
  '.url',
  '.vb',
  '.vbe',
  '.vbs',
  '.ws',
  '.wsf',
  '.wsh',
  '.zsh',
])

export type LocalActionPlatform = 'win32' | 'darwin' | 'linux' | (string & {})

export interface FileActionCommandRequest {
  command: string
  args: readonly string[]
  stdin?: string
  timeoutMs: number
  signal?: AbortSignal
}

export interface FileActionCommandResult {
  stdout: string
  stderr: string
}

export type FileActionCommandRunner = (
  request: FileActionCommandRequest,
) => Promise<FileActionCommandResult>

export interface PathStatInfo {
  isDirectory: boolean
  isSymbolicLink: boolean
}

export type PathStatReader = (target: string) => Promise<PathStatInfo | null>

export interface LocalFileActionOptions {
  platform?: LocalActionPlatform
  env?: NodeJS.ProcessEnv
  signal?: AbortSignal
  timeoutMs?: number
  runCommand?: FileActionCommandRunner
  statPath?: PathStatReader
  fileExists?: (commandPath: string) => Promise<boolean>
}

// Static Windows PowerShell + C# 5.0 helper for Recycle Bin deletion.
// Paths arrive only as Base64-encoded UTF-8 JSON on stdin (immune to codepage issues and never
// exposed in argv). Enforces fixed-drive + policy + BitBucket pre-flight checks AND
// IFileOperation + IFileOperationProgressSink checks so permanent deletion cannot happen silently.
export const WINDOWS_TRASH_SCRIPT = trashScripts.windowsTrash.join('\n')

// Static Windows PowerShell + C# 5.0 helper for revealing a file or opening a verified folder.
// Target arrives only as Base64-encoded UTF-8 JSON on stdin (never in argv).
// Files are highlighted in their parent folder via SHOpenFolderAndSelectItems and never executed.
export const WINDOWS_REVEAL_SCRIPT = [
  "$ErrorActionPreference = 'Stop'",
  '$raw = [Console]::In.ReadToEnd().Trim()',
  'if (-not $raw) { exit 2 }',
  '$json = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($raw))',
  '$payload = $json | ConvertFrom-Json',
  '$target = [string]$payload.path',
  '$isDir = [bool]$payload.isDirectory',
  'if (-not $target) { exit 2 }',
  "$code = @'",
  'using System;',
  'using System.Runtime.InteropServices;',
  '',
  'public static class KettuWinReveal {',
  '    private const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;',
  '    private const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;',
  '    private const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;',
  '',
  '    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]',
  '    private static extern uint GetFileAttributesW(string lpFileName);',
  '',
  '    [DllImport("shell32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]',
  '    private static extern IntPtr ILCreateFromPathW(string pszPath);',
  '',
  '    [DllImport("shell32.dll", ExactSpelling = true)]',
  '    private static extern void ILFree(IntPtr pidl);',
  '',
  '    [DllImport("shell32.dll", ExactSpelling = true)]',
  '    private static extern int SHOpenFolderAndSelectItems(IntPtr pidlFolder, uint cidl, IntPtr apidl, uint dwFlags);',
  '',
  '    public static int Inspect(string target) {',
  '        uint attrs = GetFileAttributesW(target);',
  '        if (attrs == INVALID_FILE_ATTRIBUTES) return -1;',
  '        bool isRealDir = ((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) && ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0);',
  '        return isRealDir ? 1 : 0;',
  '    }',
  '',
  '    public static bool SelectItem(string target) {',
  '        IntPtr pidl = ILCreateFromPathW(target);',
  '        if (pidl == IntPtr.Zero) return false;',
  '        try {',
  '            return SHOpenFolderAndSelectItems(pidl, 0, IntPtr.Zero, 0) >= 0;',
  '        } finally {',
  '            ILFree(pidl);',
  '        }',
  '    }',
  '}',
  "'@",
  'Add-Type -TypeDefinition $code -Language CSharp',
  '$kind = [KettuWinReveal]::Inspect($target)',
  'if ($kind -lt 0) { exit 3 }',
  'if ($isDir) {',
  '    if ($kind -ne 1) { exit 4 }',
  '    $shell = New-Object -ComObject Shell.Application',
  '    $shell.Open($target)',
  '    [Console]::Out.Write("KETTU_REVEAL_OK")',
  '    exit 0',
  '}',
  'if (-not [KettuWinReveal]::SelectItem($target)) { exit 5 }',
  '[Console]::Out.Write("KETTU_REVEAL_OK")',
].join('\n')

// Static macOS JXA helper using Foundation NSFileManager.trashItemAtURL (never falls back to rm).
// Paths arrive only on stdin as UTF-8 JSON (never in argv).
export const DARWIN_TRASH_SCRIPT = trashScripts.darwinTrash.join('\n')

// Static macOS JXA helper using AppKit NSWorkspace (never executes files; paths arrive on stdin).
export const DARWIN_REVEAL_SCRIPT = [
  "ObjC.import('AppKit');",
  "ObjC.import('Foundation');",
  'const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;',
  'const raw = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding));',
  'const payload = JSON.parse(raw);',
  'const target = typeof payload.path === "string" ? payload.path : "";',
  'const isDir = payload.isDirectory === true;',
  'if (!target) { throw new Error("INVALID"); }',
  'const fm = $.NSFileManager.defaultManager;',
  'const dirFlag = Ref();',
  'if (!fm.fileExistsAtPathIsDirectory(target, dirFlag)) { throw new Error("MISSING"); }',
  'const ws = $.NSWorkspace.sharedWorkspace;',
  'if (isDir) {',
  '  if (!dirFlag[0]) { throw new Error("NOT_DIR"); }',
  '  if (!ws.selectFileInFileViewerRootedAtPath("", target)) { throw new Error("REVEAL_FAILED"); }',
  '} else {',
  '  const url = $.NSURL.fileURLWithPath(target);',
  '  ws.activateFileViewerSelectingURLs($.NSArray.arrayWithObject(url));',
  '}',
  '"KETTU_REVEAL_OK";',
].join('\n')

// Static Windows PowerShell + C# 5.0 helper for opening a non-executable local file in the
// user's default app. Path arrives only as Base64-encoded UTF-8 JSON on stdin (never in argv)
// and must be an existing regular non-reparse file.
export const WINDOWS_OPEN_SCRIPT = [
  "$ErrorActionPreference = 'Stop'",
  '$raw = [Console]::In.ReadToEnd().Trim()',
  'if (-not $raw) { exit 2 }',
  '$json = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($raw))',
  '$payload = $json | ConvertFrom-Json',
  '$target = [string]$payload.path',
  'if (-not $target) { exit 2 }',
  "$code = @'",
  'using System;',
  'using System.Diagnostics;',
  'using System.Runtime.InteropServices;',
  '',
  'public static class KettuWinOpen {',
  '    private const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;',
  '    private const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;',
  '    private const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;',
  '',
  '    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]',
  '    private static extern uint GetFileAttributesW(string lpFileName);',
  '',
  '    public static bool IsRegularFile(string target) {',
  '        uint attrs = GetFileAttributesW(target);',
  '        if (attrs == INVALID_FILE_ATTRIBUTES) return false;',
  '        if ((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) return false;',
  '        if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) return false;',
  '        return true;',
  '    }',
  '',
  '    public static bool OpenFile(string target) {',
  '        if (!IsRegularFile(target)) return false;',
  '        ProcessStartInfo psi = new ProcessStartInfo(target);',
  '        psi.UseShellExecute = true;',
  '        psi.Verb = "open";',
  '        psi.ErrorDialog = false;',
  '        Process.Start(psi);',
  '        return true;',
  '    }',
  '}',
  "'@",
  'Add-Type -TypeDefinition $code -Language CSharp',
  'if (-not [KettuWinOpen]::OpenFile($target)) { exit 3 }',
  '[Console]::Out.Write("KETTU_OPEN_OK")',
].join('\n')

// Static macOS JXA helper using AppKit NSWorkspace.openURL for verified non-executable files.
export const DARWIN_OPEN_SCRIPT = [
  "ObjC.import('AppKit');",
  "ObjC.import('Foundation');",
  'const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;',
  'const raw = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding));',
  'const payload = JSON.parse(raw);',
  'const target = typeof payload.path === "string" ? payload.path : "";',
  'if (!target) { throw new Error("INVALID"); }',
  'const fm = $.NSFileManager.defaultManager;',
  'const dirFlag = Ref();',
  'if (!fm.fileExistsAtPathIsDirectory(target, dirFlag) || dirFlag[0]) { throw new Error("NOT_FILE"); }',
  'const url = $.NSURL.fileURLWithPath(target);',
  'if (!$.NSWorkspace.sharedWorkspace.openURL(url)) { throw new Error("OPEN_FAILED"); }',
  '"KETTU_OPEN_OK";',
].join('\n')

function hasUnsafePathChars(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (
      code <= 0x1f ||
      code === 0x7f ||
      (code >= 0x80 && code <= 0x9f) ||
      (code >= 0x202a && code <= 0x202e) ||
      (code >= 0x2066 && code <= 0x2069) ||
      (code >= 0xd800 && code <= 0xdfff)
    ) {
      return true
    }
  }
  return false
}

/**
 * Validates and canonicalizes an absolute local filesystem path for OS trash/reveal actions.
 * Rejects relative paths, roots, UNC/network shares, Win32/POSIX device paths, reserved Windows
 * device names, NTFS alternate data streams, traversal segments, and control/BiDi characters.
 */
export function validateLocalActionPath(
  raw: unknown,
  platform: LocalActionPlatform = process.platform,
): string | null {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > MAX_LOCAL_PATH_LENGTH) {
    return null
  }
  if (hasUnsafePathChars(raw)) return null

  if (platform === 'win32') {
    if (!WINDOWS_DRIVE_PREFIX_RE.test(raw)) return null
    const drive = raw[0]!.toUpperCase()
    let rest = raw.slice(3)
    while (rest.endsWith('\\') || rest.endsWith('/')) {
      rest = rest.slice(0, -1)
    }
    if (rest.length === 0) return null
    const segments = rest.split(/[\\/]/)
    if (segments.length === 0) return null
    for (const seg of segments) {
      if (seg.length === 0 || seg === '.' || seg === '..') return null
      if (WINDOWS_FORBIDDEN_SEGMENT_CHAR_RE.test(seg)) return null
      if (seg.endsWith(' ') || seg.endsWith('.')) return null
      if (WINDOWS_RESERVED_NAME_RE.test(seg)) return null
    }
    return `${drive}:\\${segments.join('\\')}`
  }

  if (platform === 'darwin' || platform === 'linux') {
    if (!raw.startsWith('/') || raw.startsWith('//')) return null
    let trimmed = raw
    while (trimmed.length > 1 && trimmed.endsWith('/')) {
      trimmed = trimmed.slice(0, -1)
    }
    if (trimmed === '/') return null
    const segments = trimmed.slice(1).split('/')
    if (segments.length === 0) return null
    for (const seg of segments) {
      if (seg.length === 0 || seg === '.' || seg === '..') return null
    }
    const first = segments[0]!
    if (first === 'dev') return null
    if (platform === 'linux' && (first === 'proc' || first === 'sys')) return null
    return `/${segments.join('/')}`
  }

  return null
}

function createAbortError(): Error {
  const error = new Error('Operation aborted')
  error.name = 'AbortError'
  return error
}

function createTimeoutError(): Error & { code: string } {
  const error = new Error('Operation timed out') as Error & { code: string }
  error.code = 'ETIMEDOUT'
  return error
}

function isTimeoutError(error: unknown): boolean {
  if (!error || typeof error !== 'object') return false
  const record = error as { code?: unknown; killed?: unknown; signal?: unknown }
  return record.code === 'ETIMEDOUT' || (record.killed === true && record.signal === 'SIGTERM')
}

function defaultRunCommand(request: FileActionCommandRequest): Promise<FileActionCommandResult> {
  return new Promise((resolve, reject) => {
    if (request.signal?.aborted) {
      reject(createAbortError())
      return
    }
    let settled = false
    let child: ReturnType<typeof execFile> | null = null

    const killChild = (): void => {
      try {
        child?.kill()
      } catch {
        // Ignore already-exited child errors.
      }
    }

    const onAbort = (): void => {
      killChild()
      finish(createAbortError())
    }

    const timer = setTimeout(() => {
      killChild()
      finish(createTimeoutError())
    }, request.timeoutMs)
    timer.unref?.()

    const finish = (error: Error | null, result?: FileActionCommandResult): void => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      request.signal?.removeEventListener('abort', onAbort)
      if (error) reject(error)
      else resolve(result!)
    }

    request.signal?.addEventListener('abort', onAbort, { once: true })

    child = execFile(
      request.command,
      [...request.args],
      {
        windowsHide: true,
        encoding: 'utf8',
        maxBuffer: MAX_COMMAND_OUTPUT_BYTES,
      },
      (error, stdout, stderr) => {
        if (error) {
          if (typeof stdout === 'string') {
            ;(error as Error & { stdout?: string }).stdout = stdout
          }
          finish(error)
          return
        }
        finish(null, {
          stdout: typeof stdout === 'string' ? stdout : '',
          stderr: typeof stderr === 'string' ? stderr : '',
        })
      },
    )

    child.on('error', (error) => finish(error))

    if (request.stdin !== undefined) {
      if (!child.stdin) {
        killChild()
        finish(new Error('stdin_unavailable'))
        return
      }
      child.stdin.on('error', () => {
        // Child may exit before consuming stdin; execFile callback handles status.
      })
      child.stdin.end(request.stdin, 'utf8')
    } else {
      child.stdin?.end()
    }
  })
}

async function defaultStatPath(target: string): Promise<PathStatInfo | null> {
  try {
    const info = await lstat(target)
    return {
      isDirectory: info.isDirectory(),
      isSymbolicLink: info.isSymbolicLink(),
    }
  } catch {
    return null
  }
}

async function defaultFileExists(commandPath: string): Promise<boolean> {
  try {
    await access(commandPath, fsConstants.R_OK)
    return true
  } catch {
    return false
  }
}

function normalizeTimeoutMs(value: number | undefined, fallback: number): number {
  if (typeof value === 'number' && Number.isFinite(value) && value > 0) {
    return Math.min(Math.floor(value), 120_000)
  }
  return fallback
}

function resolveWindowsPowerShellPath(env: NodeJS.ProcessEnv): string | null {
  const rawRoot = env.SystemRoot ?? env.WINDIR ?? 'C:\\Windows'
  const validRoot = validateLocalActionPath(rawRoot, 'win32')
  if (!validRoot) return null
  return path.win32.join(validRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe')
}

async function resolveFirstExisting(
  candidates: readonly string[],
  fileExists: (candidate: string) => Promise<boolean>,
): Promise<string | null> {
  for (const candidate of candidates) {
    if (await fileExists(candidate)) return candidate
  }
  return null
}

function hasLinuxDesktopSession(env: NodeJS.ProcessEnv): boolean {
  const hasValue = (value: string | undefined): boolean =>
    typeof value === 'string' && value.trim().length > 0 && !hasUnsafePathChars(value)
  return (
    hasValue(env.DBUS_SESSION_BUS_ADDRESS) || hasValue(env.DISPLAY) || hasValue(env.WAYLAND_DISPLAY)
  )
}

function toSafeLinuxFileUri(absolutePosixPath: string): string | null {
  if (!absolutePosixPath.startsWith('/')) return null
  const encoded =
    'file://' +
    absolutePosixPath
      .split('/')
      .map((seg, idx) =>
        idx === 0
          ? ''
          : encodeURIComponent(seg).replace(
              /[!'()*]/g,
              (ch) => `%${ch.charCodeAt(0).toString(16).toUpperCase()}`,
            ),
      )
      .join('/')
  return SAFE_FILE_URI_RE.test(encoded) ? encoded : null
}

function parseWindowsTrashError(stdout: string): string {
  const trimmed = stdout.trim()
  if (!trimmed.startsWith(ERROR_PREFIX)) return TRASH_FAILED
  const code = trimmed.slice(ERROR_PREFIX.length).trim()
  switch (code) {
    case 'RECYCLE_DISABLED':
    case 'UNSUPPORTED_VOLUME':
    case 'NOT_RECYCLED':
      return TRASH_UNAVAILABLE
    case 'TOO_LARGE':
      return TRASH_TOO_LARGE
    case 'NOT_FOUND':
      return TRASH_NOT_FOUND
    case 'INVALID':
      return INVALID_TRASH_PATHS
    default:
      return TRASH_FAILED
  }
}

function encodeBase64Json(payload: unknown): string {
  return Buffer.from(JSON.stringify(payload), 'utf8').toString('base64')
}

function getFileExistsChecker(
  options: LocalFileActionOptions,
): (candidate: string) => Promise<boolean> {
  if (options.fileExists) return options.fileExists
  if (options.runCommand) return async () => true
  return defaultFileExists
}

/**
 * Moves one or more validated absolute local paths to the OS native trash / Recycle Bin.
 * Returns `null` only when every path is confirmed moved to system trash; otherwise returns
 * a safe, user-facing error message without raw exceptions or path leakage.
 */
export async function trashLocalPaths(
  rawPaths: unknown,
  options: LocalFileActionOptions = {},
): Promise<string | null> {
  if (options.signal?.aborted) return TRASH_UNAVAILABLE
  if (!Array.isArray(rawPaths) || rawPaths.length === 0 || rawPaths.length > MAX_TRASH_PATHS) {
    return INVALID_TRASH_PATHS
  }

  const platform = options.platform ?? process.platform
  if (platform !== 'win32' && platform !== 'darwin' && platform !== 'linux') {
    return TRASH_UNAVAILABLE
  }

  const validated: string[] = []
  const seen = new Set<string>()
  for (const item of rawPaths) {
    const checked = validateLocalActionPath(item, platform)
    if (!checked) return INVALID_TRASH_PATHS
    if (platform === 'win32' && checked.length > WINDOWS_TRASH_MAX_PATH_LENGTH) {
      return TRASH_UNAVAILABLE
    }
    const dedupeKey = platform === 'win32' ? checked.toLowerCase() : checked
    if (!seen.has(dedupeKey)) {
      seen.add(dedupeKey)
      validated.push(checked)
    }
  }
  if (validated.length === 0) return INVALID_TRASH_PATHS

  const statPath = options.statPath ?? defaultStatPath
  for (const target of validated) {
    if (options.signal?.aborted) return TRASH_UNAVAILABLE
    const stat = await statPath(target)
    if (!stat) return TRASH_NOT_FOUND
  }

  const runCommand = options.runCommand ?? defaultRunCommand
  const fileExists = getFileExistsChecker(options)
  const env = options.env ?? process.env
  const timeoutMs = normalizeTimeoutMs(options.timeoutMs, DEFAULT_TRASH_TIMEOUT_MS)

  if (platform === 'win32') {
    const psExe = resolveWindowsPowerShellPath(env)
    if (!psExe || !(await fileExists(psExe))) return TRASH_UNAVAILABLE
    try {
      const result = await runCommand({
        command: psExe,
        args: ['-NoProfile', '-NonInteractive', '-STA', '-Command', WINDOWS_TRASH_SCRIPT],
        stdin: encodeBase64Json({ paths: validated }),
        timeoutMs,
        signal: options.signal,
      })
      if (result.stdout.trim() === TRASH_OK_SENTINEL) return null
      return parseWindowsTrashError(result.stdout)
    } catch (error) {
      if (isTimeoutError(error)) return TRASH_TIMED_OUT
      if (options.signal?.aborted) return TRASH_UNAVAILABLE
      if (
        error &&
        typeof error === 'object' &&
        'stdout' in error &&
        typeof error.stdout === 'string'
      ) {
        const mapped = parseWindowsTrashError(error.stdout)
        if (mapped !== TRASH_FAILED) return mapped
      }
      return TRASH_FAILED
    }
  }

  if (platform === 'darwin') {
    if (!(await fileExists(DARWIN_OSASCRIPT_PATH))) return TRASH_UNAVAILABLE
    try {
      const result = await runCommand({
        command: DARWIN_OSASCRIPT_PATH,
        args: ['-l', 'JavaScript', '-e', DARWIN_TRASH_SCRIPT],
        stdin: JSON.stringify({ paths: validated }),
        timeoutMs,
        signal: options.signal,
      })
      return result.stdout.trim() === TRASH_OK_SENTINEL ? null : TRASH_FAILED
    } catch (error) {
      if (isTimeoutError(error)) return TRASH_TIMED_OUT
      if (options.signal?.aborted) return TRASH_UNAVAILABLE
      return TRASH_FAILED
    }
  }

  // Linux: native GLib/GIO trash only (never --force, never rm/unlink).
  const gioPath = await resolveFirstExisting(LINUX_GIO_CANDIDATES, fileExists)
  if (!gioPath) return TRASH_UNAVAILABLE

  const deadline = Date.now() + timeoutMs
  for (const target of validated) {
    if (options.signal?.aborted) return TRASH_UNAVAILABLE
    const remaining = deadline - Date.now()
    if (remaining <= 0) return TRASH_TIMED_OUT
    try {
      await runCommand({
        command: gioPath,
        args: ['trash', '--', target],
        timeoutMs: remaining,
        signal: options.signal,
      })
    } catch (error) {
      if (isTimeoutError(error)) return TRASH_TIMED_OUT
      if (options.signal?.aborted) return TRASH_UNAVAILABLE
      return TRASH_UNAVAILABLE
    }
  }
  return null
}

/**
 * Reveals an existing local file in its parent folder or opens an existing local directory
 * in the OS file manager. Never opens/executes files, never falls back to deletion, and
 * returns `false` on any invalid path, unsupported environment, timeout, or OS error.
 */
export async function revealLocalPath(
  target: string,
  isDirectory: boolean,
  options: LocalFileActionOptions = {},
): Promise<boolean> {
  if (typeof isDirectory !== 'boolean') return false
  if (options.signal?.aborted) return false

  const platform = options.platform ?? process.platform
  if (platform !== 'win32' && platform !== 'darwin' && platform !== 'linux') return false

  const validPath = validateLocalActionPath(target, platform)
  if (!validPath) return false

  const statPath = options.statPath ?? defaultStatPath
  const stat = await statPath(validPath)
  if (!stat) return false
  if (isDirectory && (!stat.isDirectory || stat.isSymbolicLink)) return false

  const runCommand = options.runCommand ?? defaultRunCommand
  const fileExists = getFileExistsChecker(options)
  const env = options.env ?? process.env
  const timeoutMs = normalizeTimeoutMs(options.timeoutMs, DEFAULT_REVEAL_TIMEOUT_MS)

  if (platform === 'win32') {
    const psExe = resolveWindowsPowerShellPath(env)
    if (!psExe || !(await fileExists(psExe))) return false
    try {
      const result = await runCommand({
        command: psExe,
        args: ['-NoProfile', '-NonInteractive', '-STA', '-Command', WINDOWS_REVEAL_SCRIPT],
        stdin: encodeBase64Json({ path: validPath, isDirectory }),
        timeoutMs,
        signal: options.signal,
      })
      return result.stdout.trim() === REVEAL_OK_SENTINEL
    } catch {
      return false
    }
  }

  if (platform === 'darwin') {
    if (!(await fileExists(DARWIN_OSASCRIPT_PATH))) return false
    try {
      const result = await runCommand({
        command: DARWIN_OSASCRIPT_PATH,
        args: ['-l', 'JavaScript', '-e', DARWIN_REVEAL_SCRIPT],
        stdin: JSON.stringify({ path: validPath, isDirectory }),
        timeoutMs,
        signal: options.signal,
      })
      return result.stdout.trim() === REVEAL_OK_SENTINEL
    } catch {
      return false
    }
  }

  // Linux: Freedesktop FileManager1 D-Bus interface (never xdg-open on files).
  if (!hasLinuxDesktopSession(env)) return false
  const gdbusPath = await resolveFirstExisting(LINUX_GDBUS_CANDIDATES, fileExists)
  if (!gdbusPath) return false
  const uri = toSafeLinuxFileUri(validPath)
  if (!uri) return false

  try {
    await runCommand({
      command: gdbusPath,
      args: [
        'call',
        '--session',
        '--dest',
        'org.freedesktop.FileManager1',
        '--object-path',
        '/org/freedesktop/FileManager1',
        '--method',
        isDirectory
          ? 'org.freedesktop.FileManager1.ShowFolders'
          : 'org.freedesktop.FileManager1.ShowItems',
        `['${uri}']`,
        '',
      ],
      timeoutMs,
      signal: options.signal,
    })
    return true
  } catch {
    return false
  }
}

/**
 * Checks whether a validated local path has an extension permitted for default-app opening.
 * Blocks executables, shell/Windows scripts, shortcuts, and dynamic libraries.
 */
export function isSafeOpenableFilePath(validatedPath: string): boolean {
  const slash = Math.max(validatedPath.lastIndexOf('/'), validatedPath.lastIndexOf('\\'))
  const base = slash >= 0 ? validatedPath.slice(slash + 1) : validatedPath
  if (base.length === 0) return false
  const dot = base.lastIndexOf('.')
  if (dot <= 0) return true
  const ext = base.slice(dot).toLowerCase()
  return !BLOCKED_OPEN_EXTENSIONS.has(ext)
}

/**
 * Opens an existing non-executable, non-symlink local file in the OS default application.
 * Never opens directories, symlinks, or executable/script/shortcut extensions.
 */
export async function openLocalPath(
  target: string,
  options: LocalFileActionOptions = {},
): Promise<boolean> {
  if (options.signal?.aborted) return false

  const platform = options.platform ?? process.platform
  if (platform !== 'win32' && platform !== 'darwin' && platform !== 'linux') return false

  const validPath = validateLocalActionPath(target, platform)
  if (!validPath || !isSafeOpenableFilePath(validPath)) return false

  const statPath = options.statPath ?? defaultStatPath
  const stat = await statPath(validPath)
  if (!stat || stat.isDirectory || stat.isSymbolicLink) return false

  const runCommand = options.runCommand ?? defaultRunCommand
  const fileExists = getFileExistsChecker(options)
  const env = options.env ?? process.env
  const timeoutMs = normalizeTimeoutMs(options.timeoutMs, DEFAULT_OPEN_TIMEOUT_MS)

  if (platform === 'win32') {
    const psExe = resolveWindowsPowerShellPath(env)
    if (!psExe || !(await fileExists(psExe))) return false
    try {
      const result = await runCommand({
        command: psExe,
        args: ['-NoProfile', '-NonInteractive', '-STA', '-Command', WINDOWS_OPEN_SCRIPT],
        stdin: encodeBase64Json({ path: validPath }),
        timeoutMs,
        signal: options.signal,
      })
      return result.stdout.trim() === OPEN_OK_SENTINEL
    } catch {
      return false
    }
  }

  if (platform === 'darwin') {
    if (!(await fileExists(DARWIN_OSASCRIPT_PATH))) return false
    try {
      const result = await runCommand({
        command: DARWIN_OSASCRIPT_PATH,
        args: ['-l', 'JavaScript', '-e', DARWIN_OPEN_SCRIPT],
        stdin: JSON.stringify({ path: validPath }),
        timeoutMs,
        signal: options.signal,
      })
      return result.stdout.trim() === OPEN_OK_SENTINEL
    } catch {
      return false
    }
  }

  if (!hasLinuxDesktopSession(env)) return false
  const gioPath = await resolveFirstExisting(LINUX_GIO_CANDIDATES, fileExists)
  if (gioPath) {
    try {
      await runCommand({
        command: gioPath,
        args: ['open', '--', validPath],
        timeoutMs,
        signal: options.signal,
      })
      return true
    } catch {
      return false
    }
  }
  const xdgOpen = await resolveFirstExisting(LINUX_XDG_OPEN_CANDIDATES, fileExists)
  if (!xdgOpen) return false
  try {
    await runCommand({
      command: xdgOpen,
      args: [validPath],
      timeoutMs,
      signal: options.signal,
    })
    return true
  } catch {
    return false
  }
}
