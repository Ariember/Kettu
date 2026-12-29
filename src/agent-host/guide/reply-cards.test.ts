import { afterEach, describe, expect, it } from 'vitest'
import { KETTU_BUILTIN_GROUPS } from '@shared/kettu-builtin'
import type { ReplyCardMode } from '@shared/settings'
import { ArtifactService, type ArtifactServiceDeps } from '../artifacts/service'
import { PLAN_PROMPT } from '../plan-tool'
import { titleWithoutAhead, withoutAhead } from '../session-updates'
import { DIAGRAM_HINT, guideBlock, guidePrompt, replyCardsPrompt, type GuideFlags } from './guide'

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

  it('binds each offline example to initialized fields and keeps the form conversational', () => {
    for (const mode of ['auto', 'ask'] as const) {
      const prompt = replyCardsPrompt(mode)
      const examples = Array.from(
        prompt.matchAll(/```openui\n([\s\S]*?)\n```/g),
        (match) => match[1],
      )
      expect(examples).toHaveLength(2)
      expect(examples[0]).toContain('Tabs($tab, ["Time", "Jobs"])')
      expect(examples[0]).toContain(
        '$tab == "Time" ? Metric("Minutes", 24 / $jobs) : Progress("Jobs", $jobs, 8)',
      )
      expect(examples[0]).toContain('\n$tab = "Time"\n')
      expect(examples[1]).toContain(
        'Form([Switch($cache, "Use cache"), CheckboxGroup($checks, ["Lint", "Test"], "Checks")',
      )
      expect(examples[1]).toContain('Button("Review", @ToAssistant("Use these settings"))')
      expect(examples[1]).toContain('\n$cache = true\n$checks = []')
      expect(prompt).not.toMatch(/@Submit|@OpenUrl|\b(?:Gallery|FileLink|Resource|Link|Tool)\(/)
    }
  })

  it('shows an offline OpenUI program and explains user-confirmed replies in both modes', () => {
    for (const mode of ['auto', 'ask'] as const) {
      const prompt = replyCardsPrompt(mode)
      expect(prompt).toContain('```openui\nroot = Card(')
      expect(prompt).toContain('Slider($jobs,')
      expect(prompt).toContain('\n$jobs = 2\n```')
      expect(prompt).toContain('Table(')
      expect(prompt).toContain('Chart(')
      expect(prompt).toContain('@ToAssistant(')
      expect(prompt).toContain('reviews the message and form values before sending')
      expect(prompt).not.toMatch(/\b(?:Query|Image|SearchImage|Map|HtmlView)\(/)
      expect(prompt).not.toMatch(/`+ui\b/i)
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
  it('distinguishes tool submissions from OpenUI messages when both are enabled', () => {
    const flags = { ...BASE_FLAGS, replyCards: 'auto' } as const
    const prompt = guidePrompt(flags, true)
    expect(prompt).toContain('use render_ui to collect a structured answer')
    expect(prompt).toContain('sending a new chat message')
    for (const limit of [
      { disabledGroups: ['genui'] },
      { disabledTools: ['render_ui'] },
    ] as const) {
      const limited = guidePrompt({ ...flags, ...limit }, true)
      expect(limited).not.toContain('render_ui')
      expect(limited).toContain(replyCardsPrompt('auto'))
    }
  })

  it('injects reply cards for auto and ask and omits them when off, with or without built-in tools', () => {
    const autoFull = guidePrompt({ ...BASE_FLAGS, replyCards: 'auto' }, false)
    const askFull = guidePrompt({ ...BASE_FLAGS, replyCards: 'ask' }, false)
    const offFull = guidePrompt({ ...BASE_FLAGS, replyCards: 'off' }, false)

    expect(autoFull).toContain(replyCardsPrompt('auto'))
    expect(askFull).toContain(replyCardsPrompt('ask'))
    expect(offFull).not.toContain('```openui')
    expect(offFull).not.toContain('@ToAssistant(')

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
    expect(service.guidePrompt(false, 'all', 'none', true, 's1')).toContain('```openui')

    mode = 'ask'
    const [askServer] = service.servers('s2', '/repo', 'all', 'none', true, false)
    expect(askServer?.type === 'http' ? askServer.prompt : '').toContain(replyCardsPrompt('ask'))

    mode = 'off'
    const [offServer] = service.servers('s3', '/repo', 'all', 'none', true, false)
    const offPrompt = offServer?.type === 'http' ? (offServer.prompt ?? '') : ''
    expect(offPrompt).not.toContain('```openui')
    expect(offPrompt).not.toContain('@ToAssistant(')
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
