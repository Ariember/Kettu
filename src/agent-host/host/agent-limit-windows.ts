// Sanitized subscription quota window summaries exposed by `list_agents` and remote dispatch.

import type { PlanLimit } from '@shared/agent-host'
import type { AgentLimitWindow, AgentLimitWindows } from '@shared/host-dispatch'
import type { CachedAgentUsageSnapshot } from '../agent-manager/deps'

const EMAIL_RE = /[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}/i
const AUTH_SCHEME_RE = /\b(?:bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}/i
const HEADER_SECRET_RE = /\b(?:set-cookie|cookie|authorization)\s*:/i
const KNOWN_TOKEN_RE =
  /\b(?:sk-[A-Za-z0-9_-]{8,}|gh[pousr]_[A-Za-z0-9]{12,}|github_pat_[A-Za-z0-9_]{12,}|AIza[0-9A-Za-z_-]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|ya29\.[0-9A-Za-z._-]{12,}|ant-[A-Za-z0-9_-]{8,})\b/
const JWT_RE = /\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\b/
const KV_SECRET_RE =
  /\b(?:access_token|refresh_token|id_token|api_key|apikey|session_id|session|token|secret|password|cookie)\s*[:=]\s*[^\s;,]{4,}/i

function containsSensitivePii(text: string): boolean {
  return (
    EMAIL_RE.test(text) ||
    AUTH_SCHEME_RE.test(text) ||
    HEADER_SECRET_RE.test(text) ||
    KNOWN_TOKEN_RE.test(text) ||
    JWT_RE.test(text) ||
    KV_SECRET_RE.test(text)
  )
}

function sanitizeOptionalText(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const cleaned = value.replace(/[\r\n\t]+/g, ' ').trim()
  if (cleaned.length === 0 || containsSensitivePii(cleaned)) return null
  return cleaned
}

function normalizeUsedPercent(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value)) return null
  const clamped = Math.min(100, Math.max(0, value))
  return Math.round(clamped * 100) / 100
}

function deriveRemainingPercent(usedPercent: number | null): number | null {
  if (usedPercent === null) return null
  return Math.min(100, Math.max(0, Math.round((100 - usedPercent) * 100) / 100))
}

function normalizeTimestamp(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) return null
  return Math.trunc(value)
}

function sanitizeWindow(limit: PlanLimit): AgentLimitWindow {
  const usedPercent = normalizeUsedPercent(limit.usedPercent)
  const remainingPercent = deriveRemainingPercent(usedPercent)
  const resetsAt = normalizeTimestamp(limit.resetsAt)
  const readAt = normalizeTimestamp(limit.observedAt)
  const state =
    limit.state === 'ok' || limit.state === 'warning' || limit.state === 'reached'
      ? limit.state
      : null
  const windowId = sanitizeOptionalText(limit.window) ?? 'window'
  const label = sanitizeOptionalText(limit.label) ?? windowId
  return {
    window: label,
    // An agent may only say that a window is used up, without a percentage.
    remainingPercent: remainingPercent ?? (state === 'reached' && !limit.extraUsage ? 0 : null),
    resetsAt,
    readAt,
  }
}

/** What `list_agents` tells of the cached windows: nothing of the account, plan or sign-in. */
export function agentLimitWindows(
  snapshots: readonly CachedAgentUsageSnapshot[],
): AgentLimitWindows {
  const out: AgentLimitWindows = {}
  for (const { agentId, limits } of snapshots) {
    if (limits.length === 0) continue
    out[agentId] = limits.map(sanitizeWindow)
  }
  return out
}
