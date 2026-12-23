// Local SSH config discovery and SSH host management (`changeSsh`, `uninstallSsh`) for GPUI --live.
// Reuses the real `listSshConfigHosts` reader and `HostClient.manageSsh` with strict output
// sanitization, bounded counts, secret redaction, and safe failure mapping.
import { isPort } from '@shared/remote/address'
import {
  parseSshManageResult,
  type KnownHost,
  type SshConfigHost,
  type SshConfigHosts,
  type SshManageAction,
  type SshManageFailure,
  type SshManageResult,
} from '@shared/remote/hosts'
import { listSshConfigHosts } from '../../../src/host-services/ssh-config'
import { PreviewError, toSafeErrorCode } from './protocol'

const MAX_CONFIG_HOSTS = 500
const MAX_FIELD_CHARS = 256
const MAX_PATH_CHARS = 512
const MAX_DETAIL_CHARS = 512
const SENSITIVE_MARKER_RE = /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-/i

export interface WireSshConfigHost {
  alias: string
  user: string | null
  hostname: string
  port: number
  proxyJump?: string
  hostId?: string
}

export type WireSshConfigHosts =
  | { state: 'ok'; hosts: WireSshConfigHost[] }
  | { state: 'failed'; reason: 'ssh_missing' }
  | { state: 'failed'; reason: 'unreadable'; path: string; detail: string }

export interface WireSshConfigReply {
  action: 'sshConfig'
  config: WireSshConfigHosts
}

export interface WireSshManageReply {
  action: 'changeSsh' | 'uninstallSsh'
  hostId: string
  ok: boolean
  reason?: SshManageFailure
  detail?: string
}

export interface SshHostClientLike {
  knownHosts?(): KnownHost[]
  manageSsh?(id: string, action: SshManageAction): Promise<SshManageResult>
}

export type ListSshConfigFn = (options: { known: readonly KnownHost[] }) => Promise<SshConfigHosts>

function sanitizeLine(value: unknown, maxChars: number): string | null {
  if (typeof value !== 'string') return null
  const cleaned = value
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (!cleaned || SENSITIVE_MARKER_RE.test(cleaned)) return null
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
}

function sanitizeDetail(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined
  const cleaned = value
    .replace(/\r\n/g, '\n')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ' '))
    .trim()
  if (!cleaned || SENSITIVE_MARKER_RE.test(cleaned)) return undefined
  return cleaned.length > MAX_DETAIL_CHARS ? cleaned.slice(0, MAX_DETAIL_CHARS) : cleaned
}

export function sanitizeSshConfigHosts(raw: SshConfigHosts): WireSshConfigHosts {
  if (raw.state === 'failed') {
    if (raw.reason === 'ssh_missing') {
      return { state: 'failed', reason: 'ssh_missing' }
    }
    return {
      state: 'failed',
      reason: 'unreadable',
      path: sanitizeLine(raw.path, MAX_PATH_CHARS) ?? '~/.ssh/config',
      detail: sanitizeDetail(raw.detail) ?? 'unreadable',
    }
  }
  const hosts: WireSshConfigHost[] = []
  const seen = new Set<string>()
  for (const entry of raw.hosts.slice(0, MAX_CONFIG_HOSTS)) {
    const alias = sanitizeLine(entry.alias, MAX_FIELD_CHARS)
    const hostname = sanitizeLine(entry.hostname, MAX_FIELD_CHARS)
    if (!alias || !hostname || seen.has(alias)) continue
    seen.add(alias)
    const user = entry.user === null ? null : sanitizeLine(entry.user, MAX_FIELD_CHARS)
    const port = isPort(entry.port) ? entry.port : 22
    const proxyJump =
      entry.proxyJump !== undefined
        ? (sanitizeLine(entry.proxyJump, MAX_FIELD_CHARS) ?? undefined)
        : undefined
    const hostId =
      entry.hostId !== undefined
        ? (sanitizeLine(entry.hostId, MAX_FIELD_CHARS) ?? undefined)
        : undefined
    hosts.push({
      alias,
      user,
      hostname,
      port,
      ...(proxyJump ? { proxyJump } : {}),
      ...(hostId ? { hostId } : {}),
    })
  }
  return { state: 'ok', hosts }
}

export class HostSshController {
  private readonly listFn: ListSshConfigFn

  constructor(options?: { listSshConfig?: ListSshConfigFn }) {
    this.listFn = options?.listSshConfig ?? ((opts) => listSshConfigHosts(opts))
  }

  async readConfig(known: readonly KnownHost[]): Promise<WireSshConfigReply> {
    try {
      const raw = await this.listFn({ known })
      return {
        action: 'sshConfig',
        config: sanitizeSshConfigHosts(raw),
      }
    } catch (error) {
      return {
        action: 'sshConfig',
        config: {
          state: 'failed',
          reason: 'unreadable',
          path: '~/.ssh/config',
          detail: toSafeErrorCode(error, 'request_failed'),
        },
      }
    }
  }

  async manage(
    client: SshHostClientLike,
    hostId: string,
    action: WireSshManageReply['action'],
    manageAction: SshManageAction,
  ): Promise<WireSshManageReply> {
    if (typeof client.manageSsh !== 'function') {
      throw new PreviewError('unsupported_op')
    }
    const raw = await client.manageSsh(hostId, manageAction)
    const parsed = parseSshManageResult(raw)
    if (!parsed) {
      return { action, hostId, ok: false, reason: 'ssh_failed' }
    }
    if (parsed.ok) {
      return { action, hostId, ok: true }
    }
    const detail = sanitizeDetail(parsed.detail)
    return {
      action,
      hostId,
      ok: false,
      reason: parsed.reason,
      ...(detail ? { detail } : {}),
    }
  }
}

export type { SshConfigHost, SshConfigHosts }
