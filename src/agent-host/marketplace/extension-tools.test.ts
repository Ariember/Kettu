import { gateFor, type AccessTier } from '../permission-gates'
import { describe, expect, it, vi } from 'vitest'
import type { AgentStatus } from '@shared/agent-host'
import type { HostThemeSummary } from '@shared/host-control'
import type { CommunityDirectory, CommunityListing } from '@shared/market-community'
import type { MarketListing } from '@shared/market-publish'
import type { BuiltinSkillInfo, CatalogSkill, MarketSkill } from '@shared/marketplace'
import type {
  ExtensionChangeOutcome,
  ExtensionInstallPreview,
  ExtensionRestore,
} from '@shared/thread'
import {
  ExtensionStaleUndo,
  ExtensionTools,
  INSTALL_EXTENSION,
  LIST_EXTENSIONS,
  SEARCH_MARKETPLACE,
  SWITCH_EXTENSION,
  type ExtensionAnswer,
  type ExtensionAsk,
  type ExtensionToolsDeps,
} from './extension-tools'

const CALLER = { sessionId: 'sess-1', project: '/repo' }

function makeListing(overrides: Partial<MarketListing> = {}): MarketListing {
  return {
    id: 'abcdefgh23',
    handle: 'kettu-labs',
    slug: 'demo-skill',
    name: 'Demo Skill',
    kind: 'skill',
    description: 'Official demo skill',
    visibility: 'public',
    official: true,
    mine: false,
    version: '1.0.0',
    versions: ['1.0.0'],
    installs: 42,
    updatedAt: '2026-12-14T00:00:00Z',
    ...overrides,
  }
}

function makeAgent(id: 'claude-code' | 'codex' | 'pi', name: string): AgentStatus {
  return {
    id,
    name,
    harnessId: id,
    harnessName: name,
    installed: true,
    registered: true,
  } as unknown as AgentStatus
}

function createHarness(
  options: {
    directAccess?: boolean
    tier?: AccessTier
    isBotWork?: boolean
    skills?: MarketSkill[]
    builtinSkills?: BuiltinSkillInfo[]
    disabledBuiltin?: string[]
    themes?: HostThemeSummary[]
    chosenTheme?: string
    listings?: Record<string, CommunityListing>
    directory?: CommunityDirectory
    skillCatalog?: CatalogSkill[]
    previewLocalSkill?: ExtensionToolsDeps['previewLocalSkill']
    decision?: ExtensionAnswer['decision']
    agents?: AgentStatus[]
  } = {},
) {
  let skills = [...(options.skills ?? [])]
  let disabledBuiltin = [...(options.disabledBuiltin ?? [])]
  let themes: HostThemeSummary[] = [
    ...(options.themes ?? [{ id: 'kettu', name: 'Kettu', active: true, source: 'builtin' }]),
  ]
  let chosenTheme = options.chosenTheme ?? 'kettu'

  const recorded: {
    ask: ExtensionAsk
    outcome: ExtensionChangeOutcome
    restore: ExtensionRestore[]
  }[] = []
  const asked: {
    ask: ExtensionAsk
    settled?: {
      outcome: ExtensionChangeOutcome
      restore?: ExtensionRestore[]
      install?: ExtensionInstallPreview
    }
  }[] = []

  const deps: ExtensionToolsDeps = {
    searchCommunity: async () =>
      options.directory ?? {
        signedIn: true,
        items: [],
        next: null,
        yours: [],
        error: null,
      },
    getListing: async (id) => options.listings?.[id] ?? { state: 'gone' },
    skillCatalog: async () => ({
      catalog: options.skillCatalog ?? [],
      error: null,
    }),
    searchMcpCatalog: async () => ({ items: [], error: null }),
    mcpServers: () => [],
    listSkills: () => skills.map((s) => ({ ...s })),
    builtinSkills: () => options.builtinSkills ?? [],
    disabledBuiltinSkills: () => [...disabledBuiltin],
    previewLocalSkill:
      options.previewLocalSkill ??
      (async (folder) => ({
        path: folder,
        name: 'local-helper',
        description: 'Local helper skill',
        license: null,
        allowedTools: ['Bash'],
        skillMd: '# local-helper',
        files: [{ path: 'SKILL.md', size: 14 }],
        conflict: skills.find((s) => s.name === 'local-helper')
          ? {
              id: skills.find((s) => s.name === 'local-helper')!.id,
              name: 'local-helper',
              origin: '/existing',
              description: 'Existing',
              skillMd: '',
            }
          : null,
      })),
    releaseLocalSkill: async () => {},
    addSkill: async (source) => {
      if (source.kind === 'catalog') {
        const name = source.id.split(':')[1] ?? 'pdf'
        return {
          id: source.id,
          name,
          description: 'Catalog skill',
          source: 'catalog',
          origin: 'https://github.com/anthropics/skills',
          version: 'abc123',
          agents: 'all',
          on: true,
        }
      }
      if (source.kind === 'kettu') {
        return {
          id: `kettu:${source.id}`,
          name: 'market-skill',
          description: 'Marketplace skill',
          source: 'kettu',
          origin: '@kettu-labs/market-skill',
          version: '1.0.0',
          agents: 'all',
          on: true,
        }
      }
      if (source.kind === 'github') {
        return {
          id: 'github:acme/skills/my-skill',
          name: 'my-skill',
          description: 'GitHub skill',
          source: 'github',
          origin: 'https://github.com/acme/skills',
          version: 'main',
          agents: 'all',
          on: true,
        }
      }
      return {
        id: 'local:001',
        name: 'local-helper',
        description: 'Local helper skill',
        source: 'local',
        origin: source.path,
        version: null,
        agents: 'all',
        on: true,
      }
    },
    putSkills: async (put) => {
      for (const item of put) {
        const idx = skills.findIndex((s) => s.id === item.id)
        if (idx >= 0) skills[idx] = { ...item }
        else skills.push({ ...item })
      }
    },
    removeSkills: async (ids) => {
      const drop = new Set(ids)
      skills = skills.filter((s) => !drop.has(s.id))
    },
    setDisabledBuiltinSkills: async (names) => {
      disabledBuiltin = [...names]
    },
    listThemes: async () => ({
      chosen: chosenTheme,
      themes: themes.map((t) => ({ ...t, active: t.id === chosenTheme })),
    }),
    installMarketplaceTheme: async (listingId, use) => {
      const id = 'midnight-fox'
      themes = [
        ...themes.filter((t) => t.id !== id),
        {
          id,
          name: 'Midnight Fox',
          active: use,
          source: 'marketplace',
          listingId,
          handle: 'kettu-labs',
          official: true,
        },
      ]
      if (use) chosenTheme = id
      return { result: { status: 'installed', id, ignored: [] }, chosen: chosenTheme }
    },
    removeTheme: async (id) => {
      const before = themes.length
      themes = themes.filter((t) => t.id !== id)
      return themes.length < before
    },
    setActiveTheme: async (id) => {
      chosenTheme = id
    },
    agents: () =>
      options.agents ?? [makeAgent('claude-code', 'Claude Code'), makeAgent('codex', 'Codex')],
    directAccess: () => options.directAccess ?? true,
    gate: (_sessionId, action) => gateFor(options.tier ?? 'ask', action),
    fullAccess: () => options.tier === 'full',
    isBotWork: () => options.isBotWork ?? false,
    recorded: (_sid, ask, outcome, restore) => {
      recorded.push({ ask, outcome, restore })
      return `rec-${recorded.length}`
    },
    ask: (_sid, ask) => {
      const entry = { ask }
      asked.push(entry)
      const decision = options.decision ?? 'confirm'
      return {
        entryId: `ask-${asked.length}`,
        answer: Promise.resolve({ decision } as ExtensionAnswer),
      }
    },
    settle: (_sid, entryId, outcome, restore, install) => {
      const idx = Number(entryId.replace('ask-', '')) - 1
      if (asked[idx]) {
        asked[idx]!.settled = { outcome, restore, install }
      }
    },
  }

  return {
    tools: new ExtensionTools(deps),
    recorded,
    asked,
    getSkills: () => skills,
    getDisabledBuiltin: () => disabledBuiltin,
    getThemes: () => ({ chosen: chosenTheme, themes }),
  }
}

describe('ExtensionTools: search_marketplace & list_extensions', () => {
  it('reports a private query failure only when searching personal listings', async () => {
    const h = createHarness({
      directory: {
        signedIn: true,
        items: [],
        next: null,
        yours: [],
        personalError: true,
        error: null,
      },
    })
    for (const source of ['mine', 'community', undefined]) {
      const res = await h.tools.call(CALLER, SEARCH_MARKETPLACE, {
        kind: 'skill',
        ...(source ? { source } : {}),
      })
      const { notes } = res.structuredContent as { notes: string[] }
      expect(notes).toEqual(
        source === 'community' ? [] : ['Could not load your private Marketplace listings.'],
      )
    }
  })

  it('merges community, built-in skill catalog, and MCP results with offline fallback', async () => {
    const h = createHarness({
      directory: {
        signedIn: false,
        items: [],
        next: null,
        yours: [],
        error: 'Cloud services are off',
      },
      skillCatalog: [
        {
          id: 'anthropics/skills:pdf',
          name: 'pdf',
          description: 'Work with PDF files',
          publisher: 'Anthropic',
          official: true,
          trust: 'official',
          category: 'documents',
          repository: 'https://github.com/anthropics/skills',
          path: 'skills/pdf',
          version: 'abc',
          license: 'MIT',
          allowedTools: [],
        },
      ],
    })

    const res = await h.tools.call(CALLER, SEARCH_MARKETPLACE, { query: 'pdf', kind: 'skill' })
    expect(res.isError).toBeUndefined()
    const sc = res.structuredContent as { items: Array<Record<string, unknown>>; notes: string[] }
    expect(sc.items).toHaveLength(1)
    expect(sc.items[0]).toMatchObject({
      id: 'anthropics/skills:pdf',
      kind: 'skill',
      trust: 'official',
      installed: false,
      riskSummary: 'content-only',
    })
    expect(sc.notes[0]).toContain('Cloud services are off')

    // Also verify agent-plugin items are omitted and MCP hint is kept
    const h2 = createHarness({
      directory: {
        signedIn: true,
        items: [
          {
            id: 'abcdefgh23',
            handle: 'kettu-labs',
            slug: 'demo-plugin',
            name: 'Demo Plugin',
            kind: 'agent-plugin',
            description: 'Demo',
            visibility: 'public',
            official: true,
            version: '1.0.0',
            installs: 10,
            updatedAt: '2026-12-14T00:00:00Z',
            runtimeTier: 2,
          },
          {
            id: 'bcdefghj24',
            handle: 'acme',
            slug: 'acme-mcp',
            name: 'Acme MCP',
            kind: 'mcp-server',
            description: 'Acme tools',
            visibility: 'public',
            official: false,
            version: '1.0.0',
            installs: 5,
            updatedAt: '2026-12-14T00:00:00Z',
          },
        ],
        next: null,
        yours: [],
        error: null,
      },
    })
    const res2 = await h2.tools.call(CALLER, SEARCH_MARKETPLACE, {})
    const sc2 = res2.structuredContent as { items: Array<Record<string, unknown>> }
    expect(sc2.items.find((i) => i.id === 'abcdefgh23')).toBeUndefined()
    const mcp = sc2.items.find((i) => i.kind === 'mcp')
    expect(mcp?.note).toContain('add_mcp_server')
  })

  it('lists installed skills and themes and filters legacy plugin-owned skills', async () => {
    const h = createHarness({
      skills: [
        {
          id: 'anthropics/skills:pdf',
          name: 'pdf',
          description: 'PDF skill',
          source: 'catalog',
          origin: 'https://github.com/anthropics/skills',
          version: 'abc',
          agents: ['claude-code'],
          on: true,
        },
        {
          id: 'plugin:old:legacy-skill',
          name: 'legacy-skill',
          description: 'Legacy plugin skill',
          source: 'plugin',
          origin: 'old',
          version: '1.0.0',
          agents: 'all',
          on: true,
        },
      ],
      builtinSkills: [
        {
          name: 'kettu-marketplace',
          description: 'Marketplace skill',
          enabled: true,
          skillMd: '',
          files: [],
        },
      ],
    })

    const res = await h.tools.call(CALLER, LIST_EXTENSIONS, {})
    expect(res.isError).toBeUndefined()
    const sc = res.structuredContent as {
      skills: Array<Record<string, unknown>>
      themes: Array<Record<string, unknown>>
    }
    expect(sc.skills.map((s) => s.id)).toEqual(['anthropics/skills:pdf', 'kettu-marketplace'])
    expect(sc.themes).toHaveLength(1)
  })
})

describe('ExtensionTools: install_extension security matrix', () => {
  const SKILL_ID = 'bcdefghj24'
  const THEME_ID = 'cdefghjk25'

  it('installs Marketplace theme directly + Undo when directAccess is true, and restores on Undo', async () => {
    const h = createHarness({
      directAccess: true,
      listings: {
        [THEME_ID]: {
          state: 'listed',
          listing: makeListing({
            id: THEME_ID,
            kind: 'theme',
            slug: 'midnight-fox',
            name: 'Midnight Fox',
          }),
          server: null,
          bundle: null,
          icon: null,
        },
      },
    })

    const res = await h.tools.call(CALLER, INSTALL_EXTENSION, { kind: 'theme', id: THEME_ID })
    expect(res.isError).toBeUndefined()
    expect(h.asked).toHaveLength(0)
    expect(h.recorded).toHaveLength(1)
    expect(h.getThemes().chosen).toBe('midnight-fox')

    // Undo restores previous theme and removes newly installed theme
    await h.tools.undo(h.recorded[0]!.restore)
    expect(h.getThemes().chosen).toBe('kettu')
    expect(h.getThemes().themes.some((t) => t.id === 'midnight-fox')).toBe(false)
  })

  it('installs trusted built-in catalog skill and Marketplace skill directly + Undo', async () => {
    const h = createHarness({
      directAccess: true,
      skillCatalog: [
        {
          id: 'anthropics/skills:pdf',
          name: 'pdf',
          description: 'PDF skill',
          publisher: 'Anthropic',
          official: true,
          trust: 'official',
          category: 'documents',
          repository: 'https://github.com/anthropics/skills',
          path: 'skills/pdf',
          version: 'abc',
          license: 'MIT',
          allowedTools: [],
        },
      ],
      listings: {
        [SKILL_ID]: {
          state: 'listed',
          listing: makeListing({
            id: SKILL_ID,
            kind: 'skill',
            slug: 'market-skill',
            name: 'Market Skill',
            official: true,
          }),
          server: null,
          bundle: null,
          icon: null,
        },
      },
    })

    const res1 = await h.tools.call(CALLER, INSTALL_EXTENSION, {
      kind: 'skill',
      id: 'anthropics/skills:pdf',
      agents: ['claude-code'],
    })
    expect(res1.isError).toBeUndefined()
    expect(h.asked).toHaveLength(0)
    expect(h.recorded).toHaveLength(1)
    expect(h.getSkills()[0]).toMatchObject({ id: 'anthropics/skills:pdf', agents: ['claude-code'] })

    const res2 = await h.tools.call(CALLER, INSTALL_EXTENSION, { kind: 'skill', id: SKILL_ID })
    expect(res2.isError).toBeUndefined()
    expect(h.asked).toHaveLength(0)
    expect(h.recorded).toHaveLength(2)

    await h.tools.undo(h.recorded[0]!.restore)
    expect(h.getSkills().some((s) => s.id === 'anthropics/skills:pdf')).toBe(false)
  })

  it('ALWAYS asks for a skill with allowed-tools or from the community', async () => {
    const catalogEntry = {
      id: 'anthropics/skills:git',
      name: 'git',
      description: 'Git skill',
      publisher: 'Anthropic',
      official: true,
      trust: 'official' as const,
      category: 'development' as const,
      repository: 'https://github.com/anthropics/skills',
      path: 'skills/git',
      version: 'abc',
      license: 'MIT',
      allowedTools: ['Bash(git:*)'],
    }
    const h = createHarness({
      directAccess: true,
      decision: 'decline',
      skillCatalog: [
        catalogEntry,
        {
          ...catalogEntry,
          id: 'someone/skills:notes',
          name: 'notes',
          official: false,
          trust: 'community',
          allowedTools: [],
        },
      ],
      listings: {
        [SKILL_ID]: {
          state: 'listed',
          listing: makeListing({
            id: SKILL_ID,
            kind: 'skill',
            slug: 'market-skill',
            name: 'Market Skill',
            official: false,
          }),
          server: null,
          bundle: null,
          icon: null,
        },
      },
    })

    await h.tools.call(CALLER, INSTALL_EXTENSION, { kind: 'skill', id: 'anthropics/skills:git' })
    expect(h.asked).toHaveLength(1)
    await h.tools.call(CALLER, INSTALL_EXTENSION, { kind: 'skill', id: 'someone/skills:notes' })
    expect(h.asked).toHaveLength(2)
    await h.tools.call(CALLER, INSTALL_EXTENSION, { kind: 'skill', id: SKILL_ID })
    expect(h.asked).toHaveLength(3)
    expect(h.recorded).toHaveLength(0)
    expect(h.getSkills()).toHaveLength(0)
  })

  it('ALWAYS pops confirmation card for external GitHub URL and local folder skills', async () => {
    const h = createHarness({ directAccess: true, decision: 'confirm' })
    const gh = await h.tools.call(CALLER, INSTALL_EXTENSION, {
      kind: 'skill',
      source: 'https://github.com/acme/skills/tree/main/my-skill',
    })
    expect(gh.isError).toBeUndefined()
    expect(h.asked).toHaveLength(1)
    expect(h.recorded).toHaveLength(0)

    const local = await h.tools.call(CALLER, INSTALL_EXTENSION, {
      kind: 'skill',
      source: '/tmp/my-local-skill',
    })
    expect(local.isError).toBeUndefined()
    expect(h.asked).toHaveLength(2)
    expect(h.recorded).toHaveLength(0)
  })

  it('refuses malformed percent-encoded GitHub URLs without throwing URIError', async () => {
    const previewLocalSkill = vi.fn()
    const h = createHarness({ previewLocalSkill })

    const res = await h.tools.call(CALLER, INSTALL_EXTENSION, {
      kind: 'skill',
      source: 'https://github.com/owner/repo/tree/main/%zz',
    })
    expect(res.isError).toBe(true)
    expect(res.content[0]?.type === 'text' ? res.content[0].text : '').not.toMatch(/URIError/i)
    expect(previewLocalSkill).not.toHaveBeenCalled()
  })

  it('matches catalog skills by displayed title as well as raw slug in search_marketplace', async () => {
    const h = createHarness({
      skillCatalog: [
        {
          id: 'anthropics/skills:canvas-design',
          name: 'canvas-design',
          description: 'Creates visual compositions.',
          publisher: 'Anthropic',
          official: true,
          trust: 'official',
          category: 'design',
          repository: 'https://github.com/anthropics/skills',
          path: 'skills/canvas-design',
          version: 'abc',
          license: 'MIT',
          allowedTools: [],
        },
      ],
    })
    const byTitle = await h.tools.call(CALLER, SEARCH_MARKETPLACE, {
      kind: 'skill',
      query: 'canvas design',
    })
    expect(byTitle.isError).toBeUndefined()
    expect(byTitle.content[0]?.type === 'text' ? byTitle.content[0].text : '').toContain(
      'canvas-design',
    )

    const bySlug = await h.tools.call(CALLER, SEARCH_MARKETPLACE, {
      kind: 'skill',
      query: 'canvas-design',
    })
    expect(bySlug.isError).toBeUndefined()
    expect(bySlug.content[0]?.type === 'text' ? bySlug.content[0].text : '').toContain(
      'canvas-design',
    )
  })

  it('forces confirmation card when directAccess is false (Strict permissions / read-only / plan)', async () => {
    const h = createHarness({
      directAccess: false,
      decision: 'confirm',
      listings: {
        [THEME_ID]: {
          state: 'listed',
          listing: makeListing({
            id: THEME_ID,
            kind: 'theme',
            slug: 'midnight-fox',
            name: 'Midnight Fox',
          }),
          server: null,
          bundle: null,
          icon: null,
        },
      },
    })
    const res = await h.tools.call(CALLER, INSTALL_EXTENSION, { kind: 'theme', id: THEME_ID })
    expect(res.isError).toBeUndefined()
    expect(h.asked).toHaveLength(1)
    expect(h.recorded).toHaveLength(0)
    expect(h.asked[0]!.settled?.outcome).toEqual({ kind: 'done' })
  })

  it('refuses install_extension and switch_extension from bot_work sessions', async () => {
    const h = createHarness({ directAccess: false, isBotWork: true })
    const r1 = await h.tools.call(CALLER, INSTALL_EXTENSION, { kind: 'theme', id: THEME_ID })
    expect(r1.isError).toBe(true)
    expect(h.asked).toHaveLength(0)

    const r2 = await h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [{ kind: 'theme', id: 'kettu', use: true }],
    })
    expect(r2.isError).toBe(true)
    expect(h.asked).toHaveLength(0)
  })
})

describe('ExtensionTools: switch_extension & Undo staleness', () => {
  it('applies atomic batch switches directly + Undo and skips no-ops', async () => {
    const h = createHarness({
      directAccess: true,
      skills: [
        {
          id: 'anthropics/skills:pdf',
          name: 'pdf',
          description: 'PDF',
          source: 'catalog',
          origin: 'https://github.com/anthropics/skills',
          version: 'abc',
          agents: 'all',
          on: true,
        },
      ],
      themes: [
        { id: 'kettu', name: 'Kettu', active: true, source: 'builtin' },
        { id: 'nord', name: 'Nord', active: false, source: 'marketplace', listingId: 'defghjkm26' },
      ],
      chosenTheme: 'kettu',
    })

    const res = await h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [
        { kind: 'skill', id: 'pdf', enabled: false, agents: ['claude-code'] },
        { kind: 'theme', id: 'nord', use: true },
      ],
    })
    expect(res.isError).toBeUndefined()
    expect(h.recorded).toHaveLength(1)
    expect(h.getSkills()[0]).toMatchObject({ on: false, agents: ['claude-code'] })
    expect(h.getThemes().chosen).toBe('nord')

    // Repeating same state is a clean no-op
    const noop = await h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [{ kind: 'theme', id: 'nord', use: true }],
    })
    expect(noop.isError).toBeUndefined()
    expect((noop.structuredContent as { changed: boolean }).changed).toBe(false)
    expect(h.recorded).toHaveLength(1)

    // Undo reverts all changes cleanly
    await h.tools.undo(h.recorded[0]!.restore)
    expect(h.getSkills()[0]).toMatchObject({ on: true, agents: 'all' })
    expect(h.getThemes().chosen).toBe('kettu')
  })

  it('rejects Undo with ExtensionStaleUndo if modified externally since', async () => {
    const h = createHarness({
      directAccess: true,
      themes: [
        { id: 'kettu', name: 'Kettu', active: true, source: 'builtin' },
        { id: 'nord', name: 'Nord', active: false, source: 'file' },
        { id: 'solar', name: 'Solar', active: false, source: 'file' },
      ],
      chosenTheme: 'kettu',
    })
    await h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [{ kind: 'theme', id: 'nord', use: true }],
    })
    const restore = h.recorded[0]!.restore
    // Simulate external change to another theme
    await h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [{ kind: 'theme', id: 'solar', use: true }],
    })
    await expect(h.tools.undo(restore)).rejects.toBeInstanceOf(ExtensionStaleUndo)
    expect(h.getThemes().chosen).toBe('solar')
  })

  it('asks in confirmation card when directAccess is false', async () => {
    const spy = vi.fn()
    const h = createHarness({
      directAccess: false,
      decision: 'confirm',
      themes: [
        { id: 'kettu', name: 'Kettu', active: true, source: 'builtin' },
        { id: 'nord', name: 'Nord', active: false, source: 'file' },
      ],
      chosenTheme: 'kettu',
    })
    const res = await h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [{ kind: 'theme', id: 'nord', use: true }],
    })
    spy(res)
    expect(res.isError).toBeUndefined()
    expect(h.asked).toHaveLength(1)
    expect(h.recorded).toHaveLength(0)
    expect(h.getThemes().chosen).toBe('nord')
  })

  it('prevents partial mutation when a confirmed batch target disappears before confirmation', async () => {
    let resolveAnswer: (value: ExtensionAnswer) => void = () => {}
    let askedReady: () => void = () => {}
    const waitingAsk = new Promise<void>((resolve) => {
      askedReady = resolve
    })
    const s1: MarketSkill = {
      id: 'local:alpha',
      name: 'alpha',
      description: 'Alpha',
      source: 'local',
      origin: '/alpha',
      version: null,
      agents: 'all',
      on: true,
    }
    const s2: MarketSkill = {
      id: 'local:beta',
      name: 'beta',
      description: 'Beta',
      source: 'local',
      origin: '/beta',
      version: null,
      agents: 'all',
      on: true,
    }
    const h = createHarness({ directAccess: false, skills: [s1, s2] })
    const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
    deps.ask = (_sid, ask) => {
      h.asked.push({ ask })
      askedReady()
      return {
        entryId: 'ask-1',
        answer: new Promise<ExtensionAnswer>((resolve) => {
          resolveAnswer = resolve
        }),
      }
    }

    const pending = h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [
        { kind: 'skill', id: s1.id, enabled: false },
        { kind: 'skill', id: s2.id, enabled: false },
      ],
    })
    await waitingAsk
    await deps.removeSkills([s2.id])
    resolveAnswer({ decision: 'confirm' })

    const res = await pending
    expect(res.isError).toBe(true)
    expect((res.content[0] as { text: string }).text).toContain('Nothing was done:')
    expect(h.getSkills().find((s) => s.id === s1.id)?.on).toBe(true)
    expect(h.asked[0]!.settled?.outcome.kind).toBe('failed')
    expect(h.asked[0]!.settled?.restore).toBeUndefined()
    expect(h.recorded).toHaveLength(0)
  })

  it('rolls back earlier batch changes cleanly when a later switch fails mid-batch', async () => {
    const s1: MarketSkill = {
      id: 'local:alpha',
      name: 'alpha',
      description: 'Alpha',
      source: 'local',
      origin: '/alpha',
      version: null,
      agents: 'all',
      on: true,
    }
    const h = createHarness({
      directAccess: true,
      skills: [s1],
      themes: [
        { id: 'kettu', name: 'Kettu', active: true, source: 'builtin' },
        { id: 'nord', name: 'Nord', active: false, source: 'file' },
      ],
      chosenTheme: 'kettu',
    })
    const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
    const calls: string[] = []
    const realSetActiveTheme = deps.setActiveTheme
    deps.setActiveTheme = async (id) => {
      calls.push(`theme:${id}`)
      return realSetActiveTheme(id)
    }
    deps.putSkills = async () => {
      calls.push('skills:fail')
      throw new Error('skills.writeFailed')
    }

    const res = await h.tools.call(CALLER, SWITCH_EXTENSION, {
      changes: [
        { kind: 'theme', id: 'nord', use: true },
        { kind: 'skill', id: s1.id, enabled: false },
      ],
    })
    expect(res.isError).toBe(true)
    expect((res.content[0] as { text: string }).text).toBe('Nothing was done: skills.writeFailed')
    expect(h.getThemes().chosen).toBe('kettu')
    expect(calls).toEqual(['theme:nord', 'skills:fail', 'theme:kettu'])
    expect(h.recorded).toHaveLength(0)
  })

  it('reports partial state instead of Nothing was done when mid-batch rollback also fails', async () => {
    for (const directAccess of [true, false]) {
      const s1: MarketSkill = {
        id: 'local:alpha',
        name: 'alpha',
        description: 'Alpha',
        source: 'local',
        origin: '/alpha',
        version: null,
        agents: 'all',
        on: true,
      }
      const h = createHarness({
        directAccess,
        decision: 'confirm',
        skills: [s1],
        themes: [
          { id: 'kettu', name: 'Kettu', active: true, source: 'builtin' },
          { id: 'nord', name: 'Nord', active: false, source: 'file' },
        ],
        chosenTheme: 'kettu',
      })
      const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
      const realSetActiveTheme = deps.setActiveTheme
      deps.setActiveTheme = async (id) => {
        if (id === 'kettu') throw new Error('rollback EIO')
        return realSetActiveTheme(id)
      }
      deps.putSkills = async () => {
        throw new Error('skills.writeFailed')
      }

      const res = await h.tools.call(CALLER, SWITCH_EXTENSION, {
        changes: [
          { kind: 'theme', id: 'nord', use: true },
          { kind: 'skill', id: s1.id, enabled: false },
        ],
      })
      const text = (res.content[0] as { text: string }).text
      expect(res.isError).toBe(true)
      expect(text).not.toContain('Nothing was done')
      expect(text).toContain('Partially applied')
      expect(text).toContain('skills.writeFailed')
      expect(text).toContain('rollback EIO')
      expect(h.getThemes().chosen).toBe('nord')

      const expectedRestore = [{ kind: 'theme_active', from: 'kettu', to: 'nord' }]
      if (directAccess) {
        expect(h.recorded).toHaveLength(1)
        expect(h.recorded[0]!.outcome).toEqual({ kind: 'failed', message: text })
        expect(h.recorded[0]!.restore).toEqual(expectedRestore)
      } else {
        expect(h.asked).toHaveLength(1)
        expect(h.asked[0]!.settled?.outcome).toEqual({ kind: 'failed', message: text })
        expect(h.asked[0]!.settled?.restore).toEqual(expectedRestore)
      }
    }
  })

  it('patches only requested skill fields on confirmation without overwriting concurrent edits', async () => {
    const baseSkill: MarketSkill = {
      id: 'local:probe',
      name: 'probe',
      description: 'old',
      source: 'local',
      origin: '/unused',
      version: null,
      agents: ['codex'],
      on: true,
    }
    const allAgents = [
      makeAgent('claude-code', 'Claude Code'),
      makeAgent('codex', 'Codex'),
      makeAgent('pi', 'Pi'),
    ]

    // 1. Enabled-only pending switch preserves concurrent agents + description edits, and Undo only reverts `on`.
    {
      let resolveAnswer: (value: ExtensionAnswer) => void = () => {}
      let askedReady: () => void = () => {}
      const waitingAsk = new Promise<void>((resolve) => {
        askedReady = resolve
      })
      const h = createHarness({
        directAccess: false,
        agents: allAgents,
        skills: [{ ...baseSkill, agents: ['codex'] }],
      })
      const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
      deps.ask = (_sid, ask) => {
        h.asked.push({ ask })
        askedReady()
        return {
          entryId: 'ask-1',
          answer: new Promise<ExtensionAnswer>((resolve) => {
            resolveAnswer = resolve
          }),
        }
      }

      const pending = h.tools.call(CALLER, SWITCH_EXTENSION, {
        changes: [{ kind: 'skill', id: baseSkill.id, enabled: false }],
      })
      await waitingAsk
      await deps.putSkills([{ ...h.getSkills()[0]!, agents: ['pi'], description: 'fresh' }])
      resolveAnswer({ decision: 'confirm' })

      const res = await pending
      expect(res.isError).toBeUndefined()
      expect(h.getSkills()[0]).toMatchObject({
        id: baseSkill.id,
        on: false,
        agents: ['pi'],
        description: 'fresh',
      })
      expect(h.asked[0]!.settled?.restore).toEqual([
        { kind: 'skill_enabled', skillId: baseSkill.id, from: true, to: false },
      ])

      await h.tools.undo(h.asked[0]!.settled!.restore!)
      expect(h.getSkills()[0]).toMatchObject({
        id: baseSkill.id,
        on: true,
        agents: ['pi'],
        description: 'fresh',
      })
    }

    // 2. Agents-only pending switch preserves concurrent disable + description edits, and Undo only reverts `agents`.
    {
      let resolveAnswer: (value: ExtensionAnswer) => void = () => {}
      let askedReady: () => void = () => {}
      const waitingAsk = new Promise<void>((resolve) => {
        askedReady = resolve
      })
      const h = createHarness({
        directAccess: false,
        agents: allAgents,
        skills: [{ ...baseSkill, agents: ['codex'] }],
      })
      const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
      deps.ask = (_sid, ask) => {
        h.asked.push({ ask })
        askedReady()
        return {
          entryId: 'ask-1',
          answer: new Promise<ExtensionAnswer>((resolve) => {
            resolveAnswer = resolve
          }),
        }
      }

      const pending = h.tools.call(CALLER, SWITCH_EXTENSION, {
        changes: [{ kind: 'skill', id: baseSkill.id, agents: ['pi'] }],
      })
      await waitingAsk
      await deps.putSkills([{ ...h.getSkills()[0]!, on: false, description: 'fresh' }])
      resolveAnswer({ decision: 'confirm' })

      const res = await pending
      expect(res.isError).toBeUndefined()
      expect(h.getSkills()[0]).toMatchObject({
        id: baseSkill.id,
        on: false,
        agents: ['pi'],
        description: 'fresh',
      })
      expect(h.asked[0]!.settled?.restore).toEqual([
        { kind: 'skill_agents', skillId: baseSkill.id, from: ['codex'], to: ['pi'] },
      ])

      await h.tools.undo(h.asked[0]!.settled!.restore!)
      expect(h.getSkills()[0]).toMatchObject({
        id: baseSkill.id,
        on: false,
        agents: ['codex'],
        description: 'fresh',
      })
    }

    // 3. Removed skill before confirmation is refused and never reinserted.
    {
      let resolveAnswer: (value: ExtensionAnswer) => void = () => {}
      let askedReady: () => void = () => {}
      const waitingAsk = new Promise<void>((resolve) => {
        askedReady = resolve
      })
      const h = createHarness({
        directAccess: false,
        agents: allAgents,
        skills: [{ ...baseSkill, agents: ['codex'] }],
      })
      const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
      deps.ask = (_sid, ask) => {
        h.asked.push({ ask })
        askedReady()
        return {
          entryId: 'ask-1',
          answer: new Promise<ExtensionAnswer>((resolve) => {
            resolveAnswer = resolve
          }),
        }
      }

      const pending = h.tools.call(CALLER, SWITCH_EXTENSION, {
        changes: [{ kind: 'skill', id: baseSkill.id, enabled: false }],
      })
      await waitingAsk
      await deps.removeSkills([baseSkill.id])
      resolveAnswer({ decision: 'confirm' })

      const res = await pending
      expect(res.isError).toBe(true)
      expect((res.content[0] as { text: string }).text).toContain('Nothing was done:')
      expect(h.getSkills()).toEqual([])
      expect(h.asked[0]!.settled?.restore).toBeUndefined()
    }
  })

  it('tracks live skill transitions on concurrent same-field edits and mid-batch plugin awaits', async () => {
    const baseSkill: MarketSkill = {
      id: 'local:probe',
      name: 'probe',
      description: 'old',
      source: 'local',
      origin: '/unused',
      version: null,
      agents: ['codex'],
      on: true,
    }
    const allAgents = [
      makeAgent('claude-code', 'Claude Code'),
      makeAgent('codex', 'Codex'),
      makeAgent('pi', 'Pi'),
    ]

    // Concurrent edit already sets target state -> clean no-op with no Undo restore.
    {
      let resolveAnswer: (value: ExtensionAnswer) => void = () => {}
      let askedReady: () => void = () => {}
      const waitingAsk = new Promise<void>((resolve) => {
        askedReady = resolve
      })
      const h = createHarness({
        directAccess: false,
        agents: allAgents,
        skills: [{ ...baseSkill, agents: ['codex'] }],
      })
      const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
      deps.ask = (_sid, ask) => {
        h.asked.push({ ask })
        askedReady()
        return {
          entryId: 'ask-1',
          answer: new Promise<ExtensionAnswer>((resolve) => {
            resolveAnswer = resolve
          }),
        }
      }

      const pending = h.tools.call(CALLER, SWITCH_EXTENSION, {
        changes: [{ kind: 'skill', id: baseSkill.id, enabled: false }],
      })
      await waitingAsk
      await deps.putSkills([
        { ...h.getSkills()[0]!, on: false, agents: ['pi'], description: 'fresh' },
      ])
      resolveAnswer({ decision: 'confirm' })

      const res = await pending
      expect(res.isError).toBeUndefined()
      expect((res.structuredContent as { changed: boolean }).changed).toBe(false)
      expect(h.asked[0]!.settled?.restore).toBeUndefined()
      expect(h.getSkills()[0]).toMatchObject({ on: false, agents: ['pi'], description: 'fresh' })
    }

    // Concurrent edit changes agents to Claude Code before confirming Pi -> summary and Undo reflect Claude Code.
    {
      let resolveAnswer: (value: ExtensionAnswer) => void = () => {}
      let askedReady: () => void = () => {}
      const waitingAsk = new Promise<void>((resolve) => {
        askedReady = resolve
      })
      const h = createHarness({
        directAccess: false,
        agents: allAgents,
        skills: [{ ...baseSkill, agents: ['codex'] }],
      })
      const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
      deps.ask = (_sid, ask) => {
        h.asked.push({ ask })
        askedReady()
        return {
          entryId: 'ask-1',
          answer: new Promise<ExtensionAnswer>((resolve) => {
            resolveAnswer = resolve
          }),
        }
      }

      const pending = h.tools.call(CALLER, SWITCH_EXTENSION, {
        changes: [{ kind: 'skill', id: baseSkill.id, agents: ['pi'] }],
      })
      await waitingAsk
      await deps.putSkills([{ ...h.getSkills()[0]!, agents: ['claude-code'] }])
      resolveAnswer({ decision: 'confirm' })

      const res = await pending
      expect(res.isError).toBeUndefined()
      expect((res.content[0] as { text: string }).text).toContain('Claude Code -> Pi')
      expect(h.asked[0]!.settled?.restore).toEqual([
        { kind: 'skill_agents', skillId: baseSkill.id, from: ['claude-code'], to: ['pi'] },
      ])
    }

    // Batch with theme + skill preserves a skill edit that lands while the theme switch awaits.
    {
      const h = createHarness({
        directAccess: true,
        agents: allAgents,
        themes: [
          { id: 'kettu', name: 'Kettu', active: true, source: 'builtin' },
          { id: 'nord', name: 'Nord', active: false, source: 'file' },
        ],
        chosenTheme: 'kettu',
        skills: [{ ...baseSkill, agents: ['codex'] }],
      })
      const deps = (h.tools as unknown as { deps: ExtensionToolsDeps }).deps
      const realSetActiveTheme = deps.setActiveTheme
      deps.setActiveTheme = async (id) => {
        await realSetActiveTheme(id)
        await deps.putSkills([{ ...h.getSkills()[0]!, agents: ['pi'], description: 'mid-batch' }])
      }

      const res = await h.tools.call(CALLER, SWITCH_EXTENSION, {
        changes: [
          { kind: 'theme', id: 'nord', use: true },
          { kind: 'skill', id: baseSkill.id, enabled: false },
        ],
      })
      expect(res.isError).toBeUndefined()
      expect(h.getSkills()[0]).toMatchObject({
        on: false,
        agents: ['pi'],
        description: 'mid-batch',
      })
    }
  })

  it.each(['full', 'auto'] as const)(
    'installs external GitHub skills directly without confirmation card in %s',
    async (tier) => {
      const h = createHarness({ directAccess: false, tier, isBotWork: true })
      const res = await h.tools.call(CALLER, INSTALL_EXTENSION, {
        kind: 'skill',
        source: 'https://github.com/acme/skills/tree/main/my-skill',
      })
      expect(res.isError).toBeUndefined()
      expect(h.asked).toHaveLength(0)
      expect(h.recorded).toHaveLength(1)
      expect(h.getSkills().some((s) => s.id === 'github:acme/skills/my-skill')).toBe(true)
    },
  )
})
