// Opt-in update of already paired SSH daemons. The view can only change the
// preference. All targets, versions and authorization come from the local hub.
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { shouldAutoConfirmRemote } from '@shared/fleet-updates'
import { writeLog } from '@shared/log/process-log'
import { DEVICE_ID, deviceId } from '@shared/remote/device'
import type { HostInfo } from '@shared/remote/host-admin'
import type { HostStatus } from '@shared/remote/hosts'
import {
  evaluateSshAutoUpdate,
  isValidDesktopReleaseVersion,
  isSshDaemonStrictlyOlder,
} from '@shared/ssh-auto-update'
import type { UpdateStatus } from '@shared/updates'
import { readJsonFile, writeFileAtomic } from '../../../src/host-services/json-file'
import { checkStore } from './live-account'
import type { RemoteHub } from './live-remote-hub'
import type { LiveSettings } from './live-settings'

type Admin = ReturnType<RemoteHub['updatesPort']>
type Preferences = Pick<LiveSettings, 'snapshot' | 'onSshAutoUpdateChange'>
type Wait = (signal: AbortSignal) => Promise<void>
type Activity = 'waiting' | 'updating' | 'failed'
interface Job {
  host: HostStatus
  generation: number
  controller: AbortController
}

// Persist the target before issuing the first update RPC. A crash, timeout or
// failed install must not create an unattended loop on the next connection.
class Attempts {
  private queue = Promise.resolve()
  private readonly file: string
  constructor(profile: string) {
    this.file = join(profile, 'ssh-update-attempts.json')
  }

  private serialize<T>(work: () => Promise<T>) {
    const run = this.queue.then(work)
    this.queue = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }
  reset() {
    return this.serialize(async () => {
      await checkStore(this.file)
      await writeFileAtomic(this.file, '{}', 0o600)
    })
  }
  reserve(id: string, target: string, active: () => boolean) {
    return this.serialize(async () => {
      await checkStore(this.file)
      const saved = await readJsonFile(this.file)
      const previous = saved.kind === 'missing' ? {} : saved.kind === 'ok' ? saved.value : null
      if (
        !previous ||
        typeof previous !== 'object' ||
        Array.isArray(previous) ||
        !Object.entries(previous).every(
          ([id, version]) =>
            DEVICE_ID.test(id) &&
            typeof version === 'string' &&
            isValidDesktopReleaseVersion(version),
        )
      )
        throw Error('invalid_attempts')
      if (!active() || (previous as Record<string, string>)[id] === target) return false
      await checkStore(this.file)
      await writeFileAtomic(this.file, JSON.stringify({ ...previous, [id]: target }), 0o600)
      return active()
    })
  }
}

export class SshDaemonUpdates {
  private readonly attempts: Attempts
  private readonly jobs = new Map<string, Job>()
  private readonly states = new Map<string, Activity>()
  private readonly unsubscribe: () => void
  private ids = new Set<string>()
  private closed = false
  private reset: Promise<boolean> = Promise.resolve(true)
  constructor(
    private readonly hub: RemoteHub,
    profile: string,
    private readonly settings: Preferences,
    private readonly version: string,
    private readonly blocked: (id: string) => boolean,
    private readonly wait: Wait = (signal) => delay(3000, undefined, { signal, ref: false }),
  ) {
    this.attempts = new Attempts(profile)
    this.unsubscribe = settings.onSshAutoUpdateChange((enabled) => {
      this.stop()
      if (enabled && !this.closed && isValidDesktopReleaseVersion(this.version)) {
        this.reset = this.attempts.reset().then(
          () => true,
          () => {
            writeLog('warn', 'fleet-updates', 'ssh_attempts_reset_failed')
            return false
          },
        )
        void this.sync(this.ids).catch(() => writeLog('warn', 'fleet-updates', 'ssh_sync_failed'))
      }
    })
  }

  state(id: string) {
    return this.states.get(id)
  }
  stopHost(id: string) {
    this.jobs.get(id)?.controller.abort()
    this.jobs.delete(id)
    this.states.delete(id)
  }
  private stop() {
    for (const job of this.jobs.values()) job.controller.abort()
    this.jobs.clear()
    this.states.clear()
  }
  close() {
    this.closed = true
    this.stop()
    this.unsubscribe()
  }

  private enabled() {
    return (
      !this.closed &&
      isValidDesktopReleaseVersion(this.version) &&
      this.settings.snapshot().remote.autoUpdateSshDaemons === true
    )
  }
  private active(job: Job): boolean {
    const current = job.host
    if (
      !this.enabled() ||
      job.controller.signal.aborted ||
      !this.ids.has(current.id) ||
      this.blocked(current.id) ||
      this.hub.settingsGeneration(current.id) !== job.generation
    )
      return false
    const host = this.hub.client().statusOf(current.id)
    return (
      host?.connection.state === 'online' &&
      !!host.ssh &&
      host.id === current.id &&
      host.version === current.version &&
      host.ssh.target === current.ssh?.target &&
      host.ssh.sshPort === current.ssh?.sshPort &&
      host.publicKey === current.publicKey
    )
  }

  async sync(ids: Iterable<string>) {
    this.ids = new Set(ids)
    if (!this.enabled()) {
      this.stop()
      return
    }
    for (const [id, job] of this.jobs) if (!this.active(job)) this.stopHost(id)
    for (const id of this.states.keys()) if (!this.ids.has(id)) this.states.delete(id)
    const pending: Promise<void>[] = []
    for (const id of this.ids) {
      if (!DEVICE_ID.test(id) || this.jobs.has(id) || this.blocked(id)) continue
      const generation = this.hub.settingsGeneration(id)
      if (generation === null) continue
      const host = this.hub.client().statusOf(id)
      if (!host?.ssh || host.connection.state !== 'online') continue
      const job = {
        host: { ...host, ssh: { ...host.ssh } },
        generation,
        controller: new AbortController(),
      }
      if (this.decision(job, null, null).action !== 'wait_for_info') {
        this.states.delete(id)
        continue
      }
      this.jobs.set(id, job)
      pending.push(
        this.run(job)
          .catch(() => {
            if (!job.controller.signal.aborted && this.enabled()) {
              this.states.set(id, 'failed')
              writeLog('warn', 'fleet-updates', 'ssh_update_failed')
            }
          })
          .finally(() => {
            if (this.jobs.get(id) === job) {
              this.jobs.delete(id)
              if (this.states.get(id) !== 'failed') this.states.delete(id)
            }
          }),
      )
    }
    await Promise.all(pending)
  }

  private decision(job: Job, info: HostInfo | null, status: UpdateStatus | null) {
    const host = job.host
    return evaluateSshAutoUpdate({
      enabled: this.enabled(),
      desktopVersion: this.version,
      desktopChannel: this.settings.snapshot().updates.channel,
      host: {
        id: host.id,
        hasSsh: !!host.ssh,
        connectionState: host.connection.state,
        version: host.version,
      },
      hostInfo: info,
      remoteStatus: status,
      sshUpdateState: null,
      hasRestartSession: false,
      hasPendingAction: this.blocked(host.id),
      hasLegacyIdleWait: false,
      attemptedVersion: null,
    })
  }

  private async run(job: Job) {
    if (!(await this.reset)) throw Error('attempts_unavailable')
    if (!this.active(job)) return
    const id = job.host.id
    const admin = this.hub.updatesPort(id)
    if (admin.generation !== job.generation) return
    const info = await admin.info()
    // A desktop connected via a different route, development daemon, or
    // ambiguous response must not be treated as an updatable SSH daemon.
    if (
      !this.active(job) ||
      info?.isPackaged !== true ||
      info.remoteSwitch !== false ||
      info.version !== job.host.version ||
      typeof info.updates !== 'boolean'
    )
      return
    const status = info.updates ? await admin.status() : null
    if (!this.active(job)) return
    const decision = this.decision(job, info, status)
    if (decision.action !== 'trigger') return
    if (decision.channel === 'remote-admin') {
      if (
        !status ||
        !info.remoteUpdateFlow ||
        status.readOnly !== false ||
        status.mode !== 'install' ||
        status.current !== job.host.version ||
        status.state.kind === 'error' ||
        status.phase === 'cancelled' ||
        status.phase === 'failed'
      )
        return
    }
    const device = await deviceId(this.hub.client().options.key.publicKey)
    if (!this.active(job)) return
    if (!(await this.attempts.reserve(id, decision.targetVersion, () => this.active(job)))) return
    this.states.set(id, 'waiting')
    if (decision.channel === 'ssh') {
      await this.legacy(job, admin, device)
      return
    }
    // A signed host update service owns package verification and the final
    // busy-work check. An unsupported or denied request never falls back to SSH.
    if (!(await this.waitHarnesses(job))) return
    const fresh = await admin.status()
    if (
      !this.active(job) ||
      this.decision(job, info, fresh).action !== 'trigger' ||
      fresh.current !== job.host.version ||
      fresh.mode !== 'install' ||
      fresh.readOnly !== false ||
      !['idle', 'available', 'ready'].includes(fresh.state.kind) ||
      (fresh.state.kind === 'available' && fresh.state.mode !== 'install') ||
      fresh.phase === 'failed' ||
      fresh.phase === 'cancelled' ||
      (fresh.requestId &&
        fresh.initiator &&
        (fresh.initiator.kind !== 'remote' || fresh.initiator.deviceId !== device)) ||
      ('version' in fresh.state && !isSshDaemonStrictlyOlder(job.host.version, fresh.state.version))
    )
      return
    this.states.set(id, 'updating')
    const result = fresh.state.kind === 'ready' ? await admin.restart() : await admin.download()
    if (!this.active(job)) return
    await this.follow(job, admin, result, device, fresh.state.kind === 'ready')
  }

  private async waitHarnesses(job: Job) {
    while (this.active(job)) {
      const agents = await this.hub.port(job.host.id).request('agents.list', undefined)
      if (!Array.isArray(agents)) throw Error('invalid_harnesses')
      if (!agents.some((agent) => agent.task?.kind === 'update' && agent.task.state === 'running'))
        return this.active(job)
      await this.wait(job.controller.signal)
    }
    return false
  }

  private async follow(
    job: Job,
    admin: Admin,
    status: UpdateStatus,
    device: string,
    restarted: boolean,
  ) {
    const id = job.host.id
    let request = status.requestId
    if (!request || status.initiator?.deviceId !== device || status.initiator?.kind !== 'remote')
      return
    while (this.active(job)) {
      if (
        status.requestId !== request ||
        status.initiator?.kind !== 'remote' ||
        status.initiator.deviceId !== device ||
        status.current !== job.host.version ||
        status.readOnly !== false ||
        status.mode !== 'install'
      )
        break
      if (status.phase === 'failed' || status.state.kind === 'error') throw Error('rejected')
      const pending = status.confirmation
      if (pending || status.hostConfirmation) {
        if (
          status.phase === 'awaiting_confirmation' &&
          pending &&
          pending.requestId === request &&
          pending.initiator.kind === 'remote' &&
          pending.initiator.deviceId === device &&
          (!pending.version || isSshDaemonStrictlyOlder(job.host.version, pending.version)) &&
          pending.busy.unsavedFiles === 0 &&
          (pending.busy.backgroundTerminals ?? 0) === 0 &&
          !pending.busy.terminalDetails?.some((terminal) => terminal.background) &&
          [pending.busy.sessions, pending.busy.waitableSessions, pending.busy.terminals].every(
            (n) => Number.isSafeInteger(n) && n >= 0,
          ) &&
          shouldAutoConfirmRemote(pending, 'whenIdle', true) === 'whenIdle'
        ) {
          await admin.confirm(request, 'whenIdle')
        }
        break
      }
      if (
        !restarted &&
        status.state.kind === 'ready' &&
        status.phase === 'ready' &&
        !status.restartWhenIdle
      ) {
        if (!(await this.waitHarnesses(job))) return
        const ready = await admin.status()
        if (
          !this.active(job) ||
          ready.state.kind !== 'ready' ||
          ready.phase !== 'ready' ||
          ready.requestId !== request ||
          ready.initiator?.kind !== 'remote' ||
          ready.initiator.deviceId !== device ||
          ready.state.version !== status.state.version ||
          !isSshDaemonStrictlyOlder(job.host.version, ready.state.version) ||
          ready.readOnly !== false ||
          ready.mode !== 'install' ||
          ready.current !== job.host.version ||
          ready.restartWhenIdle !== null ||
          ready.confirmation ||
          ready.hostConfirmation
        )
          return
        restarted = true
        status = await admin.restart()
        request = status.requestId
        if (!request) return
        continue
      }
      if (
        status.phase !== 'checking' &&
        status.phase !== 'accepted' &&
        status.phase !== 'downloading'
      )
        break
      await this.wait(job.controller.signal)
      if (!this.active(job)) return
      status = await admin.status()
    }
    if (this.jobs.get(id) === job) this.states.delete(id)
  }

  private async legacy(job: Job, admin: Admin, device: string) {
    let idle = 0
    const id = job.host.id
    // Require two consecutive authoritative idle snapshots. Unknown work
    // state, background processes or denied access can never mean idle.
    while (this.active(job)) {
      if (!(await this.waitHarnesses(job))) return
      const work = await admin.runningWork()
      if (!this.active(job)) return
      if (
        !Array.isArray(work?.terminals) ||
        !Array.isArray(work?.sessions) ||
        work.terminals.some((t) => t.background)
      )
        throw Error('cannot_verify_idle')
      idle = work.sessions.length || work.terminals.length ? 0 : idle + 1
      if (idle >= 2) {
        if (!(await admin.paired(device))) throw Error('pairing_revoked')
        if (!this.active(job)) return
        const client = this.hub.client()
        if (
          client.options.client.version !== this.version ||
          this.settings.snapshot().updates.channel === 'beta'
        )
          return
        this.states.set(id, 'updating')
        // HostClient uses verifiedInstallPlan (signed checksums), validates
        // the paired identity and refuses foreground-only service restarts.
        const result = await client.manageSsh(id, { kind: 'update' })
        if (this.jobs.get(id) !== job) return
        if (!result.ok) throw Error('install_failed')
        this.states.delete(id)
        return
      }
      await this.wait(job.controller.signal)
    }
  }
}
