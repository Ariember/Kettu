// All responses are synthetic. No user profile, repository or network access.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm, writeFile, link } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { mock } from 'node:test'
import { runnerImport } from './host-import.mjs'

const {
  module: { InstalledReleaseNotes },
} = await runnerImport(join(import.meta.dirname, 'live-release-notes.ts'), {
  configFile: false,
  envDir: false,
  logLevel: 'silent',
  resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
})

const profile = await mkdtemp(join(tmpdir(), 'kettu-release-notes-'))
const body = [
  '## What changed',
  '',
  '### Highlight',
  '**Private workspace**',
  'Saved locally.',
  '',
  '### New',
  '- **Settings** Theme picker: [Choose](https://invalid.example/hidden) a theme (#42)',
  '',
  '### Fixed',
  '- **Updates** Version label no longer overflows (#56)',
  '',
  '## 中文',
  '',
  '### 本次重点',
  '**本地工作区**',
  '保存在本机。',
  '',
  '### 新功能',
  '- **设置** 主题菜单：选择主题 (#42)',
  '',
  '### 修复',
  '- **更新** 版本号不再溢出 (#56)',
].join('\n')
const request = { action: 'releaseNotes' }
const refresh = { ...request, refresh: true }
const reply = () =>
  Response.json(
    {
      tag_name: 'v1.0.1',
      body,
      published_at: '2026-12-01T00:00:00Z',
      html_url: 'https://invalid.example/unsafe',
    },
    { headers: { etag: '"notes"' } },
  )
try {
  const calls = []
  const fetch = async (url, init) => {
    calls.push(url)
    assert.equal(init.redirect, 'error')
    assert.equal(init.credentials, 'omit')
    assert.equal(init.headers.has('authorization'), false)
    return reply()
  }
  const dev = new InstalledReleaseNotes(profile, {}, '0.0.0', fetch)
  assert.deepEqual(await dev.handle(request, 'en'), { version: '0.0.0', development: true })
  const notes = new InstalledReleaseNotes(profile, {}, '1.0.1', fetch)
  await assert.rejects(notes.handle({ ...request, url: 'https://invalid.example' }, 'en'), {
    code: 'unexpected_field',
  })
  await assert.rejects(notes.handle({ ...request, version: '1.2.3' }, 'en'), {
    code: 'unexpected_field',
  })
  await assert.rejects(notes.handle({ ...request, refresh: 'true' }, 'en'), {
    code: 'invalid_request',
  })
  assert.equal(calls.length, 0)
  const release = await notes.handle(request, 'en')
  assert.equal(release.highlight.title, 'Private workspace')
  assert.deepEqual(
    release.items.map((item) => item.category),
    ['added', 'fixed'],
  )
  assert.deepEqual(release.items[0].prs, [42])
  assert(!JSON.stringify(release).includes('invalid.example'))
  notes.close()
  const restored = new InstalledReleaseNotes(profile, {}, '1.0.1', fetch)
  const zh = await restored.handle(request, 'zh-CN')
  assert.equal(zh.highlight.title, '本地工作区')
  assert.equal(zh.items[0].area, '设置')
  assert.equal(zh.stale, false)
  assert.deepEqual(calls, ['https://api.github.com/repos/Ariember/Oinas/releases/tags/v1.0.1'])
  const offline = new InstalledReleaseNotes(profile, {}, '1.0.1', async () => {
    throw new Error('private-canary')
  })
  const saved = await offline.handle(refresh, 'en')
  assert.equal(saved.stale, true)
  assert(!JSON.stringify(saved).includes('private-canary'))

  const start = 1_800_000_000_000
  for (const [status, headers, wait] of [
    [429, { 'retry-after': '5' }, 5_000],
    [429, {}, 60_000],
    [429, { 'retry-after': '7200' }, 3_600_000],
    [403, { 'x-ratelimit-remaining': '0', 'x-ratelimit-reset': String(start / 1000 + 3) }, 3_000],
    [403, {}, 0],
  ]) {
    let now = start
    let attempts = 0
    const clock = mock.method(Date, 'now', () => now)
    const limited = new InstalledReleaseNotes(profile, {}, '1.0.2', async () => {
      attempts++
      return new Response(null, { status, headers })
    })
    try {
      await assert.rejects(limited.handle(refresh, 'en'), { code: 'request_failed' })
      if (wait > 0) {
        now = start + wait - 1
        await assert.rejects(limited.handle(refresh, 'en'), { code: 'request_failed' })
        assert.equal(attempts, 1)
      }
      now = start + wait
      await assert.rejects(limited.handle(refresh, 'en'), { code: 'request_failed' })
      assert.equal(attempts, 2)
    } finally {
      clock.mock.restore()
      limited.close()
    }
  }

  for (const response of [
    () => reply(), // a different version
    () => new Response('bad', { status: 500 }),
    () => new Response('{'),
    () => Response.json({ tag_name: 'v1.0.2', body: 'x'.repeat(512 * 1024 + 1) }),
    () => new Response('x', { headers: { 'content-length': '2500000' } }),
  ]) {
    const broken = new InstalledReleaseNotes(profile, {}, '1.0.2', async () => response())
    await assert.rejects(broken.handle(request, 'en'), { code: 'request_failed' })
  }
  const started = Promise.withResolvers()
  const late = Promise.withResolvers()
  const pending = new InstalledReleaseNotes(profile, {}, '1.0.1', async () => {
    started.resolve()
    return late.promise
  })
  const result = pending.handle(refresh, 'en')
  await started.promise
  pending.close()
  late.resolve(reply())
  await assert.rejects(result, { code: 'conflict' })

  const unsafeProfile = await mkdtemp(join(profile, 'linked-'))
  const source = join(profile, 'unsafe')
  await writeFile(source, '{}')
  await link(source, join(unsafeProfile, 'release-notes-cache.json'))
  const linked = new InstalledReleaseNotes(unsafeProfile, {}, '1.0.1', fetch)
  await assert.rejects(linked.handle(request, 'en'))
  assert.equal(calls.length, 1)
  console.log('Installed release notes, locale, cache, bounds and cancellation passed.')
} finally {
  await rm(profile, { recursive: true, force: true, maxRetries: 3 })
}
