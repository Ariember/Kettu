// Run alone with `node native/desktop/preview/live-credentials.test.mjs`.
// Uses only temporary profiles under os.tmpdir() and dummy ciphers/hosts; never touches real profiles or credentials.
import assert from 'node:assert/strict'
import console from 'node:console'
import {
  link,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  symlink,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'

const CANARY = 'secret-credential-canary-9182'
const SECRET_URL = 'https://user:pass@secret.example.test/oauth/token'

const OAUTH_SERVER = {
  id: 'app.linear/linear',
  name: 'linear',
  title: 'Linear',
  source: 'registry',
  version: '1.0.0',
  spec: {
    type: 'http',
    transport: 'streamable-http',
    url: 'https://mcp.linear.app/mcp',
    headers: [],
    oauth: { flow: 'browser' },
  },
  agents: 'all',
  on: true,
}

const PLAIN_SERVER = {
  id: 'io.github.example/plain-mcp',
  name: 'plain',
  title: 'Plain',
  source: 'registry',
  version: '1.0.0',
  spec: {
    type: 'http',
    transport: 'streamable-http',
    url: 'https://mcp.example.com/plain',
    headers: [],
  },
  agents: 'all',
  on: true,
}

function xorBytes(bytes) {
  return Buffer.from(bytes.map((b) => b ^ 0x5a))
}

function createDummyCipher(options = {}) {
  let available = options.available ?? true
  let failEncrypt = options.failEncrypt ?? false
  let encryptGate = null
  return {
    setAvailable(next) {
      available = next
    },
    setFailEncrypt(next) {
      failEncrypt = next
    },
    setEncryptGate(gate) {
      encryptGate = gate
    },
    cipher: {
      available: async () => available,
      plainText: () => !available,
      encrypt: async (text) => {
        if (encryptGate) {
          const gate = encryptGate
          encryptGate = null
          gate.entered.resolve()
          await gate.resume.promise
        }
        if (failEncrypt) {
          throw new Error(`raw dpapi failure ${CANARY} ${SECRET_URL} C:\\Users\\secret\\path`)
        }
        return xorBytes(Buffer.from(text, 'utf8'))
      },
      decrypt: async (encrypted) => ({
        result: xorBytes(encrypted).toString('utf8'),
        shouldReEncrypt: false,
      }),
    },
  }
}

function createMockHost() {
  const pushes = []
  const replies = new Map()
  const events = []
  const waiters = new Map()
  const pushWaiters = []

  const recordReply = (kind, callId, error) => {
    if (error !== null) {
      assert.equal(typeof error, 'string')
      assert.equal(error.includes(CANARY), false, `Canary leaked in ${kind}(${callId}): ${error}`)
      assert.equal(error.includes(SECRET_URL), false, `URL leaked in ${kind}(${callId}): ${error}`)
    }
    const list = replies.get(callId) ?? []
    list.push({ kind, error })
    replies.set(callId, list)
    events.push({ type: 'reply', kind, callId, error })
    const waiter = waiters.get(callId)
    if (waiter) {
      waiters.delete(callId)
      waiter({ kind, error })
    }
  }

  return {
    pushes,
    replies,
    events,
    waitCall(callId) {
      const existing = replies.get(callId)?.[0]
      if (existing !== undefined) return Promise.resolve(existing)
      return new Promise((resolve) => {
        waiters.set(callId, resolve)
      })
    },
    waitNextPush(afterCount = pushes.length) {
      if (pushes.length > afterCount) return Promise.resolve(pushes.at(-1))
      return new Promise((resolve) => {
        pushWaiters.push({ afterCount, resolve })
      })
    },
    host: {
      browserResult() {},
      openBrowserResult() {},
      settingsResult() {},
      themeResult() {},
      setMarketKeys(
        values,
        oauth,
        agentEnv,
        pluginSecrets,
        backupKey,
        botWebhookSecrets,
        botChannelSecrets,
        providerKeys,
        providerKeysPlainText,
        providerKeyAddresses,
      ) {
        const snapshot = {
          values,
          oauth,
          agentEnv,
          pluginSecrets,
          backupKey,
          botWebhookSecrets,
          botChannelSecrets,
          providerKeys,
          providerKeysPlainText,
          providerKeyAddresses,
        }
        pushes.push(snapshot)
        events.push({ type: 'push', snapshot })
        for (let i = pushWaiters.length - 1; i >= 0; i--) {
          if (pushes.length > pushWaiters[i].afterCount) {
            const waiter = pushWaiters[i]
            pushWaiters.splice(i, 1)
            waiter.resolve(snapshot)
          }
        }
      },
      mcpBackupKeyResult(callId, error) {
        recordReply('mcp-backup-key', callId, error)
      },
      pluginSecretResult(callId, error) {
        recordReply('plugin-secret', callId, error)
      },
      botWebhookSecretResult(callId, error) {
        recordReply('bot-webhook-secret', callId, error)
      },
      botChannelSecretResult(callId, error) {
        recordReply('bot-channel-secret', callId, error)
      },
      providerKeyResult(callId, error) {
        recordReply('provider-key', callId, error)
      },
    },
  }
}

export async function verifyLiveCredentials({
  LiveCredentials,
  answerUnboundCredentialCall,
  answerUnboundDesktopCall,
  liveIdentityCipher,
  createWindowsDpapiCipher,
  MAX_DPAPI_PLAINTEXT_BYTES,
  MAX_DPAPI_CIPHERTEXT_BYTES,
  PreviewError,
  openProcessLog,
  flushLogSync,
}) {
  const root = await mkdtemp(path.join(tmpdir(), 'gpui-live-credentials-'))
  const logDir = path.join(root, 'logs')
  await mkdir(logDir)
  openProcessLog({ dir: logDir, name: 'credentials-test', level: 'info', echo: false })

  try {
    // 1. Unbound fallback settles every credential callId explicitly and ignores non-safe callIds.
    {
      const mock = createMockHost()
      assert.equal(
        answerUnboundCredentialCall(mock.host, { type: 'host:mcp-backup-key', callId: 1 }),
        true,
      )
      assert.equal(
        answerUnboundCredentialCall(mock.host, {
          type: 'host:plugin-secret',
          callId: 2,
          pluginId: 'p1234567890ab',
          key: 'token',
          value: CANARY,
        }),
        true,
      )
      assert.equal(
        answerUnboundCredentialCall(mock.host, {
          type: 'host:bot-webhook-secret',
          callId: 3,
          entryId: 'wh_1234567890abcdef',
          value: CANARY,
        }),
        true,
      )
      assert.equal(
        answerUnboundCredentialCall(mock.host, {
          type: 'host:bot-channel-secret',
          callId: 4,
          connectionId: 'bcc_1234567890abcdef',
          values: { token: CANARY },
        }),
        true,
      )
      assert.equal(
        answerUnboundCredentialCall(mock.host, {
          type: 'host:provider-key',
          callId: 5,
          providerId: 'openai',
          value: CANARY,
        }),
        true,
      )
      assert.equal(
        answerUnboundCredentialCall(mock.host, {
          type: 'host:market-oauth',
          serverId: OAUTH_SERVER.id,
          state: JSON.stringify({ token: CANARY }),
        }),
        true,
      )
      assert.equal(
        answerUnboundCredentialCall(mock.host, {
          type: 'host:provider-key',
          callId: Number.NaN,
          providerId: 'openai',
          value: CANARY,
        }),
        true,
      )
      assert.equal(
        answerUnboundCredentialCall(mock.host, {
          type: 'host:settings-call',
          callId: 6,
          call: { kind: 'read' },
        }),
        false,
      )
      for (const id of [1, 2, 3, 4, 5]) {
        assert.equal(mock.replies.get(id)?.length, 1)
        assert.equal(mock.replies.get(id)[0].error, 'credentials_unavailable')
      }
      assert.equal(mock.replies.size, 5)

      // Verify combined unbound dispatch (matching answerDesktopCall in live-service.ts).
      const settingsReplies = []
      const desktopMock = createMockHost()
      desktopMock.host.settingsResult = (callId, answer) => settingsReplies.push([callId, answer])
      const dispatchUnbound = (host, message) => {
        if (answerUnboundCredentialCall(host, message)) return
        answerUnboundDesktopCall(host, message)
      }
      dispatchUnbound(desktopMock.host, {
        type: 'host:provider-key',
        callId: 21,
        providerId: 'openai',
        value: CANARY,
      })
      dispatchUnbound(desktopMock.host, {
        type: 'host:settings-call',
        callId: 22,
        call: { kind: 'read' },
      })
      assert.deepEqual(desktopMock.replies.get(21), [
        { kind: 'provider-key', error: 'credentials_unavailable' },
      ])
      assert.deepEqual(settingsReplies, [[22, { error: 'settings_unavailable' }]])
    }

    // 2. live-identity-cipher interface & DPAPI plaintext/ciphertext boundary guarantees.
    {
      assert.equal(typeof liveIdentityCipher.available, 'function')
      assert.equal(typeof liveIdentityCipher.encrypt, 'function')
      assert.equal(typeof liveIdentityCipher.decrypt, 'function')
      assert.equal(typeof liveIdentityCipher.plainText, 'function')
      assert.ok(MAX_DPAPI_CIPHERTEXT_BYTES > MAX_DPAPI_PLAINTEXT_BYTES)

      // Injected runner simulating a 512-byte DPAPI envelope header on Protect.
      let runnerCalls = 0
      const ENVELOPE = Buffer.alloc(512, 0x44)
      const dpapiCipher = createWindowsDpapiCipher(async (method, input) => {
        runnerCalls += 1
        if (method === 'Protect') {
          const out = Buffer.allocUnsafe(ENVELOPE.length + input.length)
          ENVELOPE.copy(out, 0)
          input.copy(out, ENVELOPE.length)
          return out
        }
        if (
          input.length < ENVELOPE.length ||
          !input.subarray(0, ENVELOPE.length).equals(ENVELOPE)
        ) {
          throw new Error('bad dpapi header')
        }
        return Buffer.from(input.subarray(ENVELOPE.length))
      })
      assert.equal(await dpapiCipher.available(), true)
      assert.equal(dpapiCipher.plainText(), false)

      // Exact MAX_DPAPI_PLAINTEXT_BYTES plaintext produces ciphertext > MAX_DPAPI_PLAINTEXT_BYTES
      // and MUST round-trip back through decrypt() cleanly.
      const maxPlain = 'a'.repeat(MAX_DPAPI_PLAINTEXT_BYTES)
      const sealedMax = await dpapiCipher.encrypt(maxPlain)
      assert.equal(sealedMax.length, MAX_DPAPI_PLAINTEXT_BYTES + ENVELOPE.length)
      assert.ok(sealedMax.length > MAX_DPAPI_PLAINTEXT_BYTES)
      assert.ok(sealedMax.length <= MAX_DPAPI_CIPHERTEXT_BYTES)
      const openedMax = await dpapiCipher.decrypt(sealedMax)
      assert.equal(openedMax.result.length, MAX_DPAPI_PLAINTEXT_BYTES)
      assert.equal(openedMax.result, maxPlain)
      assert.equal(openedMax.shouldReEncrypt, false)

      // Empty plaintext round-trip.
      const sealedEmpty = await dpapiCipher.encrypt('')
      assert.equal(sealedEmpty.length, ENVELOPE.length)
      assert.equal((await dpapiCipher.decrypt(sealedEmpty)).result, '')

      // Oversized plaintext, empty ciphertext, and oversized ciphertext reject fast without runner.
      const callsBeforeGuards = runnerCalls
      await assert.rejects(() => dpapiCipher.encrypt('a'.repeat(MAX_DPAPI_PLAINTEXT_BYTES + 1)), {
        name: 'PreviewError',
        code: 'request_failed',
      })
      await assert.rejects(() => dpapiCipher.decrypt(Buffer.alloc(0)), {
        name: 'PreviewError',
        code: 'request_failed',
      })
      await assert.rejects(
        () => dpapiCipher.decrypt(Buffer.alloc(MAX_DPAPI_CIPHERTEXT_BYTES + 1)),
        {
          name: 'PreviewError',
          code: 'request_failed',
        },
      )
      assert.equal(runnerCalls, callsBeforeGuards)

      // Runner producing empty or oversized Protect output is rejected so undecryptable blobs are never persisted.
      const emptyProtect = createWindowsDpapiCipher(async () => Buffer.alloc(0))
      await assert.rejects(() => emptyProtect.encrypt('x'), {
        name: 'PreviewError',
        code: 'request_failed',
      })
      const oversizeProtect = createWindowsDpapiCipher(async () =>
        Buffer.alloc(MAX_DPAPI_CIPHERTEXT_BYTES + 1),
      )
      await assert.rejects(() => oversizeProtect.encrypt('x'), {
        name: 'PreviewError',
        code: 'request_failed',
      })

      // Runner returning oversized Unprotect output is rejected.
      const oversizeUnprotect = createWindowsDpapiCipher(async () =>
        Buffer.alloc(MAX_DPAPI_PLAINTEXT_BYTES + 1),
      )
      await assert.rejects(() => oversizeUnprotect.decrypt(Buffer.from('abc')), {
        name: 'PreviewError',
        code: 'request_failed',
      })

      // Runner error never leaks secret, URL, or raw exception details.
      const failingDpapi = createWindowsDpapiCipher(async () => {
        throw new Error(`powershell failed with ${CANARY} ${SECRET_URL}`)
      })
      await assert.rejects(
        () => failingDpapi.encrypt(CANARY),
        (err) =>
          err?.name === 'PreviewError' &&
          err.code === 'request_failed' &&
          !err.message.includes(CANARY) &&
          !err.message.includes(SECRET_URL),
      )
    }

    // 3. Reject empty, blank, relative, missing, and symlinked profile paths before touching disk.
    const targetDir = path.join(root, 'target-profile')
    await mkdir(targetDir)
    const linkedProfile = path.join(root, 'linked-profile')
    await symlink(targetDir, linkedProfile, process.platform === 'win32' ? 'junction' : 'dir')

    for (const badProfile of [
      '',
      '   ',
      'relative-profile',
      path.join(root, 'missing'),
      linkedProfile,
    ]) {
      await assert.rejects(
        () =>
          LiveCredentials.load({
            profile: badProfile,
            servers: () => [],
            cipher: createDummyCipher().cipher,
            plainTextAllowed: false,
          }),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
    }
    assert.deepEqual(await readdir(targetDir), [])

    // 4. Empty valid profile loads cleanly without writing market-keys.json, binds and handles all 6 messages.
    const profile = path.join(root, 'profile-main')
    await mkdir(profile)
    const keysPath = path.join(profile, 'market-keys.json')
    let servers = [OAUTH_SERVER, PLAIN_SERVER]
    const dummy = createDummyCipher({ available: true })

    const creds = await LiveCredentials.load({
      profile,
      servers: () => servers,
      cipher: dummy.cipher,
      plainTextAllowed: false,
    })
    assert.deepEqual(await readdir(profile), [])

    const mock = createMockHost()
    creds.bind(mock.host)
    assert.equal(mock.pushes.length, 1)
    assert.deepEqual(mock.pushes[0].values, {})
    assert.deepEqual(mock.pushes[0].oauth, {})
    assert.deepEqual(mock.pushes[0].pluginSecrets, {})
    assert.equal(mock.pushes[0].backupKey, undefined)
    assert.equal(mock.pushes[0].providerKeys, undefined)

    // 4a. host:mcp-backup-key pushes backupKey BEFORE mcpBackupKeyResult settles.
    const eventsBeforeBackup = mock.events.length
    assert.equal(creds.handle(mock.host, { type: 'host:mcp-backup-key', callId: 101 }), true)
    const backupReply = await mock.waitCall(101)
    assert.deepEqual(backupReply, { kind: 'mcp-backup-key', error: null })
    const backupEvents = mock.events.slice(eventsBeforeBackup)
    assert.equal(backupEvents[0].type, 'push')
    assert.equal(typeof backupEvents[0].snapshot.backupKey, 'string')
    assert.equal(backupEvents[0].snapshot.backupKey.length, 44)
    assert.equal(backupEvents[1].type, 'reply')
    assert.equal(backupEvents[1].callId, 101)

    // 4b. host:provider-key, host:plugin-secret, host:bot-webhook-secret, host:bot-channel-secret
    const providerKeyVal = `sk-${CANARY}-provider`
    const pluginSecretVal = `plg-${CANARY}-secret`
    const webhookSecretVal = `whs-${CANARY}-secret`
    const channelTokenVal = `chn-${CANARY}-token`
    const oauthStateVal = JSON.stringify({
      tokens: { access_token: `at-${CANARY}`, refresh_token: `rt-${CANARY}` },
    })

    creds.handle(mock.host, {
      type: 'host:provider-key',
      callId: 102,
      providerId: 'openai',
      value: `  ${providerKeyVal}  `,
    })
    creds.handle(mock.host, {
      type: 'host:plugin-secret',
      callId: 103,
      pluginId: 'p1234567890ab',
      key: 'api_token',
      value: pluginSecretVal,
    })
    creds.handle(mock.host, {
      type: 'host:bot-webhook-secret',
      callId: 104,
      entryId: 'wh_1234567890abcdef',
      value: webhookSecretVal,
    })
    creds.handle(mock.host, {
      type: 'host:bot-channel-secret',
      callId: 105,
      connectionId: 'bcc_1234567890abcdef',
      values: { botToken: channelTokenVal },
    })

    const [r102, r103, r104, r105] = await Promise.all([
      mock.waitCall(102),
      mock.waitCall(103),
      mock.waitCall(104),
      mock.waitCall(105),
    ])
    assert.deepEqual(r102, { kind: 'provider-key', error: null })
    assert.deepEqual(r103, { kind: 'plugin-secret', error: null })
    assert.deepEqual(r104, { kind: 'bot-webhook-secret', error: null })
    assert.deepEqual(r105, { kind: 'bot-channel-secret', error: null })

    // 4c. host:market-oauth accepted for OAuth server, refused for plain/unknown server.
    const pushCountBeforeOAuth = mock.pushes.length
    creds.handle(mock.host, {
      type: 'host:market-oauth',
      serverId: OAUTH_SERVER.id,
      state: oauthStateVal,
    })
    const oauthPush = await mock.waitNextPush(pushCountBeforeOAuth)
    assert.equal(oauthPush.oauth[OAUTH_SERVER.id], oauthStateVal)

    const pushCountBeforeBadOAuth = mock.pushes.length
    creds.handle(mock.host, {
      type: 'host:market-oauth',
      serverId: PLAIN_SERVER.id,
      state: oauthStateVal,
    })
    const refusedOAuthPush = await mock.waitNextPush(pushCountBeforeBadOAuth)
    assert.equal(refusedOAuthPush.oauth[PLAIN_SERVER.id], undefined)
    assert.equal(refusedOAuthPush.oauth[OAUTH_SERVER.id], oauthStateVal)

    // Disk file is encrypted and contains zero plaintext canary strings.
    const rawOnDisk = await readFile(keysPath, 'utf8')
    assert.equal(rawOnDisk.includes(CANARY), false)
    assert.equal(JSON.parse(rawOnDisk).encrypted, true)

    // Invalid inputs return 'invalid_credential' without leaking canary or mutating store.
    creds.handle(mock.host, {
      type: 'host:provider-key',
      callId: 106,
      providerId: 'bad provider id!',
      value: CANARY,
    })
    creds.handle(mock.host, {
      type: 'host:provider-key',
      callId: 107,
      providerId: 'openai',
      value: `${CANARY}\nInjected: yes`,
    })
    creds.handle(mock.host, {
      type: 'host:plugin-secret',
      callId: 108,
      pluginId: '../escape',
      key: 'token',
      value: CANARY,
    })
    creds.handle(mock.host, {
      type: 'host:bot-webhook-secret',
      callId: 109,
      entryId: 'short',
      value: CANARY,
    })
    creds.handle(mock.host, {
      type: 'host:bot-channel-secret',
      callId: 110,
      connectionId: 'bad',
      values: { token: CANARY },
    })
    for (const id of [106, 107, 108, 109, 110]) {
      assert.equal((await mock.waitCall(id)).error, 'invalid_credential')
    }

    // 4d. Persist across reload and bind to a fresh host.
    await creds.close()
    const reloaded = await LiveCredentials.load({
      profile,
      servers: () => servers,
      cipher: dummy.cipher,
      plainTextAllowed: false,
    })
    const mock2 = createMockHost()
    reloaded.bind(mock2.host)
    assert.equal(mock2.pushes.length, 1)
    assert.equal(mock2.pushes[0].providerKeys?.openai, providerKeyVal)
    assert.equal(mock2.pushes[0].pluginSecrets?.p1234567890ab?.api_token, pluginSecretVal)
    assert.equal(mock2.pushes[0].botWebhookSecrets?.wh_1234567890abcdef, webhookSecretVal)
    assert.equal(mock2.pushes[0].botChannelSecrets?.bcc_1234567890abcdef?.botToken, channelTokenVal)
    assert.equal(mock2.pushes[0].oauth?.[OAUTH_SERVER.id], oauthStateVal)
    assert.equal(mock2.pushes[0].backupKey, backupEvents[0].snapshot.backupKey)

    // Clearing values works and hot-updates host.
    reloaded.handle(mock2.host, {
      type: 'host:provider-key',
      callId: 201,
      providerId: 'openai',
      value: null,
    })
    reloaded.handle(mock2.host, {
      type: 'host:plugin-secret',
      callId: 202,
      pluginId: 'p1234567890ab',
      key: null,
      value: null,
    })
    reloaded.handle(mock2.host, {
      type: 'host:bot-webhook-secret',
      callId: 203,
      entryId: 'wh_1234567890abcdef',
      value: null,
    })
    reloaded.handle(mock2.host, {
      type: 'host:bot-channel-secret',
      callId: 204,
      connectionId: 'bcc_1234567890abcdef',
      values: null,
    })
    for (const id of [201, 202, 203, 204]) {
      assert.equal((await mock2.waitCall(id)).error, null)
    }
    const latestAfterClear = mock2.pushes.at(-1)
    assert.equal(latestAfterClear.providerKeys, undefined)
    assert.deepEqual(latestAfterClear.pluginSecrets, {})
    assert.equal(latestAfterClear.botWebhookSecrets, undefined)
    assert.equal(latestAfterClear.botChannelSecrets, undefined)

    // 5. Encryption error never fakes success or leaks canary/URL/path.
    const pushesBeforeFail = mock2.pushes.length
    dummy.setFailEncrypt(true)
    reloaded.handle(mock2.host, {
      type: 'host:provider-key',
      callId: 205,
      providerId: 'anthropic',
      value: `sk-${CANARY}-fail`,
    })
    assert.equal((await mock2.waitCall(205)).error, 'credentials_write_failed')
    assert.equal(mock2.pushes.length, pushesBeforeFail)
    dummy.setFailEncrypt(false)

    // 6. Hardlink planted at market-keys.json.tmp after load blocks writes without touching target.
    const guardTarget = path.join(root, 'guard-target.txt')
    await writeFile(guardTarget, 'do-not-overwrite')
    await link(guardTarget, `${keysPath}.tmp`)

    reloaded.handle(mock2.host, {
      type: 'host:provider-key',
      callId: 206,
      providerId: 'anthropic',
      value: `sk-${CANARY}-blocked`,
    })
    assert.equal((await mock2.waitCall(206)).error, 'credentials_unavailable')
    assert.equal(await readFile(guardTarget, 'utf8'), 'do-not-overwrite')

    // OAuth write against planted link also refuses and pushes unchanged state back.
    const beforeBlockedOAuth = mock2.pushes.length
    reloaded.handle(mock2.host, {
      type: 'host:market-oauth',
      serverId: OAUTH_SERVER.id,
      state: JSON.stringify({ tokens: { access_token: `at-${CANARY}-blocked` } }),
    })
    const blockedOAuthPush = await mock2.waitNextPush(beforeBlockedOAuth)
    assert.equal(blockedOAuthPush.oauth[OAUTH_SERVER.id], oauthStateVal)
    assert.equal(await readFile(guardTarget, 'utf8'), 'do-not-overwrite')
    await rm(`${keysPath}.tmp`)

    // 7. Concurrent slow write + close() settles every callId EXACTLY ONCE and flushes cleanly.
    const gate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    dummy.setEncryptGate(gate)
    reloaded.handle(mock2.host, {
      type: 'host:provider-key',
      callId: 301,
      providerId: 'openai',
      value: `sk-${CANARY}-inflight`,
    })
    reloaded.handle(mock2.host, {
      type: 'host:provider-key',
      callId: 302,
      providerId: 'anthropic',
      value: `sk-${CANARY}-queued`,
    })
    await gate.entered.promise
    const closing = reloaded.close()
    reloaded.handle(mock2.host, {
      type: 'host:provider-key',
      callId: 303,
      providerId: 'deepseek',
      value: `sk-${CANARY}-after-close`,
    })
    gate.resume.resolve()
    await closing

    for (const id of [301, 302, 303]) {
      assert.equal(mock2.replies.get(id)?.length, 1, `Expected exact-once reply for callId ${id}`)
      assert.equal(mock2.replies.get(id)[0].error, 'credentials_unavailable')
    }

    // Reloading confirms queued call 302 never executed after close, and startup prune drops removed servers.
    servers = []
    const afterCloseReload = await LiveCredentials.load({
      profile,
      servers: () => servers,
      cipher: dummy.cipher,
      plainTextAllowed: false,
    })
    const mock3 = createMockHost()
    afterCloseReload.bind(mock3.host)
    assert.equal(mock3.pushes[0].providerKeys?.anthropic, undefined)
    assert.deepEqual(mock3.pushes[0].oauth, {})
    await afterCloseReload.close()

    // 8. Hardlink at market-keys.json at load() is rejected without reading or quarantining.
    const linkedStoreProfile = path.join(root, 'profile-hardlink')
    await mkdir(linkedStoreProfile)
    const decoy = path.join(root, 'decoy.json')
    await writeFile(decoy, '{not-json')
    await link(decoy, path.join(linkedStoreProfile, 'market-keys.json'))
    await assert.rejects(
      () =>
        LiveCredentials.load({
          profile: linkedStoreProfile,
          servers: () => [],
          cipher: dummy.cipher,
          plainTextAllowed: false,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    assert.equal(await readFile(decoy, 'utf8'), '{not-json')
    assert.deepEqual(await readdir(linkedStoreProfile), ['market-keys.json'])

    // 9. Write-unavailable and read-only modes never fake success:
    // 9a. plainTextAllowed: false + unavailable cipher refuses writes and leaves profile clean.
    const noEncProfile = path.join(root, 'profile-no-enc')
    await mkdir(noEncProfile)
    const noEncDummy = createDummyCipher({ available: false })
    const noEncCreds = await LiveCredentials.load({
      profile: noEncProfile,
      servers: () => [],
      cipher: noEncDummy.cipher,
      plainTextAllowed: false,
    })
    const noEncMock = createMockHost()
    noEncCreds.bind(noEncMock.host)
    noEncCreds.handle(noEncMock.host, {
      type: 'host:provider-key',
      callId: 401,
      providerId: 'openai',
      value: `sk-${CANARY}-noenc`,
    })
    assert.equal((await noEncMock.waitCall(401)).error, 'credentials_unavailable')
    await assert.rejects(() => stat(path.join(noEncProfile, 'market-keys.json')), {
      code: 'ENOENT',
    })
    await noEncCreds.close()

    // 9b. Existing encrypted file with unavailable cipher loads read-only ('undecryptable') and stays intact.
    const originalEncryptedText = await readFile(keysPath, 'utf8')
    const readOnlyCreds = await LiveCredentials.load({
      profile,
      servers: () => [],
      cipher: noEncDummy.cipher,
      plainTextAllowed: true,
    })
    const roMock = createMockHost()
    readOnlyCreds.bind(roMock.host)
    readOnlyCreds.handle(roMock.host, {
      type: 'host:provider-key',
      callId: 402,
      providerId: 'openai',
      value: `sk-${CANARY}-ro`,
    })
    assert.equal((await roMock.waitCall(402)).error, 'credentials_unavailable')
    assert.equal(await readFile(keysPath, 'utf8'), originalEncryptedText)
    await readOnlyCreds.close()

    // 9c. Newer schema version file loads read-only ('newer') and stays intact.
    const newerProfile = path.join(root, 'profile-newer')
    await mkdir(newerProfile)
    const newerFile = path.join(newerProfile, 'market-keys.json')
    const newerPayload = JSON.stringify({ version: 99, encrypted: false, contents: {} })
    await writeFile(newerFile, newerPayload)
    const newerCreds = await LiveCredentials.load({
      profile: newerProfile,
      servers: () => [],
      cipher: dummy.cipher,
      plainTextAllowed: false,
    })
    const newerMock = createMockHost()
    newerCreds.bind(newerMock.host)
    newerCreds.handle(newerMock.host, {
      type: 'host:mcp-backup-key',
      callId: 403,
    })
    assert.equal((await newerMock.waitCall(403)).error, 'credentials_unavailable')
    assert.equal(await readFile(newerFile, 'utf8'), newerPayload)
    await newerCreds.close()

    // 10. Deleting the last secret removes market-keys.json cleanly.
    const cleanProfile = path.join(root, 'profile-clean-rm')
    await mkdir(cleanProfile)
    const cleanFile = path.join(cleanProfile, 'market-keys.json')
    const cleanCreds = await LiveCredentials.load({
      profile: cleanProfile,
      servers: () => [],
      cipher: dummy.cipher,
      plainTextAllowed: false,
    })
    const cleanMock = createMockHost()
    cleanCreds.bind(cleanMock.host)
    cleanCreds.handle(cleanMock.host, {
      type: 'host:provider-key',
      callId: 501,
      providerId: 'openai',
      value: `sk-${CANARY}-temp`,
    })
    assert.equal((await cleanMock.waitCall(501)).error, null)
    assert.ok((await stat(cleanFile)).size > 0)
    cleanCreds.handle(cleanMock.host, {
      type: 'host:provider-key',
      callId: 502,
      providerId: 'openai',
      value: null,
    })
    assert.equal((await cleanMock.waitCall(502)).error, null)
    await assert.rejects(() => stat(cleanFile), { code: 'ENOENT' })
    await cleanCreds.close()

    // 10b. installMarketKeys supports async publish, rolls back on publish failure,
    //      and pruneMarketKeys removes secrets and surfaces persistence failures visibly.
    {
      const mcpProfile = path.join(root, 'profile-mcp-install')
      await mkdir(mcpProfile)
      const mcpKeysFile = path.join(mcpProfile, 'market-keys.json')
      const mcpDummy = createDummyCipher({ available: true })
      const mcpServerA = {
        id: 'manual:11111111-1111-4111-8111-111111111111',
        name: 'alpha',
        title: 'Alpha',
        source: 'manual',
        version: null,
        spec: {
          type: 'http',
          transport: 'streamable-http',
          url: 'https://mcp.example.com/alpha',
          headers: [{ name: 'Authorization', input: true, secret: true, required: true }],
        },
        agents: 'all',
        on: true,
      }
      const mcpServerB = {
        id: 'manual:22222222-2222-4222-8222-222222222222',
        name: 'beta',
        title: 'Beta',
        source: 'manual',
        version: null,
        spec: {
          type: 'stdio',
          command: 'npx',
          args: ['-y', '@example/mcp-beta'],
          env: [{ name: 'BETA_TOKEN', input: true, secret: true, required: true }],
        },
        agents: 'all',
        on: true,
      }
      let mcpServers = []
      const mcpCreds = await LiveCredentials.load({
        profile: mcpProfile,
        servers: () => mcpServers,
        cipher: mcpDummy.cipher,
        plainTextAllowed: false,
      })
      const mcpMock = createMockHost()
      mcpCreds.bind(mcpMock.host)

      // Async publish failure rolls back encrypted file (removes it when store was empty)
      // and preserves the caller's PreviewError code without pushing secrets to host.
      const pushesBeforeRollback = mcpMock.pushes.length
      await assert.rejects(
        () =>
          mcpCreds.installMarketKeys(
            [{ server: mcpServerA, secrets: { Authorization: `Bearer ${CANARY}-rollback` } }],
            async () => {
              // Keys must already be sealed on disk before publish runs.
              const midDisk = await readFile(mcpKeysFile, 'utf8')
              assert.equal(midDisk.includes(CANARY), false)
              throw new PreviewError('conflict')
            },
          ),
        { name: 'PreviewError', code: 'conflict' },
      )
      assert.equal(mcpMock.pushes.length, pushesBeforeRollback)
      await assert.rejects(() => stat(mcpKeysFile), { code: 'ENOENT' })

      // Async publish success persists encrypted secrets and pushes them to AgentHost.
      const tokenA = `Bearer ${CANARY}-alpha`
      const tokenB = `tok-${CANARY}-beta`
      await mcpCreds.installMarketKeys(
        [{ server: mcpServerA, secrets: { Authorization: tokenA } }],
        async () => {
          await Promise.resolve()
          mcpServers = [mcpServerA]
        },
      )
      assert.equal(mcpMock.pushes.at(-1)?.values?.[mcpServerA.id]?.Authorization, tokenA)
      const encryptedAfterA = await readFile(mcpKeysFile, 'utf8')
      assert.equal(encryptedAfterA.includes(CANARY), false)

      // Invalid secret rejects with invalid_request before publish runs.
      let invalidPublishCalled = false
      await assert.rejects(
        () =>
          mcpCreds.installMarketKeys(
            [{ server: mcpServerB, secrets: { BETA_TOKEN: `${CANARY}\0bad` } }],
            async () => {
              invalidPublishCalled = true
            },
          ),
        { name: 'PreviewError', code: 'invalid_request' },
      )
      assert.equal(invalidPublishCalled, false)

      // Install second server, then remove server A and test prune failure visibility.
      await mcpCreds.installMarketKeys(
        [{ server: mcpServerB, secrets: { BETA_TOKEN: tokenB } }],
        async () => {
          mcpServers = [mcpServerA, mcpServerB]
        },
      )
      assert.equal(mcpMock.pushes.at(-1)?.values?.[mcpServerB.id]?.BETA_TOKEN, tokenB)

      // When cipher fails during prune rewrite (server B still remains), pruneMarketKeys
      // must drop server A from host push AND reject visibly with request_failed.
      mcpServers = [mcpServerB]
      mcpDummy.setFailEncrypt(true)
      await assert.rejects(() => mcpCreds.pruneMarketKeys(), {
        name: 'PreviewError',
        code: 'request_failed',
      })
      assert.equal(mcpMock.pushes.at(-1)?.values?.[mcpServerA.id], undefined)
      assert.equal(mcpMock.pushes.at(-1)?.values?.[mcpServerB.id]?.BETA_TOKEN, tokenB)
      mcpDummy.setFailEncrypt(false)

      // Removing last server prunes cleanly and deletes market-keys.json.
      mcpServers = []
      await mcpCreds.pruneMarketKeys()
      assert.deepEqual(mcpMock.pushes.at(-1)?.values, {})
      await assert.rejects(() => stat(mcpKeysFile), { code: 'ENOENT' })

      // Keyless server install succeeds even when cipher is unavailable.
      mcpDummy.setAvailable(false)
      let keylessPublished = false
      await mcpCreds.installMarketKeys(
        [{ server: { ...mcpServerB, spec: { ...mcpServerB.spec, env: [] } }, secrets: {} }],
        async () => {
          keylessPublished = true
        },
      )
      assert.equal(keylessPublished, true)
      await mcpCreds.close()

      // Non-Windows plainTextAllowed: true + unavailable cipher:
      // - existing credential calls keep plaintext compatibility
      // - installMarketKeys WITH secrets refuses before publish (and enforces again at save)
      // - installMarketKeys WITHOUT secrets still succeeds
      const nonWinProfile = path.join(root, 'profile-nonwin-plain')
      await mkdir(nonWinProfile)
      const nonWinKeysFile = path.join(nonWinProfile, 'market-keys.json')
      let availableCalls = 0
      let flipAfterPrecheck = false
      const nonWinCipher = {
        available: async () => {
          availableCalls += 1
          if (flipAfterPrecheck) {
            // Return true on pre-check, then false when MarketKeys.save checks again.
            return availableCalls % 2 === 1
          }
          return false
        },
        plainText: () => true,
        encrypt: async (text) => xorBytes(Buffer.from(text, 'utf8')),
        decrypt: async (encrypted) => ({
          result: xorBytes(encrypted).toString('utf8'),
          shouldReEncrypt: false,
        }),
      }
      const nonWinCreds = await LiveCredentials.load({
        profile: nonWinProfile,
        servers: () => [],
        cipher: nonWinCipher,
        plainTextAllowed: true,
      })
      const nonWinMock = createMockHost()
      nonWinCreds.bind(nonWinMock.host)

      // Pre-check refusal with plainTextAllowed: true + no cipher.
      let nonWinPublished = false
      await assert.rejects(
        () =>
          nonWinCreds.installMarketKeys(
            [{ server: mcpServerA, secrets: { Authorization: `Bearer ${CANARY}-nonwin` } }],
            async () => {
              nonWinPublished = true
            },
          ),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      assert.equal(nonWinPublished, false)
      await assert.rejects(() => stat(nonWinKeysFile), { code: 'ENOENT' })

      // Actual save() enforcement even if cipher availability flips to false after pre-check.
      availableCalls = 0
      flipAfterPrecheck = true
      await assert.rejects(
        () =>
          nonWinCreds.installMarketKeys(
            [{ server: mcpServerA, secrets: { Authorization: `Bearer ${CANARY}-flip` } }],
            async () => {
              nonWinPublished = true
            },
          ),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      flipAfterPrecheck = false
      assert.equal(nonWinPublished, false)
      await assert.rejects(() => stat(nonWinKeysFile), { code: 'ENOENT' })

      // Keyless MCP install still succeeds on plainTextAllowed: true without cipher.
      let nonWinKeyless = false
      await nonWinCreds.installMarketKeys(
        [{ server: { ...mcpServerB, spec: { ...mcpServerB.spec, env: [] } }, secrets: {} }],
        async () => {
          nonWinKeyless = true
        },
      )
      assert.equal(nonWinKeyless, true)

      // Existing non-MCP credential action preserves plainTextAllowed: true compatibility,
      // and forwards provider key addresses when supplied (#9003).
      nonWinCreds.handle(nonWinMock.host, {
        type: 'host:provider-key',
        callId: 601,
        providerId: 'openai',
        value: 'sk-plain-compat-test',
        addresses: ['https://api.example.com', 'https://alt.example.com'],
      })
      assert.equal((await nonWinMock.waitCall(601)).error, null)
      assert.equal(JSON.parse(await readFile(nonWinKeysFile, 'utf8')).encrypted, false)
      assert.deepEqual(nonWinMock.pushes.at(-1)?.providerKeyAddresses, {
        openai: ['https://alt.example.com', 'https://api.example.com'],
      })
      await nonWinCreds.close()
    }

    // 10c. setMarketKeys & setAgentEnv support single-key set/clear and safe metadata inspection.
    {
      const keyProfile = path.join(root, 'market-key-ops')
      await mkdir(keyProfile, { recursive: true })
      const keyCipher = createDummyCipher({ available: true })
      const keyMock = createMockHost()
      const mcpWithTwoKeys = {
        id: 'io.github.example/two-keys',
        name: 'two-keys',
        title: 'Two Keys',
        source: 'registry',
        version: '1.0.0',
        spec: {
          type: 'stdio',
          command: 'node',
          args: ['server.js'],
          env: [
            { name: 'API_KEY', input: true, secret: true, required: true },
            { name: 'SECONDARY_TOKEN', input: true, secret: true, required: false },
          ],
        },
        agents: 'all',
        on: true,
      }
      const keyCreds = await LiveCredentials.load({
        profile: keyProfile,
        servers: () => [mcpWithTwoKeys],
        cipher: keyCipher.cipher,
        plainTextAllowed: false,
      })
      keyCreds.bind(keyMock.host)

      const s1 = await keyCreds.setMarketKeys({
        serverId: mcpWithTwoKeys.id,
        values: { API_KEY: 'first-secret-value', SECONDARY_TOKEN: 'second-secret-value' },
      })
      assert.deepEqual(s1[mcpWithTwoKeys.id], ['API_KEY', 'SECONDARY_TOKEN'])
      assert.equal(keyMock.pushes.at(-1)?.values[mcpWithTwoKeys.id]?.API_KEY, 'first-secret-value')

      // Clearing a single key keeps the other intact (unblocks live-mcp-install partial clear).
      const s2 = await keyCreds.setMarketKeys({
        serverId: mcpWithTwoKeys.id,
        values: { API_KEY: null },
      })
      assert.deepEqual(s2[mcpWithTwoKeys.id], ['SECONDARY_TOKEN'])
      assert.deepEqual(keyCreds.marketKeyState()[mcpWithTwoKeys.id], ['SECONDARY_TOKEN'])

      // Undeclared key is rejected as invalid_request.
      await assert.rejects(
        () =>
          keyCreds.setMarketKeys({
            serverId: mcpWithTwoKeys.id,
            values: { UNDECLARED: 'nope' },
          }),
        { name: 'PreviewError', code: 'invalid_request' },
      )

      // Agent env set/inspect/clear round-trips cleanly.
      await keyCreds.setAgentEnv('glm', 'ZHIPU_API_KEY', 'agent-env-secret')
      assert.deepEqual(keyCreds.agentEnvState(), { glm: ['ZHIPU_API_KEY'] })
      assert.equal(keyMock.pushes.at(-1)?.agentEnv?.glm?.ZHIPU_API_KEY, 'agent-env-secret')
      await keyCreds.setAgentEnv('glm', 'ZHIPU_API_KEY', null)
      assert.deepEqual(keyCreds.agentEnvState(), {})

      await keyCreds.close()
      await assert.rejects(
        () => keyCreds.setMarketKeys({ serverId: mcpWithTwoKeys.id, values: { API_KEY: 'x' } }),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      await assert.rejects(() => keyCreds.setAgentEnv('glm', 'ZHIPU_API_KEY', 'x'), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
    }

    // 11. Process log receives fixed safe codes for store/write/OAuth warnings and never leaks secrets,
    // ciphertexts, raw exceptions, profile paths, or URLs.
    flushLogSync()
    const logFiles = (await readdir(logDir)).filter((name) => name.endsWith('.log'))
    assert.ok(logFiles.length > 0)
    const logText = (
      await Promise.all(logFiles.map((name) => readFile(path.join(logDir, name), 'utf8')))
    ).join('\n')
    const records = logText
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line))
      .filter((entry) => entry.source === 'credentials')
    const codes = new Set(records.map((entry) => entry.message))
    assert.ok(codes.has('credentials_store_warning'))
    assert.ok(codes.has('credentials_write_failed'))
    assert.ok(codes.has('credentials_unavailable'))
    assert.ok(codes.has('invalid_credential'))
    assert.ok(codes.has('credentials_oauth_refused'))
    for (const entry of records) {
      assert.match(entry.message, /^credentials_[a-z_]+$|^invalid_credential$/)
      assert.equal(entry.data, undefined)
    }
    assert.equal(logText.includes(CANARY), false)
    assert.equal(logText.includes(SECRET_URL), false)
    assert.equal(logText.includes('market-keys.json'), false)
    assert.equal(logText.includes('raw dpapi failure'), false)
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-credentials-runner-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { LiveCredentials, answerUnboundCredentialCall } from ${JSON.stringify(
        path.join(import.meta.dirname, 'live-credentials.ts'),
      )}\n` +
        `export { answerUnboundDesktopCall } from ${JSON.stringify(
          path.join(import.meta.dirname, 'live-desktop-calls.ts'),
        )}\n` +
        `export { liveIdentityCipher, createWindowsDpapiCipher, MAX_DPAPI_PLAINTEXT_BYTES, MAX_DPAPI_CIPHERTEXT_BYTES } from ${JSON.stringify(
          path.join(import.meta.dirname, 'live-identity-cipher.ts'),
        )}\n` +
        `export { PreviewError } from ${JSON.stringify(
          path.join(import.meta.dirname, 'protocol.ts'),
        )}\n` +
        `export { openProcessLog, flushLogSync } from '@shared/log/process-log'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveCredentials(module)
    console.log('Live credentials checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
