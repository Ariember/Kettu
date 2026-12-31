import { describe, expect, it } from 'vitest'
import type { CachedAgentUsageSnapshot } from '../agent-manager/deps'
import { agentLimitWindows } from './agent-limit-windows'

describe('agentLimitWindows', () => {
  it('sanitizes window labels, computes remaining percentages, and drops PII', () => {
    const snapshots: CachedAgentUsageSnapshot[] = [
      {
        agentId: 'claude-code',
        harnessId: 'claude-code',
        harnessName: 'Claude Code',
        agentName: 'Claude Code',
        registered: true,
        disabled: false,
        signIn: 'signed-in',
        account: null,
        accountIdentity: null,
        hasLimits: true,
        limitsUnsupported: false,
        limitsReason: null,
        limitsReadAt: 1_700_000_000_000,
        limits: [
          {
            window: '5h',
            label: '5-hour',
            usedPercent: 35.5,
            resetsAt: 1_700_003_600_000,
            observedAt: 1_700_000_000_000,
            state: 'ok',
          },
          {
            window: 'weekly',
            label: 'alice@example.com',
            usedPercent: null,
            resetsAt: null,
            observedAt: 1_700_000_000_000,
            state: 'reached',
          },
        ],
      },
      {
        agentId: 'codex',
        harnessId: 'codex',
        harnessName: 'Codex',
        agentName: 'Codex',
        registered: true,
        disabled: false,
        signIn: 'required',
        account: null,
        accountIdentity: null,
        hasLimits: false,
        limitsUnsupported: false,
        limitsReason: null,
        limitsReadAt: null,
        limits: [],
      },
    ]

    expect(agentLimitWindows(snapshots)).toEqual({
      'claude-code': [
        {
          window: '5-hour',
          remainingPercent: 64.5,
          resetsAt: 1_700_003_600_000,
          readAt: 1_700_000_000_000,
        },
        {
          window: 'weekly',
          remainingPercent: 0,
          resetsAt: null,
          readAt: 1_700_000_000_000,
        },
      ],
    })
  })
})
