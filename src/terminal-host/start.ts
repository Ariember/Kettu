// The terminal host receives control messages from its parent and a port for each client.

import type { MainToTerminalHost, TerminalHostToMain } from '@shared/host-control'
import { setLocale, t } from '@shared/hosts-text'
import { isLocale } from '@shared/locale'
import { writeLog } from '@shared/log/process-log'
import type { ControlChannel, PortChannel } from '@shared/port-channel'
import type { FromPort } from '@shared/port-rpc'
import type { PortDevice } from '@shared/remote/device'
import type { TerminalEvent } from '@shared/terminal-host'
import { readCommandLine } from './command-title'
import { loadNativePty } from './native-pty'
import { readTtyModes } from './password'
import { type Canonicalize, ProjectRegistry } from './projects'
import { PortServer } from './server'
import type { Environment, FindOnPath } from './shell'
import { type PtySpawn, TerminalManager } from './terminals'
import { detectUnixBusyTerminals } from './unix-busy'
import { findBusyWindowsShells, listWindowsProcesses } from './windows-busy'
import { killWindowsProcessTree } from './windows-kill'

export interface StartedTerminalHost {
  /**
   * A client's port, from the window `windowId` names or for the paired device `device` names;
   * closed if the host has not started.
   */
  connect(
    port: PortChannel<FromPort<TerminalEvent>>,
    windowId: number,
    device?: PortDevice | null,
    devicePortId?: number,
  ): void
}

export interface TerminalHostOptions {
  /** Loads the native PTY; tests run the host with a fake PTY instead. */
  loadPty?: () => Promise<PtySpawn>
  /** Terminates a Windows process tree; tests override this to avoid spawning taskkill.exe. */
  killWindowsTree?: (pid: number) => Promise<void>
  /** Overrides Windows shutdown teardown timeout in milliseconds. */
  windowsDisposeTimeoutMs?: number
  /** Overrides shell PATH lookup for deterministic tests. */
  findOnPath?: FindOnPath
  /** Overrides process environment for deterministic tests. */
  env?: Environment
  /** Overrides project path canonicalization for deterministic tests. */
  canonicalizeProject?: Canonicalize
  /** Overrides process exit; defaults to exiting on the next immediate tick. */
  exit?: (code: number) => void
}

function warn(message: string): void {
  writeLog('warn', 'host', message)
}

function logShell(level: 'info' | 'warn', message: string, data?: Record<string, unknown>): void {
  writeLog(level, 'shell', message, data)
}

export function startTerminalHost(
  control: ControlChannel<MainToTerminalHost, TerminalHostToMain>,
  options: TerminalHostOptions = {},
): StartedTerminalHost {
  const env = options.env ?? process.env
  const exit =
    options.exit ??
    ((code: number) => {
      // Lets terminal-host:stopped leave before the process ends.
      setImmediate(() => process.exit(code))
    })
  const send = (message: TerminalHostToMain): void => control.send(message)
  let manager: TerminalManager | null = null
  let server: PortServer | null = null
  let projects: ProjectRegistry | null = null
  let shuttingDown = false

  function init(message: Extract<MainToTerminalHost, { type: 'terminal-host:init' }>): void {
    if (isLocale(message.locale)) setLocale(message.locale)
    projects = new ProjectRegistry(message.platform, options.canonicalizeProject)
    projects.set(message.projects)
    const terminals = new TerminalManager({
      platform: message.platform,
      appVersion: message.appVersion,
      env,
      projects,
      loadPty: options.loadPty ?? loadNativePty,
      findOnPath: options.findOnPath,
      busyWindowsShells:
        message.platform === 'win32' ? (shellPids) => findBusyWindowsShells(shellPids) : undefined,
      windowsProcesses:
        message.platform === 'win32' ? (timeoutMs) => listWindowsProcesses(timeoutMs) : undefined,
      unixBusyTerminals:
        message.platform !== 'win32'
          ? (live, excludePids) => detectUnixBusyTerminals(message.platform, live, excludePids)
          : undefined,
      killWindowsTree:
        message.platform === 'win32'
          ? (options.killWindowsTree ?? ((pid) => killWindowsProcessTree(pid)))
          : undefined,
      windowsDisposeTimeoutMs: options.windowsDisposeTimeoutMs,
      warn,
      log: logShell,
      isDevicePort: (port) => server?.isDevice(port) ?? false,
      isPortOpen: (port) => server?.isOpen(port) ?? false,
      handedBack: (sessionId, durationMs) => {
        if (!shuttingDown) {
          send({ type: 'terminal-host:handed-back', sessionId, durationMs: Math.round(durationMs) })
        }
      },
      commandLine: (pty) => readCommandLine(message.platform, pty.pid, pty.ptsName),
      ttyModes: (pty) =>
        pty.ptsName ? readTtyModes(message.platform, pty.ptsName) : Promise.resolve(null),
      sink: {
        data: (id, data, ports) => {
          for (const port of ports) server?.send(port, { type: 'terminal.data', id, data })
        },
        replay: (id, port, replay) => server?.send(port, { type: 'terminal.replay', id, replay }),
        info: (info) => server?.broadcast({ type: 'terminal.info', info }),
        removed: (id) => server?.broadcast({ type: 'terminal.removed', id }),
      },
    })
    terminals.setShellPath(message.settings.shellPath)
    if (message.proxy) terminals.setProxy(message.proxy)
    terminals.setAuthCommands(message.authCommands)
    manager = terminals
    server = new PortServer(
      {
        'terminals.create': (port, params) => terminals.create(port, params),
        'terminals.signIn': (port, params) => terminals.signIn(port, params),
        'terminals.list': (_, params) => terminals.list(params.projectPath),
        'terminals.assign': (_, params) => terminals.assign(params.projectPath, params.sessionId),
        'terminals.attach': (port, params) => terminals.attach(port, params.id),
        'terminals.detach': (port, params) => terminals.detachTerminal(port, params.id),
        'terminals.input': (_, params) => terminals.input(params.id, params.data),
        'terminals.resize': (_, params) => terminals.resize(params.id, params.cols, params.rows),
        'terminals.ack': (port, params) => terminals.ack(port, params.id, params.chars),
        'terminals.kill': (_, params) => terminals.kill(params.id),
        'terminals.restart': (_, params) => terminals.restart(params.id),
        'terminals.rename': (_, params) => terminals.rename(params.id, params.name),
        'terminals.takeOver': (_, params) => terminals.takeOver(params.id),
        'terminals.handBack': (_, params) => terminals.handBack(params.id),
      },
      (port, devicePortId) => {
        terminals.detach(port)
        if (!shuttingDown && devicePortId !== undefined) {
          send({ type: 'terminal-host:device-port-closed', devicePortId })
        }
      },
      warn,
    )
    send({ type: 'terminal-host:ready' })
    // The host starts with the first terminal anyway, so warming the native host kernel now costs
    // nothing and reports a broken native module before anyone types.
    void terminals.warmUp().then((error) => {
      if (shuttingDown) return
      if (error) console.error(error)
      else console.log('native pty loaded')
    })
  }

  async function shutdown(): Promise<void> {
    if (shuttingDown) return
    shuttingDown = true
    server?.closeAll()
    try {
      await manager?.dispose()
    } catch (error) {
      warn(`Terminal manager dispose failed: ${(error as Error).message}`)
    } finally {
      try {
        send({ type: 'terminal-host:stopped' })
      } catch {
        // The parent control channel may already be closed (e.g. IPC disconnect).
      }
      exit(0)
    }
  }

  control.onMessage((message) => {
    if (shuttingDown) return
    switch (message?.type) {
      case 'terminal-host:init':
        if (!manager) init(message)
        break
      case 'terminal-host:locale':
        if (isLocale(message.locale)) setLocale(message.locale)
        break
      case 'terminal-host:settings':
        manager?.setShellPath(message.settings.shellPath)
        break
      case 'terminal-host:proxy':
        manager?.setProxy(message.proxy)
        break
      case 'terminal-host:projects':
        projects?.set(message.paths)
        break
      case 'terminal-host:project-moves':
        manager?.projectsMoved(message.moves)
        break
      case 'terminal-host:sessions-ended':
        manager?.endSessions(message.sessionIds)
        break
      case 'terminal-host:auth-commands':
        manager?.setAuthCommands(message.commands)
        break
      case 'terminal-host:busy-request':
        void (
          manager?.busy(
            Array.isArray(message.excludePids) ? { excludePids: message.excludePids } : undefined,
          ) ?? Promise.resolve([])
        ).then((terminals) => {
          if (!shuttingDown) {
            send({ type: 'terminal-host:busy', requestId: message.requestId, terminals })
          }
        })
        break
      case 'terminal-host:call': {
        const { callId, call } = message
        void (
          manager?.agentCall(call) ??
          Promise.resolve({
            error: { code: 'unavailable' as const, message: t('terminal.starting') },
          })
        ).then((answer) => {
          if (!shuttingDown) send({ type: 'terminal-host:answer', callId, answer })
        })
        break
      }
      case 'terminal-host:turn-ended':
        manager?.turnEnded(message.sessionId)
        break
      case 'terminal-host:shutdown':
        void shutdown()
        break
    }
  })

  return {
    connect: (port, windowId, device = null, devicePortId) => {
      if (!shuttingDown && server) {
        server.attach(port, windowId, device, devicePortId)
        return
      }
      port.close()
      if (!shuttingDown && devicePortId !== undefined) {
        send({ type: 'terminal-host:device-port-closed', devicePortId })
      }
    },
  }
}
