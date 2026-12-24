import type { BusySession, BusyTerminal } from './host-control'
import type { PairingState } from './remote/pairing'

export interface AppInfo {
  name: string
  version: string
  /** The system and its version, then the architecture, as a bug report names them. */
  system: string
  userDataPath: string
  /** The folder of the log files; absent from hosts older than it. */
  logsPath?: string
  isPackaged: boolean
}

/** Steps to reproduce being recorded, in Unix milliseconds. */
export interface ReportRecording {
  startedAt: number
  endsAt: number
}

/** What a restart would stop, as the update dialog shows it. */
export interface RunningWork {
  sessions: BusySession[]
  terminals: BusyTerminal[]
  /** Linux systemd 服务下为 true，说明重启会通过 KillMode=mixed 一并终止服务 cgroup 内的残留后台进程。 */
  systemdCgroupKill?: boolean
}

/** Navigation targets for notifications, push messages and problem recordings. */
export type AppCommand =
  | { kind: 'open-settings'; section?: string; row?: string }
  | {
      kind: 'open-session'
      sessionId: string
      entryId?: string
      hostId?: string
      fromDeepLink?: boolean
      reminderId?: string
    }
  /** Read-only navigation to an already-registered project from a `kettu://project` deep link. */
  | { kind: 'open-project-target'; path?: string; id?: string; hostId?: string }
  | { kind: 'open-task'; taskId: string }
  | { kind: 'open-routines' }
  | { kind: 'open-usage' }
  | { kind: 'report-problem'; span?: { from: number; to: number } }

export interface RemotePairingEvent {
  codeId: number
  pairing: PairingState
}

export interface ForwardedKey {
  key: string
  code: string
  shiftKey: boolean
  ctrlKey: boolean
  metaKey: boolean
  altKey: boolean
  /** 按住快捷键触发的系统自动连发标记，用于防止长按 Ctrl+Q 误判为第二次按下。 */
  repeat?: boolean
  /** The session whose side panel's browser page had focus, when the key was typed there. */
  browserSession?: string
}
