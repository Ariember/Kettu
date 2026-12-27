import { describe, expect, it } from 'vitest'
import {
  botHandleTag,
  buildBotSearchHaystack,
  buildTaskSearchHaystack,
  filterSearchEntries,
  haystackOf,
  isSessionSearchable,
  normalizeSearchSnippet,
  sortSearchEntries,
  type SearchableEntry,
} from './global-search'
import { queryWords } from './search-fold'

describe('global search helpers (#3519)', () => {
  describe('Bot indexing & matching', () => {
    it('formats handles with a single @ prefix and skips blank handles', () => {
      expect(botHandleTag('reviewer')).toBe('@reviewer')
      expect(botHandleTag('@reviewer')).toBe('@reviewer')
      expect(botHandleTag('  @@ops-bot  ')).toBe('@ops-bot')
      expect(botHandleTag('')).toBeNull()
      expect(botHandleTag('   ')).toBeNull()
    })

    it('matches created Bots by name, @handle, bare handle, bio/description, and host', () => {
      const haystack = buildBotSearchHaystack({
        name: 'Code Reviewer',
        handle: 'reviewer',
        description: 'Reviews pull requests\nwith strict TypeScript checks',
        host: 'Mac Studio',
      })

      expect(
        filterSearchEntries(
          [{ kind: 'bot', title: 'Code Reviewer', haystack, at: 1 }],
          queryWords('Code Reviewer'),
        ),
      ).toHaveLength(1)
      expect(
        filterSearchEntries(
          [{ kind: 'bot', title: 'Code Reviewer', haystack, at: 1 }],
          queryWords('@reviewer'),
        ),
      ).toHaveLength(1)
      expect(
        filterSearchEntries(
          [{ kind: 'bot', title: 'Code Reviewer', haystack, at: 1 }],
          queryWords('reviewer'),
        ),
      ).toHaveLength(1)
      expect(
        filterSearchEntries(
          [{ kind: 'bot', title: 'Code Reviewer', haystack, at: 1 }],
          queryWords('typescript checks'),
        ),
      ).toHaveLength(1)
      expect(
        filterSearchEntries(
          [{ kind: 'bot', title: 'Code Reviewer', haystack, at: 1 }],
          queryWords('mac studio'),
        ),
      ).toHaveLength(1)
      expect(
        filterSearchEntries(
          [{ kind: 'bot', title: 'Code Reviewer', haystack, at: 1 }],
          queryWords('unrelated'),
        ),
      ).toHaveLength(0)
    })

    it('ranks exact @handle or Bot name hits ahead of newer description-only mentions', () => {
      const target: SearchableEntry = {
        kind: 'bot',
        title: 'Code Reviewer',
        haystack: buildBotSearchHaystack({
          name: 'Code Reviewer',
          handle: 'reviewer',
          description: 'Reviews PRs',
        }),
        primary: haystackOf('Code Reviewer', '@reviewer', 'reviewer'),
        exactTerms: [haystackOf('Code Reviewer'), haystackOf('@reviewer'), haystackOf('reviewer')],
        at: 100,
      }
      const bioMention: SearchableEntry = {
        kind: 'bot',
        title: 'Release Manager',
        haystack: buildBotSearchHaystack({
          name: 'Release Manager',
          handle: 'release',
          description: 'Hands off releases to @reviewer',
        }),
        primary: haystackOf('Release Manager', '@release', 'release'),
        exactTerms: [haystackOf('Release Manager'), haystackOf('@release'), haystackOf('release')],
        at: 500,
      }

      const words = queryWords('@reviewer')
      const sorted = sortSearchEntries(
        filterSearchEntries([bioMention, target], words),
        '@reviewer',
        words,
      )
      expect(sorted.map((item) => item.title)).toEqual(['Code Reviewer', 'Release Manager'])
    })

    it('normalizes multi-line descriptions cleanly', () => {
      expect(normalizeSearchSnippet('  First line\n\tSecond   line  ')).toBe(
        'First line Second line',
      )
      expect(normalizeSearchSnippet(null)).toBe('')
    })
  })

  describe('Workflow task matching', () => {
    it('matches task instances by title, workflow name, project, host, and branch', () => {
      const haystack = buildTaskSearchHaystack({
        title: 'Ship v2 release notes',
        workflowName: 'Release Pipeline',
        project: 'Kettu',
        host: 'Build Box',
        branch: 'release/v2',
      })
      const entry: SearchableEntry = {
        kind: 'task',
        title: 'Ship v2 release notes',
        haystack,
        at: 10,
      }

      expect(filterSearchEntries([entry], queryWords('release notes'))).toHaveLength(1)
      expect(filterSearchEntries([entry], queryWords('kettu pipeline'))).toHaveLength(1)
      expect(filterSearchEntries([entry], queryWords('release/v2'))).toHaveLength(1)
      expect(filterSearchEntries([entry], queryWords('build box'))).toHaveLength(1)
    })
  })

  describe('Session archived filter eligibility', () => {
    it('excludes archived sessions by default and includes them when includeArchived is enabled', () => {
      expect(isSessionSearchable({ origin: 'user', archived: false, includeArchived: false })).toBe(
        true,
      )
      expect(isSessionSearchable({ origin: 'user', archived: true, includeArchived: false })).toBe(
        false,
      )
      expect(isSessionSearchable({ origin: 'user', archived: true, includeArchived: true })).toBe(
        true,
      )
      // Bot work sessions default to bot_private and stay hidden from global search.
      expect(
        isSessionSearchable({ origin: 'bot_work', archived: false, includeArchived: false }),
      ).toBe(false)
      expect(
        isSessionSearchable({ origin: 'bot_work', archived: true, includeArchived: true }),
      ).toBe(false)
      // Project-visible Bot work sessions (explicit or via Bot default) are searchable.
      expect(
        isSessionSearchable({
          origin: 'bot_work',
          bot: { botId: 'b1', role: 'work', visibility: 'project' },
          archived: true,
          includeArchived: true,
        }),
      ).toBe(true)
      expect(
        isSessionSearchable({
          origin: 'bot_work',
          bot: { botId: 'b1', role: 'work' },
          botConfig: { showWorkInProjects: true },
          archived: false,
          includeArchived: false,
        }),
      ).toBe(true)
      expect(
        isSessionSearchable({
          origin: 'bot_work',
          bot: { botId: 'b1', role: 'work', visibility: 'bot_private' },
          botConfig: { showWorkInProjects: true },
          archived: false,
          includeArchived: false,
        }),
      ).toBe(false)
    })

    it('always excludes subagents, prepared drafts, missing sessions, and empty archived bot_main chats', () => {
      expect(
        isSessionSearchable({ origin: 'subagent', archived: false, includeArchived: true }),
      ).toBe(false)
      expect(
        isSessionSearchable({
          origin: 'user',
          prepared: { openedAt: 1 },
          archived: false,
          includeArchived: true,
        }),
      ).toBe(false)
      expect(
        isSessionSearchable({
          origin: 'user',
          missing: true,
          archived: false,
          includeArchived: true,
        }),
      ).toBe(false)
      expect(
        isSessionSearchable({
          origin: 'bot_main',
          empty: true,
          archived: true,
          includeArchived: true,
        }),
      ).toBe(false)
      expect(
        isSessionSearchable({
          origin: 'bot_main',
          empty: false,
          archived: true,
          includeArchived: true,
        }),
      ).toBe(true)
    })
  })

  describe('Conversation and title matching', () => {
    it('keeps host-matched conversation entries regardless of empty haystack', () => {
      const conv: SearchableEntry = {
        kind: 'conversation',
        title: 'Old migration discussion',
        haystack: '',
        at: 200,
      }
      expect(filterSearchEntries([conv], queryWords('anything'))).toHaveLength(1)
    })

    it('matches accented text and handles without regard to case', () => {
      const entry: SearchableEntry = {
        kind: 'bot',
        title: 'Café',
        haystack: haystackOf('Café', '@Reviewer'),
        at: 1,
      }
      expect(filterSearchEntries([entry], queryWords('cafe @rev'))).toEqual([entry])
    })

    it('matches Greek uppercase word-final sigma consistently between haystack and query', () => {
      const entry: SearchableEntry = {
        kind: 'session',
        title: 'ΤΕΛΟΣ',
        haystack: haystackOf('ΤΕΛΟΣ'),
        at: 1,
      }
      const words = queryWords('ΤΕΛΟΣ')
      expect(filterSearchEntries([entry], words)).toHaveLength(1)
    })
  })
})
