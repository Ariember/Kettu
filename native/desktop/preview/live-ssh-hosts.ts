// The host list carries status and connection preferences, never an identity file or key.
import { setTimeout as delay } from 'node:timers/promises'
import {
  parseSshManageAction,
  parseSshManageResult,
  sshIdleTimeoutMinutes,
  sshStartupMode,
  type HostStartupMode,
  type HostStatus,
  type SshConnectionFailure,
  type SshPauseReason,
} from '@shared/remote/hosts'
import { sanitizeSshRawError } from '@shared/ssh-vault'
import type { SshHostClientLike } from './live-host-ssh'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError } from './protocol'

export interface WireSshHostFields {
  sshHasIdentityFile?: true
  sshStartup?: HostStartupMode
  sshIdleTimeoutMinutes?: number
  sshPaused?: SshPauseReason
  sshFailure?: SshConnectionFailure
  retrying?: true
}

export function projectSshHost(host: HostStatus | null): WireSshHostFields {
  if (!host?.ssh) return {}
  const offline = host.connection.state === 'offline' ? host.connection : undefined
  const failure = offline?.sshFailure
  const detail =
    failure?.problem === 'failed' && failure.detail
      ? sanitizeSshRawError(failure.detail)
          .split('\n')
          .map((line) => line.trim())
          .find(Boolean)
          ?.slice(0, 120)
      : undefined
  return {
    ...(host.ssh.identityFile ? { sshHasIdentityFile: true } : {}),
    sshStartup: sshStartupMode(host.ssh),
    sshIdleTimeoutMinutes: sshIdleTimeoutMinutes(host.ssh),
    ...(offline?.sshPaused ? { sshPaused: offline.sshPaused } : {}),
    ...(offline?.retrying ? { retrying: true } : {}),
    ...(failure ? { sshFailure: { problem: failure.problem, ...(detail ? { detail } : {}) } } : {}),
  }
}

export interface WireSshPolicyReply {
  action: 'setSshPolicy'
  hostId: string
  ok: boolean
  reason?: string
}

export async function setSshPolicy(
  client: SshHostClientLike & { statusOf?(id: string): HostStatus | null | undefined },
  shown: ReadonlySet<string>,
  hostId: string,
  data: Record<string, unknown>,
): Promise<WireSshPolicyReply> {
  if (
    data.action !== 'setSshPolicy' ||
    data.hostId !== hostId ||
    Object.keys(data).some((key) => !['action', 'hostId', 'policy'].includes(key))
  ) {
    throw new PreviewError('invalid_request')
  }
  const policy = parseSshManageAction(data.policy)
  if (!policy || (policy.kind !== 'startup' && policy.kind !== 'idle_timeout')) {
    throw new PreviewError('invalid_request')
  }
  if (Object.keys(data.policy as object).some((key) => !Object.hasOwn(policy, key))) {
    throw new PreviewError('unexpected_field')
  }
  if (!shown.has(hostId)) throw new PreviewError('not_found')
  const detail = client.statusOf?.(hostId)
  if (
    !detail?.ssh ||
    detail.removed ||
    (detail.connection.state === 'stopped' && detail.connection.reason === 'removed') ||
    (policy.kind === 'idle_timeout' && sshStartupMode(detail.ssh) === 'on_launch') ||
    !client.manageSsh
  ) {
    throw new PreviewError('operation_restricted')
  }
  const result = parseSshManageResult(await client.manageSsh(hostId, policy))
  if (!result) throw new PreviewError('request_failed')
  return {
    action: 'setSshPolicy',
    hostId,
    ok: result.ok,
    ...(!result.ok ? { reason: result.reason } : {}),
  }
}

export interface WireSshWorkReply {
  action: 'sshRunningWork'
  hostId: string
  work: {
    sessions: number
    terminals: number
    background: number
    systemdCgroupKill: boolean
  } | null
}

export type WireSshHostReply = WireSshPolicyReply | WireSshWorkReply

// A missing answer never counts as an idle host. Keep commands, titles and project paths
// on the host side, just like the confirmation in the native fleet updater.
export async function handleSshHost(
  hub: RemoteHub,
  shown: ReadonlySet<string>,
  hostId: string,
  data: Record<string, unknown>,
): Promise<WireSshHostReply> {
  if (data.action === 'setSshPolicy') {
    return setSshPolicy(hub.client(), shown, hostId, data)
  }
  if (
    data.action !== 'sshRunningWork' ||
    data.hostId !== hostId ||
    Object.keys(data).some((key) => key !== 'action' && key !== 'hostId')
  ) {
    throw new PreviewError('invalid_request')
  }
  const reply: WireSshWorkReply = { action: 'sshRunningWork', hostId, work: null }
  let generation: number | undefined
  for (let attempt = 0; attempt < 3; attempt++) {
    if (!shown.has(hostId)) throw new PreviewError('not_found')
    const host = hub.client().statusOf(hostId)
    if (!host?.ssh || host.removed) throw new PreviewError('operation_restricted')
    if (host.connection.state !== 'online') return reply
    const admin = hub.updatesPort(hostId)
    generation ??= admin.generation
    if (generation !== admin.generation) throw new PreviewError('session_closed')
    try {
      const work = await admin.runningWork()
      if (!shown.has(hostId) || hub.updatesPort(hostId).generation !== generation) return reply
      if (Array.isArray(work?.sessions) && Array.isArray(work.terminals)) {
        const background = work.terminals.filter((item) => item.background).length
        return {
          ...reply,
          work: {
            sessions: work.sessions.length,
            terminals: work.terminals.length - background,
            background,
            systemdCgroupKill: work.systemdCgroupKill === true,
          },
        }
      }
    } catch {
      // As in host-running-work, give a transient read failure two further attempts.
    }
    if (attempt < 2) await delay(1000)
  }
  return reply
}
