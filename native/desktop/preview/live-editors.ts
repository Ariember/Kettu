// Local code editors & IDEs detection and safe launching for GPUI desktop.
// Adapted from upstream `src/main/editors.ts` without Electron dependencies:
// real executable paths remain strictly on the host side; the desktop UI only references IDs.
import { execFile, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { constants as fsConstants } from 'node:fs'
import { access, mkdir, readFile, stat, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import type { EditorApp, EditorList } from '@shared/editors'
import type { Platform } from '@shared/platform'
import { findCommand, type Env } from '../../../src/agent-host/find-command'
import { validateLocalActionPath } from './live-file-actions'

export interface KnownEditor {
  id: string
  name: string
  /** macOS `.app` bundle names (without `.app`). */
  bundles: readonly string[]
  /** Linux / macOS PATH executable name. */
  command?: string
  /** Windows executable names on PATH or common install folders. */
  winCommands?: readonly string[]
  /** Common Windows installation relative paths under LOCALAPPDATA / ProgramFiles. */
  winPaths?: (env: Env, home: string) => string[]
}

export const KNOWN_EDITORS: readonly KnownEditor[] = [
  {
    id: 'vscode',
    name: 'Visual Studio Code',
    bundles: ['Visual Studio Code'],
    command: 'code',
    winCommands: ['code.cmd', 'Code.exe'],
    winPaths: (env, home) => {
      const localAppData = env.LOCALAPPDATA || path.win32.join(home, 'AppData', 'Local')
      const programFiles = env.ProgramFiles || 'C:\\Program Files'
      return [
        path.win32.join(localAppData, 'Programs', 'Microsoft VS Code', 'Code.exe'),
        path.win32.join(programFiles, 'Microsoft VS Code', 'Code.exe'),
      ]
    },
  },
  {
    id: 'vscode-insiders',
    name: 'VS Code Insiders',
    bundles: ['Visual Studio Code - Insiders'],
    command: 'code-insiders',
    winCommands: ['code-insiders.cmd', 'Code - Insiders.exe'],
    winPaths: (env, home) => {
      const localAppData = env.LOCALAPPDATA || path.win32.join(home, 'AppData', 'Local')
      const programFiles = env.ProgramFiles || 'C:\\Program Files'
      return [
        path.win32.join(
          localAppData,
          'Programs',
          'Microsoft VS Code Insiders',
          'Code - Insiders.exe',
        ),
        path.win32.join(programFiles, 'Microsoft VS Code Insiders', 'Code - Insiders.exe'),
      ]
    },
  },
  {
    id: 'cursor',
    name: 'Cursor',
    bundles: ['Cursor'],
    command: 'cursor',
    winCommands: ['cursor.cmd', 'Cursor.exe'],
    winPaths: (env, home) => {
      const localAppData = env.LOCALAPPDATA || path.win32.join(home, 'AppData', 'Local')
      const programFiles = env.ProgramFiles || 'C:\\Program Files'
      return [
        path.win32.join(localAppData, 'Programs', 'cursor', 'Cursor.exe'),
        path.win32.join(localAppData, 'Programs', 'Cursor', 'Cursor.exe'),
        path.win32.join(programFiles, 'cursor', 'Cursor.exe'),
      ]
    },
  },
  {
    id: 'windsurf',
    name: 'Windsurf',
    bundles: ['Windsurf'],
    command: 'windsurf',
    winCommands: ['windsurf.cmd', 'Windsurf.exe'],
    winPaths: (env, home) => {
      const localAppData = env.LOCALAPPDATA || path.win32.join(home, 'AppData', 'Local')
      return [path.win32.join(localAppData, 'Programs', 'Windsurf', 'Windsurf.exe')]
    },
  },
  {
    id: 'zed',
    name: 'Zed',
    bundles: ['Zed'],
    command: 'zed',
    winCommands: ['zed.exe'],
    winPaths: (env, home) => {
      const localAppData = env.LOCALAPPDATA || path.win32.join(home, 'AppData', 'Local')
      return [path.win32.join(localAppData, 'Programs', 'Zed', 'Zed.exe')]
    },
  },
  {
    id: 'sublime-text',
    name: 'Sublime Text',
    bundles: ['Sublime Text'],
    command: 'subl',
    winCommands: ['subl.exe', 'sublime_text.exe'],
    winPaths: (env) => {
      const programFiles = env.ProgramFiles || 'C:\\Program Files'
      return [path.win32.join(programFiles, 'Sublime Text', 'sublime_text.exe')]
    },
  },
  { id: 'xcode', name: 'Xcode', bundles: ['Xcode'] },
  { id: 'nova', name: 'Nova', bundles: ['Nova'] },
  { id: 'bbedit', name: 'BBEdit', bundles: ['BBEdit'] },
  { id: 'textmate', name: 'TextMate', bundles: ['TextMate'] },
  {
    id: 'intellij-idea',
    name: 'IntelliJ IDEA',
    bundles: [
      'IntelliJ IDEA',
      'IntelliJ IDEA Ultimate',
      'IntelliJ IDEA CE',
      'IntelliJ IDEA Community Edition',
    ],
    command: 'idea',
    winCommands: ['idea64.exe', 'idea.cmd'],
  },
  {
    id: 'webstorm',
    name: 'WebStorm',
    bundles: ['WebStorm'],
    command: 'webstorm',
    winCommands: ['webstorm64.exe', 'webstorm.cmd'],
  },
  {
    id: 'pycharm',
    name: 'PyCharm',
    bundles: ['PyCharm', 'PyCharm Professional Edition', 'PyCharm CE', 'PyCharm Community Edition'],
    command: 'pycharm',
    winCommands: ['pycharm64.exe', 'pycharm.cmd'],
  },
  {
    id: 'goland',
    name: 'GoLand',
    bundles: ['GoLand'],
    command: 'goland',
    winCommands: ['goland64.exe', 'goland.cmd'],
  },
  {
    id: 'rustrover',
    name: 'RustRover',
    bundles: ['RustRover'],
    command: 'rustrover',
    winCommands: ['rustrover64.exe', 'rustrover.cmd'],
  },
  {
    id: 'android-studio',
    name: 'Android Studio',
    bundles: ['Android Studio'],
    winCommands: ['studio64.exe'],
  },
  { id: 'fleet', name: 'Fleet', bundles: ['Fleet'], winCommands: ['fleet.exe'] },
]

const PATH_MAX_CHARS = 4_096
const ID_MAX_CHARS = 256
const NAME_MAX_CHARS = 256
const MAX_CUSTOM = 10
const DETECTION_TTL_MS = 60_000
const OPEN_TIMEOUT_MS = 15_000
const CUSTOM_PREFIX = 'custom:'

export type PathKind = 'file' | 'directory' | null

interface DetectedEditor {
  id: string
  name: string
  program: string
}

export interface EditorLaunchSpec {
  executable: string
  args: string[]
}

interface EditorsState {
  last: string | null
  custom: { id: string; name: string; path: string }[]
}

export interface LocalEditorsOptions {
  /** Persisted `<profile>/editors.json` path. */
  file: string
  platform?: Platform
  home?: string
  env?: Env
  kind?(target: string): Promise<PathKind>
  isExecutable?(target: string): Promise<boolean>
  launch?(spec: EditorLaunchSpec, env: Env): Promise<void>
  now?(): number
}

function pathApi(platform: Platform): path.PlatformPath {
  return platform === 'win32' ? path.win32 : path.posix
}

export function customEditorId(program: string, platform: Platform): string {
  const key = platform === 'win32' ? program.toLowerCase() : program
  return `${CUSTOM_PREFIX}${createHash('sha256').update(key).digest('hex').slice(0, 12)}`
}

function appDisplayName(program: string, platform: Platform): string {
  const base = pathApi(platform).basename(program)
  const ext = platform === 'darwin' ? '.app' : platform === 'win32' ? '.exe' : ''
  const matched = ext !== '' && base.toLowerCase().endsWith(ext)
  return matched && base.length > ext.length ? base.slice(0, -ext.length) : base
}

async function defaultPathKind(target: string): Promise<PathKind> {
  try {
    const info = await stat(target)
    if (info.isDirectory()) return 'directory'
    return info.isFile() ? 'file' : null
  } catch {
    return null
  }
}

async function defaultIsExecutable(target: string, platform: Platform): Promise<boolean> {
  try {
    const info = await stat(target)
    if (!info.isFile()) return false
    if (platform === 'win32') return true
    await access(target, fsConstants.X_OK)
    return true
  } catch {
    return false
  }
}

function parseState(raw: unknown, platform: Platform): EditorsState {
  const state: EditorsState = { last: null, custom: [] }
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return state
  const { last, custom } = raw as Record<string, unknown>
  if (typeof last === 'string' && last.length > 0 && last.length <= ID_MAX_CHARS) {
    state.last = last
  }
  if (!Array.isArray(custom)) return state
  for (const item of custom) {
    if (state.custom.length >= MAX_CUSTOM) break
    if (typeof item !== 'object' || item === null || Array.isArray(item)) continue
    const { name, path: program } = item as Record<string, unknown>
    if (
      typeof program !== 'string' ||
      program.length === 0 ||
      program.length > PATH_MAX_CHARS ||
      program.includes('\0') ||
      !pathApi(platform).isAbsolute(program)
    ) {
      continue
    }
    const id = customEditorId(program, platform)
    if (state.custom.some((entry) => entry.id === id)) continue
    const shown =
      typeof name === 'string' && name.trim().length > 0 && name.length <= NAME_MAX_CHARS
        ? name.trim()
        : appDisplayName(program, platform)
    state.custom.push({ id, name: shown, path: program })
  }
  return state
}

function linuxSearchPath(inherited: string | undefined, home: string): string {
  const extra = [
    path.posix.join(home, '.local/bin'),
    path.posix.join(home, '.local/share/JetBrains/Toolbox/scripts'),
    '/usr/local/bin',
    '/snap/bin',
  ]
  const folders = inherited ? inherited.split(':').filter(Boolean) : []
  return [...folders, ...extra.filter((folder) => !folders.includes(folder))].join(':')
}

function windowsSearchPath(inherited: string | undefined, home: string, env: Env): string {
  const localAppData = env.LOCALAPPDATA || path.win32.join(home, 'AppData', 'Local')
  const extra = [
    path.win32.join(localAppData, 'JetBrains', 'Toolbox', 'scripts'),
    path.win32.join(localAppData, 'Programs', 'Microsoft VS Code', 'bin'),
    path.win32.join(localAppData, 'Programs', 'Microsoft VS Code Insiders', 'bin'),
    path.win32.join(localAppData, 'Programs', 'cursor', 'resources', 'app', 'bin'),
    path.win32.join(localAppData, 'Programs', 'Cursor', 'resources', 'app', 'bin'),
    path.win32.join(localAppData, 'Programs', 'Windsurf', 'bin'),
  ]
  const folders = inherited ? inherited.split(';').filter(Boolean) : []
  const seen = new Set(folders.map((entry) => entry.toLowerCase()))
  for (const folder of extra) {
    if (!seen.has(folder.toLowerCase())) {
      folders.push(folder)
      seen.add(folder.toLowerCase())
    }
  }
  return folders.join(';')
}

function sanitizedLaunchEnv(env: Env): Env {
  return Object.fromEntries(
    Object.entries(env).filter(([key]) => {
      const upper = key.toUpperCase()
      return !upper.startsWith('ELECTRON_') && upper !== 'CHROME_DESKTOP'
    }),
  )
}

export function buildEditorLaunchSpec(
  program: string,
  target: string,
  platform: Platform,
): EditorLaunchSpec {
  if (platform === 'darwin') {
    if (program.toLowerCase().endsWith('.app')) {
      return { executable: '/usr/bin/open', args: ['-a', program, target] }
    }
    return { executable: program, args: [target] }
  }
  if (platform === 'win32' && /\.(?:cmd|bat)$/i.test(program)) {
    const comspec = 'C:\\Windows\\System32\\cmd.exe'
    return { executable: comspec, args: ['/d', '/s', '/c', program, target] }
  }
  return { executable: program, args: [target] }
}

async function defaultLaunch(spec: EditorLaunchSpec, env: Env, platform: Platform): Promise<void> {
  const cleanEnv = sanitizedLaunchEnv(env) as NodeJS.ProcessEnv
  if (platform === 'darwin' && spec.executable === '/usr/bin/open') {
    await new Promise<void>((resolve, reject) => {
      execFile(spec.executable, spec.args, { env: cleanEnv, timeout: OPEN_TIMEOUT_MS }, (error) => {
        if (error) reject(error)
        else resolve()
      })
    })
    return
  }
  await new Promise<void>((resolve, reject) => {
    const child = spawn(spec.executable, spec.args, {
      env: cleanEnv,
      detached: true,
      stdio: 'ignore',
      shell: false,
      windowsHide: true,
    })
    let settled = false
    const finish = (err?: Error) => {
      if (settled) return
      settled = true
      if (err) reject(err)
      else {
        child.unref()
        resolve()
      }
    }
    child.once('error', (err) => finish(err))
    child.once('spawn', () => finish())
  })
}

export class LiveEditors {
  private readonly file: string
  private readonly platform: Platform
  private readonly home: string
  private readonly env: Env
  private readonly kind: (target: string) => Promise<PathKind>
  private readonly isExecutable: (target: string) => Promise<boolean>
  private readonly launchFn: (spec: EditorLaunchSpec, env: Env) => Promise<void>
  private readonly now: () => number

  private state: EditorsState | null = null
  private detected: DetectedEditor[] | null = null
  private detectedAt = 0

  constructor(options: LocalEditorsOptions) {
    this.file = options.file
    this.platform = options.platform ?? (process.platform as Platform)
    this.home = options.home ?? os.homedir()
    this.env = options.env ?? process.env
    this.kind = options.kind ?? defaultPathKind
    this.isExecutable =
      options.isExecutable ?? ((target) => defaultIsExecutable(target, this.platform))
    this.launchFn = options.launch ?? ((spec, env) => defaultLaunch(spec, env, this.platform))
    this.now = options.now ?? Date.now
  }

  private async loadState(): Promise<EditorsState> {
    if (this.state) return this.state
    try {
      const raw = await readFile(this.file, 'utf8')
      this.state = parseState(JSON.parse(raw), this.platform)
    } catch {
      this.state = { last: null, custom: [] }
    }
    return this.state
  }

  private async saveState(state: EditorsState): Promise<void> {
    this.state = state
    try {
      await mkdir(path.dirname(this.file), { recursive: true })
      await writeFile(this.file, JSON.stringify(state, null, 2), 'utf8')
    } catch {
      // Non-fatal: launching the editor still succeeded even if persistence fails.
    }
  }

  private async validProgram(program: string): Promise<boolean> {
    if (this.platform === 'darwin' && program.toLowerCase().endsWith('.app')) {
      return (await this.kind(program)) === 'directory'
    }
    return this.isExecutable(program)
  }

  private async detectKnownEditor(entry: KnownEditor): Promise<string | null> {
    if (this.platform === 'darwin') {
      const roots = ['/Applications', path.posix.join(this.home, 'Applications')]
      for (const bundle of entry.bundles) {
        for (const root of roots) {
          const candidate = path.posix.join(root, `${bundle}.app`)
          if ((await this.kind(candidate)) === 'directory') return candidate
        }
      }
      if (entry.command) {
        return findCommand(entry.command, {
          platform: 'darwin',
          env: this.env,
          isExecutable: this.isExecutable,
        })
      }
      return null
    }
    if (this.platform === 'win32') {
      if (entry.winPaths) {
        for (const candidate of entry.winPaths(this.env, this.home)) {
          if (await this.isExecutable(candidate)) return candidate
        }
      }
      if (entry.winCommands) {
        const searchEnv: Env = {
          ...this.env,
          PATH: windowsSearchPath(this.env.PATH ?? this.env.Path, this.home, this.env),
        }
        for (const cmd of entry.winCommands) {
          const found = await findCommand(cmd, {
            platform: 'win32',
            env: searchEnv,
            isExecutable: this.isExecutable,
          })
          if (found) return found
        }
      }
      return null
    }
    if (!entry.command) return null
    const searchEnv: Env = {
      ...this.env,
      PATH: linuxSearchPath(this.env.PATH, this.home),
    }
    return findCommand(entry.command, {
      platform: this.platform,
      env: searchEnv,
      isExecutable: this.isExecutable,
    })
  }

  private async detectInstalled(force = false): Promise<DetectedEditor[]> {
    const now = this.now()
    if (!force && this.detected && now - this.detectedAt < DETECTION_TTL_MS) {
      return this.detected
    }
    const results = await Promise.all(
      KNOWN_EDITORS.map(async (entry) => {
        const program = await this.detectKnownEditor(entry)
        return program ? { id: entry.id, name: entry.name, program } : null
      }),
    )
    this.detected = results.filter((item): item is DetectedEditor => item !== null)
    this.detectedAt = now
    return this.detected
  }

  private async resolveAvailable(): Promise<{ editors: DetectedEditor[]; state: EditorsState }> {
    const [known, state] = await Promise.all([this.detectInstalled(), this.loadState()])
    const byId = new Map<string, DetectedEditor>()
    const knownPrograms = new Set(
      known.map((item) => (this.platform === 'win32' ? item.program.toLowerCase() : item.program)),
    )
    for (const item of known) byId.set(item.id, item)
    for (const custom of state.custom) {
      const progKey = this.platform === 'win32' ? custom.path.toLowerCase() : custom.path
      if (knownPrograms.has(progKey) || byId.has(custom.id)) continue
      if (await this.validProgram(custom.path)) {
        byId.set(custom.id, { id: custom.id, name: custom.name, program: custom.path })
      }
    }
    return { editors: [...byId.values()], state }
  }

  async list(): Promise<EditorList> {
    const { editors, state } = await this.resolveAvailable()
    const last = state.last && editors.some((item) => item.id === state.last) ? state.last : null
    const wire: EditorApp[] = editors.map(({ id, name }) => ({
      id,
      name,
      kind: 'editor',
      icon: null,
    }))
    return { editors: wire, last }
  }

  async open(editorId: string, targetDir: string): Promise<{ editorId: string; last: string }> {
    if (typeof editorId !== 'string' || editorId.length === 0 || editorId.length > ID_MAX_CHARS) {
      throw new Error('invalid_editor')
    }
    const validTarget = validateLocalActionPath(targetDir, this.platform)
    if (!validTarget || (await this.kind(validTarget)) === null) {
      throw new Error('not_found')
    }
    const { editors, state } = await this.resolveAvailable()
    const chosen = editors.find((item) => item.id === editorId)
    if (!chosen) throw new Error('not_found')
    const spec = buildEditorLaunchSpec(chosen.program, validTarget, this.platform)
    await this.launchFn(spec, this.env)
    await this.saveState({ ...state, last: chosen.id })
    return { editorId: chosen.id, last: chosen.id }
  }

  async chooseApp(
    programPath: string,
    targetDir: string,
  ): Promise<EditorList & { editorId: string }> {
    const validProgram = validateLocalActionPath(programPath, this.platform)
    if (!validProgram || !(await this.validProgram(validProgram))) {
      throw new Error('invalid_program')
    }
    const validTarget = validateLocalActionPath(targetDir, this.platform)
    if (!validTarget || (await this.kind(validTarget)) === null) {
      throw new Error('not_found')
    }
    const { editors, state } = await this.resolveAvailable()
    const key = this.platform === 'win32' ? validProgram.toLowerCase() : validProgram
    const existingKnown = editors.find(
      (item) => (this.platform === 'win32' ? item.program.toLowerCase() : item.program) === key,
    )
    const id = existingKnown ? existingKnown.id : customEditorId(validProgram, this.platform)
    const name = existingKnown ? existingKnown.name : appDisplayName(validProgram, this.platform)
    const spec = buildEditorLaunchSpec(validProgram, validTarget, this.platform)
    await this.launchFn(spec, this.env)
    const nextCustom = existingKnown
      ? state.custom
      : [{ id, name, path: validProgram }, ...state.custom.filter((item) => item.id !== id)].slice(
          0,
          MAX_CUSTOM,
        )
    await this.saveState({ last: id, custom: nextCustom })
    const list = await this.list()
    return { ...list, editorId: id }
  }
}
