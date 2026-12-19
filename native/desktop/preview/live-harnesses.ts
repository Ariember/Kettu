// Harness management goes through the registered host. No program paths or
// command lines cross the desktop pipe, and a stale action is checked again.
import { isAgentId, harnessOf, isHarnessId } from '@shared/agents'
import { isHarnessInstalled } from '@shared/harness-install-state'
import {
  mergeSettings,
  validateSettingsPatch,
  withoutAgent,
} from '../../../src/host-services/settings-schema'
import type { LiveSettings } from './live-settings'
import {
  buildAgentsOverview,
  findHarnessTaskStatus,
  mapAgentHostError,
} from './live-settings-agents'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export async function handleHarnessAction(
  port: HostRequester,
  settings: LiveSettings,
  data: Record<string, unknown>,
) {
  const { action, agentId, enabled } = data
  if (!isHarnessId(agentId) || agentId === 'fake-agent') throw new PreviewError('invalid_request')
  if (action === 'harnessAutoUpdate') {
    if (Object.keys(data).length !== 3 || typeof enabled !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
  } else if (
    data.confirmed !== true ||
    Object.keys(data).length !== (action === 'harnessUninstall' ? 4 : 3) ||
    (action === 'harnessUninstall' && typeof data.removeProgram !== 'boolean')
  ) {
    throw new PreviewError('invalid_request')
  }
  try {
    const statuses = await port.request('agents.list', undefined)
    const status = findHarnessTaskStatus(statuses, agentId)
    if (!status) throw new PreviewError('not_found')
    if (status.task?.state === 'running') throw new PreviewError('session_busy')
    if (action === 'harnessAutoUpdate') {
      if (!status.automatic || status.automatic.noChecksum) throw new PreviewError('unsupported_op')
      await settings.mutate(
        (current) =>
          mergeSettings(
            current,
            validateSettingsPatch({
              agents: { [agentId]: { autoUpdate: enabled } },
            }),
          ),
        true,
      )
    } else if (action === 'harnessReinstall') {
      if (!status.package?.installed || status.uninstalled) throw new PreviewError('conflict')
      await port.request('agents.reinstall', { agentId })
    } else if (action === 'harnessUpdateCli') {
      if (
        !status.cli?.update ||
        status.disabled ||
        status.uninstalled ||
        settings.snapshot().disabledAgents.includes(agentId)
      ) {
        throw new PreviewError('conflict')
      }
      await port.request('agents.updateCli', { agentId })
    } else if (action === 'harnessUninstall') {
      const removeProgram = data.removeProgram === true
      if (!isHarnessInstalled(status) || (removeProgram && !status.uninstallCommand)) {
        throw new PreviewError('conflict')
      }
      const result = await port.request('agents.uninstall', { agentId, removeProgram })
      await settings.mutate((current) => {
        let next = current
        for (const row of statuses) {
          if (
            row.harnessId === agentId &&
            isAgentId(row.id) &&
            harnessOf(row.id) === agentId &&
            row.registered !== false
          ) {
            next = withoutAgent(next, row.id)
          }
        }
        return mergeSettings(
          next,
          validateSettingsPatch({
            agents: { [agentId]: { uninstalled: true, enabled: false } },
          }),
        )
      }, true)
      // The managed copy can be gone while removing the user's CLI failed.
      if (result.error) throw new PreviewError('request_failed')
    } else {
      throw new PreviewError('invalid_request')
    }
    return await buildAgentsOverview(port, settings.snapshot())
  } catch (error) {
    throw mapAgentHostError(error, 'request_failed')
  }
}
