// Only disposable profiles and an isolated Marketplace port. No external
// account, network, publishing, viewer or real user-selected destination.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import JSZip from 'jszip'
import { fixture, openProfile } from './themes-fixture.mjs'

const profile = await mkdtemp(join(tmpdir(), 'gpui-theme-package-'))
let cloud = false
let version = '1.0.0'
let account = 'one@example.invalid'
let existing = false
let blocked = false
let refused = false
let submitted
let checkedZip
const staged = new Set()
let counter = 0
const port = {
  async request(method, input) {
    assert(cloud)
    if (method === 'market.published')
      return { account: account ? { email: account } : null, mine: { listings: [] } }
    if (method === 'market.checkZipPublish') {
      const bytes = Buffer.from(input.dataBase64, 'base64')
      if (checkedZip) assert.deepEqual(checkedZip, bytes)
      const archive = await JSZip.loadAsync(bytes)
      const data = JSON.parse(await archive.file('theme.json').async('string'))
      assert.equal(data.kettuTheme, 2)
      const files = []
      for (const [path, item] of Object.entries(archive.files)) {
        if (!item.dir) files.push({ path, size: (await item.async('uint8array')).length })
      }
      const stagedPath = 'isolated-stage-' + ++counter
      staged.add(stagedPath)
      return {
        stagedPath,
        problems: blocked ? [{ message: 'private host error' }] : [],
        ask: {
          action: 'publish',
          item: {
            kind: 'theme',
            name: data.name,
            slug: 'sample-theme',
            description: data.description ?? '',
          },
          previous: existing ? '0.9.0' : null,
          listingId: existing ? 'sample-id' : null,
          version,
          visibility: 'public',
          notes: null,
          runs: [],
          files,
          publisher: existing ? null : { suggested: 'author' },
          bytes: files.reduce((n, file) => n + file.size, 0),
        },
      }
    }
    if (method === 'market.discardPublishStaging') {
      assert(staged.delete(input.path))
      return
    }
    if (method === 'market.publishFolder') {
      assert(staged.has(input.path))
      if (refused) throw new Error('private host error')
      assert(staged.delete(input.path))
      submitted = input
      return { id: 'sample-id', name: 'Sample', ...(existing ? { held: version } : {}) }
    }
    throw new Error('unexpected method')
  },
}
try {
  const { request } = await openProfile(profile, undefined, 'en', { port, cloud: () => cloud })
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
  checkedZip = await read(bundle)
  const archive = await JSZip.loadAsync(checkedZip)
  let offset = 0
  for (const item of tree.bundle.files) {
    const content = await archive.file(item.path).async('nodebuffer')
    assert.deepEqual(payload.subarray(offset, offset + item.size), content)
    offset += item.size
  }
  const review = () => call('themePackageReview', { ticket: bundle.ticket, confirmed: true })
  const publish = (token, extra = {}) =>
    call('themePackagePublish', {
      review: token,
      confirmed: true,
      visibility: 'private',
      handle: 'author',
      ...extra,
    })
  assert.equal((await review()).issue, 'cloud-off')
  cloud = true
  blocked = true
  assert.deepEqual(await review(), { issue: 'market-check' })
  blocked = false
  assert.equal(staged.size, 0)
  const initial = await review()
  assert(initial.review)
  assert(!JSON.stringify(initial).includes(account))
  assert(!JSON.stringify(initial).includes('isolated-stage-'))
  assert.equal(submitted, undefined)
  const ticket = initial.review.token
  await assert.rejects(publish('not-a-ticket'), { code: 'conflict' })
  await assert.rejects(publish(ticket, { confirmed: false }), { code: 'invalid_request' })
  await assert.rejects(publish(ticket, { path: 'untrusted' }), { code: 'unexpected_field' })
  await assert.rejects(publish(ticket, { handle: 'not a handle' }), { code: 'invalid_request' })
  version = '1.0.1'
  assert.equal((await publish(ticket)).issue, 'market-changed')
  assert.equal(staged.size, 0)
  const beforeSwitch = (await review()).review
  account = 'two@example.invalid'
  assert.equal((await publish(beforeSwitch.token)).issue, 'market-changed')
  assert.equal(submitted, undefined)
  const confirmed = (await review()).review
  assert.equal((await publish(confirmed.token)).published.held, false)
  assert.equal(submitted.handle, 'author')
  assert.equal(submitted.visibility, 'private')
  assert.equal('notes' in submitted, false)
  await assert.rejects(publish(confirmed.token), { code: 'conflict' })
  existing = true
  const update = async () => {
    const { review: proposal } = await review()
    return call('themePackagePublish', {
      review: proposal.token,
      confirmed: true,
      notes: 'Improved colors',
    })
  }
  assert.equal((await update()).published.held, true)
  assert.equal(submitted.notes, 'Improved colors')
  assert.equal('visibility' in submitted, false)
  refused = true
  assert.deepEqual(await update(), { issue: 'market-publish' })
  assert.equal(staged.size, 0)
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
  // Cancelling a review opened directly from a local, unchanged theme frees
  // the checked snapshot even though there is no preceding export ticket.
  checkedZip = undefined
  const direct = await call('themePackageReview', { confirmed: true })
  assert.equal(direct.review.version, version)
  assert.deepEqual(await call('themePackageRelease', { ticket: direct.review.token }), {
    released: true,
  })
  await assert.rejects(
    call('themePackagePublish', {
      review: direct.review.token,
      confirmed: true,
      notes: 'obsolete',
    }),
    { code: 'conflict' },
  )
  assert.equal(typeof manifest.sounds.approval, 'number')
  console.log(
    'Native theme packages, exact export bytes, isolated review, stale confirmation and reinstall passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true })
}
