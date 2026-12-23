// Exercise the actual ThemeStore in a private profile. The host has no
// network or browser client and must never resolve stylesheet URLs.
import assert from 'node:assert/strict'
import console from 'node:console'
import { Buffer } from 'node:buffer'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import JSZip from 'jszip'
import { openProfile } from './themes-fixture.mjs'

const path = await mkdtemp(join(tmpdir(), 'gpui-theme-css-'))
try {
  let { request } = await openProfile(path)
  let { manifest } = await request({ action: 'themeState' })
  const command = async (action, data = {}) => {
    const reply = await request({
      action,
      id: manifest.chosen,
      generation: manifest.generation,
      ...data,
    })
    if (reply.manifest) manifest = reply.manifest
    return reply
  }
  const open = async () => (await command('themeCssOpen')).cssDraft
  let draft = await open()
  assert.equal(draft.text, '')
  const save = async (cssText, revision = draft.revision) => {
    const reply = await command('themeCssSave', { revision, cssText })
    if (reply.savedCss) draft = { ...reply.savedCss, text: cssText }
    return reply
  }
  const css = [
    ':root { --accent: #1278aa; --text-primary: var(--accent); --ui-size: 15px; --code-size: 0.875rem; --radius: 8px; }',
    '[data-theme="dark"] { --bg-app: #151721; --text-primary: #eef4ff; }',
    'html:root[data-theme=light] { --bg-app: #fafcff; --prose-size: 18px; }',
    '[data-kettu-region=sidebar] { background: rgb(0 80 96); }',
    '[data-kettu-slot=button] { border-radius: 11px; }',
    '@media (prefers-color-scheme: dark) { :root { --ui-size: 16px; } }',
  ].join('\n')
  const original = draft.revision
  const first = await save(css)
  assert(first.savedCss)
  assert.notEqual(original, draft.revision)
  assert.equal(manifest.light.colors['bg-app'], 0xfafcffff)
  assert.equal(manifest.dark.colors['bg-app'], 0x151721ff)
  assert.equal(manifest.light.colors['text-primary'], 0x1278aaff)
  assert.equal(manifest.dark.colors['text-primary'], 0xeef4ffff)
  assert.equal(manifest.light.colors['bg-sidebar'], 0x005060ff)
  assert.equal(manifest.light.values['radius-card'], 16)
  assert.equal(manifest.light.values['button-radius'], 11)
  assert.equal(manifest.light.values['ui-size'], 15)
  assert.equal(manifest.dark.values['ui-size'], 16)
  assert.equal(manifest.dark.values['code-size'], 14)
  assert.equal(manifest.light.values['prose-size'], 18)
  assert.equal(manifest.installed[0].hasCss, true)
  assert(!manifest.unsupported.includes('css'))
  assert(!JSON.stringify(manifest).includes('--accent'))
  const preview = (await command('themePreview')).preview
  assert.equal(preview.dark.colors['text-primary'], 0xeef4ffff)
  await assert.rejects(save('', original), { code: 'conflict' })
  await assert.rejects(command('themeCssOpen', { path: 'other.css' }), { code: 'unexpected_field' })
  await assert.rejects(save(null), { code: 'invalid_request' })
  for (const [text, code] of [
    ['@import "https://example.invalid";', 'css-import'],
    ['body { background: url("https://example.invalid"); }', 'css-url'],
    ['a:before { content: url("https://example.invalid"); }', 'css-url'],
    ['a { --x: attr(data-secret); }', 'css-syntax'],
    ['body { background: url("assets/missing.png"); }', 'missing-asset'],
    ['</style><script>', 'css-syntax'],
    ['a'.repeat(512 * 1024 + 1), 'file-too-large'],
  ]) {
    const invalid = await save(text)
    assert.equal(invalid.cssIssue.code, code)
    assert.equal(invalid.cssIssue.line, 1)
    assert(!invalid.manifest)
    assert(!JSON.stringify(invalid).includes('example.invalid'))
  }
  const local = join(path, 'theme-tweaks', 'kettu', 'theme.css')
  assert.equal((await readFile(local, 'utf8')).trim(), css)
  const partial =
    css +
    '\n.unknown { margin: 2px; }\n:root { --radius: 200px; --ui-size: 0px; --a:var(--b);--b:var(--a);--code-inline:var(--a) }'
  assert((await save(partial)).savedCss)
  assert(manifest.unsupported.includes('css'))
  assert.equal(manifest.light.values['radius'], undefined)
  assert.equal(manifest.light.values['ui-size'], undefined)
  // An unresolved cycle has no color. The native projection must apply the
  // built-in themeFallbacks mapping from code-inline to text-primary.
  assert.equal(manifest.light.colors['code-inline'], 0x1278aaff)
  assert.equal(manifest.light.colors['text-primary'], 0x1278aaff)
  const { bundle } = await command('themePackagePrepare', {
    format: 'zip',
    metadata: { name: 'Test styles' },
    confirmed: true,
  })
  const { page } = await command('themePackagePage', { ticket: bundle.ticket, offset: 0 })
  const archive = await JSZip.loadAsync(Buffer.from(page.bytes, 'base64'))
  assert.equal((await archive.file('theme.css').async('string')).trim(), partial)
  ;({ request } = await openProfile(path))
  ;({ manifest } = await request({ action: 'themeState' }))
  assert.equal(manifest.dark.colors['text-primary'], 0xeef4ffff)
  draft = await open()
  assert.equal(draft.text.trim(), partial)
  await writeFile(local, css)
  await assert.rejects(save(''), { code: 'conflict' })
  assert.equal((await readFile(local, 'utf8')).trim(), css)
  draft = await open()
  assert.equal(draft.text.trim(), css)
  assert((await save('')).savedCss)
  assert.equal(manifest.installed[0].hasCss, false)
  assert(!manifest.unsupported.includes('css'))
  assert.equal(manifest.light.colors['text-primary'], undefined)
  ;({ manifest } = await request({ action: 'themeState', safeMode: 'flag' }))
  await assert.rejects(open(), { code: 'operation_restricted' })
  await assert.rejects(save(css), { code: 'operation_restricted' })
  console.log(
    'Theme CSS validation, isolated variables, scoped colors, safe mode, restart and ZIP retention passed.',
  )
} finally {
  await rm(path, { recursive: true, force: true })
}
