// Exercise edits across a service restart in a private disposable profile.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fixture, openProfile } from './themes-fixture.mjs'

const profile = await mkdtemp(join(tmpdir(), 'gpui-theme-edit-'))
try {
  let { request } = await openProfile(profile)
  let { manifest } = await request({ action: 'themeState' })
  const call = async (action, data = {}) => {
    const reply = await request({ action, generation: manifest.generation, ...data })
    assert.equal(reply.issue, undefined)
    manifest = reply.manifest
  }
  const current = () => manifest.installed.find((item) => item.id === manifest.chosen)
  const exportTheme = (id, extras = {}) =>
    request({ action: 'themeExport', generation: manifest.generation, id, ...extras })
  await assert.rejects(exportTheme('kettu', { path: 'overwritten.json' }), {
    code: 'unexpected_field',
  })
  await assert.rejects(exportTheme('unknown'), { code: 'not_found' })
  const reveal = (extra = {}) =>
    request({
      action: 'themeReveal',
      generation: manifest.generation,
      id: manifest.chosen,
      confirmed: true,
      ...extra,
    })
  await assert.rejects(reveal(), { code: 'operation_restricted' })
  await assert.rejects(reveal({ id: 'unknown' }), { code: 'not_found' })
  const { exported } = await exportTheme('kettu')
  assert.equal(exported.name, 'My Theme')
  assert(exported.text.endsWith('\n'))
  assert(!exported.text.includes(profile))
  const original = JSON.parse(exported.text)
  assert.equal(Object.keys(original.light.colors).length, 270)
  assert.equal(Object.keys(original.dark.colors).length, 270)
  assert.notEqual(original.dark.colors['bg-app'], original.light.colors['bg-app'])
  assert.equal(current().contrastCount, 0)
  assert.equal(manifest.codeChoices.length, 65)
  assert.equal(current().editor.light.inline.preset, 'theme')
  const edit = (field, value, mode = 'light', region) =>
    call('themeEdit', {
      id: manifest.chosen,
      field,
      value,
      ...(field === 'prose' ? {} : { mode }),
      ...(region ? { region } : {}),
    })
  const reject = async (promise) => assert.rejects(promise, { code: 'invalid_request' })
  await reject(edit('prose', 'nonexistent'))
  await reject(edit('code', 'assets/forged.json'))
  await reject(edit('code', '__proto__'))
  await reject(edit('code', 'github-light', 'wrong'))
  await reject(edit('inline', 'default'))
  await reject(edit('inlineFg', 'url(https://example.invalid)'))
  await reject(edit('picture', '/path', 'light', 'window'))
  await reject(edit('fit', 'contain', 'light', 'window'))
  await reject(edit('darken', null))
  await reject(edit('overlayOpacity', 0.77, 'light', 'not-a-region'))
  await assert.rejects(
    call('themeEdit', { id: 'kettu', field: 'prose', value: 'system', css: 'body{}' }),
    { code: 'unexpected_field' },
  )
  await edit('prose', 'source-serif-4')
  assert.equal(manifest.fonts.prose, 'source-serif-4')
  assert.equal(current().editor.prose, 'source-serif-4')
  await edit('code', 'github-light')
  assert.equal(manifest.light.code, 'github-light')
  assert.equal(current().editor.light.code, 'github-light')
  assert.equal(current().editor.dark.code, undefined)
  assert.deepEqual(Object.keys(manifest.dark.syntax), [])
  await edit('inline', 'mint')
  assert.equal(current().editor.light.inline.preset, 'mint')
  assert.equal(manifest.light.colors['code-inline'], 0x116b5fff)
  assert.equal(current().editor.dark.inline.preset, 'theme')
  await reject(edit('inlineColors', { fg: '#abc', bg: 'url(bad)' }, 'dark'))
  await reject(edit('inlineColors', { fg: '#abc', bg: '#abc', css: 'body{}' }, 'dark'))
  await edit('inlineColors', { fg: '#ffaabb', bg: '#ffddee' }, 'dark')
  assert.equal(manifest.dark.colors['code-inline'], 0xffaabbff)
  assert.equal(manifest.dark.colors['bg-code-inline'], 0xffddeeff)
  await edit('inlineFg', '#ffaa33', 'dark')
  await edit('inlineBg', '#ffffff', 'dark')
  assert.equal(current().editor.dark.inline.preset, 'custom')
  assert.equal(current().editor.dark.inline.meets, false)
  assert.equal(current().editor.dark.inline.foreground, '#ffaa33')
  assert.equal(manifest.dark.colors['code-inline'], 0xffaa33ff)
  const custom = JSON.parse((await exportTheme('kettu')).exported.text)
  assert.equal(custom.dark.colors['code-inline'], '#ffaa33')
  assert.equal(custom.fonts.prose, 'source-serif-4')
  assert.equal(custom.light.code, 'github-light')
  const picture = (path, confirmed = true) =>
    call('themePicture', { id: manifest.chosen, mode: 'light', region: 'window', path, confirmed })
  const assets = join(fixture('frosted-glass'), 'assets')
  await reject(picture('relative.png'))
  await reject(picture(join(assets, 'chime.wav')))
  await reject(picture(join(assets, 'aura-light.svg'), false))
  const invalidImage = join(profile, 'bad.png')
  await writeFile(invalidImage, 'not an image')
  await reject(picture(invalidImage))
  await picture(join(assets, 'aura-light.svg'))
  const bg = () => current().editor.light.backgrounds.window
  assert.equal(bg().overridden, true)
  assert.equal(manifest.light.backgrounds.window.overlayOpacity, 0.72)
  assert.equal(manifest.dark.backgrounds.window, undefined)
  await edit('fit', 'contain', 'light', 'window')
  await edit('overlayOpacity', 0.4, 'light', 'window')
  await edit('blur', 23, 'light', 'window')
  await reject(edit('fit', 'not-a-fit', 'light', 'window'))
  await reject(edit('blur', 65, 'light', 'window'))
  await reject(edit('overlayOpacity', 1.1, 'light', 'window'))
  assert.equal(bg().fit, 'contain')
  assert.equal(bg().overlayOpacity, 0.4)
  assert.equal(bg().blur, 23)
  assert(!JSON.stringify(manifest).includes(profile))
  assert(!JSON.stringify(manifest).includes('assets/'))
  ;({ request } = await openProfile(profile))
  ;({ manifest } = await request({ action: 'themeState' }))
  assert.equal(manifest.fonts.prose, 'source-serif-4')
  assert.equal(manifest.dark.colors['code-inline'], 0xffaa33ff)
  assert.equal(current().editor.light.code, 'github-light')
  assert.equal(manifest.light.backgrounds.window.blur, 23)
  await edit('overlayOpacity', 0, 'light', 'window')
  const diagnostics = async () =>
    (
      await request({
        action: 'themePreview',
        id: manifest.chosen,
        generation: manifest.generation,
      })
    ).preview
  const before = await diagnostics()
  assert.ok(before.light.darken.includes('window'))
  assert.ok(before.light.contrastCount > 0)
  assert.equal(before.light.contrast.length, Math.min(6, before.light.contrastCount))
  await reject(edit('darken', { overlayOpacity: 1 }, 'light', 'window'))
  await reject(edit('darken', null, 'light', 'thread'))
  await edit('darken', null, 'light', 'window')
  assert.ok(bg().overlayOpacity > 0)
  assert.equal(bg().blur, 23)
  assert.equal(bg().fit, 'contain')
  const after = await diagnostics()
  assert.ok(after.light.contrastCount < before.light.contrastCount)
  assert.deepEqual(after.light.darken, [])
  assert.equal(after.dark.contrastCount, before.dark.contrastCount)
  await edit('resetPicture', null, 'light', 'window')
  await edit('prose', null)
  await edit('code', null)
  await edit('inline', null)
  await edit('inline', null, 'dark')
  assert.equal(bg(), undefined)
  assert.equal(manifest.assetCount, 0)
  assert.equal(manifest.fonts.prose, undefined)
  assert.equal(current().editor.light.inline.preset, 'theme')
  assert.equal(current().editor.dark.inline.preset, 'theme')
  assert.deepEqual(Object.keys(manifest.light.syntax), [])
  const exportedPath = join(profile, 'my-theme.json')
  await writeFile(exportedPath, exported.text)
  await call('themeInstall', { confirmed: true, path: exportedPath })
  assert.equal(manifest.name, 'My Theme')
  assert.deepEqual(JSON.parse((await exportTheme(manifest.chosen)).exported.text), original)
  assert.deepEqual(current().badges, ['colors', 'code'])
  await assert.rejects(reveal({ path: exportedPath }), { code: 'unexpected_field' })
  await assert.rejects(reveal({ confirmed: false }), { code: 'operation_restricted' })
  const weakContrast = {
    ...original,
    name: 'Low contrast',
    tokens: { radius: 3, 'radius-card': 11, 'message-user-radius': 0, 'switch-height': 18 },
    dark: { ...original.dark, tokens: { 'motion-none': 'on', 'switch-radius': 1 } },
    light: { colors: { 'bg-app': '#ffffff', 'text-primary': '#ffffff' } },
  }
  const poorPath = join(profile, 'contrast.json')
  await writeFile(poorPath, JSON.stringify(weakContrast))
  await call('themeInstall', { confirmed: true, path: poorPath })
  assert.equal(manifest.light.values['radius-card'], 11)
  assert.equal(manifest.light.values['radius-modal'], 6)
  assert.equal(manifest.light.values['message-user-radius'], 0)
  assert.equal(manifest.light.values['sidebar-item-radius'], 4)
  assert.equal(manifest.light.values['switch-height'], 18)
  assert.equal(manifest.light.values['switch-thumb-radius'], 1.5)
  assert.equal(manifest.dark.values['switch-thumb-radius'], 0)
  assert.equal(manifest.light.reduceMotion, false)
  assert.equal(manifest.dark.reduceMotion, true)
  assert(!manifest.unsupported.includes('styleTokens'))
  assert(current().contrastCount > 0)
  assert.equal(current().contrast[0].ratio, 1)
  assert.equal(current().contrast[0].mode, 'light')
  assert.equal(current().contrast.length, Math.min(current().contrastCount, 10))
  await call('themeInstall', { confirmed: true, path: fixture('retro-terminal') })
  assert.equal(manifest.dark.reduceMotion, false)
  assert(manifest.unsupported.includes('styleTokens'))
  await reject(edit('code', 'github-light', 'light'))
  await edit('code', 'github-dark', 'dark')
  assert.equal(manifest.dark.code, 'github-dark')
  await edit('code', null, 'dark')
  assert.equal(manifest.dark.syntax.keyword.color, 0x52ff80ff)
  console.log(
    'Theme editor font, code, per-mode inline colors, background edits, restart and reset passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true })
}
