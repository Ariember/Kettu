import { harnessOf } from '@shared/agents'
import type { AgentId, ConfigOption } from '@shared/thread'
import { restoreOmpConfig } from './omp-access'

export function restoreConfig(
  config: readonly ConfigOption[],
  legacy?: unknown,
  agentId?: AgentId,
): ConfigOption[] {
  if (agentId && harnessOf(agentId) === 'omp') {
    return restoreOmpConfig(config, legacy)
  }
  return [...config]
}
