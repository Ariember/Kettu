import path from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import type { AgentAccount, AgentStatus, PlanLimit } from '@shared/agent-host'
import type { ContextBreakdown, ContextList } from '@shared/context'
import { limitsForModel, windowParts, type WindowParts } from '@shared/plan-limits'
import { CACHE_NOTICE_MIN_TOKENS, cacheExpiry, knownExpiry } from '@shared/prompt-cache'
import type { SessionUsage, SessionView } from '@shared/thread'

const MAX_PLAN = /^(.*\b)max(?:\s+(\d+x))?$/i
const MAX_TIER_NAMES: Record<string, string> = { '5x': 'Max', '10x': 'Ultra', '20x': 'Ultra' }

/**
 * A plan with its tier once. Claude's Max is named by its tier: 5x is "Max" and 10x is "Ultra",
 * and so is 20x, which older data still reports for it. A plan that already names its tier is
 * left as it is.
 */
function joinPlanTier(plan: string, tier: string | undefined): string {
  const extra = tier?.trim().toLowerCase()
  const max = MAX_PLAN.exec(plan)
  const named = MAX_TIER_NAMES[max?.[2]?.toLowerCase() ?? extra ?? '']
  if (max && named) return `${max[1]}${named}`
  if (!extra || plan.toLowerCase().includes(extra) || /\bultra$/i.test(plan)) return plan
  return `${plan} ${tier!.trim()}`
}

/**
 * The session's usage, or what the agent's own read counted while the session has none: some
 * providers report no context at all and leave the count at zero.
 */
export function shownUsage(
  usage: SessionUsage | null,
  breakdown: ContextBreakdown | null,
): SessionUsage | null {
  if (!usage || usage.pending || usage.used > 0 || !breakdown || breakdown.size <= 0) return usage
  return { ...usage, used: breakdown.used, size: breakdown.size }
}

function count(value: number | null | undefined): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function quantity(value: number | null): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0
}

function displayLabel(value: string): boolean {
  return (
    typeof value === 'string' &&
    !!value.trim() &&
    value.length <= 160 &&
    !/[@\p{Cc}\ud800-\udfff]|:\/\//u.test(value)
  )
}

// Only the account kind affects a provider's documented minimum cache lifetime.
// Keep the account identity, raw provider data and pricing off the desktop pipe.
export function displayCacheExpiry(session: SessionView, accountKind: AgentAccount['kind'] | null) {
  const used = count(session.usage?.used)
  if (used === null || used < CACHE_NOTICE_MIN_TOKENS || !session.usage?.cache) return null
  const account = accountKind === null ? null : { kind: accountKind, email: null, label: '' }
  const expiry = knownExpiry(cacheExpiry(session, account))
  if (!expiry) return null
  const lastRequestAt = count(expiry.lastRequestAt)
  const expiresAt = count(expiry.expiresAt)
  if (!lastRequestAt || !expiresAt || expiresAt <= lastRequestAt) return null
  return { used, lastRequestAt, expiresAt, estimate: expiry.estimate }
}

// Preserve cache reads and writes separately. The renderer includes both in its input totals.
// A missing output means a request is in flight, whereas zero is a completed measurement.
export function displayUsage(session: SessionView) {
  const tokens = session.usage?.tokens
  const cost = session.usage?.cost
  const last = session.lastRequest
  const totals =
    tokens &&
    count(tokens.total) !== null &&
    count(tokens.input) !== null &&
    count(tokens.output) !== null
      ? {
          total: tokens.total,
          input: tokens.input,
          output: tokens.output,
          thought: count(tokens.thought),
          cacheRead: count(tokens.cacheRead),
          cacheWrite: count(tokens.cacheWrite),
        }
      : null
  const price =
    cost &&
    quantity(cost.amount) &&
    typeof cost.currency === 'string' &&
    /^[A-Z]{3}$/.test(cost.currency)
      ? {
          amount: cost.amount,
          currency: cost.currency,
          estimated: cost.source === 'estimated',
          partial: cost.source === 'estimated' && cost.partial === true,
        }
      : null
  const lastRequest =
    last && count(last.at) !== null
      ? {
          at: last.at,
          input: count(last.input),
          output: count(last.output),
          cacheRead: count(last.cacheRead),
          cacheWrite: count(last.cacheWrite),
          ms: count(last.ms),
        }
      : null
  return totals || price || lastRequest ? { tokens: totals, cost: price, lastRequest } : null
}

// The fake agent's /context fixture has two public example tools and one project memory
// file. Keep only those exact examples and their short counts. A changed or extra item,
// a path outside the current project, or an arbitrary tool description stays in the host.
function contextItems(session: SessionView, category: string): ContextList['items'] {
  if (session.agentId !== 'fake-agent') return []
  const memory = category === 'Memory files'
  if (!memory && category !== 'MCP tools') return []
  const heading = memory ? 'Memory Files' : 'MCP Tools'
  const list = session.context?.breakdown?.lists?.find((item) => item.name === heading)
  if (!list) return []
  const items: ContextList['items'] = []
  for (const { name, detail, tokens } of list.items.slice(0, memory ? 1 : 2)) {
    if (typeof tokens !== 'string' || !/^\d{1,9}$/.test(tokens)) continue
    if (memory) {
      if (
        name === 'Project' &&
        session.projectPath &&
        path.isAbsolute(session.projectPath) &&
        detail === path.join(session.projectPath, 'CLAUDE.md')
      ) {
        items.push({ name, detail: path.basename(detail), tokens })
      }
    } else if ((name === 'mcp__fake__search' || name === 'mcp__fake__fetch') && detail === 'fake') {
      items.push({ name, detail, tokens })
    }
  }
  return items
}

export function displayContext(session: SessionView) {
  const { context, usage } = session
  if (!context) return null
  // The host may keep the previous breakdown while a newer usage event
  // is already visible. Only the comparison result belongs on the wire.
  const stale =
    context.breakdown &&
    typeof context.key === 'string' &&
    usage &&
    !usage.pending &&
    count(usage.used) !== null &&
    count(usage.size) !== null &&
    usage.used > 0 &&
    usage.size > 0 &&
    context.key !== `${usage.used}/${usage.size}`
  return {
    ...(stale ? { stale: true } : {}),
    loading: context.loading === true,
    error: !!context.error,
    categories: (context.breakdown?.categories ?? [])
      .filter((item) => displayLabel(item.name) && count(item.tokens) !== null)
      .map(({ name, tokens, share }) => ({
        name,
        tokens,
        share: quantity(share) ? share : null,
        items: contextItems(session, name),
      })),
  }
}

type DisplayLimit = WindowParts &
  Pick<PlanLimit, 'window' | 'label' | 'state' | 'usedPercent' | 'resetsAt'> & {
    amount: PlanLimit['amount'] | null
    models: string[]
    holding: boolean
  }

export interface DisplayPlan {
  label: string | null
  limits: DisplayLimit[]
}

function planLimit(limit: PlanLimit): PlanLimit | null {
  const { window, label, state, usedPercent, resetsAt, amount, models, observedAt } = limit
  if (!displayLabel(window) || !displayLabel(label)) return null
  if (state !== 'ok' && state !== 'warning' && state !== 'reached') return null
  if (models?.some((model) => !displayLabel(model))) return null
  return {
    window,
    label,
    state,
    usedPercent: quantity(usedPercent) ? usedPercent : null,
    resetsAt: count(resetsAt),
    observedAt,
    models: models ? [...models] : [],
    amount:
      amount && quantity(amount.used) && quantity(amount.total) && displayLabel(amount.unit)
        ? { used: amount.used, total: amount.total, unit: amount.unit }
        : undefined,
  }
}

// One projection per agent. Never retain account identity or a raw status object.
export class PreviewPlan {
  constructor(private readonly agent: AgentStatus['id']) {}

  accountKind: AgentAccount['kind'] | null = null
  private label: string | null = null
  private limits: PlanLimit[] = []
  private configurations = new WeakMap<SessionView['config'], DisplayPlan>()
  private received = false

  update(status: AgentStatus, initial = false): boolean {
    if (status.id !== this.agent || (initial && this.received)) return false
    this.received = true
    const { account } = status
    const subscribed = !account || account.kind === 'account'
    const limits =
      subscribed &&
      !status.disabled &&
      !status.uninstalled &&
      !status.hidden &&
      status.registered !== false
        ? (status.limits ?? []).map(planLimit).filter((item) => item !== null)
        : []
    const label =
      this.agent === 'fake-agent' && account?.label && limits.length
        ? joinPlanTier(account.label, account.tier)
        : account?.tier
    const nextLabel = label && displayLabel(label) ? label : null
    const kind = account?.kind ?? null
    if (
      kind === this.accountKind &&
      nextLabel === this.label &&
      isDeepStrictEqual(limits, this.limits)
    )
      return false
    this.accountKind = kind
    this.label = nextLabel
    this.limits = limits
    this.configurations = new WeakMap()
    return true
  }

  forSession({ agentId, config }: SessionView): DisplayPlan | null {
    if (agentId !== this.agent || !this.limits.length) return null
    const cached = this.configurations.get(config)
    if (cached) return cached
    const model = config.find((option) => option.category === 'model' && option.type === 'select')
    const holding = new Set(limitsForModel(this.limits, model))
    const plan = {
      label: this.label,
      limits: this.limits.map((limit) => {
        const { window, label, state, usedPercent, resetsAt, amount, models } = limit
        const parts = windowParts(limit)
        return {
          window,
          label,
          state,
          usedPercent,
          resetsAt,
          amount: amount ?? null,
          models: models ?? [],
          ...parts,
          count: count(parts.count),
          holding: holding.has(limit),
        }
      }),
    }
    this.configurations.set(config, plan)
    return plan
  }
}
