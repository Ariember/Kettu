import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdtemp, rm, readFile, link } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

export async function verifyLiveArtifactSharing({ LiveArtifactSharing, sharingSnapshot }) {
  const token = 'abc-ExampleOnly-1234567890'
  const key = 'a'.repeat(32)
  const other = 'b'.repeat(32)
  const events = []
  const calls = []
  const status = {
    kettu: { account: { email: 'private@example.invalid' }, storage: null },
    cloudflare: { accountId: key, subdomain: 'studio', plainText: false },
    auto: { notice: false, enabled: false, blocked: [] },
    published: [
      {
        id: 'private-id',
        url: 'https://example.invalid/p',
        target: 'kettu',
        version: 7,
        publishedAt: 23,
        otherAccount: false,
        accountEmail: 'private@example.invalid',
        code: 'q7r9',
      },
    ],
  }
  const safe = (value) => {
    const output = JSON.stringify(value)
    for (const secret of ['private-id', 'q7r9', 'private@example.invalid', token, key, other]) {
      assert(!output.includes(secret))
    }
    return value
  }
  const summary = safe(sharingSnapshot(status))
  assert.equal(summary.published[0].url, 'https://example.invalid/p')
  assert.equal(
    summary.published[0].artifactDigest,
    createHash('sha256').update(status.published[0].id).digest('hex'),
  )
  assert.equal(summary.signedIn, true)
  for (const url of [
    'https://example.invalid/p?auth=secret',
    'https://user:pass@example.invalid',
    'javascript:void(0)',
  ]) {
    assert.throws(
      () => sharingSnapshot({ ...status, published: [{ ...status.published[0], url }] }),
      { code: 'operation_restricted' },
    )
  }
  const profile = await mkdtemp(join(tmpdir(), 'kettu-publish-test-'))
  let enabled = true
  const account = {
    sharingAccess: async () => ({
      account: () => null,
      base: 'https://example.invalid',
      withToken: () => assert.fail(),
    }),
    onRelayAccountChange: () => () => {},
  }
  let clock = 1_000_000
  const options = {
    now: () => clock,
    account: () => account,
    cipher: {
      available: async () => enabled,
      plainText: () => false,
      encrypt: async (value) => Buffer.from(value.split('').reverse().join('')),
      decrypt: async (bytes) => ({ result: bytes.toString().split('').reverse().join('') }),
    },
    host: { artifacts: async () => [], content: async () => ({ kind: 'not_found' }) },
    fetch: async (url, init) => {
      assert.equal(new URL(url).origin, 'https://api.cloudflare.com')
      assert.equal(init.redirect, 'error')
      assert.equal(init.method, 'GET')
      assert.ok(!url.includes(token))
      calls.push(true)
      const result = url.includes('/workers/subdomain')
        ? { subdomain: url.includes(key) ? 'alpha' : 'beta' }
        : [
            { name: 'A', id: key },
            { name: 'B', id: other },
          ]
      return Response.json({ success: true, result })
    },
  }
  const ctx = {
    profile,
    emit: (_row, value) => events.push(safe(value)),
    cloud: () => false,
    locale: () => 'en',
  }
  const host = new LiveArtifactSharing(ctx, options)
  const command = (data) => host.handle(data).then(safe)
  try {
    await host.resume()
    assert.deepEqual(calls, [])
    const initial = await command({ action: 'artifactSharing' })
    assert.equal(initial.status.enabled, false)
    await assert.rejects(() => command({ action: 'setArtifactAuto', value: true }), {
      code: 'operation_restricted',
    })
    await assert.rejects(() => command({ action: 'connectCloudflare', token, accountId: key }), {
      code: 'unexpected_field',
    })
    await assert.rejects(
      () =>
        command({ action: 'unpublishArtifact', url: 'https://example.invalid', confirmed: true }),
      { code: 'unexpected_field' },
    )
    await assert.rejects(() => command({ action: 'copyPublished', key: 'invalid' }), {
      code: 'conflict',
    })
    assert.equal(
      (await command({ action: 'connectCloudflare', token: 'invalid space' })).failed,
      'invalid_token',
    )
    enabled = false
    assert.equal((await command({ action: 'connectCloudflare', token })).failed, 'encryption')
    assert.deepEqual(calls, [])
    enabled = true
    const choices = await command({ action: 'connectCloudflare', token })
    assert.deepEqual(
      choices.choices.map((item) => item.subdomain),
      ['alpha', 'beta'],
    )
    await assert.rejects(
      () => command({ action: 'connectCloudflare', token: 'changed', index: 1 }),
      { code: 'conflict' },
    )
    clock += 120_000
    await assert.rejects(() => command({ action: 'connectCloudflare', token, index: 1 }), {
      code: 'conflict',
    })
    await command({ action: 'connectCloudflare', token })
    const connected = await command({ action: 'connectCloudflare', token, index: 1 })
    assert.equal(connected.status.cloudflare.subdomain, 'beta')
    const file = join(profile, 'published-artifacts.json')
    assert(!(await readFile(file, 'utf8')).includes(token))
    await assert.rejects(
      () => command({ action: 'removeCloudflare', confirmed: true, subdomain: 'different' }),
      { code: 'conflict' },
    )
    await assert.rejects(
      () => command({ action: 'removeCloudflare', confirmed: false, subdomain: 'beta' }),
      { code: 'conflict' },
    )
    const removed = await command({
      action: 'removeCloudflare',
      confirmed: true,
      subdomain: 'beta',
    })
    assert.equal(removed.status.cloudflare, null)
    assert.equal(events.at(-1).status.cloudflare, null)
    await link(file, file + '.link')
    await assert.rejects(() => command({ action: 'artifactSharing' }), {
      code: 'operation_restricted',
    })
    await host.close()
    await assert.rejects(() => command({ action: 'artifactSharing' }), {
      code: 'operation_restricted',
    })
  } finally {
    await host.close()
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }

  // Only an explicit response to this account's current notice can release a held upload.
  const root = await mkdtemp(join(tmpdir(), 'kettu-autopublish-test-'))
  let active = key
  let changed
  let created = clock + 1000
  let articles = true
  const requests = []
  const access = {
    sharingAccess: async () => ({
      account: () => ({ id: active, email: 'private@example.invalid' }),
      base: 'https://example.invalid',
      withToken: (callback) => callback(token),
    }),
    onRelayAccountChange: (listener) => {
      changed = listener
      return () => {
        changed = undefined
      }
    },
  }
  const publisher = new LiveArtifactSharing(
    { ...ctx, profile: root, cloud: () => true },
    {
      ...options,
      account: () => access,
      fetch: async (url, init) => {
        assert.equal(new URL(url).origin, 'https://example.invalid')
        requests.push(init.method ?? 'GET')
        return Response.json({ pages: [], usage: { bytes: 0, limit: 100 } })
      },
      host: {
        artifacts: async () => {
          // Advance the service's own clock before it evaluates the settle delay.
          clock = Math.max(clock, created + 20_000)
          return articles
            ? [
                {
                  id: 'art_' + 'A'.repeat(26),
                  version: 1,
                  createdAt: created,
                  updatedAt: created,
                  deleted: false,
                },
              ]
            : []
        },
        content: async () => assert.fail('No artifact should have been read'),
      },
    },
  )
  const auto = (value = true, fields = {}) =>
    publisher.handle({ action: 'setArtifactAuto', value, ...fields }).then(safe)
  const prompt = async () => {
    events.length = 0
    created = clock + 1000
    await auto(false)
    await auto()
    for (let i = 0; i < 100 && !events.at(-1)?.status?.notice; i++) {
      await new Promise((resolve) => setTimeout(resolve, 2))
    }
    const current = await publisher.handle({ action: 'artifactSharing' }).then(safe)
    assert.equal(current.status.notice, true)
    assert.equal(typeof current.status.approval, 'string')
    return current.status.approval
  }
  try {
    await assert.rejects(() => auto(true, { confirmed: true }), { code: 'operation_restricted' })
    const stale = await prompt()
    await assert.rejects(() => auto(), { code: 'operation_restricted' })
    active = other
    changed()
    const current = await prompt()
    assert.notEqual(current, stale)
    await assert.rejects(() => auto(true, { confirmed: true, approval: stale }), {
      code: 'operation_restricted',
    })
    clock += 300_000
    await assert.rejects(() => auto(true, { confirmed: true, approval: current }), {
      code: 'operation_restricted',
    })
    const renewed = (await publisher.handle({ action: 'artifactSharing' }).then(safe)).status
      .approval
    assert.notEqual(renewed, current)
    const decline = await auto(false, { confirmed: false, approval: renewed })
    assert.equal(decline.status.enabled, false)
    const last = await prompt()
    articles = false
    const consent = { confirmed: true, approval: last }
    const accepted = await auto(true, consent)
    assert.equal(accepted.status.notice, false)
    assert.equal(accepted.status.enabled, true)
    await assert.rejects(() => auto(true, consent), { code: 'operation_restricted' })
    assert.ok(requests.length > 0 && requests.every((method) => method === 'GET'))
  } finally {
    await publisher.close()
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-artifact-sharing.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveArtifactSharing(module)
  console.log('Live artifact sharing checks passed.')
}
