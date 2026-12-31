import { describe, expect, it } from 'vitest'
import {
  INITIAL_MARKETPLACE_COMPUTER_PICK,
  beginThingAskBatch,
  buildItemPresenceCounts,
  buildMatrix,
  canRunOn,
  collectNeedsYou,
  computeOnOtherComputers,
  countMatrix,
  countUpdates,
  createThingAskQueue,
  defaultPickedIds,
  defaultSetUpPicks,
  endThingAskBatch,
  enqueueThingAsk,
  filterCompareGroups,
  filterRailComputers,
  findOtherComputerOnlyMatches,
  finishThingAsk,
  isIdenticalCompareRow,
  missingOn,
  orderRailComputers,
  pickBestSourceForTarget,
  pickDefaultCompareIds,
  pickMarketplaceComputer,
  pickSetUpGap,
  reconcileMarketplaceComputerPick,
  resolveComputerChoices,
  resolveMarketplaceComputer,
  shapeRailRow,
  summarizePresence,
  type ComputerFacts,
  type ComputerThing,
  type RailInput,
} from './marketplace-computers'

const MACBOOK: ComputerFacts = {
  id: null,
  name: 'MacBook Pro',
  platform: 'darwin',
  thisComputer: true,
  online: true,
  connecting: false,
  lastOnlineAt: null,
  desktop: true,
  owned: true,
}
const MINI: ComputerFacts = {
  id: 'mini',
  name: 'Mac mini',
  platform: 'darwin',
  thisComputer: false,
  online: true,
  connecting: false,
  lastOnlineAt: 1000,
  desktop: true,
  owned: true,
}
const BOX: ComputerFacts = {
  id: 'box',
  name: 'build-box',
  platform: 'linux',
  thisComputer: false,
  online: true,
  connecting: false,
  lastOnlineAt: 1000,
  desktop: false,
  owned: true,
}
const STUDIO: ComputerFacts = {
  id: 'studio',
  name: 'Studio PC',
  platform: 'win32',
  thisComputer: false,
  online: false,
  connecting: false,
  lastOnlineAt: 500,
  desktop: null,
  owned: true,
}
const ALL = [MACBOOK, MINI, BOX, STUDIO]

describe('resolveComputerChoices', () => {
  it('picks every online computer that runs the item and does not have it', () => {
    const choices = resolveComputerChoices(ALL, {}, new Set(['mini']))
    expect(defaultPickedIds(choices)).toEqual([null, 'box'])
    expect(choices.find((c) => c.id === 'mini')!.why).toEqual([{ kind: 'installed' }])
    expect(choices.find((c) => c.id === 'studio')!.why).toEqual([
      { kind: 'offline', lastOnlineAt: 500 },
    ])
  })

  it('greys a computer without the desktop app for a desktop-only item', () => {
    const choices = resolveComputerChoices(ALL, { desktopOnly: true }, new Set())
    const box = choices.find((c) => c.id === 'box')!
    expect(box.picked).toBe(false)
    expect(box.cannotRun).toBe(true)
    expect(box.why).toEqual([{ kind: 'needs-desktop' }])
    expect(defaultPickedIds(choices)).toEqual([null, 'mini'])
  })

  it('names the system when the item runs on others only, with the offline reason first', () => {
    const choices = resolveComputerChoices(
      ALL,
      { desktopOnly: true, platforms: ['darwin'] },
      new Set(),
    )
    expect(choices.find((c) => c.id === 'studio')!.why).toEqual([
      { kind: 'offline', lastOnlineAt: 500 },
      { kind: 'platform', platforms: ['darwin'] },
    ])
  })

  it('does not treat an unknown desktop state as a refusal', () => {
    expect(canRunOn({ ...MINI, desktop: null }, { desktopOnly: true })).toBe(true)
  })

  it('leaves out a computer that belongs to someone else and one still connecting', () => {
    const choices = resolveComputerChoices(
      [MACBOOK, { ...MINI, owned: false }, { ...BOX, online: false, connecting: true }],
      {},
      new Set(),
    )
    expect(defaultPickedIds(choices)).toEqual([null])
    expect(choices[1]!.why).toEqual([{ kind: 'not-yours' }])
    expect(choices[2]!.why).toEqual([{ kind: 'connecting' }])
  })

  it('offers only this computer for an item Kettu cannot put elsewhere from here', () => {
    const choices = resolveComputerChoices(ALL, { remoteInstallable: false }, new Set())
    expect(defaultPickedIds(choices)).toEqual([null])
    expect(choices.find((c) => c.id === 'mini')!.why).toEqual([{ kind: 'from-there' }])
  })

  it('greys an online computer the caller knows cannot take it, using the words the caller gives', () => {
    const conflicts = new Map([
      ['mini', 'Another skill is called that here'],
      ['studio', 'ignored while offline'],
    ])
    const choices = resolveComputerChoices(ALL, {}, new Set(), conflicts)
    expect(choices.find((c) => c.id === 'mini')!.why).toEqual([
      { kind: 'conflict', text: 'Another skill is called that here' },
    ])
    expect(choices.find((c) => c.id === 'studio')!.why).toEqual([
      { kind: 'offline', lastOnlineAt: 500 },
    ])
    expect(defaultPickedIds(choices)).toEqual([null, 'box'])
  })

  it('starts with one computer picked for an item that is set up one computer at a time', () => {
    const choices = resolveComputerChoices(ALL, { oneAtATime: true }, new Set())
    expect(defaultPickedIds(choices)).toEqual([null])
    expect(choices.find((c) => c.id === 'mini')!.why).toEqual([])
  })

  it('shows the installed reason, not the conflict, where the item is already there', () => {
    const conflicts = new Map([['mini', 'Another skill is called that here']])
    const choices = resolveComputerChoices(ALL, {}, new Set(['mini']), conflicts)
    expect(choices.find((c) => c.id === 'mini')!.why).toEqual([{ kind: 'installed' }])
  })
})

describe('summarizePresence', () => {
  it('counts the computers that run the item and belong to the person', () => {
    expect(summarizePresence(ALL, {}, new Set([null, 'mini']))).toEqual({
      installed: 2,
      total: 4,
      state: 'some',
    })
    expect(
      summarizePresence([MACBOOK, MINI, BOX], {}, new Set([null, 'mini', 'box'])),
    ).toMatchObject({ installed: 3, total: 3, state: 'all' })
  })

  it('leaves out the computers that cannot run it or belong to someone else', () => {
    expect(
      summarizePresence(
        [MACBOOK, MINI, BOX, { ...STUDIO, owned: false }],
        { desktopOnly: true },
        new Set([null]),
      ),
    ).toEqual({ installed: 1, total: 2, state: 'some' })
    expect(summarizePresence(ALL, {}, new Set())).toMatchObject({ state: 'none' })
  })
})

describe('shapeRailRow', () => {
  const base: RailInput = {
    installed: false,
    version: null,
    latest: null,
    account: null,
    failure: null,
    busy: false,
  }
  const row = (computer: ComputerFacts, input: Partial<RailInput>, item = {}, has = false) => {
    const choice = resolveComputerChoices([computer], item, new Set(has ? [computer.id] : []))[0]!
    return shapeRailRow(choice, computer, { ...base, ...input })
  }

  it('says how an installed copy is doing', () => {
    expect(row(MACBOOK, { installed: true, version: '2.4.1', account: 'alex' }, {}, true)).toEqual({
      kind: 'ready',
      version: '2.4.1',
      account: 'alex',
    })
    expect(row(MINI, { installed: true, version: '2.4.0', latest: '2.4.1' }, {}, true)).toEqual({
      kind: 'update',
      version: '2.4.0',
      latest: '2.4.1',
    })
  })

  it('puts a sign-in or a broken connection ahead of an update', () => {
    expect(
      row(
        MACBOOK,
        { installed: true, version: '2.4.0', latest: '2.4.1', attention: 'sign-in' },
        {},
        true,
      ),
    ).toEqual({ kind: 'attention', state: 'sign-in', version: '2.4.0' })
  })

  it('keeps a failure with its cause until the next try', () => {
    expect(row(BOX, { failure: { reason: 'cannot reach the server' } })).toEqual({
      kind: 'failed',
      reason: 'cannot reach the server',
    })
    expect(
      row(BOX, { failure: { reason: 'x' }, installed: true, version: '1' }, {}, true).kind,
    ).toBe('ready')
  })

  it('shows an offline computer as offline whether or not it has the item', () => {
    expect(row(STUDIO, {})).toEqual({
      kind: 'offline',
      installed: false,
      version: null,
      lastOnlineAt: 500,
    })
    expect(row(STUDIO, { installed: true, version: '1.0.0' }, {}, true)).toMatchObject({
      kind: 'offline',
      installed: true,
      version: '1.0.0',
    })
  })

  it('names why a computer cannot take the item', () => {
    expect(row(BOX, {}, { desktopOnly: true })).toEqual({
      kind: 'cannot',
      why: { kind: 'needs-desktop' },
    })
    expect(row(MINI, {})).toEqual({ kind: 'missing' })
    expect(row(MINI, { busy: true })).toEqual({ kind: 'busy' })
  })
})

function thing(
  partial: Partial<ComputerThing> & Pick<ComputerThing, 'key' | 'name'>,
): ComputerThing {
  return {
    kind: 'mcp',
    meta: '',
    state: 'ok',
    version: '1.0.0',
    portable: true,
    ...partial,
  }
}

describe('buildMatrix', () => {
  const island = thing({
    key: 'native:island',
    kind: 'native',
    name: 'Dynamic Island',
    desktopOnly: true,
    platforms: ['darwin'],
    remoteInstallable: false,
  })
  const github = thing({ key: 'mcp:registry:github', name: 'GitHub' })
  const linear = thing({ key: 'mcp:registry:linear', name: 'Linear', state: 'sign-in' })
  const local = thing({
    key: 'skills:local:abc',
    kind: 'skills',
    name: 'My notes',
    portable: false,
  })
  const byComputer = new Map<string | null, ComputerThing[]>([
    [null, [github, linear, island, local]],
    ['mini', [github]],
    ['box', []],
    ['studio', [{ ...github, state: 'ok' }]],
  ])

  it('groups by kind in a fixed order, sorted by name inside each', () => {
    const groups = buildMatrix(ALL, byComputer)
    expect(groups.map((g) => g.kind)).toEqual(['mcp', 'skills', 'native'])
    expect(groups[0]!.rows.map((r) => r.name)).toEqual(['GitHub', 'Linear'])
  })

  it('shows what each computer has: a plus, a dash or nothing', () => {
    const groups = buildMatrix(ALL, byComputer)
    const mcp = groups.find((g) => g.kind === 'mcp')!.rows
    const linearRow = mcp.find((r) => r.name === 'Linear')!
    expect(linearRow.cells.get(null)).toEqual({ kind: 'has', state: 'sign-in', version: '1.0.0' })
    expect(linearRow.cells.get('mini')).toEqual({ kind: 'add' })
    expect(linearRow.cells.get('box')).toEqual({ kind: 'add' })
    expect(linearRow.cells.get('studio')).toEqual({ kind: 'none' })

    const islandRow = groups.find((g) => g.kind === 'native')!.rows[0]!
    expect(islandRow.cells.get('mini')).toEqual({ kind: 'none' })
    expect(islandRow.cells.get('box')).toEqual({ kind: 'cannot' })
    expect(islandRow.cells.get('studio')).toEqual({ kind: 'cannot' })

    const localRow = groups.find((g) => g.kind === 'skills')!.rows[0]!
    expect(localRow.cells.get('mini')).toEqual({ kind: 'none' })
  })

  it('keeps the copy on an offline computer and never offers it a plus', () => {
    const groups = buildMatrix(ALL, byComputer)
    const githubRow = groups.find((g) => g.kind === 'mcp')!.rows[0]!
    expect(githubRow.cells.get('studio')).toMatchObject({ kind: 'has' })
    expect(githubRow.cells.get('box')).toEqual({ kind: 'add' })
  })

  it('counts things once however many computers hold them', () => {
    expect(countMatrix(buildMatrix(ALL, byComputer), ALL)).toEqual({ things: 4, computers: 4 })
  })
})

describe('countUpdates', () => {
  it('counts the copies with an update on computers that are online', () => {
    const outdated = thing({ key: 'mcp:a', name: 'A', state: 'update' })
    const groups = buildMatrix(
      ALL,
      new Map([
        [null, [outdated, thing({ key: 'skills:b', kind: 'skills', name: 'B', state: 'update' })]],
        ['mini', [outdated]],
        ['box', [thing({ key: 'mcp:a', name: 'A' })]],
        ['studio', [outdated]],
      ]),
    )
    // The copy on Studio PC is out of date too, but that computer is away.
    expect(countUpdates(groups, ALL)).toBe(3)
  })
})

describe('collectNeedsYou', () => {
  const linear = thing({ key: 'mcp:linear', name: 'Linear', meta: 'Linear', state: 'sign-in' })
  const github = thing({ key: 'mcp:github', name: 'GitHub', meta: 'GitHub' })
  const things = new Map<string | null, ComputerThing[]>([
    [null, [linear, thing({ key: 'skills:pdf', kind: 'skills', name: 'PDF', state: 'update' })]],
    ['mini', [{ ...github, state: 'failed' }]],
    ['box', []],
    ['studio', [{ ...linear, state: 'failed' }]],
  ])
  const failure = (hostId: string | null, key: string) => ({
    hostId,
    key,
    kind: 'mcp' as const,
    name: 'GitHub',
    meta: 'GitHub',
    reason: 'cannot reach the server',
  })

  it('lists what is not working, each with its computer, in the order of the computers', () => {
    const items = collectNeedsYou(ALL, things, [failure('box', 'mcp:github')])
    expect(items.map((i) => [i.hostId, i.name, i.why, i.notInstalled])).toEqual([
      [null, 'Linear', 'sign-in', false],
      ['mini', 'GitHub', 'failed', false],
      ['box', 'GitHub', 'failed', true],
    ])
    expect(items[2]!.reason).toBe('cannot reach the server')
  })

  it('asks about a held update or a change of tools, not about a routine update', () => {
    const items = collectNeedsYou(
      [MACBOOK, MINI],
      new Map<string | null, ComputerThing[]>([
        [
          null,
          [
            thing({ key: 'mcp:a', name: 'A', state: 'review' }),
            thing({ key: 'skills:b', kind: 'skills', name: 'B', state: 'update' }),
          ],
        ],
        ['mini', []],
      ]),
      [],
    )
    expect(items.map((i) => [i.name, i.why])).toEqual([['A', 'review']])
  })

  it('leaves out a computer that is away, and a failure for what got installed since', () => {
    const items = collectNeedsYou(ALL, things, [
      failure('studio', 'mcp:github'),
      failure('mini', 'mcp:github'),
    ])
    expect(items.some((i) => i.hostId === 'studio')).toBe(false)
    expect(items.filter((i) => i.hostId === 'mini')).toHaveLength(1)
  })
})

describe('Set up like', () => {
  const linear = thing({
    key: 'mcp:registry:linear',
    kind: 'mcp',
    name: 'Linear',
    ownToken: true,
  })
  const context7 = thing({ key: 'mcp:registry:context7', name: 'Context7' })
  const github = thing({ key: 'mcp:registry:github', name: 'GitHub' })
  const manual = thing({ key: 'mcp:manual:x', name: 'Mine', portable: false })
  const byComputer = new Map<string | null, ComputerThing[]>([
    [null, [linear, context7, github, manual]],
    ['mini', [github]],
    ['box', [github, context7]],
    ['studio', []],
  ])

  it('lists what the other computer has that this one lacks and can take', () => {
    const missing = missingOn(byComputer.get(null)!, byComputer.get('mini')!, MINI)
    expect(missing.map((t) => t.name)).toEqual(['Linear', 'Context7'])
  })

  it('offers nothing to a computer that is offline or belongs to someone else', () => {
    expect(missingOn(byComputer.get(null)!, [], STUDIO)).toEqual([])
    expect(missingOn(byComputer.get(null)!, [], { ...MINI, owned: false })).toEqual([])
  })

  it('skips what the computer cannot run', () => {
    const island = thing({
      key: 'native:sh.kettu.dynamic-island',
      kind: 'native',
      name: 'Dynamic Island',
      desktopOnly: true,
      remoteInstallable: false,
    })
    expect(missingOn([island], [], BOX)).toEqual([])
    expect(missingOn([island], [], MINI)).toEqual([])
    expect(missingOn([island], [], MACBOOK)).toHaveLength(1)
  })

  it('picks the online computer missing the most from the richest one', () => {
    const gap = pickSetUpGap(ALL, byComputer)
    expect(gap?.to).toBe('mini')
    expect(gap?.from).toBeNull()
    expect(gap?.missing.map((t) => t.name)).toEqual(['Linear', 'Context7'])
  })

  it('finds no gap when every online computer has what the others have', () => {
    const same = new Map<string | null, ComputerThing[]>([
      [null, [github]],
      ['mini', [github]],
    ])
    expect(pickSetUpGap([MACBOOK, MINI], same)).toBeNull()
  })

  it('leaves a thing that needs its own token for the person to pick', () => {
    const missing = missingOn(byComputer.get(null)!, byComputer.get('mini')!, MINI)
    expect(defaultSetUpPicks(missing)).toEqual(['mcp:registry:context7'])
  })
})

describe('Set up like ask queue', () => {
  it('enqueues and finishes interactive MCP asks in FIFO order and tracks nested batches safely', () => {
    let queue = createThingAskQueue<{ kind: 'mcp'; id: string }>()
    expect(endThingAskBatch(queue)).toBe(queue)

    queue = beginThingAskBatch(beginThingAskBatch(queue))
    const first = enqueueThingAsk(queue, { kind: 'mcp', id: 'linear' })
    queue = first.state
    const second = enqueueThingAsk(queue, { kind: 'mcp', id: 'github' })
    queue = second.state
    expect(queue.pendingBatches).toBe(2)
    expect(queue.entries.map((entry) => entry.value.id)).toEqual(['linear', 'github'])

    queue = endThingAskBatch(queue)
    expect(queue.pendingBatches).toBe(1)
    queue = endThingAskBatch(queue)
    expect(queue.pendingBatches).toBe(0)

    queue = finishThingAsk(queue, first.entry.id)
    expect(queue.entries.map((entry) => entry.value.id)).toEqual(['github'])

    const cleared = finishThingAsk(queue, second.entry.id)
    expect(cleared.entries).toEqual([])
    expect(finishThingAsk(cleared, second.entry.id)).toBe(cleared)
  })
})

describe('Marketplace chosen computer (default, explicit pick, and sidebar reset)', () => {
  it('defaults to the sidebar single computer, or this computer when sidebar shows all computers', () => {
    expect(
      resolveMarketplaceComputer({
        pick: INITIAL_MARKETPLACE_COMPUTER_PICK,
        sidebarHostFilter: 'mini',
        sidebarVisibleHostIds: ['mini'],
        knownHostIds: ['mini', 'box'],
      }),
    ).toBe('mini')

    expect(
      resolveMarketplaceComputer({
        pick: INITIAL_MARKETPLACE_COMPUTER_PICK,
        sidebarHostFilter: null,
        sidebarVisibleHostIds: [null, 'mini', 'box'],
        knownHostIds: ['mini', 'box'],
      }),
    ).toBeNull()
  })

  it('keeps an explicit Marketplace pick (including when offline) until the sidebar scope changes', () => {
    const picked = pickMarketplaceComputer('studio', null)
    expect(
      resolveMarketplaceComputer({
        pick: picked,
        sidebarHostFilter: null,
        sidebarVisibleHostIds: [null, 'mini', 'studio'],
        knownHostIds: ['mini', 'studio'],
      }),
    ).toBe('studio')

    // Changing the sidebar scope resets the explicit pick back to the new sidebar computer.
    const reconciled = reconcileMarketplaceComputerPick(picked, 'mini')
    expect(reconciled.pickedHostId).toBeUndefined()
    expect(
      resolveMarketplaceComputer({
        pick: reconciled,
        sidebarHostFilter: 'mini',
        sidebarVisibleHostIds: ['mini'],
        knownHostIds: ['mini', 'studio'],
      }),
    ).toBe('mini')
  })

  it('ignores stale explicit picks when sidebar scope differs without reconciliation yet', () => {
    const picked = pickMarketplaceComputer('box', null)
    expect(
      resolveMarketplaceComputer({
        pick: picked,
        sidebarHostFilter: 'mini',
        sidebarVisibleHostIds: ['mini'],
        knownHostIds: ['mini', 'box'],
      }),
    ).toBe('mini')
  })

  it('falls back to this computer when a picked host is removed, and honors a known pinnedHostId', () => {
    const picked = pickMarketplaceComputer('removed-host', null)
    expect(
      resolveMarketplaceComputer({
        pick: picked,
        sidebarHostFilter: null,
        sidebarVisibleHostIds: [null, 'mini'],
        knownHostIds: ['mini'],
      }),
    ).toBeNull()

    expect(
      resolveMarketplaceComputer({
        pick: pickMarketplaceComputer('mini', null),
        sidebarHostFilter: null,
        sidebarVisibleHostIds: [null, 'mini', 'box'],
        pinnedHostId: 'box',
        knownHostIds: ['mini', 'box'],
      }),
    ).toBe('box')
  })
})

describe('orderRailComputers and filterRailComputers', () => {
  it('orders this computer first, then online by attention desc then name, then offline by last seen desc', () => {
    const build1: ComputerFacts = { ...BOX, id: 'b1', name: 'build-01' }
    const build2: ComputerFacts = { ...BOX, id: 'b2', name: 'build-02' }
    const offOld: ComputerFacts = { ...STUDIO, id: 'off-old', name: 'build-03', lastOnlineAt: 100 }
    const offNew: ComputerFacts = { ...STUDIO, id: 'off-new', name: 'build-11', lastOnlineAt: 900 }
    const needs = new Map<string | null, number>([
      ['b2', 2],
      ['mini', 1],
    ])

    const ordered = orderRailComputers([offOld, build1, offNew, MINI, build2, MACBOOK], needs)
    expect(ordered.map((c) => c.id)).toEqual([null, 'b2', 'mini', 'b1', 'off-new', 'off-old'])
  })

  it('filters computers by case-insensitive name substring', () => {
    const build1: ComputerFacts = { ...BOX, id: 'b1', name: 'build-01' }
    const build2: ComputerFacts = { ...BOX, id: 'b2', name: 'Build-02' }
    const list = [MACBOOK, MINI, build1, build2]
    expect(filterRailComputers(list, 'BUILD').map((c) => c.id)).toEqual(['b1', 'b2'])
    expect(filterRailComputers(list, '  ').map((c) => c.id)).toEqual([null, 'mini', 'b1', 'b2'])
  })
})

describe('computeOnOtherComputers', () => {
  const linear = thing({ key: 'mcp:linear', name: 'Linear' })
  const notion = thing({ key: 'mcp:notion', name: 'Notion', ask: 'sign-in' })
  const testing = thing({ key: 'skills:testing', kind: 'skills', name: 'Webapp testing' })
  const island = thing({
    key: 'native:island',
    kind: 'native',
    name: 'Dynamic Island',
    desktopOnly: true,
    platforms: ['darwin'],
    remoteInstallable: false,
  })
  const manual = thing({
    key: 'mcp:manual:local',
    name: 'local-api',
    portable: false,
  })
  const studioOnly = thing({ key: 'mcp:studio', name: 'Studio Only' })

  const things = new Map<string | null, ComputerThing[]>([
    [null, [linear, notion, testing, island, manual]],
    ['mini', [linear]],
    ['box', [linear, testing]],
    ['studio', [studioOnly]],
  ])

  it('excludes already installed items, offline computers, and sorts by count desc then installable then name', () => {
    const missing = computeOnOtherComputers(ALL, things, 'mini')
    expect(missing.map((item) => [item.thing.name, item.count, item.installable])).toEqual([
      ['Webapp testing', 2, true],
      ['Notion', 1, true],
      ['Dynamic Island', 1, false],
      ['local-api', 1, false],
    ])
  })

  it('skips items that cannot run on the chosen computer and respects kind filtering', () => {
    const missingOnLinux = computeOnOtherComputers(ALL, things, 'box')
    expect(missingOnLinux.some((item) => item.thing.name === 'Dynamic Island')).toBe(false)

    const onlyMcp = computeOnOtherComputers(ALL, things, 'mini', 'mcp')
    expect(onlyMcp.map((item) => item.thing.name)).toEqual(['Notion', 'local-api'])
  })

  it('marks self-only items as installable when targeting this computer', () => {
    const miniIsland = new Map<string | null, ComputerThing[]>([
      [null, []],
      ['mini', [island]],
    ])
    const items = computeOnOtherComputers([MACBOOK, MINI], miniIsland, null)
    expect(items).toHaveLength(1)
    expect(items[0]!.installable).toBe(true)
  })
})

describe('Compare helpers and pickBestSourceForTarget', () => {
  const a = thing({ key: 'mcp:a', name: 'A' })
  const b = thing({ key: 'mcp:b', name: 'B' })
  const c = thing({ key: 'mcp:c', name: 'C' })
  const things = new Map<string | null, ComputerThing[]>([
    [null, [a, b, c]],
    ['mini', [a, b]],
    ['box', [a]],
    ['studio', []],
  ])

  it('picks the best online source with the most installable missing items for a target', () => {
    expect(pickBestSourceForTarget(ALL, things, 'box')).toBeNull()
    expect(pickBestSourceForTarget(ALL, things, null)).toBe('mini')
  })

  it('picks default compare ids: this computer, chosen computer, and the most-different online computer', () => {
    expect(pickDefaultCompareIds(ALL, things, 'mini')).toEqual([null, 'mini', 'box'])
  })

  it('hides identical clean rows when Only differences is on, while keeping updates and attention visible', () => {
    const same = thing({ key: 'mcp:same', name: 'Same' })
    const outdated = thing({ key: 'mcp:outdated', name: 'Outdated', state: 'update' })
    const cleanOutdated = thing({ key: 'mcp:outdated', name: 'Outdated', state: 'ok' })
    const matrix = buildMatrix(
      [MACBOOK, MINI],
      new Map<string | null, ComputerThing[]>([
        [null, [same, outdated]],
        ['mini', [same, cleanOutdated]],
      ]),
    )
    const rows = matrix[0]!.rows
    expect(
      isIdenticalCompareRow(
        rows.find((r) => r.name === 'Same')!,
        [null, 'mini'],
      ),
    ).toBe(true)
    expect(
      isIdenticalCompareRow(
        rows.find((r) => r.name === 'Outdated')!,
        [null, 'mini'],
      ),
    ).toBe(false)

    const filtered = filterCompareGroups(matrix, [null, 'mini'], true)
    expect(filtered.hiddenCount).toBe(1)
    expect(filtered.shownCount).toBe(1)
    expect(filtered.groups[0]!.rows.map((r) => r.name)).toEqual(['Outdated'])
  })
})

describe('Search presence counts and other-computer-only matches', () => {
  const notion = thing({ key: 'mcp:notion', name: 'Notion' })
  const localNotion = thing({
    key: 'mcp:manual:notion-local',
    name: 'notion-local',
    portable: false,
  })
  const things = new Map<string | null, ComputerThing[]>([
    [null, [notion]],
    ['mini', [notion]],
    ['box', [notion, localNotion]],
  ])

  it('counts total and other computers holding each item', () => {
    const counts = buildItemPresenceCounts([MACBOOK, MINI, BOX], things, 'mini')
    expect(counts.get('mcp:notion')).toEqual({ total: 3, otherCount: 2 })
    expect(counts.get('mcp:manual:notion-local')).toEqual({ total: 1, otherCount: 1 })

    const countsOnBox = buildItemPresenceCounts([MACBOOK, MINI, BOX], things, 'box')
    expect(countsOnBox.get('mcp:manual:notion-local')).toEqual({ total: 1, otherCount: 0 })
  })

  it('finds non-Marketplace items on other computers not present on the chosen computer', () => {
    const matches = findOtherComputerOnlyMatches({
      query: 'notion',
      chosenId: 'mini',
      computers: [MACBOOK, MINI, BOX],
      thingsByComputer: things,
      marketplaceKeys: new Set(['mcp:notion']),
    })
    expect(matches).toEqual([
      {
        hostId: 'box',
        hostName: 'build-box',
        hostOnline: true,
        thingKey: 'mcp:manual:notion-local',
        thingName: 'notion-local',
        kind: 'mcp',
      },
    ])

    // When switched to build-box, notion-local is on the chosen computer so no other-only note appears.
    const matchesOnBox = findOtherComputerOnlyMatches({
      query: 'notion',
      chosenId: 'box',
      computers: [MACBOOK, MINI, BOX],
      thingsByComputer: things,
      marketplaceKeys: new Set(['mcp:notion']),
    })
    expect(matchesOnBox).toEqual([])
  })
})
