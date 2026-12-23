// Run alone with `node native/desktop/preview/live-mcp-install.test.mjs`.
// Uses only isolated temporary profiles under os.tmpdir() and synthetic in-memory hosts/ciphers;
// never touches user configs, runs external commands, or makes network requests.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CANARY = 'mcp-install-secret-canary-7419'
const SECRET_URL = 'https://user:pass@secret.mcp.test/private?token=leak999'

const HTTP_SPEC = {
  type: 'http',
  transport: 'streamable-http',
  url: 'https://mcp.example.com/v1',
  headers: [{ name: 'Authorization', input: true, secret: true, required: true }],
}

const NPX_SPEC = {
  type: 'stdio',
  command: 'npx',
  args: ['-y', '@modelcontextprotocol/server-memory'],
  env: [{ name: 'MEMORY_TOKEN', input: true, secret: true, required: true }],
}

const PLUGIN_SERVER = {
  id: 'plugin:p1234567890ab:shared',
  name: 'shared',
  title: 'Shared Plugin Server',
  source: 'plugin',
  version: null,
  spec: {
    type: 'http',
    transport: 'streamable-http',
    url: 'https://plugin.example.com/mcp',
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
          throw new Error(`raw cipher error ${CANARY} ${SECRET_URL}`)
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
  const installReplies = new Map()
  const waiters = new Map()
  return {
    pushes,
    installReplies,
    waitInstallReply(callId) {
      const existing = installReplies.get(callId)?.[0]
      if (existing !== undefined) return Promise.resolve(existing)
      return new Promise((resolve) => {
        waiters.set(callId, resolve)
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
      ) {
        pushes.push({
          values,
          oauth,
          agentEnv,
          pluginSecrets,
          backupKey,
          botWebhookSecrets,
          botChannelSecrets,
          providerKeys,
          providerKeysPlainText,
        })
      },
      mcpBackupKeyResult() {},
      pluginSecretResult() {},
      botWebhookSecretResult() {},
      botChannelSecretResult() {},
      providerKeyResult() {},
      mcpInstallResult(callId, error) {
        if (error !== null) {
          assert.equal(typeof error, 'string')
          assert.equal(error.includes(CANARY), false, `Canary leaked in reply(${callId}): ${error}`)
          assert.equal(
            error.includes(SECRET_URL),
            false,
            `URL leaked in reply(${callId}): ${error}`,
          )
        }
        const list = installReplies.get(callId) ?? []
        list.push(error)
        installReplies.set(callId, list)
        const waiter = waiters.get(callId)
        if (waiter) {
          waiters.delete(callId)
          waiter(error)
        }
      },
    },
  }
}

function makeManualServer(id, name, spec, extra = {}) {
  return {
    id,
    name,
    title: name,
    source: 'manual',
    version: null,
    spec: structuredClone(spec),
    agents: 'all',
    on: true,
    ...extra,
  }
}

export async function verifyLiveMcpInstall({
  LiveMcpInstall,
  LiveCredentials,
  LiveSettings,
  MarketKeys,
  answerUnboundDesktopCall,
  openProcessLog,
  flushLogSync,
}) {
  const root = await mkdtemp(path.join(tmpdir(), 'gpui-live-mcp-install-'))
  const logDir = path.join(root, 'logs')
  await mkdir(logDir)
  openProcessLog({ dir: logDir, name: 'mcp-install-test', level: 'info', echo: false })

  try {
    // 1. Unbound fallback explicitly refuses host:mcp-install exact-once.
    {
      const unboundMock = createMockHost()
      answerUnboundDesktopCall(unboundMock.host, {
        type: 'host:mcp-install',
        callId: 1,
        entries: [],
      })
      assert.equal(unboundMock.installReplies.get(1)?.length, 1)
      assert.equal(typeof unboundMock.installReplies.get(1)[0], 'string')
    }

    // Set up isolated real LiveSettings + real LiveCredentials + LiveMcpInstall.
    const profile = path.join(root, 'profile-main')
    await mkdir(profile)
    const keysPath = path.join(profile, 'market-keys.json')
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    const appliedHostSettings = []
    let failNextHostApply = false
    await settings.bind(async (next) => {
      if (failNextHostApply) {
        failNextHostApply = false
        throw new Error(`host apply failed ${CANARY} ${SECRET_URL}`)
      }
      appliedHostSettings.push(structuredClone(next))
    })
    // Seed a plugin-owned server to test plugin-vs-manual isolation and conflict detection.
    await settings.applyPluginMarketplaceEdit({ mcpEdit: { put: [PLUGIN_SERVER] } })

    const dummy = createDummyCipher({ available: true })
    const creds = await LiveCredentials.load({
      profile,
      servers: () => settings.snapshot().marketplace.mcp,
      cipher: dummy.cipher,
      plainTextAllowed: false,
    })
    const mock = createMockHost()
    creds.bind(mock.host)
    const installer = new LiveMcpInstall(settings, creds)

    // 2. Non-matching messages return false; non-safe callIds are ignored; unauthorized installs
    //    without an active approve() are refused exact-once without mutating state.
    assert.equal(installer.handle(mock.host, { type: 'host:mcp-backup-key', callId: 9 }), false)
    assert.equal(
      installer.handle(mock.host, { type: 'host:mcp-install', callId: Number.NaN, entries: [] }),
      true,
    )
    const serverId1 = 'manual:11111111-1111-4111-8111-111111111111'
    const entry1 = {
      server: makeManualServer(serverId1, 'docs', HTTP_SPEC),
      secrets: { Authorization: `Bearer ${CANARY}-docs` },
    }
    assert.equal(
      installer.handle(mock.host, { type: 'host:mcp-install', callId: 10, entries: [entry1] }),
      true,
    )
    assert.deepEqual(mock.installReplies.get(10), ['mcp_install_unauthorized'])
    assert.equal(installer.servers().length, 1) // Only the seeded plugin server.

    // 3. Authorized HTTPS install succeeds, encrypts secret, strips nothing needed, and returns
    //    defensive read-only clones from servers().
    //    Also test rogue/mismatched callbacks during active approval AND replay refusal!
    const ids1 = await installer.approve({ name: 'docs', spec: HTTP_SPEC }, async () => {
      // 3a. Mismatched callbacks during approval must be refused without consuming the approval:
      // wrong name
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 11,
        entries: [{ server: makeManualServer(serverId1, 'other', HTTP_SPEC), secrets: {} }],
      })
      // wrong spec
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 12,
        entries: [
          {
            server: makeManualServer(serverId1, 'docs', {
              ...HTTP_SPEC,
              url: 'https://evil.example.com/v1',
            }),
            secrets: {},
          },
        ],
      })
      // multiple entries
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 13,
        entries: [entry1, entry1],
      })
      // wrong agents (must be 'all')
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 14,
        entries: [
          {
            server: makeManualServer(serverId1, 'docs', HTTP_SPEC, { agents: ['codex'] }),
            secrets: {},
          },
        ],
      })
      // project-scoped entry
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 15,
        entries: [{ ...entry1, project: '/tmp/proj' }],
      })
      // multi-source importedWith ambiguity
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 16,
        entries: [
          {
            server: makeManualServer(serverId1, 'docs', HTTP_SPEC, {
              importedWith: { path: '/tmp/a.json' },
            }),
            secrets: {},
          },
        ],
      })
      // project-scoped importedFrom
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 17,
        entries: [
          {
            server: makeManualServer(serverId1, 'docs', HTTP_SPEC, {
              importedFrom: [{ path: '/tmp/a.json', project: '/tmp/repo' }],
            }),
            secrets: {},
          },
        ],
      })
      for (const badId of [11, 12, 13, 14, 15, 16, 17]) {
        assert.deepEqual(mock.installReplies.get(badId), ['mcp_install_unauthorized'])
      }

      // 3b. Legitimate single matching install succeeds exact-once:
      installer.handle(mock.host, { type: 'host:mcp-install', callId: 20, entries: [entry1] })
      const okErr = await mock.waitInstallReply(20)
      assert.equal(okErr, null)

      // 3c. Replay within the same approve() window is immediately refused exact-once:
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 21,
        entries: [
          {
            server: makeManualServer(
              'manual:99999999-9999-4999-8999-999999999999',
              'docs',
              HTTP_SPEC,
            ),
            secrets: {},
          },
        ],
      })
      assert.deepEqual(mock.installReplies.get(21), ['mcp_install_unauthorized'])
      return [serverId1]
    })
    assert.deepEqual(ids1, [serverId1])
    assert.deepEqual(mock.installReplies.get(20), [null])

    // Disk keys are encrypted (no plaintext canary) and pushed to host.
    const rawKeys = await readFile(keysPath, 'utf8')
    assert.equal(rawKeys.includes(CANARY), false)
    assert.equal(mock.pushes.at(-1)?.values?.[serverId1]?.Authorization, `Bearer ${CANARY}-docs`)

    // servers() returns a cloned read-only snapshot; mutating it does not affect settings.
    const snap = installer.servers()
    assert.equal(snap.length, 2)
    snap[1].name = 'tampered'
    assert.equal(installer.servers().find((s) => s.id === serverId1)?.name, 'docs')

    // 4. Discovered stdio npx install strips non-project importedFrom (no local paths in settings)
    //    and encrypts env secret cleanly.
    const serverId2 = 'manual:22222222-2222-4222-8222-222222222222'
    const entry2 = {
      server: makeManualServer(serverId2, 'memory', NPX_SPEC, {
        importedFrom: [{ path: '/Users/alice/.claude.json', app: 'claude-code' }],
      }),
      secrets: { MEMORY_TOKEN: `mem-${CANARY}-2` },
    }
    const ids2 = await installer.approve({ name: 'memory', spec: NPX_SPEC }, async () => {
      installer.handle(mock.host, { type: 'host:mcp-install', callId: 30, entries: [entry2] })
      const err = await mock.waitInstallReply(30)
      assert.equal(err, null)
      return [serverId2]
    })
    assert.deepEqual(ids2, [serverId2])
    const saved2 = installer.servers().find((s) => s.id === serverId2)
    assert.ok(saved2)
    assert.equal(saved2.importedFrom, undefined)
    assert.equal(mock.pushes.at(-1)?.values?.[serverId2]?.MEMORY_TOKEN, `mem-${CANARY}-2`)

    // 4b. Upstream-invalid specs (non-http URL, multiline/NUL command, invalid env name,
    //     invalid oauth flow) fail before perform() runs, while upstream-valid specs (cmd /c,
    //     bash -c, HTTP_PROXY, literal headers) are permitted; approve() still refuses when
    //     perform() returns without matching host:mcp-install or with a spoofed server id.
    {
      let performCalled = false
      const invalidSpecs = [
        {
          type: 'stdio',
          command: 'npx',
          args: ['-y', '@example/mcp-safe'],
          env: [{ name: '123INVALID', input: true, secret: false, required: true }],
        },
        {
          type: 'stdio',
          command: 'node\nmalicious',
          args: [],
          env: [],
        },
        {
          type: 'http',
          transport: 'streamable-http',
          url: 'file:///etc/passwd',
          headers: [],
        },
        {
          type: 'http',
          transport: 'streamable-http',
          url: 'https://mcp.example.com/v1',
          headers: [{ name: 'X-Bad', value: 'line1\r\nInjected: 1' }],
        },
      ]
      for (const badSpec of invalidSpecs) {
        await assert.rejects(
          () =>
            installer.approve({ name: 'unsafe', spec: badSpec }, async () => {
              performCalled = true
              return []
            }),
          { name: 'PreviewError', code: 'invalid_request' },
        )
      }
      assert.equal(performCalled, false)

      // Upstream-valid specs (cmd /c shim, HTTP_PROXY env, literal header) are accepted.
      const compatId = 'manual:cccccccc-cccc-4ccc-8ccc-cccccccccccc'
      const compatSpec = {
        type: 'stdio',
        command: 'cmd',
        args: ['/c', 'npx', '-y', '@example/mcp-win'],
        env: [{ name: 'HTTP_PROXY', value: 'http://127.0.0.1:7890' }],
      }
      const compatIds = await installer.approve({ name: 'winshim', spec: compatSpec }, async () => {
        installer.handle(mock.host, {
          type: 'host:mcp-install',
          callId: 34,
          entries: [{ server: makeManualServer(compatId, 'winshim', compatSpec), secrets: {} }],
        })
        assert.equal(await mock.waitInstallReply(34), null)
        return [compatId]
      })
      assert.deepEqual(compatIds, [compatId])
      const compatRow = installer.servers().find((s) => s.id === compatId)
      assert.ok(compatRow)
      await installer.change(compatRow, 'remove')

      // perform() returns an existing server id without ever invoking host:mcp-install -> rejected.
      await assert.rejects(
        () => installer.approve({ name: 'noinstall', spec: HTTP_SPEC }, async () => [serverId1]),
        { name: 'PreviewError', code: 'conflict' },
      )

      // perform() invokes matching host:mcp-install (serverIdSpoof) but returns a different id -> rejected.
      const serverIdSpoof = 'manual:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
      const spoofSpec = { ...NPX_SPEC, args: ['-y', '@example/mcp-spoof'], env: [] }
      await assert.rejects(
        () =>
          installer.approve({ name: 'spoof', spec: spoofSpec }, async () => {
            installer.handle(mock.host, {
              type: 'host:mcp-install',
              callId: 35,
              entries: [
                { server: makeManualServer(serverIdSpoof, 'spoof', spoofSpec), secrets: {} },
              ],
            })
            assert.equal(await mock.waitInstallReply(35), null)
            return [serverId1]
          }),
        { name: 'PreviewError', code: 'conflict' },
      )
      // Clean up the spoof row so subsequent tests stay clean.
      const spoofRow = installer.servers().find((s) => s.id === serverIdSpoof)
      assert.ok(spoofRow)
      await installer.change(spoofRow, 'remove')

      // change() rejects a manual server whose spec violates upstream schema.
      await assert.rejects(
        () =>
          installer.change(
            makeManualServer('manual:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', 'badcmd', {
              type: 'stdio',
              command: 'node\0bad',
              args: [],
              env: [],
            }),
            'remove',
          ),
        { name: 'PreviewError', code: 'invalid_request' },
      )
    }

    // 5. Concurrent approve() calls serialize cleanly with zero deadlock and zero cross-claim.
    const serverId3 = 'manual:33333333-3333-4333-8333-333333333333'
    const serverId4 = 'manual:44444444-4444-4444-8444-444444444444'
    const spec3 = { ...NPX_SPEC, args: ['-y', '@example/mcp-three'], env: [] }
    const spec4 = { ...NPX_SPEC, args: ['-y', '@example/mcp-four'], env: [] }
    const order = []
    const firstEntered = Promise.withResolvers()
    const releaseFirst = Promise.withResolvers()

    const pA = installer.approve({ name: 'three', spec: spec3 }, async () => {
      order.push('A:start')
      firstEntered.resolve()
      await releaseFirst.promise
      // While A is active, B's server must be refused if attempted out-of-band.
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 41,
        entries: [{ server: makeManualServer(serverId4, 'four', spec4), secrets: {} }],
      })
      assert.deepEqual(mock.installReplies.get(41), ['mcp_install_unauthorized'])
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 42,
        entries: [{ server: makeManualServer(serverId3, 'three', spec3), secrets: {} }],
      })
      assert.equal(await mock.waitInstallReply(42), null)
      order.push('A:end')
      return [serverId3]
    })
    await firstEntered.promise
    const pB = installer.approve({ name: 'four', spec: spec4 }, async () => {
      order.push('B:start')
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 43,
        entries: [{ server: makeManualServer(serverId4, 'four', spec4), secrets: {} }],
      })
      assert.equal(await mock.waitInstallReply(43), null)
      order.push('B:end')
      return [serverId4]
    })
    releaseFirst.resolve()
    assert.deepEqual(await Promise.all([pA, pB]), [[serverId3], [serverId4]])
    assert.deepEqual(order, ['A:start', 'A:end', 'B:start', 'B:end'])

    // 6. Conflict protection:
    // 6a. Manual-vs-plugin name conflict throws PreviewError('conflict') without writing keys.
    const keysBeforeConflict = await readFile(keysPath, 'utf8')
    await assert.rejects(
      () =>
        installer.approve({ name: 'shared', spec: HTTP_SPEC }, async () => {
          installer.handle(mock.host, {
            type: 'host:mcp-install',
            callId: 50,
            entries: [
              {
                server: makeManualServer(
                  'manual:55555555-5555-4555-8555-555555555555',
                  'shared',
                  HTTP_SPEC,
                ),
                secrets: { Authorization: `Bearer ${CANARY}-conflict` },
              },
            ],
          })
          const err = await mock.waitInstallReply(50)
          assert.equal(err, 'mcp_install_conflict')
          throw new Error('host saw conflict')
        }),
      { name: 'PreviewError', code: 'conflict' },
    )
    assert.equal(await readFile(keysPath, 'utf8'), keysBeforeConflict)

    // 6b. Duplicate manual id conflict throws PreviewError('conflict').
    await assert.rejects(
      () =>
        installer.approve({ name: 'docs-dup', spec: HTTP_SPEC }, async () => {
          installer.handle(mock.host, {
            type: 'host:mcp-install',
            callId: 51,
            entries: [
              {
                server: makeManualServer(serverId1, 'docs-dup', HTTP_SPEC),
                secrets: {},
              },
            ],
          })
          const err = await mock.waitInstallReply(51)
          assert.equal(err, 'mcp_install_conflict')
          throw new Error('host saw id conflict')
        }),
      { name: 'PreviewError', code: 'conflict' },
    )

    // 6c. Async settings.mutate failure rolls back MarketKeys on disk and in memory!
    const serverIdFail = 'manual:66666666-6666-4666-8666-666666666666'
    const pushesBeforeFail = mock.pushes.length
    failNextHostApply = true
    await assert.rejects(
      () =>
        installer.approve({ name: 'willfail', spec: HTTP_SPEC }, async () => {
          installer.handle(mock.host, {
            type: 'host:mcp-install',
            callId: 52,
            entries: [
              {
                server: makeManualServer(serverIdFail, 'willfail', HTTP_SPEC),
                secrets: { Authorization: `Bearer ${CANARY}-rollback` },
              },
            ],
          })
          const err = await mock.waitInstallReply(52)
          assert.equal(err, 'mcp_install_failed')
          throw new Error('host saw failure')
        }),
      { name: 'PreviewError', code: 'request_failed' },
    )
    assert.equal(mock.pushes.length, pushesBeforeFail)
    assert.equal(
      installer.servers().some((s) => s.id === serverIdFail),
      false,
    )
    // Reload credentials in a fresh instance to verify rolled-back disk file lacks failed secret.
    const verifyCreds = await LiveCredentials.load({
      profile,
      servers: () => settings.snapshot().marketplace.mcp,
      cipher: dummy.cipher,
      plainTextAllowed: false,
    })
    const verifyMock = createMockHost()
    verifyCreds.bind(verifyMock.host)
    assert.equal(verifyMock.pushes[0].values[serverIdFail], undefined)
    assert.equal(verifyMock.pushes[0].values[serverId1]?.Authorization, `Bearer ${CANARY}-docs`)
    await verifyCreds.close()

    // 7. change(): full-row CAS check, enable/disable, plugin protection, remove + prune,
    //    and visible prune failure reporting.
    // 7a. Plugin server cannot be modified or removed via LiveMcpInstall.change().
    await assert.rejects(() => installer.change(PLUGIN_SERVER, 'disable'), {
      name: 'PreviewError',
      code: 'invalid_request',
    })
    await assert.rejects(() => installer.change(PLUGIN_SERVER, 'remove'), {
      name: 'PreviewError',
      code: 'invalid_request',
    })

    // 7b. Enable/disable verifies full old row and rejects stale snapshots with conflict.
    const docsRow = installer.servers().find((s) => s.id === serverId1)
    assert.equal(docsRow.on, true)
    await installer.change(docsRow, 'disable')
    assert.equal(installer.servers().find((s) => s.id === serverId1)?.on, false)
    // Using the old snapshot (on: true) now must fail with conflict!
    await assert.rejects(() => installer.change(docsRow, 'disable'), {
      name: 'PreviewError',
      code: 'conflict',
    })
    const disabledDocsRow = installer.servers().find((s) => s.id === serverId1)
    // Mutating any field in expected (e.g. title) must fail with conflict!
    await assert.rejects(
      () => installer.change({ ...disabledDocsRow, title: 'Different' }, 'enable'),
      { name: 'PreviewError', code: 'conflict' },
    )
    await installer.change(disabledDocsRow, 'enable')
    assert.equal(installer.servers().find((s) => s.id === serverId1)?.on, true)

    // 7c. Missing manual server throws not_found.
    await assert.rejects(
      () =>
        installer.change(
          makeManualServer('manual:77777777-7777-4777-8777-777777777777', 'ghost', HTTP_SPEC),
          'remove',
        ),
      { name: 'PreviewError', code: 'not_found' },
    )

    // 7d. Remove with failing key-store rewrite surfaces error visibly instead of swallowing it.
    const currentDocs = installer.servers().find((s) => s.id === serverId1)
    dummy.setFailEncrypt(true)
    await assert.rejects(() => installer.change(currentDocs, 'remove'), {
      name: 'PreviewError',
      code: 'request_failed',
    })
    dummy.setFailEncrypt(false)
    // Server was removed and host push already dropped its secret.
    assert.equal(
      installer.servers().some((s) => s.id === serverId1),
      false,
    )
    assert.equal(mock.pushes.at(-1)?.values?.[serverId1], undefined)

    // 7e. Removing the last server with secrets prunes cleanly and deletes market-keys.json.
    const currentMem = installer.servers().find((s) => s.id === serverId2)
    await installer.change(currentMem, 'remove')
    assert.equal(
      installer.servers().some((s) => s.id === serverId2),
      false,
    )
    assert.deepEqual(mock.pushes.at(-1)?.values, {})
    await assert.rejects(() => stat(keysPath), { code: 'ENOENT' })

    // 8. Shutdown (close()) waits for in-flight host:mcp-install callback, settles it exact-once,
    //    and refuses all subsequent calls immediately.
    const serverIdShut = 'manual:88888888-8888-4888-8888-888888888888'
    const gate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    dummy.setEncryptGate(gate)

    const approveDuringClose = installer.approve({ name: 'closing', spec: HTTP_SPEC }, async () => {
      installer.handle(mock.host, {
        type: 'host:mcp-install',
        callId: 80,
        entries: [
          {
            server: makeManualServer(serverIdShut, 'closing', HTTP_SPEC),
            secrets: { Authorization: `Bearer ${CANARY}-shutdown` },
          },
        ],
      })
      const err = await mock.waitInstallReply(80)
      if (err) throw new Error(err)
      return [serverIdShut]
    })

    await gate.entered.promise
    let closeResolved = false
    const closing = installer.close().then(() => {
      closeResolved = true
    })
    await Promise.resolve()
    assert.equal(closeResolved, false, 'close() must wait for in-flight host:mcp-install callback')

    // New host:mcp-install after close() is refused immediately exact-once.
    installer.handle(mock.host, {
      type: 'host:mcp-install',
      callId: 81,
      entries: [],
    })
    assert.deepEqual(mock.installReplies.get(81), ['mcp_install_unavailable'])

    // Release in-flight encrypt; publish sees closed, rolls back keys, and settles callId 80 exact-once.
    gate.resume.resolve()
    await closing
    assert.equal(closeResolved, true)
    await assert.rejects(() => approveDuringClose, {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    assert.deepEqual(mock.installReplies.get(80), ['mcp_install_unavailable'])
    assert.equal(
      installer.servers().some((s) => s.id === serverIdShut),
      false,
    )
    await assert.rejects(() => stat(keysPath), { code: 'ENOENT' })

    // Post-close approve/change reject cleanly; repeat close() is idempotent.
    await assert.rejects(
      () => installer.approve({ name: 'after', spec: HTTP_SPEC }, async () => []),
      {
        name: 'PreviewError',
        code: 'operation_restricted',
      },
    )
    await assert.rejects(
      () =>
        installer.change(
          installer.servers().find((s) => s.id === serverId3),
          'remove',
        ),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await installer.close()
    await creds.close()

    // 8b. Non-Windows plainTextAllowed: true + unavailable cipher:
    //     installing MCP server with secrets MUST refuse without modifying settings or writing keys,
    //     while installing a keyless MCP server succeeds.
    {
      const nonWinProfile = path.join(root, 'profile-nonwin-no-cipher')
      await mkdir(nonWinProfile)
      const nonWinKeysPath = path.join(nonWinProfile, 'market-keys.json')
      const nonWinSettings = new LiveSettings(nonWinProfile, 'en')
      await nonWinSettings.load()
      await nonWinSettings.bind(async () => {})
      const noCipher = createDummyCipher({ available: false })
      const nonWinCreds = await LiveCredentials.load({
        profile: nonWinProfile,
        servers: () => nonWinSettings.snapshot().marketplace.mcp,
        cipher: noCipher.cipher,
        plainTextAllowed: true,
      })
      const nonWinMock = createMockHost()
      nonWinCreds.bind(nonWinMock.host)
      const nonWinInstaller = new LiveMcpInstall(nonWinSettings, nonWinCreds)

      const secretId = 'manual:cccccccc-cccc-4ccc-8ccc-cccccccccccc'
      await assert.rejects(
        () =>
          nonWinInstaller.approve({ name: 'secrethttp', spec: HTTP_SPEC }, async () => {
            nonWinInstaller.handle(nonWinMock.host, {
              type: 'host:mcp-install',
              callId: 90,
              entries: [
                {
                  server: makeManualServer(secretId, 'secrethttp', HTTP_SPEC),
                  secrets: { Authorization: `Bearer ${CANARY}-nocipher` },
                },
              ],
            })
            const err = await nonWinMock.waitInstallReply(90)
            assert.equal(err, 'mcp_install_unavailable')
            throw new Error(err)
          }),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      assert.equal(nonWinInstaller.servers().length, 0)
      await assert.rejects(() => stat(nonWinKeysPath), { code: 'ENOENT' })

      const keylessId = 'manual:dddddddd-dddd-4ddd-8ddd-dddddddddddd'
      const keylessSpec = { ...NPX_SPEC, args: ['-y', '@example/mcp-keyless'], env: [] }
      const keylessIds = await nonWinInstaller.approve(
        { name: 'keyless', spec: keylessSpec },
        async () => {
          nonWinInstaller.handle(nonWinMock.host, {
            type: 'host:mcp-install',
            callId: 91,
            entries: [{ server: makeManualServer(keylessId, 'keyless', keylessSpec), secrets: {} }],
          })
          assert.equal(await nonWinMock.waitInstallReply(91), null)
          return [keylessId]
        },
      )
      assert.deepEqual(keylessIds, [keylessId])
      assert.equal(nonWinInstaller.servers().length, 1)
      await assert.rejects(() => stat(nonWinKeysPath), { code: 'ENOENT' })

      await nonWinInstaller.close()
      await nonWinCreds.close()
    }

    // 8c. Relaxed non-npx/uvx stdio commands (node, python3, docker) and reusable catalog/community
    //     installServer / updateServer / setKeys / removeServer lifecycle.
    if (MarketKeys) {
      const catalogProfile = path.join(root, 'profile-catalog-servers')
      await mkdir(catalogProfile)
      const catalogKeysPath = path.join(catalogProfile, 'market-keys.json')
      const baseSettings = new LiveSettings(catalogProfile, 'en')
      await baseSettings.load()
      let currentSettings = structuredClone(baseSettings.snapshot())
      currentSettings.marketplace.mcp = [structuredClone(PLUGIN_SERVER)]
      const catalogSettings = {
        snapshot: () => currentSettings,
        async mutate(transform) {
          currentSettings = transform(currentSettings)
        },
      }
      const catalogCipher = createDummyCipher({ available: true })
      const catalogKeyStore = await MarketKeys.load({
        file: catalogKeysPath,
        cipher: catalogCipher.cipher,
        plainTextAllowed: false,
        servers: () => currentSettings.marketplace.mcp,
        changed: () => {},
        log: { debug() {}, info() {}, warn() {}, error() {} },
      })
      const catalogCreds = {
        installMarketKeys: (entries, publish) =>
          catalogKeyStore.install(entries, publish, { requireEncryption: true }),
        pruneMarketKeys: () => catalogKeyStore.pruneStrict(),
        setMarketKeys: (patch) => catalogKeyStore.set(patch),
      }
      const catalogInstaller = new LiveMcpInstall(catalogSettings, catalogCreds)

      // Manual non-npx/uvx server (python3) succeeds via approve() + change().
      const pySpec = {
        type: 'stdio',
        command: 'python3',
        args: ['-m', 'my_mcp_server'],
        env: [{ name: 'SERVICE_API_KEY', input: true, secret: true, required: true }],
      }
      const pyId = 'manual:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee'
      const pyIds = await catalogInstaller.approve({ name: 'pyserver', spec: pySpec }, async () => {
        catalogInstaller.handle(mock.host, {
          type: 'host:mcp-install',
          callId: 95,
          entries: [
            {
              server: makeManualServer(pyId, 'pyserver', pySpec),
              secrets: { SERVICE_API_KEY: `py-${CANARY}` },
            },
          ],
        })
        assert.equal(await mock.waitInstallReply(95), null)
        return [pyId]
      })
      assert.deepEqual(pyIds, [pyId])

      // Official registry server (node stdio with runtime:'node') installs via installServer().
      const registryServer = {
        id: 'io.github.example/node-mcp',
        name: 'node-mcp',
        title: 'Example Node MCP',
        source: 'registry',
        version: '1.2.0',
        spec: {
          type: 'stdio',
          command: 'node',
          args: ['server.mjs'],
          env: [{ name: 'API_TOKEN', input: true, secret: true, required: true }],
          runtime: 'node',
        },
        agents: 'all',
        on: true,
      }
      await catalogInstaller.installServer(registryServer, { API_TOKEN: `tok-${CANARY}` })
      assert.deepEqual(catalogKeyStore.state()[registryServer.id], ['API_TOKEN'])

      // Community kettu listing server installs via installServer() and supports updateServer / setKeys / removeServer.
      const communityServer = {
        id: 'kettu:abcdefgh23',
        name: 'community-docker',
        title: 'Community Docker MCP',
        source: 'kettu',
        version: '0.4.0',
        spec: {
          type: 'stdio',
          command: 'docker',
          args: ['run', '-i', '--rm', 'ghcr.io/example/mcp:latest'],
          env: [
            { name: 'TOKEN_A', input: true, secret: true, required: true },
            { name: 'OPT_B', input: true, secret: false, required: false },
          ],
        },
        agents: ['codex'],
        on: true,
      }
      await catalogInstaller.installServer(communityServer, { TOKEN_A: `c-${CANARY}` })
      const updated = await catalogInstaller.updateServer(communityServer.id, (cur) => ({
        ...cur,
        toolsOff: ['dangerous_tool'],
        terminal: false,
        run: { mode: 'folder', idleMinutes: 30, startSeconds: 60 },
      }))
      assert.deepEqual(updated.toolsOff, ['dangerous_tool'])
      assert.equal(updated.terminal, false)
      assert.equal(updated.run?.mode, 'folder')

      // Partial setKeys and clear key (null) via setMarketKeys.
      const keyState1 = await catalogInstaller.setKeys(communityServer.id, { OPT_B: 'eu-west' })
      assert.deepEqual(keyState1?.[communityServer.id]?.sort(), ['OPT_B', 'TOKEN_A'])
      const keyState2 = await catalogInstaller.setKeys(communityServer.id, { OPT_B: null })
      assert.deepEqual(keyState2?.[communityServer.id], ['TOKEN_A'])
      await assert.rejects(
        () => catalogInstaller.setKeys(communityServer.id, { UNDECLARED: 'x' }),
        { name: 'PreviewError', code: 'invalid_request' },
      )

      // Plugin server cannot be uninstalled or have its spec mutated via updateServer/removeServer.
      await assert.rejects(() => catalogInstaller.removeServer(PLUGIN_SERVER.id), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
      await assert.rejects(
        () =>
          catalogInstaller.updateServer(PLUGIN_SERVER.id, (cur) => ({
            ...cur,
            spec: pySpec,
          })),
        { name: 'PreviewError', code: 'operation_restricted' },
      )
      // Plugin server CAN toggle toolsOff / on.
      const toggledPlugin = await catalogInstaller.updateServer(PLUGIN_SERVER.id, (cur) => ({
        ...cur,
        toolsOff: ['plugin_tool_x'],
      }))
      assert.deepEqual(toggledPlugin.toolsOff, ['plugin_tool_x'])

      // Removing community server prunes its keys.
      await catalogInstaller.removeServer(communityServer.id)
      assert.equal(catalogKeyStore.state()[communityServer.id], undefined)
      assert.equal(
        catalogInstaller.servers().some((s) => s.id === communityServer.id),
        false,
      )

      await catalogInstaller.close()
    }

    // 9. Process logs contain only fixed safe codes and zero secrets, URLs, or raw exceptions.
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
      .filter((entry) => entry.source === 'mcp-install' || entry.source === 'credentials')
    const codes = new Set(records.map((entry) => entry.message))
    assert.ok(codes.has('mcp_install_unauthorized'))
    assert.ok(codes.has('mcp_install_conflict'))
    assert.ok(codes.has('mcp_install_failed'))
    assert.ok(codes.has('mcp_install_unavailable'))
    for (const entry of records) {
      assert.match(entry.message, /^(?:mcp_install|credentials)_[a-z_]+$|^invalid_credential$/)
      assert.equal(entry.data, undefined)
    }
    assert.equal(logText.includes(CANARY), false)
    assert.equal(logText.includes(SECRET_URL), false)
    assert.equal(logText.includes('raw cipher error'), false)
    assert.equal(logText.includes('host apply failed'), false)
    assert.equal(logText.includes('market-keys.json'), false)
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-mcp-install-runner-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { LiveMcpInstall } from ${JSON.stringify(
        path.join(import.meta.dirname, 'live-mcp-install.ts'),
      )}\n` +
        `export { LiveCredentials } from ${JSON.stringify(
          path.join(import.meta.dirname, 'live-credentials.ts'),
        )}\n` +
        `export { LiveSettings } from ${JSON.stringify(
          path.join(import.meta.dirname, 'live-settings.ts'),
        )}\n` +
        `export { MarketKeys } from ${JSON.stringify(
          path.resolve(import.meta.dirname, '../../../src/host-services/market-keys.ts'),
        )}\n` +
        `export { answerUnboundDesktopCall } from ${JSON.stringify(
          path.join(import.meta.dirname, 'live-desktop-calls.ts'),
        )}\n` +
        `export { openProcessLog, flushLogSync } from '@shared/log/process-log'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveMcpInstall(module)
    console.log('Live MCP install checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
