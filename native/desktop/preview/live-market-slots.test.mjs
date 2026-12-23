// Run alone with `node native/desktop/preview/live-market-slots.test.mjs`.
// Synthetic in-memory verification for MarketSlots (`slots.list`, `slots.show`,
// upstream `entryShown`/`showEntryPatch` parity, placement/position, caching,
// event coalescing, local LiveSettings persistence, and remote host support).
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const PLUGIN_A = 'p111111111111'
const PLUGIN_B = 'p222222222222'
const PLUGIN_DISABLED = 'p333333333333'
const PLUGIN_NO_SCRIPT = 'p444444444444'
const PLUGIN_RECALLED = 'p555555555555'
const PLUGIN_HELD_SCRIPT = 'p666666666666'

function createFakeSettings(DEFAULT_SETTINGS, validateSettingsPatch, mergeSettings, initial) {
  let current = structuredClone(initial ?? DEFAULT_SETTINGS)
  const listeners = new Set()
  const patches = []
  return {
    patches,
    snapshot: () => current,
    async applyAgentPatch(raw) {
      const validated = validateSettingsPatch(raw)
      patches.push(raw)
      current = mergeSettings(current, validated)
      for (const listener of [...listeners]) listener()
    },
    onExternalChange(listener) {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    emitExternalChange(next) {
      current = next
      for (const listener of [...listeners]) listener()
    },
  }
}

export async function verifyLiveMarketSlots({
  MarketSlots,
  entryShown,
  showEntryPatch,
  DEFAULT_SETTINGS,
  validateSettingsPatch,
  mergeSettings,
}) {
  let nowMs = 1_700_000_000_000
  let listCalls = 0
  const emitted = []

  const keyAHome = `${PLUGIN_A}/home`
  const keyATopbar = `${PLUGIN_A}/quick-open`
  const keyAStatus = `${PLUGIN_A}/status-line`
  const keyAMsg = `${PLUGIN_A}/send-to-tracker`
  const keyATray = `${PLUGIN_A}/mini-tile`
  const keyAIsland = `${PLUGIN_A}/island-line`
  const keyBHome = `${PLUGIN_B}/board`
  const keyBTopbar = `${PLUGIN_B}/pin-top`
  const keyBTray = `${PLUGIN_B}/beta-tile`

  let plugins = [
    {
      id: PLUGIN_B,
      enabled: true,
      installedAt: 200,
      contents: {
        name: 'beta-kit',
        title: 'Beta Kit',
        titles: { en: 'Beta Kit', 'zh-CN': 'Beta 工具箱' },
        script: 'main.js',
        views: [{ id: 'board-view', title: { en: 'Board' }, icon: 'calendar' }],
        slots: [
          {
            slot: 'sidebar.page',
            id: 'board',
            title: { en: 'Beta Board', 'zh-CN': 'Beta 看板' },
            view: 'board-view',
          },
          {
            slot: 'topbar.action',
            id: 'pin-top',
            title: { en: 'Beta Top' },
            icon: 'not-a-valid-icon',
          },
          {
            slot: 'tray.widget',
            id: 'beta-tile',
            title: { en: 'Beta Tile', 'zh-CN': 'Beta 磁贴' },
            view: 'board-view',
          },
        ],
      },
    },
    {
      id: PLUGIN_A,
      enabled: true,
      installedAt: 100,
      // A held update waiting for review must keep the currently approved v1.0 slots active.
      held: {
        version: '2.0.0',
        revision: '2.0.0',
        script: false,
        permissions: ['network'],
        declared: ['network'],
        foundAt: 150,
      },
      contents: {
        name: 'alpha-tracker',
        title: 'Alpha Tracker',
        titles: { en: 'Alpha Tracker', 'zh-CN': 'Alpha 追踪器' },
        script: 'main.js',
        views: [
          { id: 'home-view', title: { en: 'Home' }, icon: 'check' },
          { id: 'home-page-only', title: { en: 'Home Only' }, page: true, icon: 'alert' },
        ],
        slots: [
          {
            slot: 'sidebar.page',
            id: 'home',
            title: { en: 'Issues', 'zh-CN': '工单' },
            description: { en: 'Open issues Bearer sk-secret-123' },
            view: 'home-view',
          },
          // Unusable entries: sidebar.page targeting missing/page-only views and menu.item without `when.in`.
          {
            slot: 'sidebar.page',
            id: 'broken-missing-view',
            title: { en: 'Missing View' },
            view: 'does-not-exist',
          },
          {
            slot: 'sidebar.page',
            id: 'broken-page-view',
            title: { en: 'Page Only View' },
            view: 'home-page-only',
          },
          {
            slot: 'menu.item',
            id: 'broken-menu',
            title: { en: 'Broken Menu' },
            when: { bogus: ['x'] },
          },
          {
            slot: 'topbar.action',
            id: 'quick-open',
            title: { en: 'Quick Issues' },
            view: 'home-view',
          },
          {
            slot: 'statusbar.item',
            id: 'status-line',
            title: { en: 'Status Line' },
            view: 'home-view',
            icon: 'clock',
          },
          {
            slot: 'message.action',
            id: 'send-to-tracker',
            title: { en: 'File Issue' },
            icon: 'alert',
            view: 'home-view',
            when: {
              from: ['agent', 'agent'],
              on: ['message', 'selection'],
              bogusCondition: ['ignored'],
            },
          },
          {
            slot: 'tray.widget',
            id: 'mini-tile',
            title: { en: 'Mini Tile', 'zh-CN': '迷你磁贴' },
            icon: { viewBox: '0 0 24 24', shapes: [{ tag: 'path', d: 'M0 0' }] },
            view: 'home-view',
          },
          {
            slot: 'island.item',
            id: 'island-line',
            title: { en: 'Island Line', 'zh-CN': '灵动岛摘要' },
            description: { en: 'Live status' },
            icon: 'bell',
            view: 'home-page-only',
          },
        ],
      },
    },
    {
      id: PLUGIN_DISABLED,
      enabled: false,
      installedAt: 50,
      contents: {
        name: 'disabled-plugin',
        title: 'Disabled',
        script: 'main.js',
        views: [{ id: 'v', title: { en: 'V' } }],
        slots: [
          { slot: 'sidebar.page', id: 'off', title: { en: 'Off' }, view: 'v' },
          { slot: 'tray.widget', id: 'off-tile', title: { en: 'Off Tile' } },
          { slot: 'island.item', id: 'off-island', title: { en: 'Off Island' } },
        ],
      },
    },
    {
      id: PLUGIN_NO_SCRIPT,
      enabled: true,
      installedAt: 60,
      contents: {
        name: 'no-script',
        title: 'No Script',
        views: [],
        slots: [{ slot: 'composer.action', id: 'noop', title: { en: 'Noop' } }],
      },
    },
    {
      id: PLUGIN_RECALLED,
      // Defensive: even if a host payload left `enabled: true`, `recall.stopped` must hide it.
      enabled: true,
      installedAt: 70,
      recall: {
        id: 'recall-1',
        reason: { en: 'Blocked after update' },
        severity: 'high',
        stopped: true,
      },
      contents: {
        name: 'recalled-plugin',
        title: 'Recalled',
        script: 'main.js',
        views: [],
        slots: [
          { slot: 'tray.widget', id: 'blocked-tile', title: { en: 'Blocked Tile' } },
          { slot: 'island.item', id: 'blocked-island', title: { en: 'Blocked Island' } },
        ],
      },
    },
    {
      id: PLUGIN_HELD_SCRIPT,
      enabled: true,
      installedAt: 80,
      held: {
        version: '2.0.0',
        revision: '2.0.0',
        script: true,
        permissions: ['network'],
        declared: ['network'],
        foundAt: 160,
      },
      contents: {
        name: 'held-script-plugin',
        title: 'Held Script',
        script: null,
        views: [],
        slots: [{ slot: 'tray.widget', id: 'pending-tile', title: { en: 'Pending Tile' } }],
      },
    },
  ]

  const initialSettings = structuredClone(DEFAULT_SETTINGS)
  initialSettings.general.language = 'zh-CN'
  // Place Beta Board explicitly at index 1 in sidebarOrder, and hide Alpha Home.
  initialSettings.appearance.sidebarOrder = ['sessions', keyBHome, 'marketplace']
  initialSettings.appearance.sidebarHidden = [keyAHome]
  // Place Beta Topbar in toolbarLeft at index 1 (hidden), leave Alpha Topbar unlisted.
  initialSettings.appearance.toolbarLeft = [...DEFAULT_SETTINGS.appearance.toolbarLeft, keyBTopbar]
  initialSettings.appearance.toolbarHidden = [
    ...DEFAULT_SETTINGS.appearance.toolbarHidden,
    keyBTopbar,
  ]

  const settings = createFakeSettings(
    DEFAULT_SETTINGS,
    validateSettingsPatch,
    mergeSettings,
    initialSettings,
  )

  const ctx = {
    profile: '/tmp/test-slots',
    locale: () => 'en',
    cloud: () => false,
    emit: (id, data) => emitted.push({ id, data }),
    port: {
      async request(method) {
        if (method === 'plugins.list') {
          listCalls += 1
          return { plugins: structuredClone(plugins) }
        }
        throw new Error(`Unexpected RPC: ${method}`)
      },
    },
  }

  const slots = new MarketSlots(ctx, settings, () => nowMs)

  // 1. Strict request validation.
  await assert.rejects(() => slots.handle(0, 1, { action: 'controls.get' }), {
    code: 'invalid_request',
  })
  await assert.rejects(() => slots.handle(0, 2, { action: 'slots.list', extra: 1 }), {
    code: 'unexpected_field',
  })
  await assert.rejects(
    () => slots.handle(0, 3, { action: 'slots.show', key: 'not-a-slot-key', shown: true }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () => slots.handle(0, 4, { action: 'slots.show', key: keyAHome, shown: 'yes' }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () => slots.handle(0, 5, { action: 'slots.show', key: `${PLUGIN_DISABLED}/off`, shown: true }),
    { code: 'not_found' },
  )
  await assert.rejects(
    () =>
      slots.handle(0, 6, {
        action: 'slots.show',
        key: `${PLUGIN_RECALLED}/blocked-tile`,
        shown: true,
      }),
    { code: 'not_found' },
  )
  await assert.rejects(() => slots.handle(0, 7, { action: 'slots.placed', slot: 'board.status' }), {
    code: 'invalid_request',
  })
  await assert.rejects(
    () => slots.handle(0, 8, { action: 'slots.placed', slot: 'tray.widget', extra: true }),
    { code: 'unexpected_field' },
  )

  // 2. Concurrent slots.list deduplicates plugins.list RPC and returns all enabled scripted entries.
  const [res1, res2] = await Promise.all([
    slots.handle(0, 10, { action: 'slots.list' }),
    slots.handle(0, 11, { action: 'slots.list' }),
  ])
  assert.equal(listCalls, 1, 'concurrent slots.list must coalesce plugins.list')
  assert.deepEqual(res1, res2)

  // Cached subsequent call performs zero extra RPCs (no per-frame requests).
  await slots.handle(0, 12, { action: 'slots.list' })
  assert.equal(listCalls, 1)

  const entries = res1.entries
  // Disabled, scriptless, recalled-stopped, and held-script plugins are excluded.
  assert.equal(
    entries.some(
      (e) =>
        e.pluginId === PLUGIN_DISABLED ||
        e.pluginId === PLUGIN_NO_SCRIPT ||
        e.pluginId === PLUGIN_RECALLED ||
        e.pluginId === PLUGIN_HELD_SCRIPT,
    ),
    false,
  )
  // Unusable entries (missing/page-only view on view slot, menu.item without when.in) are excluded.
  assert.equal(
    entries.some((e) => ['broken-missing-view', 'broken-page-view', 'broken-menu'].includes(e.id)),
    false,
  )
  assert.equal(entries.length, 9)

  // Sidebar ordering: explicitly ordered Beta Board (pos 1) comes before unlisted Alpha Home (pos 3).
  const sidebarEntries = entries.filter((e) => e.slot === 'sidebar.page')
  assert.deepEqual(
    sidebarEntries.map((e) => [e.key, e.shown, e.offered, e.position, e.placement]),
    [
      [keyBHome, true, false, 1, undefined],
      [keyAHome, false, false, 3, undefined],
    ],
  )
  // Localization + icon inheritance from view + Bearer redaction in description.
  assert.equal(sidebarEntries[0].pluginName, 'Beta 工具箱')
  assert.equal(sidebarEntries[0].title, 'Beta 看板')
  assert.equal(sidebarEntries[0].icon, 'calendar')
  assert.equal(sidebarEntries[1].title, '工单')
  assert.equal(sidebarEntries[1].icon, 'check')
  assert.equal(sidebarEntries[1].description?.includes('sk-secret-123'), false)

  // Topbar ordering + placement/position (placed hidden Beta Topbar keeps left placement & index;
  // unlisted offered Alpha Topbar omits placement/position; invalid icon normalizes to null).
  const topbarEntries = entries.filter((e) => e.slot === 'topbar.action')
  assert.equal(topbarEntries[0].icon, null)
  const expectedLeftPos = DEFAULT_SETTINGS.appearance.toolbarLeft.length
  assert.deepEqual(
    topbarEntries.map((e) => [e.key, e.shown, e.offered, e.placement, e.position]),
    [
      [keyBTopbar, false, true, 'left', expectedLeftPos],
      [keyATopbar, false, true, undefined, undefined],
    ],
  )

  // Statusbar item targeting the same view as sidebar.page is offered (not shown by default).
  const statusEntry = entries.find((e) => e.key === keyAStatus)
  assert.equal(statusEntry?.offered, true)
  assert.equal(statusEntry?.shown, false)
  assert.equal(statusEntry?.placement, undefined)
  assert.equal(statusEntry?.position, undefined)

  // Message action `when` strips unknown condition keys, deduplicates values, and drops non-view `view`.
  const msgEntry = entries.find((e) => e.key === keyAMsg)
  assert.equal(msgEntry?.offered, false)
  assert.equal(msgEntry?.shown, true)
  assert.equal(msgEntry?.view, null)
  assert.deepEqual(msgEntry?.when, { from: ['agent'], on: ['message', 'selection'] })

  // Tray & Island entries: real available options match upstream `plugins.placed`, both offered and default hidden.
  const trayEntries = entries.filter((e) => e.slot === 'tray.widget')
  assert.deepEqual(
    trayEntries.map((e) => [e.key, e.title, e.shown, e.offered, e.icon, e.view]),
    [
      // Custom SvgIcon on decl falls back to valid PluginViewIcon on referenced non-page view.
      [keyATray, '迷你磁贴', false, true, 'check', 'home-view'],
      [keyBTray, 'Beta 磁贴', false, true, 'calendar', 'board-view'],
    ],
  )
  const islandEntries = entries.filter((e) => e.slot === 'island.item')
  assert.deepEqual(
    islandEntries.map((e) => [e.key, e.title, e.shown, e.offered, e.icon, e.view]),
    [
      // Page-only view on island.item normalizes to view: null while keeping the item entry usable.
      [keyAIsland, '灵动岛摘要', false, true, 'bell', null],
    ],
  )
  // `slots.placed` returns the exact same entries as `slots.list` for tray.widget & island.item with zero extra RPCs.
  const placedTray = await slots.handle(0, 13, { action: 'slots.placed', slot: 'tray.widget' })
  const placedIsland = await slots.handle(0, 14, { action: 'slots.placed', slot: 'island.item' })
  assert.deepEqual(placedTray.entries, trayEntries)
  assert.deepEqual(placedIsland.entries, islandEntries)
  assert.equal(listCalls, 1)

  // 3. slots.show persists real appearance patches via applyAgentPatch and emits one slotsChanged.
  emitted.length = 0
  nowMs += 1_000
  // Turn ON unlisted topbar.action -> appended to toolbarRight with placement: 'right' and real position.
  const shownTop = await slots.handle(0, 20, {
    action: 'slots.show',
    key: keyATopbar,
    shown: true,
  })
  const alphaTopAfter = shownTop.entries.find((e) => e.key === keyATopbar)
  assert.equal(alphaTopAfter?.shown, true)
  assert.equal(alphaTopAfter?.placement, 'right')
  assert.equal(alphaTopAfter?.position, DEFAULT_SETTINGS.appearance.toolbarRight.length)
  assert.equal(
    emitted.filter((e) => e.data?.event === 'slotsChanged').length,
    1,
    'slots.show must emit exactly one slotsChanged',
  )

  // Turn OFF message.action (default shown) -> stored in appearance.pluginSlots as false;
  // turning it back ON removes the redundant key from pluginSlots (upstream choices.ts parity).
  nowMs += 1_000
  const hidMsg = await slots.handle(0, 21, { action: 'slots.show', key: keyAMsg, shown: false })
  assert.equal(hidMsg.entries.find((e) => e.key === keyAMsg)?.shown, false)
  assert.equal(settings.snapshot().appearance.pluginSlots[keyAMsg], false)

  nowMs += 1_000
  const unhidMsg = await slots.handle(0, 22, { action: 'slots.show', key: keyAMsg, shown: true })
  assert.equal(unhidMsg.entries.find((e) => e.key === keyAMsg)?.shown, true)
  assert.equal(Object.hasOwn(settings.snapshot().appearance.pluginSlots, keyAMsg), false)

  // Turn ON tray.widget -> added to appearance.trayWidgets with defaultSize '2x1', sorted ahead of unplaced.
  nowMs += 1_000
  const shownTray = await slots.handle(0, 23, { action: 'slots.show', key: keyBTray, shown: true })
  assert.deepEqual(
    shownTray.entries.filter((e) => e.slot === 'tray.widget').map((e) => [e.key, e.shown]),
    [
      [keyBTray, true],
      [keyATray, false],
    ],
  )
  assert.ok(
    settings
      .snapshot()
      .appearance.trayWidgets.some((item) => item.kind === keyBTray && item.size === '2x1'),
  )
  // Turn ON Alpha tray widget too, then simulate resizing it to '4x1' and verify idempotent slots.show preserves '4x1'.
  nowMs += 1_000
  await slots.handle(0, 231, { action: 'slots.show', key: keyATray, shown: true })
  const resizedSnap = structuredClone(settings.snapshot())
  resizedSnap.appearance.trayWidgets = resizedSnap.appearance.trayWidgets.map((item) =>
    item.kind === keyATray ? { kind: item.kind, size: '4x1' } : item,
  )
  settings.emitExternalChange(resizedSnap)
  nowMs += 1_000
  await slots.handle(0, 232, { action: 'slots.show', key: keyATray, shown: true })
  assert.equal(
    settings.snapshot().appearance.trayWidgets.find((item) => item.kind === keyATray)?.size,
    '4x1',
    'idempotent slots.show must preserve user-chosen tray widget size',
  )

  // Turn ON island.item -> stored in appearance.pluginSlots[key] = true; turning OFF deletes the key.
  nowMs += 1_000
  const shownIsland = await slots.handle(0, 233, {
    action: 'slots.show',
    key: keyAIsland,
    shown: true,
  })
  assert.equal(shownIsland.entries.find((e) => e.key === keyAIsland)?.shown, true)
  assert.equal(settings.snapshot().appearance.pluginSlots[keyAIsland], true)

  // Un-hide sidebar.page -> removed from sidebarHidden.
  nowMs += 1_000
  const shownSide = await slots.handle(0, 24, { action: 'slots.show', key: keyAHome, shown: true })
  assert.equal(shownSide.entries.find((e) => e.key === keyAHome)?.shown, true)
  assert.equal(settings.snapshot().appearance.sidebarHidden.includes(keyAHome), false)

  // 3b. Disabling a plugin hides all its entries without wiping persisted choices; re-enabling restores them intact.
  const pluginA = plugins.find((p) => p.id === PLUGIN_A)
  pluginA.enabled = false
  emitted.length = 0
  nowMs += 1_000
  slots.receive({ type: 'plugins.changed' })
  assert.equal(emitted.length, 1)
  const whileDisabled = await slots.handle(0, 241, { action: 'slots.list' })
  assert.equal(
    whileDisabled.entries.some((e) => e.pluginId === PLUGIN_A),
    false,
    'disabled plugin entries must disappear from slots.list',
  )
  const disabledPlacedTray = await slots.handle(0, 242, {
    action: 'slots.placed',
    slot: 'tray.widget',
  })
  assert.deepEqual(
    disabledPlacedTray.entries.map((e) => e.key),
    [keyBTray],
  )
  const disabledPlacedIsland = await slots.handle(0, 243, {
    action: 'slots.placed',
    slot: 'island.item',
  })
  assert.deepEqual(disabledPlacedIsland.entries, [])
  await assert.rejects(
    () => slots.handle(0, 244, { action: 'slots.show', key: keyAIsland, shown: false }),
    { code: 'not_found' },
  )

  // Re-enable Plugin A: tray.widget (with '4x1' size), island.item, topbar.action, sidebar.page all restore!
  pluginA.enabled = true
  nowMs += 1_000
  slots.receive({ type: 'plugins.changed' })
  const restoredList = await slots.handle(0, 245, { action: 'slots.list' })
  assert.equal(restoredList.entries.find((e) => e.key === keyATray)?.shown, true)
  assert.equal(
    settings.snapshot().appearance.trayWidgets.find((item) => item.kind === keyATray)?.size,
    '4x1',
  )
  assert.equal(restoredList.entries.find((e) => e.key === keyAIsland)?.shown, true)
  assert.equal(restoredList.entries.find((e) => e.key === keyATopbar)?.shown, true)
  assert.equal(restoredList.entries.find((e) => e.key === keyATopbar)?.placement, 'right')
  assert.equal(restoredList.entries.find((e) => e.key === keyAHome)?.shown, true)

  // Now turn OFF island.item and verify default-matching key is cleaned out of appearance.pluginSlots.
  nowMs += 1_000
  const hidIsland = await slots.handle(0, 246, {
    action: 'slots.show',
    key: keyAIsland,
    shown: false,
  })
  assert.equal(hidIsland.entries.find((e) => e.key === keyAIsland)?.shown, false)
  assert.equal(Object.hasOwn(settings.snapshot().appearance.pluginSlots, keyAIsland), false)

  // Direct pure helper sanity checks.
  assert.equal(entryShown(settings.snapshot().appearance, 'sidebar.page', keyAHome, false), true)
  const hidePatch = showEntryPatch(
    settings.snapshot().appearance,
    'sidebar.page',
    keyAHome,
    false,
    false,
  )
  assert.ok(hidePatch.appearance?.sidebarHidden?.includes(keyAHome))

  // 4. Event coalescing & selective invalidation.
  emitted.length = 0
  nowMs += 1_000
  // Unrelated host events do nothing.
  slots.receive({ type: 'session.removed', sessionId: 's1' })
  assert.equal(emitted.length, 0)

  // Unrelated external settings change (theme only) emits nothing.
  const themeOnly = structuredClone(settings.snapshot())
  themeOnly.appearance.theme = 'dark'
  settings.emitExternalChange(themeOnly)
  assert.equal(emitted.length, 0)

  // Relevant external settings change (sidebarHidden) emits slotsChanged.
  const withHidden = structuredClone(settings.snapshot())
  withHidden.appearance.sidebarHidden = [keyBHome]
  settings.emitExternalChange(withHidden)
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0].data, { event: 'slotsChanged' })

  // Burst of plugins.changed coalesces and invalidates cached plugins.list.
  emitted.length = 0
  nowMs += 1_000
  slots.receive({ type: 'plugins.changed' })
  slots.receive({ type: 'plugins.changed' })
  assert.equal(emitted.length, 1, 'burst plugins.changed must coalesce')
  const callsBeforeReload = listCalls
  await slots.handle(0, 25, { action: 'slots.list' })
  assert.equal(listCalls, callsBeforeReload + 1, 'plugins.changed must invalidate cached list')

  // Host-wide `plugins.items` with `again: true` (locale change, upstream PlacedEntries parity)
  // invalidates cache and emits `slotsChanged`, while regular/session-scoped `plugins.items` does not.
  emitted.length = 0
  nowMs += 1_000
  slots.receive({
    type: 'plugins.items',
    pluginId: PLUGIN_A,
    entryId: 'mini-tile',
    sessionId: null,
    shows: { items: [{ text: 'Updated' }] },
  })
  slots.receive({
    type: 'plugins.items',
    pluginId: PLUGIN_A,
    entryId: 'status-line',
    sessionId: 'sess-1',
    shows: null,
    again: true,
  })
  assert.equal(emitted.length, 0, 'ordinary/session plugins.items must not trigger slotsChanged')
  const callsBeforeLocaleReload = listCalls
  await slots.handle(0, 251, { action: 'slots.list' })
  assert.equal(listCalls, callsBeforeLocaleReload)

  slots.receive({
    type: 'plugins.items',
    pluginId: PLUGIN_A,
    entryId: 'mini-tile',
    sessionId: null,
    shows: null,
    again: true,
  })
  assert.equal(emitted.length, 1, 'host-wide plugins.items again:true must emit slotsChanged')
  assert.deepEqual(emitted[0].data, { event: 'slotsChanged' })
  await slots.handle(0, 252, { action: 'slots.list' })
  assert.equal(
    listCalls,
    callsBeforeLocaleReload + 1,
    'host-wide plugins.items again:true must invalidate cached plugins',
  )

  // Direct `notifyAppearanceChanged()` (e.g. after GPUI saves trayWidgets via settings.patch)
  // emits slotsChanged only when slot-relevant appearance changes.
  emitted.length = 0
  nowMs += 1_000
  slots.notifyAppearanceChanged()
  assert.equal(emitted.length, 0)
  settings.snapshot().appearance.trayWidgets = settings
    .snapshot()
    .appearance.trayWidgets.filter((item) => item.kind !== keyBTray)
  slots.notifyAppearanceChanged()
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0].data, { event: 'slotsChanged' })

  await slots.close()
  await assert.rejects(() => slots.handle(0, 26, { action: 'slots.list' }), {
    code: 'operation_restricted',
  })

  // 5. Remote host scenario:
  // (a) Narrow local appearance adapter with mutate() only works against remote plugins.list.
  let remoteAppearanceState = structuredClone(DEFAULT_SETTINGS)
  const narrowAppearanceStore = {
    snapshot: () => ({
      appearance: remoteAppearanceState.appearance,
      general: { language: remoteAppearanceState.general.language },
    }),
    async mutate(transform) {
      remoteAppearanceState = await transform(remoteAppearanceState)
    },
  }
  const remoteSlots = new MarketSlots(
    {
      ...ctx,
      emit: () => {},
    },
    narrowAppearanceStore,
    () => nowMs,
  )
  const remoteShown = await remoteSlots.handle(0, 30, {
    action: 'slots.show',
    key: keyAStatus,
    shown: true,
  })
  assert.equal(remoteShown.entries.find((e) => e.key === keyAStatus)?.shown, true)
  assert.equal(remoteAppearanceState.appearance.pluginSlots[keyAStatus], true)
  await remoteSlots.close()

  // (b) Without any settings store, slots.list works with defaults and slots.show refuses honestly.
  const readOnlyRemote = new MarketSlots({ ...ctx, emit: () => {} }, undefined, () => nowMs)
  const roList = await readOnlyRemote.handle(0, 31, { action: 'slots.list' })
  assert.equal(roList.entries.length, 9)
  await assert.rejects(
    () => readOnlyRemote.handle(0, 32, { action: 'slots.show', key: keyAHome, shown: false }),
    { code: 'operation_restricted' },
  )
  await readOnlyRemote.close()

  // (c) Older remote host returning method_not_found for plugins.list degrades cleanly,
  // and `slots.placed` falls back to `plugins.placed` when available.
  const oldHostSlots = new MarketSlots(
    {
      ...ctx,
      emit: () => {},
      port: {
        async request(method, params) {
          if (method === 'plugins.placed' && params?.slot === 'island.item') {
            return {
              entries: [
                {
                  pluginId: PLUGIN_A,
                  entryId: 'island-line',
                  plugin: 'Alpha Tracker',
                  title: 'Island Line',
                  icon: 'bell',
                  description: 'Fallback placed entry',
                },
              ],
            }
          }
          const err = new Error('RPC failed')
          err.code = 'method_not_found'
          throw err
        },
      },
    },
    narrowAppearanceStore,
    () => nowMs,
  )
  assert.deepEqual(await oldHostSlots.handle(0, 33, { action: 'slots.list' }), { entries: [] })
  const fallbackIsland = await oldHostSlots.handle(0, 34, {
    action: 'slots.placed',
    slot: 'island.item',
  })
  assert.equal(fallbackIsland.entries.length, 1)
  assert.deepEqual(fallbackIsland.entries[0], {
    pluginId: PLUGIN_A,
    pluginName: 'Alpha Tracker',
    slot: 'island.item',
    id: 'island-line',
    key: keyAIsland,
    title: 'Island Line',
    description: 'Fallback placed entry',
    icon: 'bell',
    view: null,
    when: {},
    shown: false,
    offered: true,
  })
  await oldHostSlots.close()
}

if (import.meta.main) {
  const { createServer } = await import('vite')
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    const [slotsMod, settingsMod, schemaMod] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-slots.ts')),
      server.ssrLoadModule(path.resolve(import.meta.dirname, '../../../src/shared/settings.ts')),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/host-services/settings-schema.ts'),
      ),
    ])
    await verifyLiveMarketSlots({
      MarketSlots: slotsMod.MarketSlots,
      entryShown: slotsMod.entryShown,
      showEntryPatch: slotsMod.showEntryPatch,
      DEFAULT_SETTINGS: settingsMod.DEFAULT_SETTINGS,
      validateSettingsPatch: schemaMod.validateSettingsPatch,
      mergeSettings: schemaMod.mergeSettings,
    })
    console.log('Live market slots checks passed.')
  } finally {
    await server.close()
  }
}
