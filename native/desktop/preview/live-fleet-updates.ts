// Fleet actions live on the local main window. No arbitrary host-admin method,
// update command, device ID, filesystem path, raw error, or token crosses the UI pipe.
import type { AgentStatus } from '@shared/agent-host'
import { isHarnessId, type HarnessId } from '@shared/agents'
import { writeLog } from '@shared/log/process-log'
import { isValidDesktopReleaseVersion } from '@shared/ssh-auto-update'
import type { UpdateStatus } from '@shared/updates'
import { projectUpdatePlan } from './live-settings-agents'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError } from './protocol'
import { version as desktopVersion } from '../../../package.json'
import { SshDaemonUpdates } from './live-ssh-daemons'
import type { LiveSettings } from './live-settings'

declare const __KETTU_GPUI_PACKAGED__: boolean
const packaged = typeof __KETTU_GPUI_PACKAGED__ !== 'undefined' && __KETTU_GPUI_PACKAGED__ === true

const READ = ['status', 'check', 'checkHarnesses'] as const
const CHANGE = [
  'download',
  'restart',
  'cancel',
  'whenIdle',
  'now',
  'harnessUpdate',
  'harnessSkip',
  'harnessCancel',
] as const
const operations = [...READ, ...CHANGE]
type Operation = (typeof operations)[number]
const APP_STATES = new Set([
  'off',
  'idle',
  'checking',
  'available',
  'moving',
  'downloading',
  'ready',
  'error',
])
const ACTIVE_PHASES = new Set([
  'awaiting_confirmation',
  'waiting_for_idle',
  'awaiting_host_confirmation',
  'restarting',
  'failed',
  'cancelled',
])
const REVISION_MS = 5 * 60 * 1000

function version(input: unknown) {
  return typeof input === 'string' && /^v?\d[0-9A-Za-z.+_-]{0,63}$/.test(input) ? input : null
}

function count(input: unknown) {
  return typeof input === 'number' && Number.isSafeInteger(input) && input >= 0 ? input : 0
}

function appStatus(status: UpdateStatus) {
  const state = status?.state
  if (!state || !APP_STATES.has(state.kind)) throw new PreviewError('request_failed')
  const pending = status.confirmation
  const phase = status.phase && ACTIVE_PHASES.has(status.phase) ? status.phase : state.kind
  const target = version(pending?.version ?? ('version' in state ? state.version : null))
  const install = status.mode === 'install' && status.readOnly === false
  return {
    phase,
    current: version(status.current),
    target,
    checked: state.kind === 'idle' && typeof state.checkedAt === 'number',
    progress: state.kind === 'downloading' ? Math.min(100, count(Math.trunc(state.percent))) : null,
    canCheck: !pending && ['idle', 'available', 'error', 'failed', 'cancelled'].includes(phase),
    canDownload:
      !!target &&
      !pending &&
      install &&
      phase === 'available' &&
      state.kind === 'available' &&
      state.mode === 'install',
    canRestart: !!target && !pending && install && phase === 'ready',
    canCancel: pending
      ? pending.choices.includes('cancel')
      : phase === 'downloading' || phase === 'waiting_for_idle',
    canWait: !!pending && pending.choices.includes('whenIdle'),
    canNow: !!pending && pending.choices.includes('now'),
    sessions: count(pending?.busy.sessions),
    terminals: count(pending?.busy.terminals),
    unsaved: count(pending?.busy.unsavedFiles),
    systemd: pending?.busy.systemdCgroupKill === true,
  }
}

function harnessRows(statuses: readonly AgentStatus[]) {
  if (!Array.isArray(statuses) || statuses.length > 4096) throw new PreviewError('request_failed')
  const seen = new Set<HarnessId>()
  const rows = []
  for (const status of statuses) {
    const id = status?.id
    if (
      !isHarnessId(id) ||
      id === 'fake-agent' ||
      status.harnessId !== id ||
      status.isDefault !== true ||
      status.uninstalled ||
      seen.has(id)
    )
      continue
    seen.add(id)
    const task = status.task?.kind === 'update' ? status.task : null
    if (!status.update && !task && !status.cli?.update) continue
    const plan = projectUpdatePlan(id, status, status.disabled === true)
    const current = version(plan.currentVersion)
    const target = version(plan.targetVersion ?? status.cli?.update?.version)
    const canUpdate =
      !!target &&
      !!plan.fingerprint &&
      !plan.skipped &&
      plan.eligible &&
      !status.automatic?.noChecksum
    rows.push({
      id,
      current,
      target,
      canUpdate,
      skipped: plan.skipped,
      busy: task?.state === 'running',
      failed: task?.state === 'failed',
      source: plan.sourceKind,
      downgrade: plan.downgrade,
      canSkip: canUpdate && !task,
      fingerprint: plan.fingerprint,
    })
  }
  return rows
}

type App = ReturnType<typeof appStatus>
type Harness = ReturnType<typeof harnessRows>[number]
interface Snapshot {
  revision: number
  generation: number
  expires: number
  app: App | null
  requestId: string | null
  harnesses: Harness[] | null
}
export interface FleetView {
  autoUpdate?: ReturnType<SshDaemonUpdates['state']>
  hostId: string
  generation: number
  revision: number
  app: App | null
  harnesses: Omit<Harness, 'fingerprint'>[] | null
}

function matchesApp(before: App | null, after: App) {
  return (
    before &&
    before.current === after.current &&
    before.target === after.target &&
    before.phase === after.phase &&
    before.sessions === after.sessions &&
    before.terminals === after.terminals &&
    before.unsaved === after.unsaved &&
    before.systemd === after.systemd
  )
}

export class FleetUpdates {
  private readonly snapshots = new Map<string, Snapshot>()
  private readonly active = new Map<string, { row: number; cancelled: boolean }>()
  private readonly automatic?: SshDaemonUpdates
  private readonly manual = new Set<string>()
  private nextRevision = 0
  private closed = false
  constructor(
    private readonly hub: RemoteHub,
    private readonly known: (host: string) => boolean,
    options?: { profile: string; settings: LiveSettings },
  ) {
    if (packaged && options && isValidDesktopReleaseVersion(desktopVersion)) {
      this.automatic = new SshDaemonUpdates(
        hub,
        options.profile,
        options.settings,
        desktopVersion,
        (id) => this.closed || !this.known(id) || this.active.has(id) || this.manual.has(id),
      )
    }
  }

  syncHosts(ids: Iterable<string>) {
    void this.automatic?.sync(ids).catch(() => writeLog('warn', 'fleet-updates', 'ssh_sync_failed'))
  }

  close() {
    this.automatic?.close()
    this.manual.clear()
    this.closed = true
    this.snapshots.clear()
    this.active.clear()
  }

  async handle(hostId: string, data: Record<string, unknown>): Promise<FleetView> {
    let claimed = false
    try {
      return await this.perform(hostId, data, () => {
        if (this.manual.has(hostId)) {
          if (data.operation === 'harnessCancel' && this.active.has(hostId)) return
          throw new PreviewError('session_busy')
        }
        claimed = true
        this.manual.add(hostId)
        this.automatic?.stopHost(hostId)
      })
    } finally {
      if (claimed) this.manual.delete(hostId)
    }
  }
  private async perform(
    hostId: string,
    data: Record<string, unknown>,
    claim: () => void,
  ): Promise<FleetView> {
    if (this.closed || !this.known(hostId)) throw new PreviewError('operation_restricted')
    const op = data.operation as Operation
    if (!operations.includes(op)) throw new PreviewError('invalid_request')
    const read = op === 'status' || op === 'check' || op === 'checkHarnesses'
    const keys = [
      'action',
      'hostId',
      'operation',
      ...(!read ? ['generation', 'revision', 'confirmed'] : []),
      ...(op.startsWith('harness') ? ['index'] : []),
    ]
    if (Object.keys(data).some((k) => !keys.includes(k))) throw new PreviewError('unexpected_field')
    const admin = this.hub.updatesPort(hostId)
    const port = this.hub.port(hostId)
    const { generation } = admin
    const before = this.snapshots.get(hostId)
    const assertActive = () => {
      if (
        this.closed ||
        !this.known(hostId) ||
        this.hub.updatesPort(hostId).generation !== generation
      )
        throw new PreviewError('session_closed')
    }
    const task = this.active.get(hostId)
    if (task && op !== 'harnessCancel') throw new PreviewError('session_busy')
    const check = op === 'check' || op === 'checkHarnesses'
    let app: UpdateStatus | null = null
    let harnesses: Harness[] | null = null
    if (read) {
      const fetchApp = async () => {
        const current = await admin.status()
        assertActive()
        if (op === 'check' && appStatus(current).canCheck) return admin.check()
        return current
      }
      const [desktop, agents] = await Promise.allSettled([
        fetchApp(),
        port.request(check ? 'agents.checkUpdates' : 'agents.list', undefined),
      ])
      assertActive()
      if (desktop.status === 'fulfilled') app = desktop.value
      if (agents.status === 'fulfilled') harnesses = harnessRows(agents.value)
      if (!app && !harnesses) throw new PreviewError('request_failed')
    } else {
      const assertFresh = () => {
        assertActive()
        if (
          !before ||
          data.confirmed !== true ||
          data.revision !== before.revision ||
          data.generation !== generation ||
          before.generation !== generation ||
          this.snapshots.get(hostId) !== before ||
          Date.now() >= before.expires
        )
          throw new PreviewError('operation_restricted')
        return before
      }
      const saved = assertFresh()
      claim()
      if (op === 'harnessUpdate' || op === 'harnessSkip' || op === 'harnessCancel') {
        const index = data.index
        if (typeof index !== 'number' || !Number.isSafeInteger(index) || index < 0)
          throw new PreviewError('invalid_request')
        const row = saved.harnesses?.[index]
        if (!row || (task && task.row !== index)) throw new PreviewError('operation_restricted')
        const current = harnessRows(await port.request('agents.list', undefined)).find(
          (a) => a.id === row.id,
        )
        assertFresh()
        if (!current || current.current !== row.current || current.target !== row.target)
          throw new PreviewError('conflict')
        if (op === 'harnessCancel') {
          if (!current.busy || (!row.busy && !task)) throw new PreviewError('conflict')
          if (task) task.cancelled = true
          await port.request('agents.cancelTask', { agentId: row.id })
        } else {
          if (
            !row.fingerprint ||
            row.fingerprint !== current.fingerprint ||
            !current.canUpdate ||
            current.busy
          )
            throw new PreviewError('conflict')
          if (op === 'harnessSkip') {
            if (!current.canSkip) throw new PreviewError('operation_restricted')
            await port.request('agents.skipUpdate', { agentId: row.id })
          } else {
            const active = { row: index, cancelled: false }
            this.active.set(hostId, active)
            try {
              await port.request('agents.update', { agentId: row.id })
              if (active.cancelled) throw new PreviewError('operation_restricted')
            } finally {
              this.active.delete(hostId)
            }
          }
        }
        assertActive()
        const after = await port.request('agents.list', undefined)
        assertActive()
        harnesses = harnessRows(after)
        const changed = after.find((agent) => agent.id === row.id)
        if (
          op === 'harnessUpdate' &&
          (!changed ||
            changed.task?.state === 'failed' ||
            changed.state === 'failed' ||
            (changed.task?.state !== 'running' &&
              ![changed.version, changed.package?.version, changed.release?.version].includes(
                row.target!,
              )))
        )
          throw new PreviewError('request_failed')
        if (op === 'harnessSkip' && !changed?.updateSkipped)
          throw new PreviewError('request_failed')
      } else {
        const current = await admin.status()
        const state = appStatus(current)
        assertFresh()
        if (
          !matchesApp(saved.app, state) ||
          saved.requestId !== (current.confirmation?.requestId ?? null)
        )
          throw new PreviewError('conflict')
        if (op === 'download' && state.canDownload) app = await admin.download()
        else if (op === 'restart' && state.canRestart) app = await admin.restart()
        else if (op === 'cancel' && state.canCancel)
          app = current.confirmation
            ? await admin.confirm(current.confirmation.requestId, 'cancel')
            : await admin.cancel()
        else if (op === 'now' && state.canNow && current.confirmation)
          app = await admin.confirm(current.confirmation.requestId, 'now')
        else if (op === 'whenIdle' && state.canWait && current.confirmation)
          app = await admin.confirm(current.confirmation.requestId, 'whenIdle')
        else throw new PreviewError('operation_restricted')
      }
      assertActive()
    }
    const revision = ++this.nextRevision
    const snapshot: Snapshot = {
      revision,
      generation,
      expires: Date.now() + REVISION_MS,
      app: app ? appStatus(app) : read ? null : (before?.app ?? null),
      requestId: app
        ? (app.confirmation?.requestId ?? null)
        : read
          ? null
          : (before?.requestId ?? null),
      harnesses: read ? harnesses : (harnesses ?? before?.harnesses ?? null),
    }
    this.snapshots.set(hostId, snapshot)
    return {
      hostId,
      revision,
      generation,
      app: snapshot.app,
      ...(this.automatic?.state(hostId) ? { autoUpdate: this.automatic.state(hostId) } : {}),
      harnesses:
        snapshot.harnesses?.map(
          ({
            id,
            current,
            target,
            canUpdate,
            skipped,
            busy,
            failed,
            source,
            downgrade,
            canSkip,
          }) => ({
            id,
            current,
            target,
            canUpdate,
            skipped,
            busy,
            failed,
            source,
            downgrade,
            canSkip,
          }),
        ) ?? null,
    }
  }
}
