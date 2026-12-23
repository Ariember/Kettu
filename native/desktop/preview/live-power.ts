import { execFile, spawn, type ChildProcess } from 'node:child_process'
import { promisify } from 'node:util'
import type { RemotePreventSleep } from '@shared/settings'
import { hostKernel, nativeTask } from '../../../src/agent-host/native-kernel'
import { createLogger } from '../../../src/host-services/log'
import {
  IdleSleepBlocker,
  LinuxSleepInhibitorBackend,
  type PowerSaveBackend,
} from '../../../src/host-services/power-save'

const log = createLogger('desktop-power')

function systemBackend(): PowerSaveBackend {
  if (process.platform === 'linux') return new LinuxSleepInhibitorBackend({ log })
  if (process.platform === 'win32') {
    return {
      start() {
        try {
          hostKernel().setIdleSleepBlocked(true)
          return 1
        } catch (error) {
          log.warn('Could not prevent idle sleep')
          throw error
        }
      },
      stop() {
        try {
          hostKernel().setIdleSleepBlocked(false)
        } catch {
          log.warn('Could not release idle sleep request')
        }
      },
    }
  }
  let child: ChildProcess | undefined
  return {
    start() {
      // The pipe also releases the assertion if the host exits unexpectedly.
      const process = spawn('/usr/bin/caffeinate', ['-i', '/bin/cat'], {
        stdio: ['pipe', 'ignore', 'ignore'],
      })
      child = process
      process.stdin?.on('error', () => {
        if (child === process) log.warn('Idle sleep assertion ended unexpectedly')
      })
      process.once('error', () => {
        if (child === process) child = undefined
        log.warn('Could not start caffeinate')
      })
      process.once('exit', () => {
        if (child === process) {
          child = undefined
          log.warn('Idle sleep assertion ended unexpectedly')
        }
      })
      return 1
    },
    stop() {
      const previous = child
      child = undefined
      previous?.stdin?.end()
    },
    isStarted: () => !!child,
  }
}

async function onBattery(): Promise<boolean> {
  type Battery = { onBattery: boolean } | null
  if (process.platform === 'darwin') {
    const { stdout } = await promisify(execFile)('/usr/bin/pmset', ['-g', 'batt'], {
      timeout: 4000,
    })
    return (await nativeTask<Battery>('systemLoad.parsePmset', {}, stdout))?.onBattery ?? false
  }
  const result =
    process.platform === 'win32'
      ? await nativeTask<{ battery: Battery }>('systemLoad.readWindowsBattery', {})
      : await nativeTask<{ battery: Battery }>('systemLoad.readLinuxPower', {
          raplFrom: null,
          raplTo: null,
        })
  return result.battery?.onBattery ?? false
}

export class DesktopPower {
  readonly blocker = new IdleSleepBlocker({ backend: systemBackend(), onBattery: true })
  private monitor?: { close(): void }
  private poll?: NodeJS.Timeout
  private closed = false

  listen(onPower: (state: 'suspend' | 'resume') => void): void {
    if (process.platform === 'win32') {
      try {
        this.monitor = hostKernel().monitorPower((state) => {
          if (!this.closed) onPower(state)
        })
      } catch {
        log.warn('Power events unavailable, monitoring clock changes')
      }
    }
  }

  setRemote({
    enabled,
    preventSleep,
  }: {
    enabled: boolean
    preventSleep: RemotePreventSleep
  }): void {
    this.blocker.setRemote(enabled, preventSleep)
    if (!enabled || preventSleep !== 'ac') {
      clearInterval(this.poll)
      this.poll = undefined
      return
    }
    if (this.poll || this.closed) return
    const update = async () => {
      try {
        const battery = await onBattery()
        if (this.poll === timer) this.blocker.setOnBattery(battery)
      } catch {
        if (this.poll === timer) {
          this.blocker.setOnBattery(true)
          log.warn('Could not determine the AC power state')
        }
      }
    }
    const timer = setInterval(() => void update(), 30_000)
    this.poll = timer.unref()
    void update()
  }

  close(): void {
    this.closed = true
    clearInterval(this.poll)
    this.poll = undefined
    this.monitor?.close()
    this.blocker.dispose()
  }
}
