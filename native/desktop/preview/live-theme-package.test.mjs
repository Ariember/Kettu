// Local theme package export and reinstall in a disposable profile.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import JSZip from 'jszip'
import { fixture, openProfile } from './themes-fixture.mjs'

const profile = await mkdtemp(join(tmpdir(), 'gpui-theme-package-'))
const version = '1.0.0'
try {
  const { request } = await openProfile(profile, 'en')
  let { manifest } = await request({ action: 'themeState' })
  const call = async (action, data = {}) =>
    request({ action, generation: manifest.generation, id: manifest.chosen, ...data })
  const metadata = {
    name: 'Sample',
    author: 'Alice',
    version,
    license: 'MIT',
    description: 'Saved colors',
  }
  const prepare = (format, extra = {}) =>
    call('themePackagePrepare', { metadata, confirmed: true, format, ...extra })
  const read = async (bundle) => {
    const chunks = []
    for (let offset = 0; offset < bundle.bytes;) {
      const { page } = await call('themePackagePage', { ticket: bundle.ticket, offset })
      assert.equal(page.ticket, bundle.ticket)
      assert.equal(page.offset, offset)
      const bytes = Buffer.from(page.bytes, 'base64')
      assert(bytes.length > 0)
      chunks.push(bytes)
      offset += bytes.length
    }
    return Buffer.concat(chunks)
  }
  await assert.rejects(prepare('zip', { path: 'untrusted.zip' }), { code: 'unexpected_field' })
  for (const extra of [
    { confirmed: false },
    { format: 'exe' },
    { metadata: { name: 'KETTU' } },
    { metadata: { name: 'Title', version: 'old' } },
    { metadata: { name: 'Title', path: 'file' } },
  ])
    await assert.rejects(prepare('folder', extra), { code: 'invalid_request' })
  const simple = await prepare('folder')
  assert.equal(simple.bundle.name, 'Sample')
  assert.equal(simple.bundle.slug, 'sample')
  assert.equal(simple.bundle.files[0].path, 'theme.json')
  assert.equal(JSON.parse((await read(simple.bundle)).toString()).name, 'Sample')
  const release = () => call('themePackageRelease', { ticket: simple.bundle.ticket })
  assert.deepEqual(await release(), { released: true })
  await assert.rejects(release(), { code: 'conflict' })
  ;({ manifest } = await request({
    action: 'themeInstall',
    generation: manifest.generation,
    confirmed: true,
    path: fixture('frosted-glass'),
  }))
  const tree = await prepare('folder')
  const payload = await read(tree.bundle)
  assert(!JSON.stringify(tree).includes(profile))
  assert(tree.bundle.files.some((item) => item.path === 'assets/chime.wav'))
  assert.equal(
    payload.length,
    tree.bundle.files.reduce((n, file) => n + file.size, 0),
  )
  const { bundle } = await prepare('zip')
  await assert.rejects(read(tree.bundle), { code: 'conflict' })
  await assert.rejects(call('themePackagePage', { ticket: bundle.ticket, offset: 1 }), {
    code: 'invalid_request',
  })
  const checkedZip = await read(bundle)
  const archive = await JSZip.loadAsync(checkedZip)
  let offset = 0
  for (const item of tree.bundle.files) {
    const content = await archive.file(item.path).async('nodebuffer')
    assert.deepEqual(payload.subarray(offset, offset + item.size), content)
    offset += item.size
  }
  for (const action of ['themePackageReview', 'themePackagePublish']) {
    await assert.rejects(call(action, { ticket: bundle.ticket, confirmed: true }), {
      code: 'invalid_request',
    })
  }
  assert.deepEqual(await call('themePackageRelease', { ticket: bundle.ticket }), { released: true })
  ;({ manifest } = await request({ action: 'themeState' }))
  await assert.rejects(read(bundle), { code: 'conflict' })
  const path = join(profile, 'roundtrip.zip')
  await writeFile(path, checkedZip)
  ;({ manifest } = await request({
    action: 'themeInstall',
    generation: manifest.generation,
    path,
    confirmed: true,
  }))
  assert.equal(manifest.name, 'Sample')
  assert.equal(typeof manifest.sounds.approval, 'number')
  console.log(
    'Native theme packages, exact export bytes, publication refusal and reinstall passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true })
}
