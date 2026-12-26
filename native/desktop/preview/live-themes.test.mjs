// Validated fixtures only. All installations, preferences and replacements are
// confined to an isolated temporary profile, without Marketplace/network I/O.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { gzipSync } from 'node:zlib'
import { fixture, openProfile } from './themes-fixture.mjs'

function makeGithubTarGz(entries) {
  const chunks = []
  for (const [name, content] of entries) {
    const data = Buffer.isBuffer(content) ? content : Buffer.from(content, 'utf8')
    const header = Buffer.alloc(512, 0)
    header.write(name, 0, 100, 'utf8')
    header.write('0000644\0', 100, 8, 'ascii')
    header.write('0000000\0', 108, 8, 'ascii')
    header.write('0000000\0', 116, 8, 'ascii')
    header.write(`${data.length.toString(8).padStart(11, '0')}\0`, 124, 12, 'ascii')
    header.write('00000000000\0', 136, 12, 'ascii')
    header.fill(0x20, 148, 156)
    header.write('0', 156, 1, 'ascii')
    header.write('ustar\0', 257, 6, 'ascii')
    header.write('00', 263, 2, 'ascii')
    let sum = 0
    for (let i = 0; i < 512; i++) sum += header[i]
    header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'ascii')
    chunks.push(header, data)
    const pad = (512 - (data.length % 512)) % 512
    if (pad > 0) chunks.push(Buffer.alloc(pad, 0))
  }
  chunks.push(Buffer.alloc(1024, 0))
  return gzipSync(Buffer.concat(chunks))
}

const profile = await mkdtemp(join(tmpdir(), 'gpui-themes-'))
const icons = ['Settings01Icon', 'ComputerTerminal01Icon', 'Alert01Icon']

const start = () => openProfile(profile)

try {
  let { settings, request } = await start()
  let current
  const action = async (action, args = {}) => {
    const result = await request({
      action,
      ...(action === 'themeState' ? { icons } : { generation: current.generation }),
      ...args,
    })
    if (result.manifest) current = result.manifest
    return result
  }
  await action('themeState')
  assert.equal(current.name, 'Kettu')
  assert.equal(current.assetCount, 0)
  const first = current.generation
  const glass = fixture('frosted-glass')
  const terminal = fixture('retro-terminal')
  await assert.rejects(action('themeInstall', { path: glass }), { code: 'invalid_request' })
  await assert.rejects(action('themeChoose', { id: 'unknown' }), { code: 'not_found' })
  await assert.rejects(action('themeAssets', { offset: 0, path: 'settings.json' }), {
    code: 'unexpected_field',
  })
  await assert.rejects(action('themeAssets', { offset: 0 }), { code: 'invalid_request' })
  await action('themeInstall', { confirmed: true, path: glass })
  assert.equal(current.name, 'Frosted Glass')
  const glassId = current.chosen
  assert.equal(current.installed.length, 2)
  assert.equal(current.light.colors['bg-app'], 0xf7faffff)
  assert.equal(current.light.app, null)
  assert.equal(current.light.tray, null)
  assert.equal(current.light.code, 'github-light')
  assert.equal(typeof current.light.syntax.keyword.color, 'number')
  assert.notEqual(current.light.syntax.keyword.color, current.dark.syntax.keyword.color)
  assert.equal(current.fonts.code, 'jetbrains-mono')
  assert.equal(current.light.backgrounds.window.overlay, 0xeef4fbff)
  assert.equal(current.light.backgrounds.window.overlayOpacity, 0.72)
  assert.equal(current.sounds.turnEnded, current.sounds.approval)
  assert.equal(current.sounds.error, null)
  assert.equal(typeof current.light.ui.Settings01Icon, 'number')
  assert.equal(current.light.ui.Alert01Icon, undefined)
  assert.equal(typeof current.light.files.ts, 'number')
  assert(!JSON.stringify(current).includes(profile))
  assert(!JSON.stringify(current).includes('assets/'))
  assert(current.unsupported.includes('css'))
  assert.equal(settings.snapshot().appearance.colorTheme, glassId)
  const summary = await settings.themes.list()
  assert.equal(summary.result.chosen, glassId)
  assert.equal(summary.result.themes.find((t) => t.active).name, current.name)
  assert(!JSON.stringify(summary).includes('diskPath'))
  await assert.rejects(request({ action: 'themeAssets', generation: first, offset: 0 }), {
    code: 'conflict',
  })

  const verifyResources = async () => {
    const resources = []
    let offset = 0
    while (offset !== null) {
      const result = await action('themeAssets', { offset })
      assert.equal(result.offset, offset)
      assert.equal(result.generation, current.generation)
      assert(result.next === null || result.next > offset)
      assert(JSON.stringify(result).length < 16 * 1024 * 1024)
      for (const item of result.resources) {
        assert.equal(item.id, resources.length)
        assert(!item.mime.includes('text/css'))
        resources.push(Buffer.from(item.bytes, 'base64'))
      }
      offset = result.next
    }
    assert.equal(resources.length, current.assetCount)
    return resources
  }
  const resources = await verifyResources()
  assert.deepEqual(
    resources[current.sounds.approval],
    await readFile(join(glass, 'assets/chime.wav')),
  )
  assert.deepEqual(
    resources[current.light.ui.Settings01Icon],
    await readFile(join(glass, 'assets/icons/ui-settings.svg')),
  )
  await action('themeMix', { part: 'appIcon', choice: true })
  await action('themeMix', { part: 'trayIcon', choice: true })
  assert.equal(typeof current.light.app, 'number')
  assert.equal(typeof current.light.tray, 'number')
  const original = current
  await assert.rejects(action('themeState', { safeMode: true }), { code: 'invalid_request' })
  await assert.rejects(action('themeExitSafeMode', { keepBuiltin: true }), {
    code: 'operation_restricted',
  })
  await action('themeState', { safeMode: 'shortcut' })
  await assert.rejects(action('themePreview', { id: glassId }), { code: 'operation_restricted' })
  assert.equal(current.safeMode, 'shortcut')
  assert.equal(current.chosen, glassId)
  assert.equal(current.name, 'Kettu')
  assert.equal(current.fallback, false)
  assert.equal(current.assetCount, 0)
  assert.equal(current.sounds.approval, null)
  assert.equal(current.light.tray, null)
  assert.deepEqual(current.light.backgrounds, {})
  assert.equal(current.fonts.code, undefined)
  assert.equal(JSON.stringify(current).includes('Frosted Glass'), false)
  await settings.themes.list()
  await action('themeState')
  assert.equal(current.safeMode, 'shortcut')
  assert.equal(settings.snapshot().appearance.colorTheme, glassId)
  await assert.rejects(action('themeChoose', { id: glassId }), { code: 'operation_restricted' })
  await assert.rejects(action('themeExitSafeMode', { keepBuiltin: 'false' }), {
    code: 'invalid_request',
  })
  await action('themeExitSafeMode', { keepBuiltin: false })
  assert.deepEqual({ ...current, generation: original.generation }, original)
  await action('themeState', { safeMode: 'flag' })
  assert.equal(current.safeMode, 'flag')
  const save = settings.applyExternalPatch
  try {
    settings.applyExternalPatch = async () => {
      throw new Error('fixture: read-only preferences')
    }
    assert.equal((await action('themeExitSafeMode', { keepBuiltin: true })).issue, 'preference')
  } finally {
    settings.applyExternalPatch = save
  }
  await action('themeState')
  assert.equal(current.safeMode, 'flag')
  assert.equal(settings.snapshot().appearance.colorTheme, glassId)
  await action('themeExitSafeMode', { keepBuiltin: true })
  assert.equal(current.safeMode, undefined)
  assert.equal(current.name, 'Kettu')
  assert.equal(settings.snapshot().appearance.colorTheme, 'kettu')
  // Inspecting a package leaves the active projection, opt-ins and settings
  // intact. Preview assets never expose a path or unrelated sounds/UI icons.
  await assert.rejects(action('themePreview', { id: 'unknown' }), { code: 'not_found' })
  const { preview } = await action('themePreview', { id: glassId })
  assert.equal(preview.chosen, glassId)
  assert.equal(preview.generation, current.generation)
  assert.equal(preview.light.colors['bg-app'], 0xf7faffff)
  assert.notEqual(preview.dark.colors['bg-app'], preview.light.colors['bg-app'])
  assert.equal(typeof preview.light.colors['text-primary'], 'number')
  assert.ok(preview.light.backgrounds.window)
  assert.equal(preview.light.app, null)
  assert.equal(preview.light.tray, null)
  assert.deepEqual(preview.sounds, {})
  assert.deepEqual(Object.keys(preview.light.ui), [])
  assert.deepEqual(preview.light.syntax, {})
  assert.equal(current.name, 'Kettu')
  assert.equal(settings.snapshot().appearance.colorTheme, 'kettu')
  const page = { id: glassId, offset: 0 }
  await assert.rejects(action('themePreviewAssets', { ...page, path: 'other.png' }), {
    code: 'unexpected_field',
  })
  await assert.rejects(action('themePreviewAssets', { id: 'kettu', offset: 0 }), {
    code: 'conflict',
  })
  const firstPage = await action('themePreviewAssets', page)
  assert.equal(firstPage.generation, current.generation)
  assert.ok(firstPage.resources.length > 0)
  assert.ok(firstPage.resources.every((resource) => !resource.mime.startsWith('audio/')))
  await action('themePreview', { id: 'kettu' })
  await assert.rejects(action('themePreviewAssets', page), { code: 'conflict' })
  await action('themePreview', { id: glassId })
  await action('themeChoose', { id: glassId })
  await assert.rejects(action('themePreviewAssets', page), { code: 'conflict' })
  await action('themeMix', { part: 'themeIcons', choice: false })
  assert.equal(current.light.app, null)
  assert.equal(current.light.tray, null)
  await action('themeMix', { part: 'themeIcons', choice: true })
  assert.equal(typeof current.light.app, 'number')
  assert.equal(typeof current.light.tray, 'number')
  await action('themeOptions', { id: glassId, option: 'backdrop-dimming', value: 0.55 })
  assert.equal(current.light.backgrounds.window.overlayOpacity, 0.55)
  await assert.rejects(
    action('themeOptions', { id: glassId, option: 'backdrop-dimming', value: 10 }),
    { code: 'invalid_request' },
  )
  await assert.rejects(action('themeMix', { part: 'appIcon', choice: 'yes' }), {
    code: 'invalid_request',
  })
  await action('themeInstall', { confirmed: true, path: terminal })
  const retro = current.chosen
  assert.equal(current.name, 'Retro Terminal')
  assert.equal(current.pinned, 'dark')
  assert.equal(current.light.colors['bg-app'], 0x08120bff)
  assert.equal(current.light.backgrounds.window.fit, 'tile')
  assert.equal(current.dark.syntax.string.color, 0xf5d76eff)
  assert.equal(current.dark.syntax.keyword.color, 0x52ff80ff)
  assert.equal(current.dark.syntax.keyword.bold, false)
  assert.notEqual(current.dark.colors['bg-code-block'], 0xff00ffff)
  assert(!JSON.stringify(current).includes('assets/'))
  await action('themeMix', { part: 'code', choice: 'builtin' })
  assert.deepEqual(Object.keys(current.dark.syntax), [])
  await action('themeMix', { part: 'code', choice: 'theme' })
  assert.equal(current.dark.syntax.function.color, 0x75f0ffff)
  const replace = await action('themeInstall', { confirmed: true, path: terminal })
  assert.equal(replace.replace.name, current.name)
  await action('themeReplace', { confirmed: true, token: replace.replace.token })
  await action('themeMix', { part: 'backgrounds', choice: glassId })
  await action('themeMix', { part: 'sounds', choice: 'builtin' })
  assert.equal(current.sounds.turnEnded, null)
  assert.equal(current.light.backgrounds.window.overlayOpacity, 0.55)
  await verifyResources()
  ;({ settings, request } = await start())
  await action('themeState')
  assert.equal(current.chosen, retro)
  assert.equal(current.light.backgrounds.window.overlayOpacity, 0.55)
  assert.equal(current.mix.sounds, 'builtin')
  await action('themeChoose', { id: glassId })
  await action('themeReset', { id: glassId, confirmed: true })
  assert.equal(current.light.backgrounds.window.overlayOpacity, 0.72)
  await action('themeMix', { part: 'backgrounds', choice: 'theme' })
  await action('themeMix', { part: 'sounds', choice: 'theme' })
  // A staged reference must reject a changed file even at its original path.
  await writeFile(join(profile, 'themes', glassId, 'assets/chime.wav'), 'not audio')
  await assert.rejects(action('themeAssets', { offset: 0 }), { code: 'conflict' })
  await action('themeState')
  assert.equal(current.fallback, true)
  assert.equal(current.name, 'Kettu')
  assert.equal(current.assetCount, 0)
  await action('themeChoose', { id: retro })
  await assert.rejects(action('themeRemove', { id: retro, confirmed: false }), {
    code: 'operation_restricted',
  })
  await action('themeRemove', { id: retro, confirmed: true })
  assert.equal(current.chosen, 'kettu')
  assert.equal(settings.snapshot().appearance.colorTheme, 'kettu')
  assert.equal(current.assetCount, 0)
  await action('themeInstall', { confirmed: true, path: terminal })
  let changes = 0
  const unsubscribe = settings.themes.listen(() => changes++)
  const local = await settings.themes.withSyncStore((store) => store.syncInputs())
  assert.deepEqual(
    local.map((item) => item.id),
    [retro],
  )
  assert.equal(changes, 0)
  await settings.themes.withSyncStore((store) => store.removeSyncedTheme(retro))
  assert.equal(changes, 1)
  assert.equal(settings.snapshot().appearance.colorTheme, 'kettu')
  await assert.rejects(action('themeAssets', { offset: 0 }), { code: 'conflict' })
  await action('themeState')
  assert.equal(current.name, 'Kettu')
  assert.equal(current.assetCount, 0)
  unsubscribe()
  await assert.rejects(action('themeInstall', { listingId: 'themeaaa23', confirmed: true }), {
    code: 'unexpected_field',
  })
  for (const name of ['themeListingPreview', 'themeListingPreviewAssets']) {
    await assert.rejects(action(name, { listingId: 'themeaaa23' }), { code: 'invalid_request' })
  }
  assert.equal(current.name, 'Kettu')
  // GitHub and local theme compatibility inspection, minKettuVersion checks,
  // direct installation (use: true / use: false), conflict handling, and host:theme-call bridge.
  const ghTarball = makeGithubTarGz([
    [
      'acme-aurora-deadbeef/theme.json',
      JSON.stringify({
        kettuTheme: 2,
        name: 'Aurora Repo',
        version: '1.2.0',
        minKettuVersion: '0.2.0',
        light: { colors: { 'bg-app': '#f9fafb', 'text-primary': '#111827' } },
        dark: { colors: { 'bg-app': '#0f172a', 'text-primary': '#f8fafc' } },
      }),
    ],
    ['acme-aurora-deadbeef/theme.css', ':root { --radius: 8px; }\n'],
    ['acme-aurora-deadbeef/components/composer.foot.html', '<span>{mode}</span>'],
  ])
  const ghFetcher = async () =>
    new Response(ghTarball, { status: 200, headers: { 'content-type': 'application/gzip' } })
  settings.themes.bindGithubFetcher(ghFetcher)
  settings.themes.setAppVersion('0.1.9')
  try {
    const tooOldInspect = await action('themeInspectGithub', {
      url: 'https://github.com/acme/aurora',
    })
    assert.equal(tooOldInspect.inspection.compatible, false)
    assert.equal(tooOldInspect.inspection.issue, 'newer-kettu')
    assert.equal(tooOldInspect.inspection.requiredVersion, '0.2.0')

    const tooOldInstall = await action('themeInstall', {
      githubUrl: 'https://github.com/acme/aurora',
      confirmed: true,
      use: true,
    })
    assert.equal(tooOldInstall.issue, 'newer-kettu')
    assert.equal(tooOldInstall.requiredVersion, '0.2.0')

    settings.themes.setAppVersion('0.2.0')
    const okInspect = await action('themeInspectGithub', {
      url: 'acme/aurora',
    })
    assert.equal(okInspect.inspection.compatible, true)
    assert.equal(okInspect.inspection.source, 'github')
    assert.equal(okInspect.inspection.repo, 'acme/aurora')
    assert.equal(okInspect.inspection.name, 'Aurora Repo')
    assert.equal(okInspect.inspection.hasCss, true)
    assert.equal(okInspect.inspection.hasComponents, true)
    assert(okInspect.inspection.unsupported.includes('htmlComponents'))
    assert.equal(okInspect.inspection.conflictWith, null)

    await action('themeInstall', {
      githubUrl: 'acme/aurora',
      confirmed: true,
      use: true,
    })
    assert.equal(current.name, 'Aurora Repo')
    assert.equal(current.installed.find((item) => item.id === current.chosen).repo, 'acme/aurora')

    // Local standalone JSON inspection + install with use: false (does not switch active theme).
    const localJsonPath = join(profile, 'local-calm.json')
    await writeFile(
      localJsonPath,
      JSON.stringify({
        kettuTheme: 2,
        name: 'Local Calm',
        minKettuVersion: '0.3.0',
        dark: { colors: { 'bg-app': '#12151f', 'text-primary': '#eef2ff' } },
      }),
    )
    const localTooOld = await action('themeInspectLocal', { path: localJsonPath })
    assert.equal(localTooOld.inspection.compatible, false)
    assert.equal(localTooOld.inspection.issue, 'newer-kettu')
    assert.equal(localTooOld.inspection.requiredVersion, '0.3.0')

    // Local theme with missing asset surfaces exact relative asset detail without leaking disk paths.
    const missingAssetPath = join(profile, 'missing-asset.json')
    await writeFile(
      missingAssetPath,
      JSON.stringify({
        kettuTheme: 2,
        name: 'Missing Asset Theme',
        dark: {
          colors: { 'bg-app': '#12151f', 'text-primary': '#eef2ff' },
          backgrounds: { window: { src: 'assets/missing-bg.png' } },
        },
      }),
    )
    const missingInspect = await action('themeInspectLocal', { path: missingAssetPath })
    assert.equal(missingInspect.inspection.compatible, false)
    assert.equal(missingInspect.inspection.issue, 'missing-asset')
    assert.equal(missingInspect.inspection.detail, 'assets/missing-bg.png')
    assert(!JSON.stringify(missingInspect).includes(profile))

    const missingInstall = await action('themeInstall', {
      path: missingAssetPath,
      confirmed: true,
      use: true,
    })
    assert.equal(missingInstall.issue, 'missing-asset')
    assert.equal(missingInstall.detail, 'assets/missing-bg.png')

    settings.themes.setAppVersion('0.3.0')
    const localOk = await action('themeInspectLocal', { path: localJsonPath })
    assert.equal(localOk.inspection.compatible, true)
    assert.equal(localOk.inspection.name, 'Local Calm')
    assert.deepEqual(localOk.inspection.modes, ['dark'])

    await action('themeInstall', { path: localJsonPath, confirmed: true, use: false })
    assert.equal(current.name, 'Aurora Repo')
    assert(current.installed.some((item) => item.name === 'Local Calm'))

    // Direct answerCall bridge (mirrors agent-host market.installLocalTheme / installGithubTheme).
    const directLocalPath = join(profile, 'bridge-theme.json')
    await writeFile(
      directLocalPath,
      JSON.stringify({
        kettuTheme: 2,
        name: 'Bridge Theme',
        dark: { colors: { 'bg-app': '#10141d', 'text-primary': '#f1f5f9' } },
      }),
    )
    let bridgeChanges = 0
    const unsubBridge = settings.themes.listen(() => bridgeChanges++)
    const bridgeAns = await settings.themes.answerCall({
      kind: 'installLocal',
      path: directLocalPath,
      use: true,
    })
    unsubBridge()
    assert.equal(bridgeAns.result.kind, 'installLocal')
    assert.equal(bridgeAns.result.result.status, 'installed')
    assert.equal(settings.snapshot().appearance.colorTheme, 'bridge-theme')
    assert(bridgeChanges > 0)
  } finally {
    settings.themes.setAppVersion(undefined)
    settings.themes.bindGithubFetcher(undefined)
  }

  console.log(
    'Installed theme projection, switching, options, mix, resource validation, blocked Marketplace actions, GitHub/local install and restoration passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true })
}
