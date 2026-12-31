// Isolated verification for LiveConfigSync using temporary profiles, mock cipher,
// fake SyncStorageBackend, fake clipboard, and fake LiveSettings only.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { verifyWorkspaceSync } from './live-sync-workspace.test.mjs'
import { verifyRelaySync } from './live-sync-relay.test.mjs'
import { verifyBackendPicker } from './live-sync-backends.test.mjs'
import { verifyVaultReset } from './live-sync-reset.test.mjs'
import { verifyFreshSync } from './live-sync-start.test.mjs'
import { verifyHandoff } from './live-sync-handoff.test.mjs'

const ALLOWED_SNAPSHOT_KEYS = new Set([
  'action',
  'revision',
  'state',
  'hasKey',
  'lastSyncAt',
  'pulled',
  'pushed',
  'backupCount',
  'backups',
  'usedBytes',
  'quotaBytes',
  'rolledBack',
  'clientConflict',
  'problem',
  'copied',
])

const SECRET_CANARY = 'secret-canary-never-leak-9f8e7d'

function keyFileName(accountId) {
  const hash = createHash('sha256').update(accountId).digest('hex').slice(0, 16)
  return `sync-key-${hash}.json`
}

function accountHashDir(accountId) {
  return createHash('sha256').update(accountId).digest('hex').slice(0, 32)
}

function verifyWireSnapshot(snap, forbiddenSubstrings = []) {
  assert.equal(typeof snap, 'object')
  assert.ok(snap !== null && !Array.isArray(snap))
  assert.equal(snap.action, 'sync')
  assert.equal(typeof snap.revision, 'number')
  assert.ok(Number.isSafeInteger(snap.revision) && snap.revision >= 1)
  assert.equal(typeof snap.hasKey, 'boolean')
  for (const key of Object.keys(snap)) {
    assert.ok(ALLOWED_SNAPSHOT_KEYS.has(key), `Unexpected snapshot key: ${key}`)
  }
  if (snap.backups) {
    assert.equal(snap.backups.length, snap.backupCount)
    for (const backup of snap.backups) {
      assert.deepEqual(Object.keys(backup).sort(), ['createdAt', 'sizeBytes'])
      assert.ok(Number.isSafeInteger(backup.createdAt) && backup.createdAt >= 0)
      assert.ok(Number.isSafeInteger(backup.sizeBytes) && backup.sizeBytes >= 0)
    }
  }
  const serialized = JSON.stringify(snap)
  assert.ok(!serialized.includes('KTSK-'), 'Snapshot leaked recovery code prefix')
  assert.ok(!serialized.includes(SECRET_CANARY), 'Snapshot leaked secret canary')
  for (const forbidden of forbiddenSubstrings) {
    if (forbidden) {
      assert.ok(!serialized.includes(forbidden), `Snapshot leaked forbidden token: ${forbidden}`)
    }
  }
  return snap
}

function createMockCipher() {
  const state = {
    available: true,
    plainText: false,
    failEncrypt: false,
    failDecrypt: false,
    encryptCalls: 0,
    decryptCalls: 0,
  }
  const prefix = Buffer.from('MOCKENC1:', 'utf8')
  const cipher = {
    async available() {
      return state.available
    },
    plainText() {
      return state.plainText
    },
    async encrypt(value) {
      state.encryptCalls += 1
      if (state.failEncrypt) throw new Error(`cipher encrypt failure ${SECRET_CANARY}`)
      const payload = Buffer.from(value, 'utf8')
      const xored = Buffer.alloc(payload.length)
      for (let i = 0; i < payload.length; i += 1) {
        xored[i] = payload[i] ^ 0x5a
      }
      return Buffer.concat([prefix, xored])
    },
    async decrypt(value) {
      state.decryptCalls += 1
      if (state.failDecrypt) throw new Error(`cipher decrypt failure ${SECRET_CANARY}`)
      if (!Buffer.isBuffer(value) || value.length <= prefix.length) {
        throw new Error(`cipher bad envelope ${SECRET_CANARY}`)
      }
      if (!value.subarray(0, prefix.length).equals(prefix)) {
        throw new Error(`cipher bad header ${SECRET_CANARY}`)
      }
      const body = value.subarray(prefix.length)
      const plain = Buffer.alloc(body.length)
      for (let i = 0; i < body.length; i += 1) {
        plain[i] = body[i] ^ 0x5a
      }
      return { result: plain.toString('utf8'), shouldReEncrypt: false }
    },
  }
  return { cipher, state }
}

class FakeVault {
  constructor() {
    this.vaultGeneration = 1
    this.cursor = 0
    this.items = new Map()
    this.proRequired = false
    this.forcePutReason = null
    this.throwOnCall = null
    this.listGate = null
    this.resetCalls = 0
    this.putCalls = 0
    this.getCalls = 0
    this.statusCalls = 0
    this.listCalls = 0
    this.lastSignal = null
  }

  seed(domain, itemId, ciphertext, schemaVersion = 1, deviceId = 'electron-peer') {
    this.cursor += 1
    const key = `${domain}\0${itemId}`
    const etag = `etag-${this.cursor}`
    const entry = {
      deleted: false,
      domain,
      itemId,
      schemaVersion,
      vaultGeneration: this.vaultGeneration,
      etag,
      revision: this.cursor,
      updatedAt: 1_700_000_000_000 + this.cursor * 1000,
      ciphertext: new Uint8Array(ciphertext),
      deviceId,
    }
    this.items.set(key, entry)
    return entry
  }

  getEntry(domain, itemId) {
    return this.items.get(`${domain}\0${itemId}`) ?? null
  }

  usedBytes() {
    let total = 0
    for (const item of this.items.values()) {
      if (!item.deleted) total += item.ciphertext.byteLength
    }
    return total
  }

  activeCount() {
    let count = 0
    for (const item of this.items.values()) {
      if (!item.deleted) count += 1
    }
    return count
  }

  createBackend(signal) {
    this.lastSignal = signal
    const checkThrow = (method) => {
      if (this.throwOnCall) {
        const err = this.throwOnCall(method, signal)
        if (err) throw err
      }
    }
    return {
      id: 'kettu-cloud',
      status: async () => {
        this.statusCalls += 1
        checkThrow('status')
        if (this.proRequired) {
          return {
            enabled: true,
            proRequired: true,
            vaultGeneration: this.vaultGeneration,
            cursor: this.cursor,
            usedBytes: this.usedBytes(),
            quotaBytes: 1024 * 1024,
            itemCount: this.activeCount(),
          }
        }
        return {
          enabled: true,
          vaultGeneration: this.vaultGeneration,
          cursor: this.cursor,
          usedBytes: this.usedBytes(),
          quotaBytes: 1024 * 1024,
          itemCount: this.activeCount(),
        }
      },
      list: async (params = {}) => {
        this.listCalls += 1
        if (this.listGate) {
          const gate = this.listGate
          this.listGate = null
          gate.entered.resolve()
          await gate.resume.promise
        }
        checkThrow('list')
        const since = params.since ?? 0
        const includeDeleted = Boolean(params.includeDeleted)
        const items = []
        for (const item of this.items.values()) {
          if (params.domain && item.domain !== params.domain) continue
          if (item.revision <= since) continue
          if (!includeDeleted && item.deleted) continue
          items.push({
            domain: item.domain,
            itemId: item.itemId,
            schemaVersion: item.schemaVersion,
            etag: item.etag,
            revision: item.revision,
            updatedAt: item.updatedAt,
            deleted: item.deleted,
            sizeBytes: item.deleted ? 0 : item.ciphertext.byteLength,
            deviceId: item.deviceId,
          })
        }
        return {
          vaultGeneration: this.vaultGeneration,
          nextCursor: this.cursor,
          items,
        }
      },
      get: async (domain, itemId) => {
        this.getCalls += 1
        checkThrow('get')
        const entry = this.items.get(`${domain}\0${itemId}`)
        if (!entry) return null
        if (entry.deleted) {
          return {
            deleted: true,
            revision: entry.revision,
            updatedAt: entry.updatedAt,
            etag: entry.etag,
          }
        }
        return {
          ...entry,
          ciphertext: new Uint8Array(entry.ciphertext),
        }
      },
      put: async (params) => {
        this.putCalls += 1
        checkThrow('put')
        if (this.proRequired) return { ok: false, reason: 'pro_required' }
        if (params.vaultGeneration !== this.vaultGeneration) {
          return {
            ok: false,
            reason: 'vault_generation_mismatch',
            serverGeneration: this.vaultGeneration,
          }
        }
        if (this.forcePutReason === 'etag_mismatch') {
          return { ok: false, reason: 'etag_mismatch', currentEtag: 'etag-conflict' }
        }
        if (this.forcePutReason === 'quota_exceeded') {
          return { ok: false, reason: 'quota_exceeded', usedBytes: 999999, quotaBytes: 100 }
        }
        const key = `${params.domain}\0${params.itemId}`
        const existing = this.items.get(key)
        if (params.ifNoneMatch === '*' && existing && !existing.deleted) {
          return { ok: false, reason: 'etag_mismatch', currentEtag: existing.etag }
        }
        if (params.ifMatch && (!existing || existing.etag !== params.ifMatch)) {
          return { ok: false, reason: 'etag_mismatch', currentEtag: existing?.etag ?? null }
        }
        this.cursor += 1
        const etag = `etag-${this.cursor}`
        const updatedAt = 1_700_000_000_000 + this.cursor * 1000
        this.items.set(key, {
          deleted: false,
          domain: params.domain,
          itemId: params.itemId,
          schemaVersion: params.schemaVersion,
          vaultGeneration: this.vaultGeneration,
          etag,
          revision: this.cursor,
          updatedAt,
          ciphertext: new Uint8Array(params.ciphertext),
          deviceId: params.deviceId ?? null,
        })
        return {
          ok: true,
          etag,
          revision: this.cursor,
          updatedAt,
          vaultGeneration: this.vaultGeneration,
          usedBytes: this.usedBytes(),
        }
      },
      delete: async () => {
        checkThrow('delete')
        return { ok: false, reason: 'not_found' }
      },
      reset: async () => {
        this.resetCalls += 1
        throw new Error('reset must never be called')
      },
    }
  }
}

function createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch) {
  let current = structuredClone(DEFAULT_SETTINGS)
  const appliedPatches = []
  let failNextPatch = null
  return {
    snapshot() {
      return structuredClone(current)
    },
    set(mutate) {
      current = mutate(structuredClone(current))
    },
    failNextApply(error) {
      failNextPatch = error
    },
    appliedPatches,
    async applyExternalPatch(rawPatch) {
      if (failNextPatch) {
        const err = failNextPatch
        failNextPatch = null
        throw err
      }
      const validated = validateSettingsPatch(rawPatch)
      current = mergeSettings(current, validated)
      appliedPatches.push(structuredClone(rawPatch))
      return structuredClone(current)
    },
  }
}

export async function verifyLiveConfigSync(LiveConfigSync, helpers, SAFE_SYNC_SETTINGS_KEYS) {
  const {
    DEFAULT_SETTINGS,
    mergeSettings,
    validateSettingsPatch,
    generateMasterKey,
    encodeRecoveryCode,
    decodeRecoveryCode,
    encryptSyncJson,
    decryptSyncJson,
    SyncBackendError,
    encodeSyncItemId,
    exportPortableWorkspace,
  } = helpers

  if (SAFE_SYNC_SETTINGS_KEYS) {
    const safeSet = new Set(SAFE_SYNC_SETTINGS_KEYS)
    for (const forbidden of [
      'cloud.enabled',
      'general.restoreLastSession',
      'general.strictPermissions',
      'general.sessionTitleConstraints',
      'general.autoResumeAfterUpdate',
      'general.continueAfterLimit',
      'general.autoSwitchAccountOnLimit',
      'thread.confirmLinks',
      'thread.webLinkPreviews',
      'terminal.fontSize',
      'terminal.ctrlCopyPaste',
      'appearance.fonts',
      'appearance.thisComputerName',
      'appearance.powerSaving',
      'appearance.backgroundMotion',
      'appearance.uiSize',
      'usage.turnDisplay',
      'git.backgroundFetch',
      'shortcuts.overrides',
    ]) {
      assert.ok(
        !safeSet.has(forbidden),
        `Forbidden setting in SAFE_SYNC_SETTINGS_KEYS: ${forbidden}`,
      )
    }
  }

  const root = await mkdtemp(path.join(tmpdir(), 'kettu-config-sync-test-'))
  try {
    await verifyFreshSync({
      root,
      LiveConfigSync,
      FakeVault,
      keyFileName,
      fakeSettings: () =>
        createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch),
      cipher: createMockCipher().cipher,
    })
    const resetFixtures = await verifyVaultReset({
      root,
      fakeSettings: () =>
        createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch),
      cipher: createMockCipher().cipher,
      keyFileName,
    })
    await verifyWorkspaceSync({
      root,
      LiveConfigSync,
      fakeSettings: () =>
        createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch),
      vault: new FakeVault(),
      cipher: createMockCipher().cipher,
    })
    await verifyHandoff({
      root,
      settings: createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch),
      vault: new FakeVault(),
      cipher: createMockCipher().cipher,
    })
    await verifyBackendPicker({ root, cipher: createMockCipher().cipher })
    await verifyRelaySync({
      profile: path.join(root, 'PairedDesktop'),
      LiveConfigSync,
      settings: createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch),
      vault: new FakeVault(),
      cipher: createMockCipher().cipher,
      encodeSyncItemId,
      accountHashDir,
      keyFileName,
      encryptSyncJson,
      decryptSyncJson,
    })
    const profile = path.join(root, 'Oinas')
    await mkdir(profile, { recursive: true })

    const accountA = 'acct-alpha-secret-id-001'
    const accountB = 'acct-beta-secret-id-002'
    const deviceId = 'device-gpui-test-001'
    const forbiddenTokens = [accountA, accountB, deviceId, profile]

    const mockCipher = createMockCipher()
    const settings = createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch)
    const vaults = new Map([
      [accountA, new FakeVault()],
      [accountB, new FakeVault()],
    ])

    let cloudEnabled = false
    let currentAccount = null
    let clipboardWrites = []
    let failClipboard = false
    let readyCalls = 0
    let fakeNow = 1_750_000_000_000
    let onBackendCreate = null

    const sync = new LiveConfigSync({
      profile,
      cloud: () => cloudEnabled,
      accountId: () => currentAccount,
      deviceId: async () => deviceId,
      settings,
      ready: async () => {
        readyCalls += 1
      },
      backend: (_devId, acctId, signal) => {
        if (onBackendCreate) onBackendCreate(acctId, signal)
        return vaults.get(acctId).createBackend(signal)
      },
      copyRecoveryCode: async (code, signal) => {
        if (signal.aborted) throw new Error('aborted')
        if (failClipboard) throw new Error(`clipboard failed ${SECRET_CANARY}`)
        clipboardWrites.push(code)
      },
      cipher: mockCipher.cipher,
      now: () => {
        fakeNow += 1000
        return fakeNow
      },
    })

    // 1. Strict request validation.
    for (const [badReq, expectedCode] of [
      [null, 'invalid_request'],
      ['syncStatus', 'invalid_request'],
      [[], 'invalid_request'],
      [{}, 'invalid_request'],
      [{ action: 'syncReset', confirmed: true, revision: 1 }, 'invalid_request'],
      [{ action: 'syncStatus', extra: true }, 'unexpected_field'],
      [
        { action: 'syncCreate', confirmed: true, revision: 1, extras: ['usage'] },
        'unexpected_field',
      ],
      [
        { action: 'syncNow', confirmed: true, revision: 1, extras: ['usage', 'usage'] },
        'invalid_request',
      ],
      [
        { action: 'syncNow', confirmed: true, revision: 1, extras: ['credentials'] },
        'invalid_request',
      ],
      [
        { action: 'syncRollback', confirmed: true, revision: 1, backup: '../data' },
        'invalid_request',
      ],
      [{ action: 'syncRollback', confirmed: true, revision: 1, backup: -1 }, 'invalid_request'],
      [{ action: 'syncRollback', confirmed: true, revision: 1, backup: 10 }, 'invalid_request'],
      [{ action: 'syncCreate', confirmed: false, revision: 1 }, 'invalid_request'],
      [{ action: 'syncCreate', revision: 1 }, 'invalid_request'],
      [{ action: 'syncCreate', confirmed: true }, 'invalid_request'],
      [{ action: 'syncCreate', confirmed: true, revision: 0 }, 'invalid_request'],
      [{ action: 'syncCreate', confirmed: true, revision: 1.5 }, 'invalid_request'],
      [{ action: 'syncCreate', confirmed: true, revision: 1, extra: 1 }, 'unexpected_field'],
      [{ action: 'syncRestore', confirmed: true, revision: 1 }, 'invalid_request'],
      [
        { action: 'syncRestore', confirmed: true, revision: 1, recoveryCode: '   ' },
        'invalid_request',
      ],
      [
        { action: 'syncRestore', confirmed: true, revision: 1, recoveryCode: 'KTSK-\0BAD' },
        'invalid_request',
      ],
      [
        { action: 'syncRestore', confirmed: true, revision: 1, recoveryCode: 'a'.repeat(513) },
        'invalid_request',
      ],
      [
        { action: 'syncNow', confirmed: true, revision: 1, acceptGenerationReset: true },
        'unexpected_field',
      ],
    ]) {
      await assert.rejects(() => sync.handle(badReq), {
        name: 'PreviewError',
        code: expectedCode,
      })
    }

    // Mutation before any syncStatus fails with conflict.
    await assert.rejects(
      () => sync.handle({ action: 'syncCreate', confirmed: true, revision: 1 }),
      {
        name: 'PreviewError',
        code: 'conflict',
      },
    )

    // 2. Precondition states & zero network calls during syncStatus.
    const sCloudOff = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(sCloudOff.state, 'cloud-off')
    assert.equal(sCloudOff.hasKey, false)
    assert.equal(readyCalls, 0)

    cloudEnabled = true
    const sSignedOut = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(sSignedOut.state, 'signed-out')
    assert.equal(sSignedOut.hasKey, false)
    assert.equal(readyCalls, 1)

    currentAccount = accountA
    mockCipher.state.available = false
    const sUnavailable1 = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(sUnavailable1.state, 'unavailable')
    assert.equal(sUnavailable1.hasKey, false)

    // Plaintext-only cipher must also be rejected as unavailable (never write plaintext).
    mockCipher.state.available = true
    mockCipher.state.plainText = true
    const sUnavailable2 = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(sUnavailable2.state, 'unavailable')
    assert.equal(sUnavailable2.hasKey, false)
    mockCipher.state.plainText = false

    const sNoKey = verifyWireSnapshot(await sync.handle({ action: 'syncStatus' }), forbiddenTokens)
    assert.equal(sNoKey.state, 'no-key')
    assert.equal(sNoKey.hasKey, false)
    assert.equal(sNoKey.backupCount, 0)
    assert.equal(vaults.get(accountA).statusCalls, 0)
    assert.equal(vaults.get(accountA).listCalls, 0)

    // Stale revision rejected.
    await assert.rejects(
      () => sync.handle({ action: 'syncCreate', confirmed: true, revision: sCloudOff.revision }),
      { name: 'PreviewError', code: 'conflict' },
    )

    // 3. syncCreate refuses non-empty remote vault (even non-settings domain) and writes no key.
    const vaultA = vaults.get(accountA)
    const peerKey = generateMasterKey()
    const themeBlob = encryptSyncJson({
      masterKey: peerKey,
      accountId: accountA,
      domain: 'themes',
      schemaVersion: 1,
      itemId: 'catppuccin',
      vaultGeneration: 1,
      payload: {
        kind: 'collection_item',
        itemId: 'catppuccin',
        value: { kind: 'catalog', id: 'catppuccin', catalogVersion: '1.0.0' },
        lamport: 1,
        updatedAt: 1_700_000_000_000,
        deviceId: 'electron-peer',
        baseChecksum: null,
      },
    })
    vaultA.seed('themes', 'catppuccin', themeBlob.ciphertext)

    const createNonEmpty = verifyWireSnapshot(
      await sync.handle({ action: 'syncCreate', confirmed: true, revision: sNoKey.revision }),
      forbiddenTokens,
    )
    assert.equal(createNonEmpty.state, 'error')
    assert.equal(createNonEmpty.hasKey, false)
    assert.equal(createNonEmpty.problem, 'vault-not-empty')
    assert.equal(vaultA.putCalls, 0)
    const syncDirContentsAfterReject = await readdir(path.join(profile, 'sync')).catch(() => [])
    assert.equal(syncDirContentsAfterReject.length, 0)

    // 4. syncCreate on empty vault creates encrypted key only, does not auto-sync, does not overwrite.
    vaultA.items.clear()
    vaultA.cursor = 0
    const created = verifyWireSnapshot(
      await sync.handle({
        action: 'syncCreate',
        confirmed: true,
        revision: createNonEmpty.revision,
      }),
      forbiddenTokens,
    )
    assert.equal(created.state, 'ready')
    assert.equal(created.hasKey, true)
    assert.equal(vaultA.putCalls, 0)

    const keyFileA = path.join(profile, 'sync', keyFileName(accountA))
    const rawKeyFileText = await readFile(keyFileA, 'utf8')
    const rawKeyJson = JSON.parse(rawKeyFileText)
    assert.equal(rawKeyJson.version, 1)
    assert.equal(rawKeyJson.encrypted, true)
    assert.equal(rawKeyJson.plainText, false)
    assert.ok(!rawKeyFileText.includes('KTSK-'))

    // Second syncCreate refuses to overwrite existing key.
    const createAgain = verifyWireSnapshot(
      await sync.handle({ action: 'syncCreate', confirmed: true, revision: created.revision }),
      forbiddenTokens,
    )
    assert.equal(createAgain.state, 'error')
    assert.equal(createAgain.hasKey, true)
    assert.equal(createAgain.problem, 'key')
    assert.equal(await readFile(keyFileA, 'utf8'), rawKeyFileText)

    // 5. syncCopy copies valid recovery code locally (no network), handles clipboard failure.
    const statusCallsBeforeCopy = vaultA.statusCalls
    const copied = verifyWireSnapshot(
      await sync.handle({ action: 'syncCopy', confirmed: true, revision: createAgain.revision }),
      forbiddenTokens,
    )
    assert.equal(copied.state, 'ready')
    assert.equal(copied.hasKey, true)
    assert.equal(copied.copied, true)
    assert.equal(vaultA.statusCalls, statusCallsBeforeCopy)
    assert.equal(clipboardWrites.length, 1)
    assert.ok(clipboardWrites[0].startsWith('KTSK-'))
    assert.equal(decodeRecoveryCode(clipboardWrites[0]).byteLength, 32)
    assert.ok(!JSON.stringify(copied).includes(clipboardWrites[0]))

    failClipboard = true
    const copyFailed = verifyWireSnapshot(
      await sync.handle({ action: 'syncCopy', confirmed: true, revision: copied.revision }),
      forbiddenTokens,
    )
    assert.equal(copyFailed.state, 'error')
    assert.equal(copyFailed.hasKey, true)
    assert.equal(copyFailed.problem, 'clipboard')
    assert.equal(copyFailed.copied, undefined)
    failClipboard = false

    // 6. syncRestore verification on accountB (empty vault, wrong key, wrong account, valid key).
    currentAccount = accountB
    // Revision from accountA must be rejected even without explicit invalidate().
    await assert.rejects(
      () => sync.handle({ action: 'syncNow', confirmed: true, revision: copyFailed.revision }),
      { name: 'PreviewError', code: 'conflict' },
    )
    sync.invalidate()

    const statusB0 = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(statusB0.state, 'no-key')
    assert.equal(statusB0.hasKey, false)

    // Invalid checksum / syntax -> fails locally with zero network calls.
    const vaultB = vaults.get(accountB)
    const restoreBadSyntax = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: statusB0.revision,
        recoveryCode: 'KTSK-INVALID-CODE',
      }),
      forbiddenTokens,
    )
    assert.equal(restoreBadSyntax.state, 'error')
    assert.equal(restoreBadSyntax.hasKey, false)
    assert.equal(restoreBadSyntax.problem, 'key')
    assert.equal(vaultB.statusCalls, 0)

    // Valid-format code on empty remote vault -> cannot confirm vault ownership -> rejected!
    const masterKeyB = generateMasterKey()
    const recoveryCodeB = encodeRecoveryCode(masterKeyB)
    const restoreEmptyVault = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: restoreBadSyntax.revision,
        recoveryCode: recoveryCodeB,
      }),
      [...forbiddenTokens, recoveryCodeB],
    )
    assert.equal(restoreEmptyVault.state, 'error')
    assert.equal(restoreEmptyVault.hasKey, false)
    assert.equal(restoreEmptyVault.problem, 'key')

    // Populate accountB remote vault with Electron Kettu data (safe + forbidden/Electron-only settings + themes).
    const seedSettingsGroup = (groupId, fields, key = masterKeyB, acct = accountB) => {
      const blob = encryptSyncJson({
        masterKey: key,
        accountId: acct,
        domain: 'settings',
        schemaVersion: 1,
        itemId: groupId,
        vaultGeneration: vaultB.vaultGeneration,
        payload: {
          kind: 'settings_group',
          groupId,
          fields,
        },
      })
      vaultB.seed('settings', groupId, blob.ciphertext)
    }

    seedSettingsGroup('general', {
      'general.language': {
        value: 'zh-CN',
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'general.sendKey': {
        value: 'mod-enter',
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'general.restoreLastSession': {
        value: true,
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'general.sessionTitleConstraints': {
        value: 'Keep under 5 words',
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'general.autoResumeAfterUpdate': {
        value: true,
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
    })
    const peerModelLine = {
      order: ['source', 'model', 'effort'],
      hidden: ['effort'],
      source: 'full',
    }
    const peerPreference = (value) => ({
      value,
      lamport: 5,
      updatedAt: 1_700_000_100_000,
      deviceId: 'electron-peer',
    })
    seedSettingsGroup('appearance', {
      'appearance.modelLine': peerPreference(peerModelLine),
      'appearance.newSessionGlow': peerPreference(false),
      'appearance.theme': {
        value: 'dark',
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'appearance.zoom': {
        value: 1.1,
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'appearance.colorTheme': {
        value: 'catppuccin',
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'appearance.fonts': {
        value: { ui: 'CustomSans' },
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
    })
    seedSettingsGroup('thread', {
      'thread.guidedQuestions': {
        value: false,
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'thread.confirmLinks': {
        value: false,
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
      'thread.webLinkPreviews': {
        value: true,
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
    })
    seedSettingsGroup('notifications', {
      'notifications.toastDuration': peerPreference('manual'),
    })
    seedSettingsGroup('terminal', {
      'terminal.fontSize': {
        value: 18,
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
      },
    })
    const themeBlobB = encryptSyncJson({
      masterKey: masterKeyB,
      accountId: accountB,
      domain: 'themes',
      schemaVersion: 1,
      itemId: 'nord',
      vaultGeneration: 1,
      payload: {
        kind: 'collection_item',
        itemId: 'nord',
        value: { kind: 'catalog', id: 'nord', catalogVersion: '2.0.0' },
        lamport: 5,
        updatedAt: 1_700_000_100_000,
        deviceId: 'electron-peer',
        baseChecksum: null,
      },
    })
    vaultB.seed('themes', 'nord', themeBlobB.ciphertext)

    // Wrong recovery code (different master key) must fail verification and write no key.
    const wrongRecoveryCode = encodeRecoveryCode(generateMasterKey())
    const restoreWrongKey = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: restoreEmptyVault.revision,
        recoveryCode: wrongRecoveryCode,
      }),
      [...forbiddenTokens, wrongRecoveryCode],
    )
    assert.equal(restoreWrongKey.state, 'error')
    assert.equal(restoreWrongKey.hasKey, false)
    assert.equal(restoreWrongKey.problem, 'key')
    const keyFileB = path.join(profile, 'sync', keyFileName(accountB))
    await assert.rejects(() => readFile(keyFileB, 'utf8'), { code: 'ENOENT' })

    // Valid recovery code passes cryptographic verification and persists encrypted key without auto-sync.
    const restored = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: restoreWrongKey.revision,
        recoveryCode: recoveryCodeB,
      }),
      [...forbiddenTokens, recoveryCodeB],
    )
    assert.equal(restored.state, 'ready')
    assert.equal(restored.hasKey, true)
    assert.equal(settings.appliedPatches.length, 0)
    assert.equal(vaultB.putCalls, 0)

    // Restore refuses to overwrite an existing key.
    const restoreAgain = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: restored.revision,
        recoveryCode: recoveryCodeB,
      }),
      [...forbiddenTokens, recoveryCodeB],
    )
    assert.equal(restoreAgain.state, 'error')
    assert.equal(restoreAgain.hasKey, true)
    assert.equal(restoreAgain.problem, 'key')

    // 7. Explicit syncNow: bidirectional safe whitelist, preserves other remote fields, creates backup.
    settings.set((cur) => {
      cur.cloud.enabled = true
      cur.general.restoreLastSession = false
      cur.general.strictPermissions = true
      cur.general.sessionTitleConstraints = 'local-only-note'
      cur.general.autoResumeAfterUpdate = false
      cur.thread.confirmLinks = true
      cur.thread.webLinkPreviews = false
      cur.terminal.fontSize = 13
      cur.notifications.badge = false
      cur.appearance.powerSaving = true
      return cur
    })

    const synced1 = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: restoreAgain.revision }),
      [...forbiddenTokens, recoveryCodeB],
    )
    assert.equal(synced1.state, 'ready')
    assert.equal(synced1.hasKey, true)
    assert.equal(typeof synced1.lastSyncAt, 'number')
    assert.ok(synced1.pulled >= 3)
    assert.ok(synced1.pushed >= 1)
    assert.equal(synced1.backupCount, 1)
    assert.equal(synced1.backups.length, 1)
    assert.equal(synced1.quotaBytes, 1024 * 1024)
    assert.equal(synced1.usedBytes, vaultB.usedBytes())
    assert.ok(!vaultB.getEntry('settings', 'usage'))
    assert.equal(vaultB.resetCalls, 0)

    const afterSync = settings.snapshot()
    // Safe fields pulled from remote.
    assert.equal(afterSync.general.language, 'zh-CN')
    assert.equal(afterSync.general.sendKey, 'mod-enter')
    assert.equal(afterSync.appearance.theme, 'dark')
    assert.equal(afterSync.appearance.zoom, 1.1)
    assert.deepEqual(afterSync.appearance.modelLine, peerModelLine)
    assert.equal(afterSync.appearance.newSessionGlow, false)
    assert.equal(afterSync.notifications.toastDuration, 'manual')
    assert.equal(afterSync.thread.guidedQuestions, false)
    // High-risk & local-only fields must NEVER be overwritten by remote.
    assert.equal(afterSync.general.restoreLastSession, false)
    assert.equal(afterSync.general.strictPermissions, true)
    assert.equal(afterSync.general.sessionTitleConstraints, 'local-only-note')
    assert.equal(afterSync.general.autoResumeAfterUpdate, false)
    assert.equal(afterSync.thread.confirmLinks, true)
    assert.equal(afterSync.thread.webLinkPreviews, false)
    assert.equal(afterSync.terminal.fontSize, 13)
    assert.equal(afterSync.appearance.powerSaving, true)
    assert.equal(afterSync.cloud.enabled, true)

    // Verify Electron-only & forbidden remote fields were preserved in cloud!
    const remoteGeneral = decryptSyncJson({
      masterKey: masterKeyB,
      accountId: accountB,
      domain: 'settings',
      schemaVersion: 1,
      itemId: 'general',
      ciphertext: vaultB.getEntry('settings', 'general').ciphertext,
    })
    assert.equal(remoteGeneral.fields['general.restoreLastSession'].value, true)
    assert.equal(
      remoteGeneral.fields['general.sessionTitleConstraints'].value,
      'Keep under 5 words',
    )
    assert.equal(remoteGeneral.fields['general.autoResumeAfterUpdate'].value, true)
    assert.equal(remoteGeneral.fields['general.strictPermissions'], undefined)

    const remoteAppearance = decryptSyncJson({
      masterKey: masterKeyB,
      accountId: accountB,
      domain: 'settings',
      schemaVersion: 1,
      itemId: 'appearance',
      ciphertext: vaultB.getEntry('settings', 'appearance').ciphertext,
    })
    assert.equal(remoteAppearance.fields['appearance.colorTheme'].value, 'catppuccin')
    assert.deepEqual(remoteAppearance.fields['appearance.fonts'].value, { ui: 'CustomSans' })
    assert.equal(remoteAppearance.fields['appearance.appIcon'], undefined)
    assert.equal(remoteAppearance.fields['appearance.powerSaving'], undefined)

    const remoteNotifications = decryptSyncJson({
      masterKey: masterKeyB,
      accountId: accountB,
      domain: 'settings',
      schemaVersion: 1,
      itemId: 'notifications',
      ciphertext: vaultB.getEntry('settings', 'notifications').ciphertext,
    })
    assert.equal(remoteNotifications.fields['notifications.badge'].value, false)

    // Terminal group and themes domain untouched on cloud.
    assert.ok(vaultB.getEntry('settings', 'terminal'))
    assert.ok(vaultB.getEntry('themes', 'nord'))

    // 8. Local applyExternalPatch failure -> visible 'storage' error, cursor not advanced, retry succeeds!
    seedSettingsGroup('appearance', {
      ...remoteAppearance.fields,
      'appearance.textSize': {
        value: 'large',
        lamport: 50,
        updatedAt: 1_750_000_500_000,
        deviceId: 'electron-peer',
      },
    })
    settings.failNextApply(new Error(`disk full ${SECRET_CANARY}`))
    const failedApply = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: synced1.revision }),
      forbiddenTokens,
    )
    assert.equal(failedApply.state, 'error')
    assert.equal(failedApply.hasKey, true)
    assert.equal(failedApply.problem, 'storage')
    assert.notEqual(settings.snapshot().appearance.textSize, 16)

    // Retry succeeds and imports the previously failed remote update!
    const retriedApply = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: failedApply.revision }),
      forbiddenTokens,
    )
    assert.equal(retriedApply.state, 'ready')
    assert.equal(retriedApply.hasKey, true)
    assert.equal(settings.snapshot().appearance.textSize, 16)
    assert.ok(retriedApply.backupCount >= 2)

    // Rollback is local-only. An expired confirmation, an unlisted index or a failed
    // settings write must not acknowledge a successful restore.
    const rollback = (revision, backup = 0) =>
      sync.handle({ action: 'syncRollback', confirmed: true, revision, backup })
    const statusCalls = vaultB.statusCalls
    const putCalls = vaultB.putCalls
    const copiedWithSnapshots = verifyWireSnapshot(
      await sync.handle({ action: 'syncCopy', confirmed: true, revision: retriedApply.revision }),
      forbiddenTokens,
    )
    assert.equal(copiedWithSnapshots.copied, true)
    assert.deepEqual(copiedWithSnapshots.backups, retriedApply.backups)
    assert.equal(copiedWithSnapshots.usedBytes, retriedApply.usedBytes)
    assert.equal(copiedWithSnapshots.quotaBytes, retriedApply.quotaBytes)
    await assert.rejects(() => rollback(synced1.revision), { code: 'conflict' })
    await assert.rejects(() => rollback(copiedWithSnapshots.revision, 9), { code: 'conflict' })
    settings.failNextApply(new Error(`disk full ${SECRET_CANARY}`))
    const failedRollback = verifyWireSnapshot(
      await rollback(copiedWithSnapshots.revision),
      forbiddenTokens,
    )
    assert.equal(failedRollback.problem, 'storage')
    assert.equal(failedRollback.rolledBack, undefined)
    assert.equal(settings.snapshot().appearance.textSize, 16)
    const rolledBack = verifyWireSnapshot(await rollback(failedRollback.revision), forbiddenTokens)
    assert.equal(rolledBack.rolledBack, true)
    assert.notEqual(settings.snapshot().appearance.textSize, 16)
    assert.equal(settings.snapshot().general.strictPermissions, true)
    assert.equal(settings.snapshot().general.sessionTitleConstraints, 'local-only-note')
    assert.equal(vaultB.statusCalls, statusCalls)
    assert.equal(vaultB.putCalls, putCalls)

    // Consent covers only this run. Upload only the additional typed display
    // settings, then change them and run the default sync with no new consent.
    settings.set((cur) => {
      cur.appearance.appIcon = 'ink'
      cur.appearance.sidebarArrangement = 'groups'
      cur.appearance.modelLine = { ...peerModelLine, hidden: ['source'], source: 'nearest' }
      cur.appearance.newSessionGlow = true
      cur.notifications.toastDuration = '30s'
      cur.usage.limits = 'left'
      cur.usage.turnDisplay = 'both'
      cur.usage.indicators = ['context']
      cur.usage.fromComputer = true
      cur.terminal.fontSize = 14
      cur.terminal.ctrlCopyPaste = true
      return cur
    })
    const expanded = verifyWireSnapshot(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: rolledBack.revision,
        extras: ['layout', 'usage', 'terminal'],
      }),
      forbiddenTokens,
    )
    assert.equal(expanded.state, 'ready')
    const readGroup = (itemId) =>
      decryptSyncJson({
        masterKey: masterKeyB,
        accountId: accountB,
        domain: 'settings',
        schemaVersion: 1,
        itemId,
        ciphertext: vaultB.getEntry('settings', itemId).ciphertext,
      }).fields
    assert.equal(readGroup('appearance')['appearance.appIcon'].value, 'ink')
    assert.equal(readGroup('appearance')['appearance.sidebarArrangement'].value, 'groups')
    assert.deepEqual(
      readGroup('appearance')['appearance.modelLine'].value,
      settings.snapshot().appearance.modelLine,
    )
    assert.equal(readGroup('appearance')['appearance.newSessionGlow'].value, true)
    assert.equal(readGroup('notifications')['notifications.toastDuration'].value, '30s')
    assert.equal(readGroup('usage')['usage.turnDisplay'].value, 'both')
    assert.equal(readGroup('usage')['usage.limits'].value, 'left')
    assert.deepEqual(readGroup('usage')['usage.indicators'].value, ['context'])
    assert.equal(readGroup('usage')['usage.fromComputer'], undefined)
    assert.equal(readGroup('terminal')['terminal.fontSize'].value, 14)
    assert.equal(readGroup('terminal')['terminal.ctrlCopyPaste'], undefined)
    settings.set((cur) => {
      cur.appearance.appIcon = 'paper'
      cur.usage.limits = 'used'
      cur.usage.turnDisplay = 'tokens'
      cur.terminal.fontSize = 13
      return cur
    })
    const defaultAgain = verifyWireSnapshot(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: expanded.revision,
      }),
      forbiddenTokens,
    )
    assert.equal(defaultAgain.state, 'ready')
    assert.equal(readGroup('appearance')['appearance.appIcon'].value, 'ink')
    assert.equal(readGroup('usage')['usage.limits'].value, 'left')
    assert.equal(readGroup('usage')['usage.turnDisplay'].value, 'both')
    assert.equal(settings.snapshot().usage.turnDisplay, 'tokens')
    assert.equal(settings.snapshot().appearance.appIcon, 'paper')
    assert.equal(settings.snapshot().usage.limits, 'used')
    assert.equal(readGroup('terminal')['terminal.fontSize'].value, 14)

    // Inbound split setting (`usage.indicators.cacheHit`) merges into `usage.indicators` (#9593).
    seedSettingsGroup('usage', {
      ...readGroup('usage'),
      'usage.indicators': {
        value: ['context'],
        lamport: 90,
        updatedAt: 1_750_000_900_000,
        deviceId: 'electron-peer',
      },
      'usage.indicators.cacheHit': {
        value: true,
        lamport: 91,
        updatedAt: 1_750_000_900_100,
        deviceId: 'electron-peer',
      },
    })
    const splitApplied = verifyWireSnapshot(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: defaultAgain.revision,
        extras: ['usage'],
      }),
      forbiddenTokens,
    )
    assert.equal(splitApplied.state, 'ready')
    assert.deepEqual(settings.snapshot().usage.indicators.toSorted(), ['cacheHit', 'context'])
    assert.equal(readGroup('usage')['usage.indicators.cacheHit'].value, true)

    // Cross-client preferences are a separate, encrypted collection item.
    // A cursor advanced while off must not hide an existing cloud object.
    const mobileId = encodeSyncItemId('prefs:default')
    const mobileWire = {
      masterKey: masterKeyB,
      accountId: accountB,
      domain: 'client-prefs',
      schemaVersion: 1,
      itemId: mobileId,
    }
    const readMobile = () =>
      decryptSyncJson({
        ...mobileWire,
        ciphertext: vaultB.getEntry('client-prefs', mobileId).ciphertext,
      }).value.fields
    const seedMobile = (fields) => {
      const encrypted = encryptSyncJson({
        ...mobileWire,
        vaultGeneration: 1,
        payload: {
          kind: 'collection_item',
          itemId: 'prefs:default',
          value: { kind: 'client_prefs', fields },
          lamport: 800,
          updatedAt: 1_700_000_999_000,
          deviceId: 'mobile-peer',
          baseChecksum: null,
        },
      })
      vaultB.seed('client-prefs', mobileId, encrypted.ciphertext)
    }
    const doSync = async (before, extras = []) =>
      verifyWireSnapshot(
        await sync.handle({
          action: 'syncNow',
          confirmed: true,
          revision: before.revision,
          extras,
        }),
        forbiddenTokens,
      )
    const initialMobileFields = exportPortableWorkspace({ settings: settings.snapshot() })[
      'client-prefs'
    ]['prefs:default'].fields
    const localLang = settings.snapshot().general.language
    const otherLang = localLang === 'en' ? 'zh-CN' : 'en'
    assert.equal(vaultB.getEntry('client-prefs', mobileId), null)
    seedMobile({
      ...initialMobileFields,
      'general.language': otherLang,
      'appearance.colorTheme': 'mobile-custom',
    })
    const off = await doSync(splitApplied)
    assert.equal(off.state, 'ready')
    assert.equal(settings.snapshot().general.language, localLang)
    assert.equal(readMobile()['general.language'], otherLang)
    await assert.rejects(() => doSync(off, ['clientPrefs', 'clientLocal']), { code: 'conflict' })
    const firstReview = await doSync(off, ['clientPrefs'])
    assert.equal(firstReview.problem, 'conflict')
    assert.deepEqual(firstReview.clientConflict, { fields: ['general.language'], usage: false })
    assert.equal(settings.snapshot().general.language, localLang)
    assert.equal(readMobile()['general.language'], otherLang)
    // Mutating either side after review invalidates the old choice.
    const localZoom = settings.snapshot().appearance.zoom
    const newZoom = localZoom === 1.25 ? 1 : 1.25
    settings.set((cur) => {
      cur.appearance.zoom = newZoom
      return cur
    })
    const changedLocal = await doSync(firstReview, ['clientPrefs', 'clientRemote'])
    assert.ok(changedLocal.clientConflict.fields.includes('appearance.zoom'))
    assert.equal(settings.snapshot().appearance.zoom, newZoom)
    seedMobile({ ...readMobile(), 'appearance.zoom': newZoom })
    const changedCloud = await doSync(changedLocal, ['clientPrefs', 'clientLocal'])
    assert.deepEqual(changedCloud.clientConflict, { fields: ['general.language'], usage: false })
    await assert.rejects(() => doSync(changedCloud, ['clientPrefs', 'usage', 'clientLocal']), {
      code: 'conflict',
    })
    const keep = await doSync(changedCloud, ['clientPrefs', 'clientLocal'])
    assert.equal(keep.state, 'ready')
    assert.equal(readMobile()['general.language'], localLang)
    assert.equal(readMobile()['appearance.colorTheme'], 'mobile-custom')
    assert.equal(readMobile()['general.strictPermissions'], undefined)
    assert.equal(readMobile()['terminal.fontSize'], undefined)
    assert.equal(readMobile()['general.sessionTitleConstraints'], undefined)

    // Both sides independently changed while disabled. Adopt the reviewed
    // cloud copy and create an actual local, restorable pre-resolution backup.
    settings.set((cur) => {
      cur.appearance.zoom = localZoom
      return cur
    })
    seedMobile({ ...readMobile(), 'general.language': otherLang })
    const paused = await doSync(keep)
    assert.equal(settings.snapshot().general.language, localLang)
    assert.equal(readMobile()['appearance.zoom'], newZoom)
    const resumed = await doSync(paused, ['clientPrefs'])
    assert.equal(resumed.problem, 'conflict')
    assert.ok(resumed.clientConflict.fields.includes('general.language'))
    // An independent local edit can remove the last difference while the
    // pre-resolution backup is being committed. Never send a stale resolution
    // or an unrenderable empty review to the desktop.
    const backupIndex = path.join(
      profile,
      'sync',
      'accounts',
      accountHashDir(accountB),
      'backups',
      'index.json',
    )
    const snapshotBeforeChoice = settings.snapshot
    const localBeforeChoice = snapshotBeforeChoice()
    let editedDuringBackup = false
    settings.snapshot = () => {
      const { snapshots } = JSON.parse(readFileSync(backupIndex, 'utf8'))
      if (!editedDuringBackup && snapshots[0]?.reason === 'pre-client-prefs-resolution') {
        editedDuringBackup = true
        settings.set((cur) => {
          cur.general.language = otherLang
          cur.appearance.zoom = newZoom
          return cur
        })
      }
      return snapshotBeforeChoice()
    }
    const applied = settings.appliedPatches.length
    const superseded = await doSync(resumed, ['clientPrefs', 'clientRemote'])
    settings.snapshot = snapshotBeforeChoice
    assert.equal(editedDuringBackup, true)
    assert.equal(superseded.problem, 'conflict')
    assert.equal(superseded.clientConflict, undefined)
    assert.equal(settings.appliedPatches.length, applied)
    assert.equal(settings.snapshot().general.language, otherLang)
    assert.equal(settings.snapshot().appearance.zoom, newZoom)
    settings.set(() => localBeforeChoice)
    const repeated = await doSync(superseded, ['clientPrefs'])
    assert.deepEqual(repeated.clientConflict, resumed.clientConflict)
    const accepted = await doSync(repeated, ['clientPrefs', 'clientRemote'])
    assert.equal(accepted.state, 'ready')
    assert.equal(settings.snapshot().general.language, otherLang)
    assert.equal(settings.snapshot().appearance.zoom, newZoom)
    assert.notEqual(settings.snapshot().appearance.colorTheme, 'mobile-custom')
    assert.equal(readMobile()['appearance.colorTheme'], 'mobile-custom')
    assert.ok(accepted.backupCount > resumed.backupCount)
    const restoredClient = await rollback(accepted.revision)
    assert.equal(restoredClient.rolledBack, true)
    assert.equal(settings.snapshot().general.language, localLang)
    assert.equal(settings.snapshot().appearance.zoom, localZoom)
    assert.equal(readMobile()['general.language'], otherLang)

    // 9. Persistent 412 etag_mismatch -> visible 'conflict' error (never fake success).
    settings.set((cur) => {
      cur.notifications.sound = !cur.notifications.sound
      return cur
    })
    vaultB.forcePutReason = 'etag_mismatch'
    const conflictRes = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: restoredClient.revision }),
      forbiddenTokens,
    )
    assert.equal(conflictRes.state, 'error')
    assert.equal(conflictRes.hasKey, true)
    assert.equal(conflictRes.problem, 'conflict')
    vaultB.forcePutReason = null

    // Quota exceeded -> visible 'sync' error (never fake success).
    vaultB.forcePutReason = 'quota_exceeded'
    const quotaRes = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: conflictRes.revision }),
      forbiddenTokens,
    )
    assert.equal(quotaRes.state, 'error')
    assert.equal(quotaRes.hasKey, true)
    assert.equal(quotaRes.problem, 'sync')
    vaultB.forcePutReason = null

    // 10. Pro required / unauthorized / network / generation mismatch error mappings.
    vaultB.proRequired = true
    const proRes = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: quotaRes.revision }),
      forbiddenTokens,
    )
    assert.equal(proRes.state, 'error')
    assert.equal(proRes.problem, 'permissions')
    vaultB.proRequired = false

    vaultB.throwOnCall = () =>
      new SyncBackendError('unauthorized', `expired ${SECRET_CANARY}`, { status: 401 })
    const authRes = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: proRes.revision }),
      forbiddenTokens,
    )
    assert.equal(authRes.state, 'error')
    assert.equal(authRes.problem, 'account')

    vaultB.throwOnCall = () => new SyncBackendError('network', `offline ${SECRET_CANARY}`)
    const netRes = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: authRes.revision }),
      forbiddenTokens,
    )
    assert.equal(netRes.state, 'error')
    assert.equal(netRes.problem, 'network')
    vaultB.throwOnCall = null

    // Vault generation bump -> 'generation', refuses cloud reset!
    vaultB.vaultGeneration = 2
    const genRes = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: netRes.revision }),
      forbiddenTokens,
    )
    assert.equal(genRes.state, 'error')
    assert.equal(genRes.hasKey, true)
    assert.equal(genRes.problem, 'generation')
    assert.equal(vaultB.resetCalls, 0)

    // Recover from generation_mismatch using verified syncRestore with the new generation's key.
    const gen2KeyB = new Uint8Array(32).fill(0x6b)
    const gen2CodeB = encodeRecoveryCode(gen2KeyB)
    vaultB.items.clear()
    vaultB.cursor = 0
    const encryptedGen2B = encryptSyncJson({
      masterKey: gen2KeyB,
      accountId: accountB,
      domain: 'settings',
      schemaVersion: 1,
      vaultGeneration: 2,
      itemId: 'general',
      payload: {
        kind: 'settings_group',
        fields: {
          'general.sendKey': {
            value: 'enter',
            lamport: 12,
            updatedAt: 1_750_002_000_000,
            deviceId: 'peer-gen2',
          },
        },
      },
    })
    vaultB.seed('settings', 'general', encryptedGen2B.ciphertext)
    const restoredGen2B = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: genRes.revision,
        recoveryCode: gen2CodeB,
      }),
      [...forbiddenTokens, gen2CodeB],
    )
    assert.equal(restoredGen2B.state, 'ready')
    assert.equal(restoredGen2B.hasKey, true)
    const syncedGen2B = verifyWireSnapshot(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: restoredGen2B.revision,
      }),
      [...forbiddenTokens, gen2CodeB],
    )
    assert.equal(syncedGen2B.state, 'ready')
    assert.equal(syncedGen2B.hasKey, true)
    assert.equal(settings.snapshot().general.sendKey, 'enter')

    // 11. In-flight cancellation on invalidate() / account switch prevents cross-account pollution.
    const gate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    vaultB.listGate = gate
    const inflightB = sync.handle({
      action: 'syncNow',
      confirmed: true,
      revision: syncedGen2B.revision,
    })
    await gate.entered.promise

    // Concurrent mutation while busy fails with session_busy.
    await assert.rejects(
      () => sync.handle({ action: 'syncCopy', confirmed: true, revision: syncedGen2B.revision }),
      { name: 'PreviewError', code: 'session_busy' },
    )

    // Switch to accountA and invalidate -> aborts B's signal and isolates accountA.
    const signalB = vaultB.lastSignal
    assert.equal(signalB.aborted, false)
    currentAccount = accountA
    sync.invalidate()
    assert.equal(signalB.aborted, true)

    const patchesBeforeSwitch = settings.appliedPatches.length
    gate.resume.resolve()
    await assert.rejects(() => inflightB, {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    assert.equal(settings.appliedPatches.length, patchesBeforeSwitch)

    // AccountA status works cleanly right away with its own isolated state.
    const statusA = verifyWireSnapshot(await sync.handle({ action: 'syncStatus' }), forbiddenTokens)
    assert.equal(statusA.state, 'ready')
    assert.equal(statusA.hasKey, true)
    assert.equal(statusA.lastSyncAt, undefined)
    assert.equal(statusA.backupCount, 0)

    // Key mismatch on an existing key exposes replacement via verified syncRestore.
    const replacementKeyA = new Uint8Array(32).fill(0x5a)
    const replacementCodeA = encodeRecoveryCode(replacementKeyA)
    const encryptedWithNewKey = encryptSyncJson({
      masterKey: replacementKeyA,
      accountId: accountA,
      domain: 'settings',
      schemaVersion: 1,
      vaultGeneration: 1,
      itemId: 'general',
      payload: {
        kind: 'settings_group',
        fields: {
          'general.sendKey': {
            value: 'mod-enter',
            lamport: 10,
            updatedAt: 1_750_001_000_000,
            deviceId: 'peer-new-key',
          },
        },
      },
    })
    vaultA.seed('settings', 'general', encryptedWithNewKey.ciphertext)
    const mismatchA = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: statusA.revision }),
      [...forbiddenTokens, replacementCodeA],
    )
    assert.equal(mismatchA.state, 'error')
    assert.equal(mismatchA.hasKey, true)
    assert.equal(mismatchA.problem, 'key')
    const replacedA = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: mismatchA.revision,
        recoveryCode: replacementCodeA,
      }),
      [...forbiddenTokens, replacementCodeA],
    )
    assert.equal(replacedA.state, 'ready')
    assert.equal(replacedA.hasKey, true)
    const syncedAfterReplace = verifyWireSnapshot(
      await sync.handle({ action: 'syncNow', confirmed: true, revision: replacedA.revision }),
      [...forbiddenTokens, replacementCodeA],
    )
    assert.equal(syncedAfterReplace.state, 'ready')
    assert.equal(settings.snapshot().general.sendKey, 'mod-enter')

    // 12. Non-destructive status on corrupted key, plaintext key, and corrupted state.json.
    const accountC = 'acct-corrupt-test-003'
    currentAccount = accountC
    sync.invalidate()
    const keyFileC = path.join(profile, 'sync', keyFileName(accountC))
    const corruptContent = '{not-valid-json'
    await writeFile(keyFileC, corruptContent, 'utf8')
    const statusCorruptKey = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(statusCorruptKey.state, 'error')
    assert.equal(statusCorruptKey.hasKey, false)
    assert.equal(statusCorruptKey.problem, 'storage')
    // Must not quarantine or destroy the corrupted file!
    assert.equal(await readFile(keyFileC, 'utf8'), corruptContent)
    // syncCreate must refuse to overwrite corrupted key file!
    const createOverCorrupt = verifyWireSnapshot(
      await sync.handle({
        action: 'syncCreate',
        confirmed: true,
        revision: statusCorruptKey.revision,
      }),
      forbiddenTokens,
    )
    assert.equal(createOverCorrupt.state, 'error')
    assert.equal(createOverCorrupt.problem, 'storage')
    assert.equal(await readFile(keyFileC, 'utf8'), corruptContent)

    // Plaintext key file on disk must also be rejected and left untouched.
    const plaintextKeyContent = JSON.stringify({
      version: 1,
      masterKey: Buffer.from(generateMasterKey()).toString('base64'),
      encrypted: false,
      plainText: true,
    })
    await writeFile(keyFileC, plaintextKeyContent, 'utf8')
    const statusPlainKey = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(statusPlainKey.state, 'error')
    assert.equal(statusPlainKey.hasKey, false)
    assert.equal(statusPlainKey.problem, 'storage')
    assert.equal(await readFile(keyFileC, 'utf8'), plaintextKeyContent)

    // Corrupt state.json on accountB stays untouched during syncStatus.
    currentAccount = accountB
    sync.invalidate()
    const stateFileB = path.join(
      profile,
      'sync',
      'accounts',
      accountHashDir(accountB),
      'state.json',
    )
    const brokenState = '{"version":1,"lastSyncAt":'
    await writeFile(stateFileB, brokenState, 'utf8')
    const statusCorruptState = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(statusCorruptState.state, 'error')
    assert.equal(statusCorruptState.hasKey, true)
    assert.equal(statusCorruptState.problem, 'storage')
    assert.equal(await readFile(stateFileB, 'utf8'), brokenState)

    // 13. Cross-account AAD mismatch on syncRestore + restore against non-settings (themes-only) vault
    //     + path-traversal-like accountId containment + tampered remote ciphertext on syncNow
    //     + local key decrypt failure + cloud-off mid-flight cancellation.
    const traversalAcct = '../../escape/account-004'
    const vaultT = new FakeVault()
    vaults.set(traversalAcct, vaultT)
    const keyT = generateMasterKey()
    const codeT = encodeRecoveryCode(keyT)
    // Seed blob encrypted with AAD for a DIFFERENT account -> must fail restore!
    const wrongAcctBlob = encryptSyncJson({
      masterKey: keyT,
      accountId: accountA,
      domain: 'themes',
      schemaVersion: 1,
      itemId: 'stolen',
      vaultGeneration: 1,
      payload: {
        kind: 'collection_item',
        itemId: 'stolen',
        value: { kind: 'catalog', id: 'stolen', catalogVersion: '1.0.0' },
        lamport: 1,
        updatedAt: 1_700_000_000_000,
        deviceId: 'electron-peer',
        baseChecksum: null,
      },
    })
    vaultT.seed('themes', 'stolen', wrongAcctBlob.ciphertext)

    currentAccount = traversalAcct
    sync.invalidate()
    const statusT0 = verifyWireSnapshot(await sync.handle({ action: 'syncStatus' }), [
      ...forbiddenTokens,
      traversalAcct,
      codeT,
    ])
    assert.equal(statusT0.state, 'no-key')

    const restoreWrongAad = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: statusT0.revision,
        recoveryCode: codeT,
      }),
      [...forbiddenTokens, traversalAcct, codeT],
    )
    assert.equal(restoreWrongAad.state, 'error')
    assert.equal(restoreWrongAad.hasKey, false)
    assert.equal(restoreWrongAad.problem, 'key')

    // Now seed valid non-settings (themes-only) object for traversalAcct -> restore verifies & succeeds!
    vaultT.items.clear()
    vaultT.cursor = 0
    const validThemeT = encryptSyncJson({
      masterKey: keyT,
      accountId: traversalAcct,
      domain: 'themes',
      schemaVersion: 1,
      itemId: 'dracula',
      vaultGeneration: 1,
      payload: {
        kind: 'collection_item',
        itemId: 'dracula',
        value: { kind: 'catalog', id: 'dracula', catalogVersion: '1.0.0' },
        lamport: 1,
        updatedAt: 1_700_000_000_000,
        deviceId: 'electron-peer',
        baseChecksum: null,
      },
    })
    vaultT.seed('themes', 'dracula', validThemeT.ciphertext)

    const restoreThemeOnly = verifyWireSnapshot(
      await sync.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: restoreWrongAad.revision,
        recoveryCode: codeT,
      }),
      [...forbiddenTokens, traversalAcct, codeT],
    )
    assert.equal(restoreThemeOnly.state, 'ready')
    assert.equal(restoreThemeOnly.hasKey, true)
    // Key file must live strictly inside profile/sync under SHA-256 hash name.
    const keyFileT = path.join(profile, 'sync', keyFileName(traversalAcct))
    assert.ok(JSON.parse(await readFile(keyFileT, 'utf8')).encrypted === true)

    // Tampered remote settings ciphertext -> syncNow surfaces problem: 'key' (never fake success).
    const tamperedBytes = new Uint8Array(validThemeT.ciphertext)
    tamperedBytes[tamperedBytes.length - 1] ^= 0xff
    vaultT.seed('settings', 'general', tamperedBytes)
    const tamperedRes = verifyWireSnapshot(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: restoreThemeOnly.revision,
      }),
      [...forbiddenTokens, traversalAcct, codeT],
    )
    assert.equal(tamperedRes.state, 'error')
    assert.equal(tamperedRes.hasKey, true)
    assert.equal(tamperedRes.problem, 'key')

    // Local cipher decrypt failure on existing key -> 'key' error, file untouched.
    const keyFileTBefore = await readFile(keyFileT, 'utf8')
    mockCipher.state.failDecrypt = true
    const decryptFailStatus = verifyWireSnapshot(await sync.handle({ action: 'syncStatus' }), [
      ...forbiddenTokens,
      traversalAcct,
    ])
    assert.equal(decryptFailStatus.state, 'error')
    assert.equal(decryptFailStatus.hasKey, false)
    assert.equal(decryptFailStatus.problem, 'key')
    assert.equal(await readFile(keyFileT, 'utf8'), keyFileTBefore)
    mockCipher.state.failDecrypt = false

    // Cloud disabled mid-flight cancels active syncNow and transitions cleanly to cloud-off.
    vaultT.items.clear()
    vaultT.cursor = 0
    const statusTReady = verifyWireSnapshot(await sync.handle({ action: 'syncStatus' }), [
      ...forbiddenTokens,
      traversalAcct,
    ])
    assert.equal(statusTReady.state, 'ready')
    const cloudGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    vaultT.listGate = cloudGate
    const inflightCloudOff = sync.handle({
      action: 'syncNow',
      confirmed: true,
      revision: statusTReady.revision,
    })
    await cloudGate.entered.promise
    cloudEnabled = false
    sync.invalidate()
    cloudGate.resume.resolve()
    await assert.rejects(() => inflightCloudOff, {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    const statusAfterCloudOff = verifyWireSnapshot(await sync.handle({ action: 'syncStatus' }), [
      ...forbiddenTokens,
      traversalAcct,
    ])
    assert.equal(statusAfterCloudOff.state, 'cloud-off')
    assert.equal(statusAfterCloudOff.hasKey, false)
    cloudEnabled = true

    // Synchronous deps.backend() throw is classified cleanly without leaking raw exceptions.
    const statusBeforeBackendThrow = verifyWireSnapshot(
      await sync.handle({ action: 'syncStatus' }),
      [...forbiddenTokens, traversalAcct],
    )
    assert.equal(statusBeforeBackendThrow.state, 'ready')
    onBackendCreate = () => {
      throw new SyncBackendError('unauthorized', `token expired ${SECRET_CANARY}`, { status: 401 })
    }
    const backendThrowRes = verifyWireSnapshot(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: statusBeforeBackendThrow.revision,
      }),
      [...forbiddenTokens, traversalAcct],
    )
    assert.equal(backendThrowRes.state, 'error')
    assert.equal(backendThrowRes.hasKey, true)
    assert.equal(backendThrowRes.problem, 'account')

    // Cipher becoming unavailable during manager.sync() surfaces state 'unavailable', not 'storage'.
    onBackendCreate = () => {
      mockCipher.state.available = false
    }
    const midSyncUnavailable = verifyWireSnapshot(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: backendThrowRes.revision,
      }),
      [...forbiddenTokens, traversalAcct],
    )
    assert.equal(midSyncUnavailable.state, 'unavailable')
    assert.equal(midSyncUnavailable.hasKey, false)
    onBackendCreate = null
    mockCipher.state.available = true

    // 14. Close rejects all further requests cleanly.
    await sync.close()
    await assert.rejects(() => sync.handle({ action: 'syncStatus' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })

    // 15. Symlinked sync directory inside profile is rejected (path containment).
    const redirectedProfile = path.join(root, 'redirected-profile')
    const externalDir = path.join(root, 'external-sync')
    await mkdir(redirectedProfile, { recursive: true })
    await mkdir(externalDir, { recursive: true })
    await symlink(
      externalDir,
      path.join(redirectedProfile, 'sync'),
      process.platform === 'win32' ? 'junction' : 'dir',
    )
    const redirectedSync = new LiveConfigSync({
      profile: redirectedProfile,
      cloud: () => true,
      accountId: () => accountA,
      deviceId: async () => deviceId,
      settings,
      ready: async () => {},
      backend: (_devId, acctId, signal) => vaults.get(acctId).createBackend(signal),
      copyRecoveryCode: async () => {},
      cipher: mockCipher.cipher,
    })
    const symlinkStatus = verifyWireSnapshot(
      await redirectedSync.handle({ action: 'syncStatus' }),
      forbiddenTokens,
    )
    assert.equal(symlinkStatus.state, 'error')
    assert.equal(symlinkStatus.hasKey, false)
    assert.equal(symlinkStatus.problem, 'storage')
    await redirectedSync.close()

    await verifySyncParityAndAutoSync(LiveConfigSync, helpers)
    await verifyColdToNodeSyncHandoff(resetFixtures, helpers)
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

async function verifyColdToNodeSyncHandoff({ LiveConfigSync, registerReset }, helpers) {
  const {
    DEFAULT_SETTINGS,
    mergeSettings,
    validateSettingsPatch,
    decodeRecoveryCode,
    encryptSyncJson,
  } = helpers
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-config-sync-handoff-'))
  const profile = path.join(root, 'profile')
  await mkdir(profile, { recursive: true })
  const mockCipher = createMockCipher()
  const vault = new FakeVault()
  const acctA = 'handoff-acct-alpha'
  const acctB = 'handoff-acct-beta'
  const hashA = accountHashDir(acctA)
  const deviceId = 'handoff-dev-1'
  let cloud = true
  let accountId = acctA
  let readyCalls = 0
  const copiedCodes = []
  const published = []
  const commands = new Map([['hello', 'initial command\n']])
  const settings = createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch)

  const workspace = {
    supported: ['commandsRoles'],
    create: () => ({
      readLocalInput: async () => ({
        commandsRoles: [...commands.entries()].map(([name, content]) => ({
          id: `command:${name}`,
          kind: 'command',
          name,
          content,
        })),
      }),
      applyRemoteChanges: async (batch) => {
        const upserts = []
        const deletes = []
        for (const u of batch.upserts) {
          if (u.domain === 'commands-roles' && u.value?.kind === 'command') {
            commands.set(u.value.name, u.value.content)
            upserts.push({ domain: u.domain, itemId: u.itemId, status: 'applied' })
          }
        }
        for (const d of batch.deletes) {
          if (d.domain === 'commands-roles' && d.itemId.startsWith('command:')) {
            commands.delete(d.itemId.slice('command:'.length))
            deletes.push({ domain: d.domain, itemId: d.itemId, status: 'applied' })
          }
        }
        return { upserts, deletes }
      },
    }),
  }

  const makeSync = () =>
    new LiveConfigSync({
      profile,
      cloud: () => cloud,
      accountId: () => accountId,
      deviceId: async () => deviceId,
      settings,
      workspace,
      ready: async () => {
        readyCalls += 1
      },
      publish: (snap) => published.push(snap),
      backend: (_devId, _acctId, signal) => {
        const backend = vault.createBackend(signal)
        registerReset(backend, backend.reset)
        return backend
      },
      copyRecoveryCode: async (code) => {
        copiedCodes.push(code)
      },
      cipher: mockCipher.cipher,
    })

  const assertClean = (snap) => {
    const text = JSON.stringify(snap)
    assert.ok(!text.includes('KTSK-'))
    assert.ok(!text.includes(acctA))
    assert.ok(!text.includes(acctB))
    assert.ok(!text.includes(SECRET_CANARY))
    return snap
  }

  const instances = []
  const openSync = () => {
    const inst = makeSync()
    instances.push(inst)
    return inst
  }

  try {
    // 1. Validation and zero eager I/O on restoreDesktopState.
    let sync = openSync()
    for (const bad of [
      null,
      [],
      {},
      { revision: 0 },
      { revision: -2 },
      { revision: 1.2 },
      { revision: 1, extra: true },
      { revision: 1, accountHash: hashA },
      { revision: 1, backupCount: 0 },
      { revision: 1, cloud: 'yes' },
      { revision: 1, cloud: false, accountHash: hashA },
      { revision: 1, cloud: true, accountHash: acctA },
      { revision: 1, cloud: true, accountHash: null, backupCount: 0 },
      { revision: 1, cloud: true, accountHash: hashA, backupCount: -1 },
      { revision: 1, cloud: true, accountHash: hashA, backupCount: 11 },
    ]) {
      assert.throws(() => sync.restoreDesktopState(bad), {
        name: 'PreviewError',
        code: 'invalid_request',
      })
    }

    const encryptBefore = mockCipher.state.encryptCalls
    const decryptBefore = mockCipher.state.decryptCalls
    sync.restoreDesktopState({ revision: 3, cloud: true, accountHash: hashA, backupCount: 0 })
    assert.equal(readyCalls, 0)
    assert.equal(vault.statusCalls, 0)
    assert.equal(mockCipher.state.encryptCalls, encryptBefore)
    assert.equal(mockCipher.state.decryptCalls, decryptBefore)
    assert.deepEqual(await readdir(profile), [])

    // Optimistic conflicts rejected before ready() or network I/O.
    await assert.rejects(
      () => sync.handle({ action: 'syncCreate', confirmed: true, revision: 2 }),
      { name: 'PreviewError', code: 'conflict' },
    )
    cloud = false
    await assert.rejects(
      () => sync.handle({ action: 'syncCreate', confirmed: true, revision: 3 }),
      { name: 'PreviewError', code: 'conflict' },
    )
    cloud = true
    accountId = acctB
    await assert.rejects(
      () => sync.handle({ action: 'syncCreate', confirmed: true, revision: 3 }),
      { name: 'PreviewError', code: 'conflict' },
    )
    accountId = acctA
    assert.equal(readyCalls, 0)
    assert.equal(vault.statusCalls, 0)

    // 2. Cold wake directly on syncCreate without prior Node syncStatus.
    const created = assertClean(
      await sync.handle({ action: 'syncCreate', confirmed: true, revision: 3 }),
    )
    assert.equal(created.state, 'ready')
    assert.equal(created.hasKey, true)
    assert.equal(created.revision, 4)

    // Save offline preferences (enabled: false, collections: { commandsRoles: true }) to mirror
    // cold Rust offline syncConfigure.
    const offlinePrefs = {
      enabled: false,
      relayPush: false,
      settings: true,
      clientPrefs: false,
      layout: false,
      usage: false,
      terminal: false,
      collections: { commandsRoles: true },
    }
    const configuredOffline = assertClean(
      await sync.handle({
        action: 'syncConfigure',
        confirmed: true,
        revision: created.revision,
        preferences: offlinePrefs,
      }),
    )
    assert.equal(configuredOffline.state, 'ready')
    assert.equal(configuredOffline.revision, 5)
    await sync.close()

    // 3. Cold wake directly on syncNow with extras: ['collections'] lazily rehydrates saved binding.
    sync = openSync()
    sync.restoreDesktopState({ revision: 5, cloud: true, accountHash: hashA, backupCount: 0 })
    const syncedCollections = assertClean(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: 5,
        extras: ['collections'],
      }),
    )
    assert.equal(syncedCollections.state, 'ready')
    assert.equal(syncedCollections.revision, 6)
    assert.ok(vault.putCalls >= 1)
    await sync.close()

    // 4. Cold wake with concurrent/preceding resume() does NOT silently bump revision before mutation.
    published.length = 0
    sync = openSync()
    sync.restoreDesktopState({ revision: 6, cloud: true, accountHash: hashA })
    await sync.resume()
    assert.equal(published.length, 0)
    const enabledSync = assertClean(
      await sync.handle({
        action: 'syncConfigure',
        confirmed: true,
        revision: 6,
        preferences: { ...offlinePrefs, enabled: true },
      }),
    )
    assert.equal(enabledSync.state, 'ready')
    assert.equal(enabledSync.revision, 7)
    assert.equal(enabledSync.preferences.enabled, true)

    // Trigger a remote pull that records a local backup snapshot.
    const curState = assertClean(
      await sync.handle({
        action: 'syncNow',
        confirmed: true,
        revision: enabledSync.revision,
        extras: ['collections'],
      }),
    )
    assert.equal(curState.state, 'ready')
    await sync.close()

    // 5. Cold wake directly on syncCopy without prior syncStatus.
    copiedCodes.length = 0
    sync = openSync()
    sync.restoreDesktopState({ revision: 10, cloud: true, accountHash: hashA })
    const copied = assertClean(
      await sync.handle({ action: 'syncCopy', confirmed: true, revision: 10 }),
    )
    assert.equal(copied.state, 'ready')
    assert.equal(copied.copied, true)
    assert.equal(copied.revision, 11)
    assert.equal(copiedCodes.length, 1)
    assert.ok(copiedCodes[0].startsWith('KTSK-'))
    await sync.close()

    // 6. Seed a remote update so pulling creates a local backup, then test cold syncRollback.
    settings.set((cur) => {
      cur.appearance.theme = 'light'
      return cur
    })
    const syncBackup = openSync()
    const stForBackup = await syncBackup.handle({ action: 'syncStatus' })
    const masterKey = decodeRecoveryCode(copiedCodes[0])
    const remoteBlob = encryptSyncJson({
      masterKey,
      accountId: acctA,
      domain: 'settings',
      schemaVersion: 1,
      itemId: 'appearance',
      vaultGeneration: vault.vaultGeneration,
      payload: {
        kind: 'settings_group',
        groupId: 'appearance',
        fields: {
          'appearance.theme': {
            value: 'dark',
            lamport: 50,
            updatedAt: 1_900_000_000_000,
            deviceId: 'handoff-peer-2',
          },
        },
      },
    })
    vault.seed('settings', 'appearance', remoteBlob.ciphertext)
    const pulledBackup = await syncBackup.handle({
      action: 'syncNow',
      confirmed: true,
      revision: stForBackup.revision,
    })
    assert.equal(settings.snapshot().appearance.theme, 'dark')
    assert.ok(pulledBackup.backupCount >= 1)
    const expectedBackupCount = pulledBackup.backupCount
    const sleptBeforeRollback = syncBackup.sleepDesktopState()
    assert.equal(sleptBeforeRollback.backupCount, expectedBackupCount)
    assert.equal(sleptBeforeRollback.accountHash, hashA)
    await syncBackup.close()

    // Mismatched backupCount rejects with conflict.
    sync = openSync()
    sync.restoreDesktopState({
      revision: 20,
      cloud: true,
      accountHash: hashA,
      backupCount: expectedBackupCount + 1,
    })
    await assert.rejects(
      () => sync.handle({ action: 'syncRollback', confirmed: true, revision: 20, backup: 0 }),
      { name: 'PreviewError', code: 'conflict' },
    )
    await sync.close()

    // Matching cold handoff lazily rehydrates lastRevisionBackups and rolls back on first click.
    sync = openSync()
    sync.restoreDesktopState({
      revision: 20,
      cloud: true,
      accountHash: hashA,
      backupCount: expectedBackupCount,
    })
    const listsBeforeRollback = vault.listCalls
    const rolledBack = assertClean(
      await sync.handle({ action: 'syncRollback', confirmed: true, revision: 20, backup: 0 }),
    )
    assert.equal(rolledBack.state, 'ready')
    assert.equal(rolledBack.rolledBack, true)
    assert.equal(rolledBack.revision, 21)
    assert.equal(vault.listCalls, listsBeforeRollback)
    assert.equal(settings.snapshot().appearance.theme, 'light')
    await sync.close()

    // 7. Cold wake on syncResetReview works; direct cold syncResetVault without ticket conflicts.
    sync = openSync()
    sync.restoreDesktopState({ revision: 25, cloud: true, accountHash: hashA })
    await assert.rejects(
      () => sync.handle({ action: 'syncResetVault', confirmed: true, revision: 25 }),
      { name: 'PreviewError', code: 'conflict' },
    )
    const reviewSnap = assertClean(
      await sync.handle({ action: 'syncResetReview', confirmed: true, revision: 25 }),
    )
    assert.equal(reviewSnap.resetReview, true)
    assert.equal(reviewSnap.revision, 26)
    // Transient resetReview state must NOT export reusable cloud/accountHash across sleep.
    assert.deepEqual(sync.sleepDesktopState(), { revision: 26 })
    await sync.close()

    // 8. Invalidated handoff ({ revision } only) rejects even when cloud is off and signed out.
    cloud = false
    accountId = null
    sync = openSync()
    sync.restoreDesktopState({ revision: 30 })
    await assert.rejects(
      () => sync.handle({ action: 'syncCreate', confirmed: true, revision: 30 }),
      { name: 'PreviewError', code: 'conflict' },
    )
    const afterInvalidated = assertClean(await sync.handle({ action: 'syncStatus' }))
    assert.equal(afterInvalidated.state, 'cloud-off')
    assert.equal(afterInvalidated.revision, 31)
    await sync.close()
  } finally {
    cloud = true
    accountId = acctA
    for (const inst of instances) await inst.close().catch(() => {})
    await rm(root, { recursive: true, force: true })
  }
}

export async function verifySyncParityAndAutoSync(LiveConfigSync, helpers) {
  const { DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch } = helpers
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-config-sync-parity-'))
  const mockCipher = createMockCipher()
  try {
    // 16. Collections sync & snapshot rollback complete in one step without extra
    //     reviewCollections confirmation, while S6 executable gate and conflicts stay active.
    const parityRoot = path.join(root, 'parity-workspace')
    const parityA = path.join(parityRoot, 'a')
    const parityB = path.join(parityRoot, 'b')
    await mkdir(parityA, { recursive: true })
    await mkdir(parityB, { recursive: true })
    const parityVault = new FakeVault()
    const makeWorkspace = () => {
      const files = {
        commands: new Map(),
        workflows: new Map(),
      }
      return {
        files,
        workspace: {
          supported: ['commandsRoles', 'workflows'],
          create: () => ({
            readLocalInput: async () => ({
              commandsRoles: [...files.commands.entries()].map(([name, content]) => ({
                id: `command:${name}`,
                kind: 'command',
                name,
                content,
              })),
              workflows: [...files.workflows.entries()].map(([id, content]) => ({
                id,
                name: id,
                description: '',
                format: 1,
                content,
              })),
            }),
            applyRemoteChanges: async (batch) => {
              const upserts = []
              const deletes = []
              for (const u of batch.upserts) {
                if (u.domain === 'commands-roles' && u.value?.kind === 'command') {
                  files.commands.set(u.value.name, u.value.content)
                  upserts.push({ domain: u.domain, itemId: u.itemId, status: 'applied' })
                } else if (u.domain === 'workflows' && typeof u.value?.content === 'string') {
                  files.workflows.set(u.value.id ?? u.itemId, u.value.content)
                  upserts.push({ domain: u.domain, itemId: u.itemId, status: 'applied' })
                }
              }
              for (const d of batch.deletes) {
                if (d.domain === 'commands-roles' && d.itemId.startsWith('command:')) {
                  files.commands.delete(d.itemId.slice('command:'.length))
                  deletes.push({ domain: d.domain, itemId: d.itemId, status: 'applied' })
                } else if (d.domain === 'workflows') {
                  files.workflows.delete(d.itemId)
                  deletes.push({ domain: d.domain, itemId: d.itemId, status: 'applied' })
                }
              }
              return { upserts, deletes }
            },
          }),
        },
      }
    }
    const wsA = makeWorkspace()
    const wsB = makeWorkspace()
    wsA.files.commands.set('note', 'initial note\n')
    wsA.files.workflows.set('deploy', 'name: Deploy\nsteps:\n  - id: s1\n    run: echo hi\n')
    let parityCode = ''
    const syncParityA = new LiveConfigSync({
      profile: parityA,
      cloud: () => true,
      accountId: () => 'parity-acct',
      deviceId: async () => 'dev-parity-a',
      settings: createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch),
      workspace: wsA.workspace,
      ready: async () => {},
      publish: () => {},
      backend: (_devId, _acctId, signal) => parityVault.createBackend(signal),
      copyRecoveryCode: async (code) => {
        parityCode = code
      },
      cipher: mockCipher.cipher,
    })
    const syncParityB = new LiveConfigSync({
      profile: parityB,
      cloud: () => true,
      accountId: () => 'parity-acct',
      deviceId: async () => 'dev-parity-b',
      settings: createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch),
      workspace: wsB.workspace,
      ready: async () => {},
      publish: () => {},
      backend: (_devId, _acctId, signal) => parityVault.createBackend(signal),
      copyRecoveryCode: async () => {},
      cipher: mockCipher.cipher,
    })
    const parityPrefs = {
      enabled: true,
      relayPush: false,
      executableGate: true,
      settings: false,
      clientPrefs: false,
      layout: false,
      usage: false,
      terminal: false,
      collections: { commandsRoles: true, workflows: true },
    }
    try {
      let stA = await syncParityA.handle({ action: 'syncStatus' })
      stA = await syncParityA.handle({
        action: 'syncCreate',
        confirmed: true,
        revision: stA.revision,
      })
      // Enabling collections sync uploads directly in one step (no reviewCollections pause!).
      stA = await syncParityA.handle({
        action: 'syncConfigure',
        confirmed: true,
        revision: stA.revision,
        preferences: parityPrefs,
      })
      assert.equal(stA.state, 'ready')
      assert.equal(stA.problem, undefined)
      assert.equal(stA.workspace?.changes, undefined)
      assert.equal(parityVault.putCalls, 2)
      stA = await syncParityA.handle({
        action: 'syncCopy',
        confirmed: true,
        revision: stA.revision,
      })
      assert.ok(parityCode)

      let stB = await syncParityB.handle({ action: 'syncStatus' })
      stB = await syncParityB.handle({
        action: 'syncRestore',
        confirmed: true,
        revision: stB.revision,
        recoveryCode: parityCode,
      })
      // Device B receives safe commands directly without reviewCollections confirmation,
      // while executable workflow is still gated by S6 executableGate!
      stB = await syncParityB.handle({
        action: 'syncConfigure',
        confirmed: true,
        revision: stB.revision,
        preferences: parityPrefs,
      })
      assert.equal(wsB.files.commands.get('note'), 'initial note\n')
      assert.equal(wsB.files.workflows.get('deploy'), undefined)
      assert.equal(stB.problem, 'review')
      assert.equal(stB.workspace?.changes, undefined)
      assert.deepEqual(
        stB.workspace?.approvals?.map((a) => a.collection),
        ['workflows'],
      )
      // Approving the S6 gated workflow applies it immediately.
      stB = await syncParityB.handle({
        action: 'syncReview',
        confirmed: true,
        revision: stB.revision,
        choice: 'approve',
        index: 0,
      })
      assert.equal(stB.state, 'ready')
      assert.equal(wsB.files.workflows.get('deploy'), wsA.files.workflows.get('deploy'))

      // Local snapshot rollback also completes in one step (no second "Review snapshot changes").
      assert.ok(stB.backupCount >= 1)
      const beforeRollbackLists = parityVault.listCalls
      stB = await syncParityB.handle({
        action: 'syncRollback',
        confirmed: true,
        revision: stB.revision,
        backup: 0,
        extras: ['collections', 'collectionsOnly'],
      })
      assert.equal(stB.state, 'ready')
      assert.equal(stB.rolledBack, true)
      assert.equal(stB.workspace?.changes, undefined)
      assert.equal(parityVault.listCalls, beforeRollbackLists)
      assert.equal(wsB.files.workflows.get('deploy'), undefined)

      // Concurrent edits on both devices still produce a conflict and resolve cleanly.
      wsA.files.commands.set('note', 'from device A\n')
      wsB.files.commands.set('note', 'from device B\n')
      stA = await syncParityA.handle({
        action: 'syncNow',
        confirmed: true,
        revision: stA.revision,
        extras: ['collections', 'collectionsOnly'],
      })
      assert.equal(stA.state, 'ready')
      stB = await syncParityB.handle({
        action: 'syncNow',
        confirmed: true,
        revision: stB.revision,
        extras: ['collections', 'collectionsOnly'],
      })
      assert.equal(stB.problem, 'conflict')
      assert.deepEqual(
        stB.workspace?.conflicts?.map((c) => c.collection),
        ['commandsRoles'],
      )
      stB = await syncParityB.handle({
        action: 'syncReview',
        confirmed: true,
        revision: stB.revision,
        choice: 'local',
        index: 0,
      })
      assert.equal(stB.state, 'ready')
      assert.equal(wsB.files.commands.get('note'), 'from device B\n')
    } finally {
      await syncParityA.close()
      await syncParityB.close()
    }

    // 17. AutoSync background local-change detection & flush (fully isolated offline FakeVault).
    const autoProfile = path.join(root, 'auto-sync-profile')
    await mkdir(autoProfile, { recursive: true })
    const autoVault = new FakeVault()
    const autoSettings = createFakeSettings(DEFAULT_SETTINGS, mergeSettings, validateSettingsPatch)
    const published = []
    const autoWarnings = []
    const autoSyncInst = new LiveConfigSync({
      profile: autoProfile,
      cloud: () => true,
      accountId: () => 'auto-acct',
      deviceId: async () => 'dev-auto',
      settings: autoSettings,
      ready: async () => {},
      publish: (snap) => published.push(snap),
      warn: (msg) => autoWarnings.push(msg),
      backend: (_devId, _acctId, signal) => autoVault.createBackend(signal),
      copyRecoveryCode: async () => {},
      autoSync: {
        hostReady: () => true,
        handOver: async () => {},
        online: () => true,
        folders: [],
      },
      cipher: mockCipher.cipher,
    })
    try {
      let autoSt = await autoSyncInst.handle({ action: 'syncStatus' })
      autoSt = await autoSyncInst.handle({
        action: 'syncCreate',
        confirmed: true,
        revision: autoSt.revision,
      })
      autoSt = await autoSyncInst.handle({
        action: 'syncConfigure',
        confirmed: true,
        revision: autoSt.revision,
        preferences: {
          enabled: true,
          relayPush: false,
          settings: true,
          clientPrefs: false,
          layout: false,
          usage: false,
          terminal: false,
        },
      })
      assert.equal(autoSt.state, 'ready')
      const putsAfterInitial = autoVault.putCalls
      // Mutate a synced setting locally and notify AutoSync, then flush on exit.
      autoSettings.set((cur) => {
        cur.appearance.zoom = 125
        return cur
      })
      autoSyncInst.localChanged()
      await autoSyncInst.flushAutomatic(3000)
      assert.ok(
        autoVault.putCalls > putsAfterInitial,
        'AutoSync flush must upload pending local changes',
      )
      assert.ok(
        published.some((s) => s.state === 'ready' && (s.pushed ?? 0) >= 1),
        'AutoSync upload must publish the updated ready snapshot',
      )
      assert.deepEqual(autoWarnings, [])
    } finally {
      await autoSyncInst.close()
    }
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const alias = { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') }
  const load = (file) => runnerImport(file, { resolve: { alias }, logLevel: 'silent' })
  const [syncMod, settingsMod, schemaMod, cryptoMod, backendMod, domainMod, providerMod] =
    await Promise.all([
      load(path.join(import.meta.dirname, 'live-config-sync.ts')),
      load(path.resolve(import.meta.dirname, '../../../src/shared/settings.ts')),
      load(path.resolve(import.meta.dirname, '../../../src/host-services/settings-schema.ts')),
      load(path.resolve(import.meta.dirname, '../../../src/host-services/sync/crypto.ts')),
      load(path.resolve(import.meta.dirname, '../../../src/host-services/sync/cloud-backend.ts')),
      load(path.resolve(import.meta.dirname, '../../../src/shared/config-sync.ts')),
      load(path.resolve(import.meta.dirname, '../../../src/host-services/sync/provider.ts')),
    ])
  await verifyLiveConfigSync(
    syncMod.module.LiveConfigSync,
    {
      DEFAULT_SETTINGS: settingsMod.module.DEFAULT_SETTINGS,
      mergeSettings: schemaMod.module.mergeSettings,
      validateSettingsPatch: schemaMod.module.validateSettingsPatch,
      generateMasterKey: cryptoMod.module.generateMasterKey,
      encodeRecoveryCode: cryptoMod.module.encodeRecoveryCode,
      decodeRecoveryCode: cryptoMod.module.decodeRecoveryCode,
      encryptSyncJson: cryptoMod.module.encryptSyncJson,
      decryptSyncJson: cryptoMod.module.decryptSyncJson,
      SyncBackendError: backendMod.module.SyncBackendError,
      encodeSyncItemId: domainMod.module.encodeSyncItemId,
      exportPortableWorkspace: providerMod.module.exportPortableWorkspace,
    },
    syncMod.module.SAFE_SYNC_SETTINGS_KEYS,
  )
  console.log('Live config sync checks passed.')
}
