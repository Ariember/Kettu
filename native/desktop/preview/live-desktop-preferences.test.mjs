// Focused regression tests for DesktopPreferences brought-sites & macOS computer permissions.
// Uses isolated temp profiles and injected permission hooks — never touches user credentials or OS TCC.
// Run with `node native/desktop/preview/live-desktop-preferences.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { link, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'

async function verify({ DesktopPreferences, isDesktopPreferenceAction, LiveSettings }) {
  // 1. Action predicate covers broughtSites, removeBroughtSite, requestComputerPermission and legacy actions.
  for (const action of [
    'desktopPermissions',
    'setDesktopPermission',
    'requestComputerPermission',
    'browserSites',
    'removeBrowserSite',
    'broughtSites',
    'removeBroughtSite',
    'forgetComputerApp',
    'desktopFolders',
    'setScratchRoot',
    'reviewRemoveSessions',
    'confirmRemoveSessions',
  ]) {
    assert.equal(isDesktopPreferenceAction(action), true, action)
  }
  assert.equal(isDesktopPreferenceAction('unknownAction'), false)
  assert.equal(isDesktopPreferenceAction(null), false)

  const profile = await mkdtemp(join(tmpdir(), 'gpui-desktop-prefs-'))
  try {
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    await settings.bind(async () => {})
    const ctx = {
      profile,
      port: { request: async () => assert.fail('Unexpected host RPC') },
    }

    // 2. Brought sites: empty initially, parses state/brought-sign-ins.json, sorts newest-first, removes cleanly.
    const winPrefs = new DesktopPreferences(ctx, settings, undefined, { platform: 'win32' })
    const initialBrought = await winPrefs.handle({ action: 'broughtSites' })
    assert.deepEqual(initialBrought.sites, [])
    assert.equal(typeof initialBrought.revision, 'number')

    const stateDir = join(profile, 'state')
    const broughtFile = join(stateDir, 'brought-sign-ins.json')
    await mkdir(stateDir, { recursive: true })
    await writeFile(
      broughtFile,
      JSON.stringify({
        version: 1,
        sites: [
          { site: 'linear.app', browser: 'chrome', profile: 'Default', at: 1_700_000_000_000 },
          { site: 'github.com', browser: 'arc', profile: 'Work', at: 1_700_100_000_000 },
          { site: 'github.com', browser: 'chrome', profile: 'Old', at: 1_699_000_000_000 },
        ],
      }),
    )

    const loaded = await winPrefs.handle({ action: 'broughtSites' })
    assert.deepEqual(loaded.sites, [
      { site: 'github.com', browser: 'arc', profile: 'Work', at: 1_700_100_000_000 },
      { site: 'linear.app', browser: 'chrome', profile: 'Default', at: 1_700_000_000_000 },
    ])
    assert(!JSON.stringify(loaded).includes(profile))

    // Stale revision, unexpected field, invalid site, and unknown site are rejected fail-closed.
    await assert.rejects(
      () =>
        winPrefs.handle({
          action: 'removeBroughtSite',
          revision: loaded.revision - 1,
          site: 'github.com',
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        winPrefs.handle({
          action: 'removeBroughtSite',
          revision: loaded.revision,
          site: 'not-present.org',
        }),
      { name: 'PreviewError', code: 'not_found' },
    )
    await assert.rejects(
      () =>
        winPrefs.handle({
          action: 'removeBroughtSite',
          revision: loaded.revision,
          site: 'https://github.com',
        }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(() => winPrefs.handle({ action: 'broughtSites', extra: true }), {
      name: 'PreviewError',
      code: 'unexpected_field',
    })

    const removed = await winPrefs.handle({
      action: 'removeBroughtSite',
      revision: loaded.revision,
      site: 'github.com',
    })
    assert.equal(removed.removed, 'github.com')
    assert.deepEqual(removed.sites, [
      { site: 'linear.app', browser: 'chrome', profile: 'Default', at: 1_700_000_000_000 },
    ])
    const onDisk = JSON.parse(await readFile(broughtFile, 'utf8'))
    assert.deepEqual(onDisk, {
      version: 1,
      sites: [{ site: 'linear.app', browser: 'chrome', profile: 'Default', at: 1_700_000_000_000 }],
    })

    // Corrupt file or hard-linked store fails closed without overwriting.
    await writeFile(broughtFile, JSON.stringify({ version: 2, sites: [] }))
    await assert.rejects(() => winPrefs.handle({ action: 'broughtSites' }), {
      name: 'PreviewError',
      code: 'request_failed',
    })
    const decoy = join(profile, 'decoy.json')
    await writeFile(decoy, JSON.stringify({ version: 1, sites: [] }))
    await rm(broughtFile)
    await link(decoy, broughtFile)
    await assert.rejects(() => winPrefs.handle({ action: 'broughtSites' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    await rm(broughtFile)

    // 3. Non-macOS snapshot reports null macOS permission states; requestComputerPermission is a safe no-op.
    const winSnap = await winPrefs.handle({ action: 'desktopPermissions' })
    assert.equal(winSnap.fullDiskAccess, null)
    assert.equal(winSnap.accessibility, null)
    assert.equal(winSnap.screenRecording, null)
    const winAfterReq = await winPrefs.handle({
      action: 'requestComputerPermission',
      kind: 'accessibility',
    })
    assert.equal(winAfterReq.fullDiskAccess, null)
    assert.equal(winAfterReq.accessibility, null)

    // 4. macOS snapshot probes fullDiskAccess, accessibility & screenRecording, and requestComputerPermission triggers real hook.
    let state = { accessibility: false, screenRecording: false }
    let fdaState = 'denied'
    const asked = []
    const macPrefs = new DesktopPreferences(ctx, settings, undefined, {
      platform: 'darwin',
      probeMacPermissions: async () => state,
      probeFullDiskAccess: async () => fdaState,
      requestMacPermission: async (kind) => {
        asked.push(kind)
        if (kind === 'accessibility') state = { ...state, accessibility: true }
        if (kind === 'screen-recording') state = { ...state, screenRecording: true }
      },
    })
    const beforeMac = await macPrefs.handle({ action: 'desktopPermissions' })
    assert.equal(beforeMac.fullDiskAccess, 'denied')
    assert.equal(beforeMac.accessibility, 'not-determined')
    assert.equal(beforeMac.screenRecording, 'not-determined')

    fdaState = 'granted'
    const afterFda = await macPrefs.handle({ action: 'desktopPermissions' })
    assert.equal(afterFda.fullDiskAccess, 'granted')

    const afterAx = await macPrefs.handle({
      action: 'requestComputerPermission',
      kind: 'accessibility',
    })
    assert.equal(afterAx.fullDiskAccess, 'granted')
    assert.equal(afterAx.accessibility, 'granted')
    assert.equal(afterAx.screenRecording, 'not-determined')

    const afterScreen = await macPrefs.handle({
      action: 'requestComputerPermission',
      kind: 'screen-recording',
    })
    assert.equal(afterScreen.fullDiskAccess, 'granted')
    assert.equal(afterScreen.accessibility, 'granted')
    assert.equal(afterScreen.screenRecording, 'granted')
    assert.deepEqual(asked, ['accessibility', 'screen-recording'])

    // Validation rejects unknown kind and unexpected fields.
    await assert.rejects(
      () => macPrefs.handle({ action: 'requestComputerPermission', kind: 'full-disk-access' }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        macPrefs.handle({
          action: 'requestComputerPermission',
          kind: 'accessibility',
          extra: true,
        }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )

    // Failing probes report 'unknown' rather than crashing desktopPermissions.
    const unknownMacPrefs = new DesktopPreferences(ctx, settings, undefined, {
      platform: 'darwin',
      probeMacPermissions: async () => null,
      probeFullDiskAccess: async () => {
        throw new Error('probe failed')
      },
    })
    const unknownSnap = await unknownMacPrefs.handle({ action: 'desktopPermissions' })
    assert.equal(unknownSnap.fullDiskAccess, 'unknown')
    assert.equal(unknownSnap.accessibility, 'unknown')
    assert.equal(unknownSnap.screenRecording, 'unknown')
  } finally {
    await rm(profile, { recursive: true, force: true, maxRetries: 6, retryDelay: 25 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: prefsMod }, { module: settingsMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-desktop-preferences.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'live-settings.ts'), opts),
  ])
  await verify({
    DesktopPreferences: prefsMod.DesktopPreferences,
    isDesktopPreferenceAction: prefsMod.isDesktopPreferenceAction,
    LiveSettings: settingsMod.LiveSettings,
  })
  console.log('Live desktop preferences checks passed.')
}
