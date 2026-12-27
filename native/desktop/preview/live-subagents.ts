import { clearTimeout, setTimeout } from 'node:timers'
import { subagentRunning } from '@shared/session-groups'
import type { SessionSnapshot } from '@shared/thread'
import type { SubagentDigest } from './live-protocol'
import type { SessionDirectory } from './live-sessions'
import type { HostRequester, ReplicaManager } from './replica'

type Child = NonNullable<ReturnType<SessionDirectory['get']>>

function progress(child: Child, snapshot: SessionSnapshot, projectPath?: string): SubagentDigest {
  const { session, entries, older } = snapshot
  if (
    session.id !== child.id ||
    session.parentId !== child.parentId ||
    session.projectPath !== projectPath ||
    session.agentId !== child.agentId ||
    session.createdAt !== child.createdAt ||
    session.origin !== child.origin
  )
    return { failed: true }
  const digest: SubagentDigest = {}
  // Even a request from the start can come back partial on an older host.
  if (older === null) digest.tools = entries.reduce((n, e) => n + Number(e.kind === 'tool'), 0)
  const end = entries.findLast((entry) => entry.kind === 'turn_end')
  // A stored child is closed. Its latest error has no turn_end, so the last entry may
  // describe an earlier run. While running, a prior duration only marks a repeated run.
  const running = subagentRunning(child)
  const stopReason = running ? undefined : (session.subagent?.stopReason ?? end?.stopReason)
  if (stopReason === 'error') return { ...digest, taskFailed: true }
  if (
    end &&
    (running || stopReason === end.stopReason) &&
    Number.isSafeInteger(end.durationMs) &&
    end.durationMs >= 0
  ) {
    digest.durationMs = end.durationMs
  }
  if (running) {
    const startedAt = session.turnStartedAt ?? (!end && older === null ? child.createdAt : null)
    if (startedAt !== null && Number.isSafeInteger(startedAt) && startedAt > 0) {
      digest.startedAt = startedAt
    }
  } else if (stopReason === 'cancelled') {
    digest.cancelled = true
  }
  return digest
}

// Loading a card must not open its child, change read state or disturb another tab's watch.
const MAX_READS = 4
const REFRESH_MS = 1000

export class LiveSubagents {
  private readonly queue = new Set<string>()
  private readonly reading = new Set<string>()
  private readonly timers = new Map<string, ReturnType<typeof setTimeout>>()
  private readonly reads = new Map<
    string,
    { status: Child['status']; updatedAt: number; at: number }
  >()
  private closed = false

  constructor(
    private readonly port: HostRequester,
    private readonly sessions: SessionDirectory,
    private readonly replicas: ReplicaManager,
  ) {}

  private visible(id: string): Child | undefined {
    if (this.closed) return
    const child = this.sessions.get(id)
    if (
      child?.origin === 'subagent' &&
      child.parentId &&
      this.sessions.has(child.parentId) &&
      this.replicas.showsChild(child.parentId, id)
    )
      return child
  }

  refresh(id: string): void {
    const child = this.visible(id)
    if (!child || this.reading.has(id)) return
    const last = this.reads.get(id)
    // Tool activity can change without advancing updatedAt on a running child.
    if (
      !subagentRunning(child) &&
      last?.status === child.status &&
      last.updatedAt === child.updatedAt &&
      child.digest &&
      !child.digest.failed
    )
      return
    if (last?.status === child.status && subagentRunning(child)) {
      const delay = last.at + REFRESH_MS - Date.now()
      if (delay > 0) {
        if (!this.timers.has(id))
          this.timers.set(
            id,
            setTimeout(() => {
              this.timers.delete(id)
              this.refresh(id)
            }, delay),
          )
        return
      }
    }
    clearTimeout(this.timers.get(id))
    this.timers.delete(id)
    this.queue.add(id)
    this.pump()
  }

  private pump(): void {
    for (const id of this.queue) {
      if (this.reading.size >= MAX_READS) break
      this.queue.delete(id)
      const child = this.visible(id)
      if (!child) continue
      this.reading.add(id)
      void this.read(child)
    }
  }

  private async read(child: Child): Promise<void> {
    const { id, status, updatedAt } = child
    const at = Date.now()
    let digest: SubagentDigest
    try {
      // Only a settled run gets a full read. Running updates use the bounded tail.
      const snapshot = await this.port.request('sessions.snapshot', {
        sessionId: id,
        ...(!subagentRunning(child) && { from: 0 }),
      })
      digest = progress(child, snapshot, this.sessions.hostProjectPath(id))
    } catch {
      digest = { failed: true }
    }
    this.reading.delete(id)
    const current = this.visible(id)
    if (current?.handle === child.handle && current.parentId === child.parentId) {
      this.reads.set(id, { status, updatedAt, at })
      if (
        current.status === status &&
        current.agentId === child.agentId &&
        (current.updatedAt === updatedAt || subagentRunning(current))
      ) {
        this.sessions.setDigest(id, digest)
      }
      if (current !== child) this.refresh(id)
    }
    this.pump()
  }

  forget(id: string): void {
    this.queue.delete(id)
    clearTimeout(this.timers.get(id))
    this.timers.delete(id)
    this.reads.delete(id)
  }

  close(): void {
    this.closed = true
    this.queue.clear()
    for (const timer of this.timers.values()) clearTimeout(timer)
    this.timers.clear()
    this.reads.clear()
  }
}
