import { expect, it } from 'vitest'
import { hostOfScopedBotId, synthesizeOfflineBackupBotView } from './bot-sidebar-dedupe'

it('keeps the home host on a synced Bot when its computer is offline', () => {
  const view = synthesizeOfflineBackupBotView(
    {
      id: 'bot-alpha',
      name: 'Alpha Bot',
      handle: 'alpha',
      description: 'Remote helper',
      avatar: { kind: 'preset', preset: 'fox', palette: 'fox' },
      agentId: 'claude-code',
      model: null,
      effort: null,
      syncMode: 'single_host',
      homeHostId: 'host-remote-1',
      homeHostName: 'Workstation Mac',
      homeDeviceId: 'dev-remote-1',
      updatedAt: 1_700_000_000_000,
    },
    'host-remote-1',
  )
  expect(view.id).toBe('kettu-host:host-remote-1:bot-alpha')
  expect(hostOfScopedBotId(view.id)).toBe('host-remote-1')
})
