// Run alone with `node native/desktop/preview/live-ssh.test.mjs`.
// Uses only temporary directories, dummy ciphers and injected config resolvers.
// Never reads ~/.ssh, runs ssh commands, or opens real network connections.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash, generateKeyPairSync } from 'node:crypto'
import { link, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET_CANARY = 'ssh-secret-canary-4419'

function xorBytes(bytes) {
  return Buffer.from(bytes.map((b) => b ^ 0x5a))
}

function createCipher(available = true, failEncrypt = false) {
  return {
    available: async () => available,
    plainText: () => !available,
    encrypt: async (text) => {
      if (failEncrypt) throw new Error(`raw cipher error ${SECRET_CANARY}`)
      return xorBytes(Buffer.from(text, 'utf8'))
    },
    decrypt: async (buf) => ({
      result: xorBytes(buf).toString('utf8'),
      shouldReEncrypt: false,
    }),
  }
}

function createMockHost() {
  const vaults = []
  const secrets = []
  return {
    vaults,
    secrets,
    host: {
      setSshVault(vault) {
        vaults.push(vault)
      },
      setSshSecrets(push) {
        secrets.push(push)
      },
    },
  }
}

function createCtx(profile) {
  return {
    profile,
    locale: () => 'en',
    cloud: () => false,
    emit() {},
    port: {
      async request(method) {
        if (method === 'ssh.listLeases') return [{ id: 'lease-1' }]
        if (method === 'ssh.listForwards') return []
        throw new Error(`unexpected port call ${method}`)
      },
    },
  }
}

export async function verifyLiveSsh({ LiveSsh, SshService }) {
  const root = await mkdtemp(path.join(tmpdir(), 'gpui-live-ssh-'))
  try {
    // 1. Fresh profile: load() never creates files, never reads ~/.ssh, never runs ssh.
    const profile = path.join(root, 'profile-main')
    await mkdir(profile)
    const fakeHome = path.join(root, 'fake-home')
    const fakeSshDir = path.join(fakeHome, '.ssh')
    await mkdir(fakeSshDir, { recursive: true })
    const fakeConfigFile = path.join(fakeSshDir, 'config')
    await writeFile(
      fakeConfigFile,
      [
        'Host prod-api',
        '  HostName 10.0.0.10',
        '  User deploy',
        'Host github.com',
        '  User git',
      ].join('\n'),
    )
    let resolveCalls = 0
    const fakeResolve = async (alias) => {
      resolveCalls += 1
      if (alias === 'prod-api') {
        return { stdout: 'hostname 10.0.0.10\nuser deploy\nport 2222\nproxyjump bastion\n' }
      }
      if (alias === 'github.com') {
        return { stdout: 'hostname github.com\nuser git\nport 22\n' }
      }
      return 'failed'
    }

    const ssh = await LiveSsh.load(profile, {
      cipher: createCipher(true),
      sshConfig: { home: fakeHome, file: fakeConfigFile, resolve: fakeResolve },
    })
    assert.equal(resolveCalls, 0)
    assert.deepEqual(await readdir(profile), [])

    const mockHost = createMockHost()
    ssh.bind(mockHost.host)
    assert.equal(mockHost.vaults.length, 1)
    assert.equal(mockHost.vaults[0].enabled, false)
    assert.equal(mockHost.secrets.length, 1)

    const files = []
    let editorAvailable = true
    const svc = new SshService(createCtx(profile), ssh, {
      edit: async (file) => {
        files.push(['edit', file])
        return editorAvailable
      },
      reveal: async (file) => {
        files.push(['reveal', file])
        return true
      },
    })
    const initial = await svc.handle(0, 1, { action: 'get' })
    assert.equal(initial.enabled, false)
    assert.equal(initial.encryptedSecrets, true)
    assert.equal(initial.activeLeases, 1)
    assert.equal(initial.activeForwards, 0)
    assert.deepEqual(initial.servers, [])
    assert.deepEqual(initial.credentials, [])
    assert.deepEqual(initial.audit, [])
    assert.equal(resolveCalls, 0)

    // 2. Writes require explicit confirmation and current expectedRevision.
    await assert.rejects(
      () =>
        svc.handle(0, 2, {
          action: 'setEnabled',
          enabled: true,
          expectedRevision: initial.revision,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        svc.handle(0, 3, {
          action: 'setEnabled',
          enabled: true,
          confirmed: true,
          expectedRevision: 999,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )
    const enabledSnap = await svc.handle(0, 4, {
      action: 'setEnabled',
      enabled: true,
      confirmed: true,
      expectedRevision: initial.revision,
    })
    assert.equal(enabledSnap.enabled, true)
    assert.equal(enabledSnap.revision, initial.revision + 1)
    assert.equal(mockHost.vaults.at(-1).enabled, true)

    // 3. Explicit ssh_config discovery + selective import only writes chosen aliases (no configFile leaked).
    const discovered = await svc.handle(0, 5, { action: 'discoverConfig' })
    assert.equal(resolveCalls, 2)
    assert.equal(discovered.candidates.length, 2)
    assert.equal(JSON.stringify(discovered).includes(fakeConfigFile), false)
    const prodCand = discovered.candidates.find((c) => c.alias === 'prod-api')
    const gitCand = discovered.candidates.find((c) => c.alias === 'github.com')
    assert.equal(prodCand.port, 2222)
    assert.equal(prodCand.gitOnly, false)
    assert.equal(gitCand.gitOnly, true)

    for (const patch of [
      { aliases: ['unknown', 'prod-api'] },
      { group: 'illegal group' },
      { aliases: ['prod-api', 'prod-api'] },
    ]) {
      await assert.rejects(
        svc.handle(0, 6, {
          action: 'importConfig',
          importToken: discovered.importToken,
          aliases: ['prod-api'],
          tier: 'production',
          confirmed: true,
          expectedRevision: discovered.revision,
          ...patch,
        }),
        { code: 'invalid_request' },
      )
    }
    const afterImport = await svc.handle(0, 6, {
      action: 'importConfig',
      importToken: discovered.importToken,
      aliases: ['prod-api'],
      tier: 'production',
      group: 'Prod',
      confirmed: true,
      expectedRevision: discovered.revision,
    })
    assert.equal(afterImport.importedCount, 1)
    assert.equal(afterImport.servers.length, 1)
    assert.equal(afterImport.servers[0].alias, 'prod-api')
    assert.equal(afterImport.servers[0].tier, 'production')
    assert.equal(afterImport.servers[0].signIn, 'ssh_config')
    assert.equal(afterImport.servers[0].hasHostKey, false)
    const imported = afterImport.servers[0]
    assert.deepEqual(imported.groups, ['Prod'])
    const openConfig = (patch = {}) =>
      svc.handle(0, 9, {
        action: 'openConfig',
        serverId: imported.id,
        expectedRevision: afterImport.revision,
        confirmed: true,
        ...patch,
      })
    await assert.rejects(openConfig({ confirmed: false }), { code: 'operation_restricted' })
    await assert.rejects(openConfig({ path: fakeConfigFile }), { code: 'unexpected_field' })
    await assert.rejects(openConfig({ expectedRevision: afterImport.revision - 1 }), {
      code: 'conflict',
    })
    await assert.rejects(openConfig({ serverId: 'missing' }), { code: 'not_found' })
    assert.deepEqual(files, [])
    assert.deepEqual(await openConfig(), { result: 'opened' })
    editorAvailable = false
    assert.deepEqual(await openConfig(), { result: 'revealed' })
    assert.deepEqual(files, [
      ['edit', fakeConfigFile],
      ['edit', fakeConfigFile],
      ['reveal', fakeConfigFile],
    ])
    const configText = await readFile(fakeConfigFile)
    await writeFile(fakeConfigFile, Buffer.concat([configText, Buffer.from([0])]))
    await assert.rejects(openConfig(), { code: 'operation_restricted' })
    await writeFile(fakeConfigFile, configText)
    const secondLink = path.join(fakeSshDir, 'linked-config')
    await link(fakeConfigFile, secondLink)
    await assert.rejects(openConfig(), { code: 'operation_restricted' })
    await rm(secondLink)
    assert.equal(files.length, 3)
    assert.equal((await svc.handle(0, 9, { action: 'get' })).revision, afterImport.revision)
    const editImported = (changes) =>
      svc.handle(0, 6, {
        action: 'upsertServer',
        id: imported.id,
        alias: imported.alias,
        host: imported.host,
        username: imported.username,
        port: imported.port,
        tier: imported.tier,
        signIn: imported.signIn,
        confirmed: true,
        expectedRevision: afterImport.revision,
        ...changes,
      })
    await assert.rejects(editImported({ host: 'new.example' }), { code: 'operation_restricted' })
    await assert.rejects(editImported({ jumpServerId: 'no' }), { code: 'operation_restricted' })
    const annotated = await editImported({ note: 'Annotated' })
    assert.deepEqual(annotated.servers[0].groups, ['Prod'])
    assert.equal(annotated.servers[0].note, 'Annotated')

    // 4. Add SSH Agent credential + encrypted password credential, then add/edit/delete manual server.
    const withAgentCred = await svc.handle(0, 7, {
      action: 'upsertCredential',
      name: 'System Agent',
      authType: 'ssh_agent',
      agentProvider: 'system',
      confirmed: true,
      expectedRevision: annotated.revision,
    })
    assert.equal(withAgentCred.credentials.length, 1)
    const agentCredId = withAgentCred.credentials[0].id

    const withPassCred = await svc.handle(0, 8, {
      action: 'upsertCredential',
      name: 'Lab Pass',
      authType: 'managed_password',
      password: SECRET_CANARY,
      confirmed: true,
      expectedRevision: withAgentCred.revision,
    })
    assert.equal(withPassCred.credentials.length, 2)
    assert.equal(JSON.stringify(withPassCred).includes(SECRET_CANARY), false)
    const rawSecretsDisk = await readFile(path.join(profile, 'ssh-secrets.json'), 'utf8')
    assert.equal(rawSecretsDisk.includes(SECRET_CANARY), false)
    assert.equal(JSON.parse(rawSecretsDisk).encrypted, true)

    const withManual = await svc.handle(0, 9, {
      action: 'upsertServer',
      alias: 'dev-box',
      host: '10.0.0.20',
      port: 22,
      username: 'alice',
      tier: 'standard',
      note: 'staging box',
      group: 'Lab',
      jumpServerId: imported.id,
      signIn: 'credential',
      credentialId: agentCredId,
      confirmed: true,
      expectedRevision: withPassCred.revision,
    })
    const devServer = withManual.servers.find((s) => s.alias === 'dev-box')
    assert.ok(devServer)
    assert.equal(devServer.credentialName, 'System Agent')
    assert.deepEqual(devServer.groups, ['Lab'])
    assert.equal(devServer.jumpServerId, imported.id)
    assert.equal(devServer.source, 'manual')
    for (const jumpServerId of [devServer.id, 'unknown']) {
      await assert.rejects(
        svc.handle(0, 10, {
          action: 'upsertServer',
          id: devServer.id,
          alias: 'dev-box',
          host: '10.0.0.20',
          port: 22,
          username: 'alice',
          tier: 'standard',
          signIn: 'credential',
          jumpServerId,
          confirmed: true,
          expectedRevision: withManual.revision,
        }),
        { code: 'invalid_request' },
      )
    }

    const afterEdit = await svc.handle(0, 10, {
      action: 'upsertServer',
      id: devServer.id,
      alias: 'dev-box',
      host: '10.0.0.21',
      port: 2200,
      username: 'alice',
      tier: 'standard',
      note: 'updated',
      group: '',
      jumpServerId: null,
      signIn: 'credential',
      credentialId: agentCredId,
      confirmed: true,
      expectedRevision: withManual.revision,
    })
    assert.equal(afterEdit.servers.find((s) => s.id === devServer.id).port, 2200)
    assert.deepEqual(afterEdit.servers.find((s) => s.id === devServer.id).groups, [])
    assert.equal(afterEdit.servers.find((s) => s.id === devServer.id).jumpServerId, null)

    // 5. handleEvent handles ONLY host:ssh-audit & host:ssh-probe-results; audit projection omits command/path/summary.
    assert.equal(ssh.handleEvent({ type: 'host:ready' }), false)
    const auditTimestamp = Date.now()
    assert.equal(
      ssh.handleEvent({
        type: 'host:ssh-audit',
        record: {
          id: 'aud-1',
          timestamp: auditTimestamp,
          hostName: 'my-secret-laptop',
          sessionId: 'sess-secret',
          agentName: 'Codex',
          action: 'exec',
          servers: ['dev-box'],
          command: `cat /etc/shadow ${SECRET_CANARY}`,
          path: '/root/.ssh/id_ed25519',
          summary: `ran secret command ${SECRET_CANARY}`,
          ok: true,
        },
      }),
      true,
    )
    assert.equal(
      ssh.handleEvent({
        type: 'host:ssh-probe-results',
        results: [
          {
            serverId: devServer.id,
            alias: 'dev-box',
            host: '10.0.0.21',
            port: 2200,
            username: 'alice',
            status: 'verified',
            remoteOs: 'linux',
            latencyMs: 12,
          },
        ],
      }),
      true,
    )
    const afterEvents = await svc.handle(0, 11, { action: 'refresh' })
    assert.equal(afterEvents.audit.length, 1)
    assert.deepEqual(afterEvents.audit[0], {
      id: 'aud-1',
      timestamp: auditTimestamp,
      action: 'exec',
      servers: ['dev-box'],
      ok: true,
    })
    assert.equal(JSON.stringify(afterEvents).includes(SECRET_CANARY), false)
    assert.equal(JSON.stringify(afterEvents).includes('/etc/shadow'), false)
    assert.equal(afterEvents.servers.find((s) => s.id === devServer.id).checkStatus, 'ready')

    // Delete server with confirmation.
    const afterDelete = await svc.handle(0, 12, {
      action: 'deleteServer',
      serverId: devServer.id,
      confirmed: true,
      expectedRevision: afterEvents.revision,
    })
    assert.equal(
      afterDelete.servers.some((s) => s.id === devServer.id),
      false,
    )
    // Credentials are tested with a temporary, throwaway EC key only.
    const { privateKey } = generateKeyPairSync('ec', {
      namedCurve: 'prime256v1',
      privateKeyEncoding: {
        type: 'sec1',
        format: 'pem',
        cipher: 'aes-256-cbc',
        passphrase: SECRET_CANARY,
      },
    })
    const keyFile = path.join(root, 'fixture-key')
    await writeFile(keyFile, privateKey, { mode: 0o600 })
    const command = (fields) =>
      svc.handle(0, 30, {
        action: 'upsertCredential',
        name: 'My key',
        authType: 'managed_key',
        expectedRevision: afterDelete.revision,
        confirmed: true,
        ...fields,
      })
    const inspect = (fields) =>
      svc.handle(0, 31, {
        action: 'inspectKeyFile',
        expectedRevision: afterDelete.revision,
        confirmed: true,
        keyFilePath: keyFile,
        ...fields,
      })
    const input = { keyFilePath: keyFile, passphrase: SECRET_CANARY }
    await assert.rejects(inspect({ confirmed: false }), { code: 'operation_restricted' })
    await assert.rejects(inspect({ expectedRevision: afterDelete.revision + 1 }), {
      code: 'conflict',
    })
    await assert.rejects(inspect({ keyFilePath: 'relative' }), { code: 'invalid_request' })
    await assert.rejects(inspect({ keyFilePath: '//not-a-host/key' }), { code: 'invalid_request' })
    assert.deepEqual(await inspect(), { format: 'pem', encrypted: true })
    const hardlink = path.join(root, 'second-name')
    await link(keyFile, hardlink)
    await assert.rejects(command(input), { code: 'invalid_request' })
    await rm(hardlink)
    await assert.rejects(command({ ...input, confirmed: false }), { code: 'operation_restricted' })
    await assert.rejects(command({ ...input, expectedRevision: afterDelete.revision + 1 }), {
      code: 'conflict',
    })
    await assert.rejects(command({ ...input, passphrase: 'wrong' }), { code: 'invalid_request' })
    await assert.rejects(command({ ...input, privateKey }), { code: 'invalid_request' })
    await assert.rejects(command({ ...input, password: SECRET_CANARY }), {
      code: 'unexpected_field',
    })
    await assert.rejects(command({ privateKey: 'x'.repeat(65537) }), { code: 'invalid_request' })
    await assert.rejects(command({ authType: 'ssh_agent', agentPublicKey: privateKey }), {
      code: 'invalid_request',
    })
    await assert.rejects(command({ authType: 'ssh_agent', agentProvider: 'custom' }), {
      code: 'invalid_request',
    })
    await assert.rejects(command({ authType: 'ssh_agent', agentSocketPath: keyFile }), {
      code: 'invalid_request',
    })
    const managed = await command(input)
    assert.equal(managed.revision, afterDelete.revision + 1)
    const created = managed.credentials.find((x) => x.authType === 'managed_key')
    assert.equal(created.hasPassphrase, true)
    assert.equal(created.hasKeyFile, false)
    const edited = await command({
      id: created.id,
      name: 'Renamed',
      expectedRevision: managed.revision,
    })
    assert.equal(edited.credentials.find((x) => x.id === created.id).name, 'Renamed')
    assert.equal(edited.credentials.length, managed.credentials.length)
    const pasted = await command({
      id: created.id,
      name: 'Replaced',
      privateKey,
      passphrase: SECRET_CANARY,
      expectedRevision: edited.revision,
    })
    const local = await command({
      ...input,
      authType: 'key_file',
      name: 'Local file',
      expectedRevision: pasted.revision,
    })
    const reference = local.credentials.find((x) => x.authType === 'key_file')
    assert.equal(reference.hasPassphrase, true)
    assert.equal(reference.hasKeyFile, true)
    const kept = await command({
      id: reference.id,
      authType: 'key_file',
      name: 'Local renamed',
      expectedRevision: local.revision,
    })
    assert.equal(kept.credentials.find((x) => x.id === reference.id).hasPassphrase, true)
    const agentSocketPath =
      process.platform === 'win32' ? '\\\\.\\pipe\\fixture-agent' : '/tmp/fixture-agent'
    const agentPublicKey = 'SHA256:' + Buffer.alloc(32, 7).toString('base64')
    const custom = await command({
      name: 'Custom',
      authType: 'ssh_agent',
      agentProvider: 'custom',
      agentSocketPath,
      agentPublicKey,
      expectedRevision: kept.revision,
    })
    const row = custom.credentials.find((x) => x.agentProvider === 'custom')
    assert.equal(row.hasAgentKeyFilter, true)
    const retained = await command({
      id: row.id,
      name: 'Custom renamed',
      authType: 'ssh_agent',
      agentProvider: 'custom',
      expectedRevision: custom.revision,
    })
    assert.equal(retained.credentials.find((x) => x.id === row.id).hasAgentKeyFilter, true)
    for (const response of [managed, edited, pasted, local, kept, custom, retained]) {
      const projected = JSON.stringify(response)
      for (const hidden of [
        SECRET_CANARY,
        'PRIVATE KEY',
        'fixture-key',
        'fixture-agent',
        'SHA256:',
      ]) {
        assert.equal(projected.includes(hidden), false)
      }
    }
    const encryptedDisk = await readFile(path.join(profile, 'ssh-secrets.json'), 'utf8')
    assert.equal(JSON.parse(encryptedDisk).encrypted, true)
    assert(!encryptedDisk.includes(SECRET_CANARY))
    assert(!encryptedDisk.includes('PRIVATE KEY'))

    // Pasted lists are parsed by the same code as Electron. Only the current
    // reviewed batch may be added, without resolving any local SSH config.
    const callsBeforeCsv = resolveCalls
    const csv = (text) => svc.handle(0, 21, { action: 'previewCsv', text })
    const first = await csv('abandoned, john@abandoned.example')
    const selected = await csv(
      [
        '# ignored',
        'worker, alex@batch.example:2020, Team|Lab, prod',
        'ana@extra.example',
        'WORKER, bob@duplicate.example',
        'prod-api, sam@existing.example',
        'bad, sam:' + SECRET_CANARY + '@bad.example',
        'invalid, bob@invalid.example:notaport',
      ].join('\n'),
    )
    assert.equal(selected.ready, 2)
    assert.equal(selected.skipped, 1)
    assert.deepEqual(selected.errors, [
      { line: 4, code: 'duplicate' },
      { line: 6, code: 'user' },
      { line: 7, code: 'port' },
    ])
    assert.equal(selected.revision, retained.revision)
    assert(!JSON.stringify(selected).includes(SECRET_CANARY))
    assert(!JSON.stringify(selected).includes('.example'))
    assert.equal(
      (await svc.handle(0, 22, { action: 'get' })).servers.length,
      retained.servers.length,
    )
    const accept = (overrides) =>
      svc.handle(0, 23, {
        action: 'importCsv',
        credentialId: agentCredId,
        confirmed: true,
        expectedRevision: selected.revision,
        importToken: selected.importToken,
        ...overrides,
      })
    await assert.rejects(accept({ confirmed: false }), { code: 'operation_restricted' })
    await assert.rejects(accept({ importToken: first.importToken }), { code: 'conflict' })
    await assert.rejects(accept({ credentialId: 'missing' }), { code: 'invalid_request' })
    await assert.rejects(accept({ importToken: discovered.importToken }), {
      code: 'invalid_request',
    })
    await assert.rejects(accept({ configFile: fakeConfigFile }), { code: 'unexpected_field' })
    const added = await accept()
    assert.equal(added.importedCount, 2)
    assert.equal(added.skippedCount, 0)
    const worker = added.servers.find((s) => s.alias === 'worker')
    assert.equal(worker.credentialId, agentCredId)
    assert.equal(worker.source, 'manual')
    await assert.rejects(openConfig({ serverId: worker.id, expectedRevision: added.revision }), {
      code: 'operation_restricted',
    })
    assert.equal(files.length, 3)
    assert.deepEqual(worker.groups, ['Team', 'Lab'])
    assert.equal(worker.tier, 'production')
    assert.equal(worker.port, 2020)
    assert(!JSON.stringify(added).includes(SECRET_CANARY))
    await assert.rejects(accept(), { code: 'conflict' })
    await assert.rejects(accept({ expectedRevision: added.revision }), { code: 'conflict' })
    await assert.rejects(csv('a'.repeat(65537)), { code: 'invalid_request' })
    await assert.rejects(csv('a@a\0'), { code: 'invalid_request' })
    assert.equal(resolveCalls, callsBeforeCsv)

    // Simulated, persisted host-key results only. No SSH processes or network.
    const eventFor = (server, patch) => ({
      type: 'host:ssh-probe-results',
      results: [
        {
          serverId: server.id,
          alias: server.alias,
          host: server.host,
          port: server.port,
          username: server.username,
          status: 'new_fingerprint',
          algorithm: 'ssh-ed25519',
          trustedFile: SECRET_CANARY,
          ...patch,
        },
      ],
    })
    const fresh = () => svc.handle(0, 24, { action: 'refresh' })
    const syntheticKey = (byte) => {
      const publicKey = Buffer.concat([
        Buffer.from([0, 0, 0, 11]),
        Buffer.from('ssh-ed25519'),
        Buffer.from([0, 0, 0, 32]),
        Buffer.alloc(32, byte),
      ])
      return {
        fingerprint:
          'SHA256:' + createHash('sha256').update(publicKey).digest('base64').replace(/=+$/, ''),
        publicKeyBase64: publicKey.toString('base64'),
      }
    }
    const firstKey = syntheticKey(1)
    const newKey = syntheticKey(2)
    ssh.handleEvent(eventFor(worker, { host: 'prior-address.example', ...firstKey }))
    assert.equal((await fresh()).revision, added.revision)
    ssh.handleEvent(eventFor(worker, firstKey))
    const offered = await fresh()
    const offeredKey = offered.servers.find((s) => s.id === worker.id).keyReview
    assert.deepEqual(offeredKey, {
      algorithm: 'ssh-ed25519',
      fingerprint: firstKey.fingerprint,
      expected: null,
    })
    assert(!JSON.stringify(offered).includes(SECRET_CANARY))
    assert(!JSON.stringify(offered).includes(firstKey.publicKeyBase64))
    const trust = (server, snapshot, review, patch) =>
      svc.handle(0, 25, {
        action: 'trustKey',
        serverId: server.id,
        ...review,
        confirmed: true,
        expectedRevision: snapshot.revision,
        ...patch,
      })
    await assert.rejects(trust(worker, offered, offeredKey, { confirmed: false }), {
      code: 'operation_restricted',
    })
    await assert.rejects(trust(worker, offered, offeredKey, { hostPattern: '*' }), {
      code: 'unexpected_field',
    })
    await assert.rejects(trust(worker, offered, offeredKey, { fingerprint: newKey.fingerprint }), {
      code: 'conflict',
    })
    assert.equal((await fresh()).servers.find((s) => s.id === worker.id).hasHostKey, false)
    const trusted = await trust(worker, offered, offeredKey)
    assert.equal(trusted.servers.find((s) => s.id === worker.id).hasHostKey, true)
    assert.equal(trusted.servers.find((s) => s.id === worker.id).keyReview, null)
    assert.deepEqual(trusted.servers.find((s) => s.id === worker.id).trustedKey, {
      algorithm: 'ssh-ed25519',
      fingerprint: firstKey.fingerprint,
      source: 'vault',
    })
    assert.equal(JSON.stringify(trusted).includes(firstKey.publicKeyBase64), false)
    assert.equal(JSON.stringify(trusted).includes(SECRET_CANARY), false)
    ssh.handleEvent(
      eventFor(worker, {
        status: 'mismatch',
        ...newKey,
        expectedFingerprint: firstKey.fingerprint,
      }),
    )
    const changed = await fresh()
    const changedKey = changed.servers.find((s) => s.id === worker.id).keyReview
    assert.equal(changedKey.expected, firstKey.fingerprint)
    await assert.rejects(trust(worker, offered, offeredKey), { code: 'conflict' })
    await assert.rejects(trust(worker, changed, changedKey, { expected: null }), {
      code: 'conflict',
    })
    await trust(worker, changed, changedKey)
    ssh.handleEvent(eventFor(imported, { ...newKey, hostPattern: '*' }))
    assert.equal((await fresh()).servers.find((s) => s.id === imported.id).keyReview, null)
    ssh.handleEvent(eventFor(imported, { ...newKey, publicKeyBase64: firstKey.publicKeyBase64 }))
    assert.equal((await fresh()).servers.find((s) => s.id === imported.id).keyReview, null)
    ssh.handleEvent(eventFor(imported, newKey))
    const incoming = await fresh()
    const configKey = incoming.servers.find((s) => s.id === imported.id).keyReview
    assert.equal(configKey.fingerprint, newKey.fingerprint)
    await trust(imported, incoming, configKey)
    const knownHosts = await readFile(path.join(profile, 'ssh-known-hosts'), 'utf8')
    assert.equal(knownHosts.trim(), '[10.0.0.10]:2222 ssh-ed25519 ' + newKey.publicKeyBase64)
    assert.equal(resolveCalls, callsBeforeCsv)
    await ssh.close()

    // 6. Without OS encryption: ssh_config & ssh_agent work, managed_password is strictly refused (no plaintext fallback).
    const noEncProfile = path.join(root, 'profile-no-enc')
    await mkdir(noEncProfile)
    const noEncSsh = await LiveSsh.load(noEncProfile, { cipher: createCipher(false) })
    const noEncSvc = new SshService(createCtx(noEncProfile), noEncSsh)
    const noEncSnap = await noEncSvc.handle(0, 1, { action: 'get' })
    assert.equal(noEncSnap.encryptedSecrets, false)
    await assert.rejects(
      () =>
        noEncSvc.handle(0, 2, {
          action: 'upsertCredential',
          name: 'Blocked Pass',
          authType: 'managed_password',
          password: SECRET_CANARY,
          confirmed: true,
          expectedRevision: noEncSnap.revision,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    for (const authType of ['managed_key', 'key_file']) {
      await assert.rejects(
        noEncSvc.handle(0, 2, {
          action: 'upsertCredential',
          name: 'Blocked',
          authType,
          ...input,
          confirmed: true,
          expectedRevision: noEncSnap.revision,
        }),
        { code: 'operation_restricted' },
      )
    }
    const okAgent = await noEncSvc.handle(0, 3, {
      action: 'upsertCredential',
      name: 'Agent Only',
      authType: 'ssh_agent',
      confirmed: true,
      expectedRevision: noEncSnap.revision,
    })
    assert.equal(okAgent.credentials.length, 1)
    await noEncSsh.close()

    // 7. Damaged vault file: load() succeeds in degraded mode without overwriting/quarantining, and refuses ops.
    const corruptProfile = path.join(root, 'profile-corrupt')
    await mkdir(corruptProfile)
    const corruptVault = path.join(corruptProfile, 'ssh-servers.json')
    await writeFile(corruptVault, '{damaged-json')
    const corruptSsh = await LiveSsh.load(corruptProfile, { cipher: createCipher(true) })
    const corruptMock = createMockHost()
    corruptSsh.bind(corruptMock.host)
    assert.equal(corruptMock.vaults[0].enabled, false)
    const corruptSvc = new SshService(createCtx(corruptProfile), corruptSsh)
    await assert.rejects(() => corruptSvc.handle(0, 1, { action: 'get' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    assert.equal(await readFile(corruptVault, 'utf8'), '{damaged-json')
    assert.deepEqual(await readdir(corruptProfile), ['ssh-servers.json'])
    await corruptSsh.close()

    // 8. Hardlink planted at ssh-servers.json.tmp blocks writes without touching target file.
    const linkProfile = path.join(root, 'profile-link')
    await mkdir(linkProfile)
    const linkSsh = await LiveSsh.load(linkProfile, { cipher: createCipher(true) })
    const linkSvc = new SshService(createCtx(linkProfile), linkSsh)
    const linkSnap = await linkSvc.handle(0, 1, { action: 'get' })
    const guard = path.join(root, 'guard.txt')
    await writeFile(guard, 'untouched')
    await link(guard, path.join(linkProfile, 'ssh-servers.json.tmp'))
    await assert.rejects(
      () =>
        linkSvc.handle(0, 2, {
          action: 'setEnabled',
          enabled: true,
          confirmed: true,
          expectedRevision: linkSnap.revision,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    assert.equal(await readFile(guard, 'utf8'), 'untouched')
    await linkSsh.close()
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-ssh-runner-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { LiveSsh, SshService } from ${JSON.stringify(
        path.join(import.meta.dirname, 'live-ssh.ts'),
      )}\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      define: await testKernelDefines(),
      envDir: false,
      resolve: {
        alias: {
          '@shared': path.resolve(import.meta.dirname, '../../../src/shared'),
        },
      },
      logLevel: 'silent',
    })
    await verifyLiveSsh(module)
    console.log('Live SSH checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
