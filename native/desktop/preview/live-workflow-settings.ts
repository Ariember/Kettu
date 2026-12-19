import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { supportsModelProviders } from '@shared/agent-providers'
import { isRunnableHarness } from '@shared/harness-install-state'
import {
  canRunWorkflowSteps,
  isAutoModelPool,
  normalizeAutoModelPool,
  type WorkflowSettings,
  type WorkflowSettingsChange,
} from '@shared/workflow'
import { workflowAgents } from '../../../src/agent-host/workflow/host-agents'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

function object(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
}

// Reuse the execution-time route resolver. Only the label and selectable
// model/effort IDs cross the bridge, never endpoints, keys or request headers.
export async function workflowModels(port: ServiceContext['port'], prepare?: unknown) {
  if (
    prepare !== undefined &&
    (!Array.isArray(prepare) ||
      !prepare.length ||
      prepare.some((id) => !isAgentId(id)) ||
      new Set(prepare).size !== prepare.length)
  )
    throw new PreviewError('invalid_request')
  const menu = await cachedModels(port)
  if (!Array.isArray(prepare)) return menu
  const wanted = new Set(prepare)
  const targets = menu.filter((row) => wanted.has(row.id) && row.needsRead)
  if (!targets.length) return menu
  // Only the explicit menu actions run this probe. The host shares its in-flight
  // reads, checks sign-in and skips harnesses whose hidden sessions leave traces.
  const failed = new Set<AgentId>()
  await Promise.all(
    targets.map(async ({ id }) => {
      try {
        await port.request('agents.readFirstOptions', { agentId: id })
      } catch {
        failed.add(id)
      }
    }),
  )
  // A source or agent can disappear while another agent is still loading.
  const refreshed = await cachedModels(port)
  return refreshed.map((row) =>
    failed.has(row.id) && row.needsRead ? { ...row, readFailed: true } : row,
  )
}

async function cachedModels(port: ServiceContext['port']) {
  const [listed, options, providers, configs] = await Promise.all([
    port.request('agents.list', undefined),
    port.request('agents.options', undefined),
    port.request('providers.list', undefined),
    port.request('agentProviders.listAll', undefined),
  ])
  const byAgent = new Map(options.map((entry) => [entry.agentId, entry]))
  const statuses = listed
    .filter(
      (a) =>
        a.id !== 'fake-agent' &&
        !a.disabled &&
        !a.hidden &&
        isRunnableHarness(a) &&
        canRunWorkflowSteps(a.id),
    )
    .map((status) => ({ ...status, harnessId: harnessOf(status.id) }))
  const agents = workflowAgents({
    statuses,
    options: (id) => byAgent.get(id) ?? null,
    providers,
    agentProviders: (id) => configs[id],
    catalog: [],
    marketplace: { mcp: [], skills: [] },
  })
  return agents.map((agent) => {
    const cached = byAgent.get(agent.id)
    const customAllowed =
      !supportsModelProviders(agent.harness) || !configs[agent.id]?.officialDisabled
    const status = statuses.find((s) => s.id === agent.id)
    const needsRead =
      customAllowed &&
      status?.signIn !== 'required' &&
      !status?.credentialExpired &&
      (!cached || cached.provisional)
    return {
      id: agent.id,
      name: agent.name,
      account: agent.account?.label ?? null,
      customEfforts: agent.efforts ?? [],
      customAllowed,
      ...(needsRead ? { needsRead: true } : {}),
      models: (agent.models ?? []).map((model) => ({
        id: model.value,
        name: model.name,
        efforts: model.efforts ?? (model.value === agent.defaultModel ? agent.efforts : null) ?? [],
      })),
    }
  })
}

function modelPool(value: unknown) {
  if (value === null) return null
  if (
    !isAutoModelPool(value) ||
    value.some((pair) => Object.keys(pair).length !== 2 || pair.model.includes('\0'))
  ) {
    throw new PreviewError('invalid_request')
  }
  return normalizeAutoModelPool(value)
}

// Suggestions and Auto live in the host's workflow library, outside settings.json.
function change(value: unknown): WorkflowSettingsChange {
  if (!object(value) || !Object.keys(value).length) throw new PreviewError('invalid_request')
  const patch: WorkflowSettingsChange = {}
  for (const [key, next] of Object.entries(value)) {
    if (key === 'suggest') {
      if (typeof next !== 'boolean') throw new PreviewError('invalid_request')
      patch.suggest = next
    } else if (key === 'autoPick') {
      if (!object(next)) throw new PreviewError('invalid_request')
      const picks: Partial<Record<AgentId, boolean | null>> = {}
      for (const [id, on] of Object.entries(next)) {
        if (!isAgentId(id) || (typeof on !== 'boolean' && on !== null)) {
          throw new PreviewError('invalid_request')
        }
        picks[id] = on
      }
      patch.autoPick = picks
    } else if (key === 'autoModelPool') {
      patch.autoModelPool = modelPool(next)
    } else {
      throw new PreviewError('unexpected_field')
    }
  }
  return patch
}

function project(value: WorkflowSettings): WorkflowSettings {
  if (typeof value.suggest !== 'boolean' || !Array.isArray(value.agents)) {
    throw new PreviewError('request_failed')
  }
  return {
    suggest: value.suggest,
    agents: value.agents.map(({ agentId, allowed, byDefault }) => {
      if (!isAgentId(agentId) || typeof allowed !== 'boolean' || typeof byDefault !== 'boolean') {
        throw new PreviewError('request_failed')
      }
      return { agentId, allowed, byDefault }
    }),
    autoModelPool: modelPool(value.autoModelPool ?? null),
  }
}

export async function workflowSettings(
  port: ServiceContext['port'],
  data: Record<string, unknown>,
): Promise<WorkflowSettings> {
  if (Object.keys(data).some((key) => key !== 'action' && key !== 'change')) {
    throw new PreviewError('unexpected_field')
  }
  const patch = Object.hasOwn(data, 'change') ? change(data.change) : undefined
  try {
    return project(
      patch
        ? await port.request('workflows.setSettings', patch)
        : await port.request('workflows.settings', undefined),
    )
  } catch {
    throw new PreviewError('request_failed')
  }
}
