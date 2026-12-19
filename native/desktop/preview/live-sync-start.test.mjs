// Fresh onboarding can grant only the ordinary domains the dialog offers.
// These fixtures never touch an actual vault, account, keystore or clipboard.
import assert from 'node:assert/strict'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { createHash } from 'node:crypto'
import path from 'node:path'

export async function verifyFreshSync({
  root,
  fakeSettings,
  cipher,
  keyFileName,
  LiveConfigSync,
  FakeVault,
}) {
  for (const scene of [
    'desktop',
    'mobile',
    'legacy',
    'occupied',
    'generation',
    'account',
    'backend',
  ]) {
    const profile = path.join(root, 'first-device-' + scene)
    await mkdir(profile)
    const vault = new FakeVault()
    const account = 'first-device-owner'
    const key = path.join(profile, 'sync', keyFileName(account))
    let selected = account
    let ownerBackend = 'default-store'
    let copied = 0
    let listening = 0
    if (scene === 'legacy') {
      const folder = path.join(
        profile,
        'sync',
        'accounts',
        createHash('sha256').update(account).digest('hex').slice(0, 32),
      )
      await mkdir(folder, { recursive: true })
      const preferences = {
        enabled: false,
        settings: true,
        clientPrefs: false,
        layout: false,
        usage: false,
        terminal: false,
        relayPush: false,
      }
      const sealed = await cipher.encrypt(
        JSON.stringify({ version: 1, accountId: account, preferences }),
      )
      await writeFile(
        path.join(folder, 'desktop-preferences.json'),
        JSON.stringify({ sealed: sealed.toString('base64') }),
      )
    }
    const deps = {
      profile,
      cloud: () => true,
      accountId: () => selected,
      deviceId: async () => 'starter-device',
      settings: fakeSettings(),
      ready: async () => {},
      cipher,
      publish: () => {},
      initialRelayPush: () => scene !== 'mobile',
      relay: {
        listen() {
          listening++
          return () => {
            listening--
          }
        },
        sender: () => undefined,
      },
      copyRecoveryCode: async (code) => {
        copied++
        assert.ok(code.length > 20)
      },
      backend: (_device, owner, signal) => {
        assert.equal(owner, account)
        const backend = vault.createBackend(signal)
        backend.id = ownerBackend
        const list = backend.list
        backend.list = async (params) => {
          const page = await list(params)
          if (scene === 'generation') vault.vaultGeneration++
          if (scene === 'backend') ownerBackend = 'changed-store'
          if (scene === 'account') selected = 'another-owner'
          return page
        }
        return backend
      },
    }
    const service = new LiveConfigSync(deps)
    const status = () => service.handle({ action: 'syncStatus' })
    const starter = { settings: scene !== 'mobile', clientPrefs: scene === 'mobile', themes: false }
    const run = (state, scope) =>
      service.handle({
        action: 'syncEnableFresh',
        starter: scope,
        confirmed: true,
        revision: state.revision,
      })
    try {
      const before = await status()
      assert.equal(before.state, 'no-key')
      assert.equal(before.freshThemes, false)
      assert.equal(vault.statusCalls, 0)
      for (const invalid of [
        { ...starter, secrets: true },
        { ...starter, sshBookmarks: true },
        { ...starter, autoTrustHandoff: true },
        { ...starter, relayPush: true },
        { ...starter, settings: 'yes' },
        { settings: false, clientPrefs: false, themes: false },
      ])
        await assert.rejects(() => run(before, invalid), { code: 'invalid_request' })
      await assert.rejects(() => run(before, { ...starter, themes: true }), {
        code: 'operation_restricted',
      })
      assert.equal(vault.statusCalls, 0)
      if (scene === 'occupied') vault.seed('settings', 'general', new Uint8Array([1, 2, 3]))
      if (scene === 'account') {
        await assert.rejects(() => run(before, starter), { code: 'operation_restricted' })
      } else {
        const answer = await run(before, starter)
        assert.equal(copied, 0, 'creating the key never places it on the clipboard')
        assert.ok(!JSON.stringify(answer).includes('KTSK-'))
        if (scene === 'desktop' || scene === 'mobile' || scene === 'legacy') {
          assert.equal(answer.state, 'ready', JSON.stringify(answer))
          assert.equal(answer.hasKey, true)
          assert.equal(answer.preferences.enabled, true)
          assert.equal(answer.preferences.collections, undefined)
          assert.equal(answer.preferences.autoTrustHandoff, scene !== 'legacy')
          assert.equal(answer.preferences.executableGate, scene === 'legacy')
          assert.equal(answer.preferences.relayPush, scene === 'desktop')
          assert.equal(listening, Number(scene === 'desktop'))
          const uploaded = [...vault.items.values()]
          assert.ok(uploaded.length)
          assert.ok(
            uploaded.every(
              (item) => item.domain === (scene === 'mobile' ? 'client-prefs' : 'settings'),
            ),
          )
          const bytes = await readFile(key)
          const count = vault.putCalls
          await assert.rejects(() => run(before, starter), { code: 'conflict' })
          const already = await run(answer, starter)
          assert.equal(already.problem, 'key')
          assert.deepEqual(await readFile(key), bytes)
          assert.equal(vault.putCalls, count)
          const result = await service.handle({
            action: 'syncCopy',
            confirmed: true,
            revision: already.revision,
          })
          assert.equal(result.copied, true)
          assert.equal(copied, 1)
          assert.ok(!JSON.stringify(result).includes('KTSK-'))
          await service.close()
          assert.equal(listening, 0)
          const restarted = new LiveConfigSync(deps)
          try {
            const local = await restarted.handle({ action: 'syncStatus' })
            assert.equal(local.preferences.enabled, true)
            assert.equal(local.preferences.settings, starter.settings)
            assert.equal(local.preferences.clientPrefs, starter.clientPrefs)
            assert.equal(local.preferences.autoTrustHandoff, scene !== 'legacy')
            assert.equal(local.preferences.executableGate, scene === 'legacy')
            assert.equal(local.preferences.relayPush, scene === 'desktop')
            assert.equal(listening, Number(scene === 'desktop'))
            assert.equal(vault.putCalls, count)
          } finally {
            await restarted.close()
          }
          continue
        }
        assert.equal(answer.problem, scene === 'occupied' ? 'vault-not-empty' : 'generation')
        assert.equal(answer.hasKey, false)
      }
      assert.equal(vault.putCalls, 0)
      assert.equal(copied, 0)
      await assert.rejects(() => readFile(key), { code: 'ENOENT' })
    } finally {
      await service.close()
    }
  }
}
