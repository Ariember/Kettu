// Validated fixtures only. All installations, preferences and replacements are
// confined to an isolated temporary profile, without Marketplace/network I/O.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fixture, openProfile } from './themes-fixture.mjs'

const profile = await mkdtemp(join(tmpdir(), 'gpui-themes-'))
const icons = ['Settings01Icon', 'ComputerTerminal01Icon', 'Alert01Icon']

const start = (market) => openProfile(profile, market)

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
  const listingId = 'themeaaa23'
  let version = '1.0.0'
  let badDigest = true
  const data = Buffer.from(
    JSON.stringify({
      kettuTheme: 2,
      name: 'Sample Ink',
      version: '1.0.0',
      dark: { colors: { 'bg-app': '#111827' } },
    }),
  )
  const digest = createHash('sha256').update(data).digest('hex')
  const market = {
    cloudEnabled: () => true,
    call: async (call) => {
      if (call.kind === 'listing')
        return {
          result: {
            id: listingId,
            kind: 'theme',
            handle: 'themes',
            version,
            visibility: 'public',
            mine: false,
          },
        }
      if (call.kind === 'version')
        return {
          result: {
            files: [
              {
                path: 'theme.json',
                size: data.length,
                sha256: badDigest ? '0'.repeat(64) : digest,
              },
            ],
          },
        }
      if (call.kind === 'file') return { result: { data: data.toString('base64'), sha256: digest } }
      if (call.kind === 'install') return { result: null }
      throw new Error('unexpected market call')
    },
  }
  ;({ settings, request } = await start(market))
  await action('themeState')
  const install = { confirmed: true, listingId, use: true }
  assert.equal((await action('themeInstall', install)).issue, 'mismatch')
  assert.equal(settings.snapshot().appearance.colorTheme, 'kettu')
  await assert.rejects(action('themeInstall', { ...install, update: true }), {
    code: 'invalid_request',
  })
  badDigest = false
  await action('themeInstall', install)
  assert.equal(current.name, 'Sample Ink')
  const ink = current.chosen
  assert.equal(current.installed.find((item) => item.id === ink).listingId, listingId)
  await action('themeChoose', { id: 'kettu' })
  version = '2.0.0'
  const update = { confirmed: true, listingId, update: true }
  const reviewed = { installed: '1.0.0', offered: version }
  await assert.rejects(action('themeInstall', { ...install, reviewed }), {
    code: 'invalid_request',
  })
  await assert.rejects(
    action('themeInstall', { ...update, reviewed: { ...reviewed, extra: true } }),
    { code: 'invalid_request' },
  )
  for (const stale of [
    { ...reviewed, installed: '0.9.0' },
    { ...reviewed, offered: '1.1.0' },
  ]) {
    assert.equal((await action('themeInstall', { ...update, reviewed: stale })).issue, 'mismatch')
    await action('themeState')
    assert.equal(current.installed.find((item) => item.id === ink).listingVersion, '1.0.0')
  }
  await action('themeInstall', { ...update, reviewed })
  assert.equal(current.installed.find((item) => item.id === ink).listingVersion, version)
  assert.equal(settings.snapshot().appearance.colorTheme, 'kettu')
  console.log(
    'Installed theme projection, switching, options, mix, resource validation and restoration passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true })
}
