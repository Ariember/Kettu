// Every request is served by an in-memory vault. The account, keys and
// alternate backend are fixtures in the suite's own temporary directory.
import assert from 'node:assert/strict'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { runnerImport } from './host-import.mjs'

export async function verifyVaultReset({ root, fakeSettings, cipher, keyFileName }) {
  const entry = '\0virtual:sync-reset'
  const {
    module: {
      LiveConfigSync,
      registerReset,
      createOfficialSyncBackend,
      projectWireSyncSnapshot,
      OFFICIAL_SYNC_ORIGIN,
    },
  } = await runnerImport(entry, {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    plugins: [
      {
        name: 'reset-fixtures',
        resolveId(source) {
          return source === entry ? entry : null
        },
        load(id) {
          if (id !== entry) return null
          return ['live-config-sync.ts', 'live-sync-reset.ts', 'live-account-sync.ts']
            .map(
              (file) =>
                'export * from ' +
                JSON.stringify(path.resolve(import.meta.dirname, file).replaceAll('\\', '/')),
            )
            .join('\n')
        },
      },
    ],
  })

  for (const scenario of [
    'success',
    'paused',
    'stale-before-send',
    'unauthorized',
    'offline',
    'malformed',
    'new-key',
  ]) {
    const profile = path.join(root, 'vault-reset-' + scenario)
    const settings = fakeSettings()
    const originalSettings = settings.snapshot()
    const owner = 'reset-test-owner'
    const keyPath = path.join(profile, 'sync', keyFileName(owner))
    const otherKeyPath = path.join(profile, 'sync', keyFileName('other-fixture-account'))
    await mkdir(profile)
    let account = owner
    let device = 'synthetic-device'
    let alternate = false
    let now = 1723000000000
    let posts = 0
    let statusReads = 0
    let beforeLastCheck = false
    const remote = {
      enabled: true,
      vaultGeneration: 7,
      cursor: 0,
      usedBytes: 0,
      quotaBytes: 1048576,
      itemCount: 0,
    }
    const request = async (url, init) => {
      assert.equal(init.redirect, 'error')
      assert.equal(new Headers(init.headers).get('Authorization'), 'Bearer fake-session-token')
      if (url === OFFICIAL_SYNC_ORIGIN + '/api/v1/sync/status') {
        assert.equal(init.method, 'GET')
        statusReads++
        if (beforeLastCheck && scenario === 'stale-before-send' && statusReads === 2)
          remote.cursor++
        return Response.json(remote)
      }
      if (url === OFFICIAL_SYNC_ORIGIN + '/api/v1/sync/items?since=0') {
        assert.equal(init.method, 'GET')
        return Response.json({ vaultGeneration: remote.vaultGeneration, nextCursor: 0, items: [] })
      }
      assert.equal(url, OFFICIAL_SYNC_ORIGIN + '/api/v1/sync/reset')
      assert.equal(init.method, 'POST')
      assert.equal(init.body, undefined)
      posts++
      if (scenario === 'offline') throw new Error('synthetic sensitive network failure')
      if (scenario === 'unauthorized') return new Response(null, { status: 401 })
      if (scenario === 'malformed') return Response.json({ usedBytes: 0 })
      if (scenario === 'new-key')
        await writeFile(keyPath, 'synthetic concurrent externally replaced key')
      remote.vaultGeneration++
      remote.itemCount = 0
      remote.cursor = 0
      remote.usedBytes = 0
      return Response.json({ vaultGeneration: remote.vaultGeneration, usedBytes: remote.usedBytes })
    }
    const options = {
      profile,
      cloud: () => true,
      accountId: () => account,
      deviceId: async () => device,
      settings,
      cipher,
      now: () => now,
      ready: async () => {},
      copyRecoveryCode: async () => assert.fail('clipboard is never used for reset'),
      backend(deviceId, accountId, signal) {
        const backend = createOfficialSyncBackend({
          deviceId,
          accountId,
          signal,
          isActive: () => accountId === account,
          async withAccessToken(call, refused) {
            try {
              return await call('fake-session-token')
            } catch (error) {
              if (refused(error)) return call('fake-session-token')
              throw error
            }
          },
          request,
        })
        if (!alternate) return backend
        const other = { ...backend, id: 'another-backend' }
        registerReset(other, async () => assert.fail('no authority on alternate backend'))
        return other
      },
    }

    const sync = new LiveConfigSync(options)
    const action = (name, snapshot, fields = {}) =>
      sync.handle({
        action: name,
        revision: snapshot.revision,
        confirmed: true,
        ...fields,
      })
    const status = () => sync.handle({ action: 'syncStatus' })
    const review = (snapshot) => action('syncResetReview', snapshot)
    const confirm = (snapshot) => action('syncResetVault', snapshot)
    const conflict = { name: 'PreviewError', code: 'conflict' }

    try {
      const absent = await status()
      await assert.rejects(() => review(absent), { code: 'operation_restricted' })
      const created = await action('syncCreate', absent)
      assert.equal(created.hasKey, true)
      const preferences = {
        ...created.preferences,
        enabled: true,
        settings: false,
        relayPush: false,
        clientPrefs: false,
        layout: false,
        usage: false,
        terminal: false,
      }
      const active = await action('syncConfigure', created, { preferences })
      assert.equal(active.preferences.enabled, true)
      if (scenario === 'paused') {
        const pausedSnap = await action('syncConfigure', active, {
          preferences: { ...preferences, enabled: false },
        })
        assert.equal(pausedSnap.preferences.enabled, false)
        await assert.rejects(() => confirm(pausedSnap), conflict)
      } else {
        await assert.rejects(() => confirm(active), conflict)
      }
      await writeFile(otherKeyPath, 'other-account-synthetic')
      const originalKey = await readFile(keyPath)
      Object.assign(remote, { usedBytes: 59, cursor: 3, itemCount: 2 })

      if (scenario === 'success') {
        for (const field of ['cursor', 'itemCount', 'usedBytes', 'vaultGeneration']) {
          const reviewed = await review(await status())
          remote[field]++
          await assert.rejects(() => confirm(reviewed), conflict)
          remote[field]--
          await assert.rejects(() => confirm(reviewed), conflict)
        }
        for (const change of [
          'device',
          'account',
          'alternate',
          'expired',
          'clock',
          'cancel',
          'invalidated',
        ]) {
          const reviewed = await review(await status())
          const originalNow = now
          if (change === 'account') account = 'different-owner'
          if (change === 'device') device += '-changed'
          if (change === 'alternate') alternate = true
          if (change === 'expired') now += 60000
          if (change === 'clock') now--
          if (change === 'cancel') await status()
          if (change === 'invalidated') sync.invalidate()
          await assert.rejects(() => confirm(reviewed), conflict)
          now = originalNow
          account = owner
          alternate = false
          device = 'synthetic-device'
          await assert.rejects(() => confirm(reviewed), conflict)
        }
        assert.equal(posts, 0)
        assert.equal((await status()).preferences.enabled, true)
      }
      const reviewed = projectWireSyncSnapshot(await review(await status()))
      assert.equal(reviewed.resetReview, true)
      assert.equal(reviewed.usedBytes, remote.usedBytes)
      assert.equal(posts, 0)
      assert.ok(!JSON.stringify(reviewed).includes(owner))
      assert.ok(!JSON.stringify(reviewed).includes(device))
      assert.deepEqual(await readFile(keyPath), originalKey)
      statusReads = 0
      beforeLastCheck = true
      const answer = projectWireSyncSnapshot(await confirm(reviewed))
      assert.equal(statusReads, 2)
      assert.equal(posts, scenario === 'stale-before-send' ? 0 : 1)
      assert.ok(!JSON.stringify(answer).includes('sensitive'))
      await assert.rejects(() => confirm(reviewed), conflict)
      assert.equal(posts, scenario === 'stale-before-send' ? 0 : 1)
      if (scenario === 'success' || scenario === 'paused') {
        assert.equal(answer.state, 'no-key')
        assert.equal(answer.hasKey, false)
        assert.equal(answer.resetCompleted, true)
        assert.equal(remote.itemCount, 0)
        await assert.rejects(() => readFile(keyPath), { code: 'ENOENT' })
      } else {
        assert.equal(answer.resetCompleted, undefined)
        assert.equal(
          answer.problem,
          scenario === 'new-key'
            ? 'reset-local'
            : scenario === 'stale-before-send'
              ? 'reset-cancelled'
              : 'reset-unknown',
        )
        assert.equal(answer.preferences.enabled, false)
        if (scenario === 'new-key')
          assert.equal(
            await readFile(keyPath, 'utf8'),
            'synthetic concurrent externally replaced key',
          )
        else assert.deepEqual(await readFile(keyPath), originalKey)
      }
      assert.equal(await readFile(otherKeyPath, 'utf8'), 'other-account-synthetic')
      assert.deepEqual(settings.snapshot(), originalSettings)
      assert.equal(settings.appliedPatches.length, 0)
    } finally {
      await sync.close()
    }
    const restarted = new LiveConfigSync(options)
    try {
      const snapshot = await restarted.handle({ action: 'syncStatus' })
      if (scenario === 'success' || scenario === 'paused') assert.equal(snapshot.state, 'no-key')
      else if (scenario === 'new-key') assert.equal(snapshot.state, 'error')
      else assert.equal(snapshot.preferences.enabled, false)
      assert.equal(snapshot.resetReview, undefined)
      assert.equal(posts, scenario === 'stale-before-send' ? 0 : 1)
    } finally {
      await restarted.close()
    }
  }
  return { LiveConfigSync, registerReset }
}
