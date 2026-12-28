import { afterEach, describe, expect, it } from 'vitest'
import { KETTU_BUILTIN_GROUPS } from '@shared/kettu-builtin'
import type { ReplyCardMode } from '@shared/settings'
import { ArtifactService, type ArtifactServiceDeps } from '../artifacts/service'
import { PLAN_PROMPT } from '../plan-tool'
import { titleWithoutAhead, withoutAhead } from '../session-updates'
import {
  DIAGRAM_HINT,
  guideBlock,
  guidePrompt,
  NATIVE_REPLY_CARD_KINDS,
  replyCardsPrompt,
  type GuideFlags,
} from './guide'

const services: ArtifactService[] = []
afterEach(async () => {
  for (const service of services.splice(0)) await service.stop()
})

const BASE_FLAGS: GuideFlags = {
  computer: false,
  market: false,
  suggest: false,
  memory: false,
  passwords: false,
}

describe('replyCardsPrompt', () => {
  it('returns an empty string when mode is off', () => {
    expect(replyCardsPrompt('off')).toBe('')
  })

  it('lists all 19 built-in native card kinds including table, without app or marketplace', () => {
    expect(NATIVE_REPLY_CARD_KINDS).toHaveLength(19)
    expect(NATIVE_REPLY_CARD_KINDS).toContain('table')

    for (const mode of ['auto', 'ask'] as const) {
      const prompt = replyCardsPrompt(mode)
      expect(prompt).toContain('```ui chart')
      for (const kind of NATIVE_REPLY_CARD_KINDS) {
        expect(prompt).toContain(`ui ${kind}`)
      }
      expect(prompt).not.toMatch(/\bui\s+app\b/i)
      expect(prompt).not.toMatch(/\bapp\b/i)
      expect(prompt).not.toMatch(/market/i)
      expect(prompt).not.toMatch(/kettu/i)
    }

    expect(replyCardsPrompt('auto')).toContain('without being asked')
    expect(replyCardsPrompt('auto')).toContain('at most two cards per reply')
    expect(replyCardsPrompt('ask')).toContain('only when the user asks')
    expect(replyCardsPrompt('ask')).not.toContain('without being asked')
  })
})

describe('guidePrompt replyCards injection', () => {
  it('injects reply cards for auto and ask and omits them when off, with or without built-in tools', () => {
    const autoFull = guidePrompt({ ...BASE_FLAGS, replyCards: 'auto' }, false)
    const askFull = guidePrompt({ ...BASE_FLAGS, replyCards: 'ask' }, false)
    const offFull = guidePrompt({ ...BASE_FLAGS, replyCards: 'off' }, false)

    expect(autoFull).toContain(replyCardsPrompt('auto'))
    expect(askFull).toContain(replyCardsPrompt('ask'))
    expect(offFull).not.toContain('ui table')
    expect(offFull).not.toContain('ui chart')

    // When every built-in MCP tool is disabled, reply cards still accompany DIAGRAM_HINT
    // inside `<diagram-note>` (which thread stripping removes cleanly), and stay absent when off.
    const autoNoTools = guidePrompt({ ...BASE_FLAGS, replyCards: 'auto' }, false, 'all', {
      hasTools: false,
    })
    const offNoTools = guidePrompt({ ...BASE_FLAGS, replyCards: 'off' }, false, 'all', {
      hasTools: false,
    })
    expect(autoNoTools).toBe(`${DIAGRAM_HINT}\n\n${replyCardsPrompt('auto')}`)
    expect(offNoTools).toBe(DIAGRAM_HINT)

    const block = guideBlock(autoNoTools)
    expect(block.startsWith('<diagram-note>\n')).toBe(true)
    expect(withoutAhead(`${block}\n\nSummarize benchmarks`)).toBe('Summarize benchmarks')
    expect(titleWithoutAhead(`${block}\n\nSummarize benchmarks`)).toBe('Summarize benchmarks')
  })

  it('propagates dynamic replyCards setting through ArtifactService.guidePrompt and servers()', async () => {
    let mode: ReplyCardMode = 'auto'
    const service = new ArtifactService({
      log: () => {},
      plan: {},
      sessions: { info: () => ({ origin: 'user', startedBy: null }) },
      memory: { service: { enabled: false } },
      replyCards: () => mode,
    } as unknown as ArtifactServiceDeps)
    services.push(service)
    await service.start()

    const [autoServer] = service.servers('s1', '/repo', 'all', 'none', true, false)
    expect(autoServer?.type).toBe('http')
    if (autoServer?.type !== 'http') throw new Error('expected HTTP server')
    expect(autoServer.prompt).toContain(replyCardsPrompt('auto'))
    expect(autoServer.prompt?.endsWith(`\n\n${PLAN_PROMPT}`)).toBe(true)
    expect(service.guidePrompt(false, 'all', 'none', true, 's1')).toContain('ui table')

    mode = 'ask'
    const [askServer] = service.servers('s2', '/repo', 'all', 'none', true, false)
    expect(askServer?.type === 'http' ? askServer.prompt : '').toContain(replyCardsPrompt('ask'))

    mode = 'off'
    const [offServer] = service.servers('s3', '/repo', 'all', 'none', true, false)
    const offPrompt = offServer?.type === 'http' ? (offServer.prompt ?? '') : ''
    expect(offPrompt).not.toContain('ui table')
    expect(offPrompt).not.toContain('ui chart')
    expect(offPrompt.endsWith(`\n\n${PLAN_PROMPT}`)).toBe(true)

    // With all built-in groups disabled, auto still appends reply cards after DIAGRAM_HINT.
    mode = 'auto'
    const stripped = new ArtifactService({
      log: () => {},
      plan: {},
      sessions: { info: () => ({ origin: 'user', startedBy: null }) },
      builtinFilter: () => ({ disabledGroups: [...KETTU_BUILTIN_GROUPS] }),
      replyCards: () => mode,
    } as unknown as ArtifactServiceDeps)
    services.push(stripped)
    await stripped.start()

    expect(stripped.guidePrompt(false, 'all', 'none', true, 's4')).toBe(
      `${DIAGRAM_HINT}\n\n${replyCardsPrompt('auto')}`,
    )
    mode = 'off'
    expect(stripped.guidePrompt(false, 'all', 'none', true, 's4')).toBe(DIAGRAM_HINT)
  })
})
