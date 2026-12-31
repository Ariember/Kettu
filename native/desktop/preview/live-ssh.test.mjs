// Run alone with `node native/desktop/preview/live-ssh.test.mjs`.
// Uses only temporary directories, dummy ciphers and injected config resolvers.
// Never reads ~/.ssh, runs ssh commands, or opens real network connections.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash, generateKeyPairSync } from 'node:crypto'
import { link, mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from 'node:fs/promises'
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

function createCtx(profile, overrides = {}) {
  const portCalls = []
  const emitted = []
  let leases = [
    {
      id: 'lease-1',
      sessionId: 'sess-1',
      agentName: 'Codex',
      serverIds: ['srv-1'],
      serverAliases: ['prod-api'],
      level: 'exec',
      createdAt: Date.now(),
      expiresAt: Date.now() + 600_000,
    },
  ]
  let forwards = [
    {
      id: 'fwd-1',
      sessionId: 'sess-1',
      serverId: 'srv-1',
      serverAlias: 'prod-api',
      localHost: '127.0.0.1',
      localPort: 8080,
      remoteHost: '127.0.0.1',
      remotePort: 3000,
      previewUrl: 'http://127.0.0.1:8080',
      createdAt: Date.now(),
    },
  ]
  const ctx = {
    profile,
    locale: () => 'en',
    cloud: () => false,
    emit(token, payload) {
      emitted.push({ token, payload })
    },
    port: {
      async request(method, params) {
        portCalls.push({ method, params })
        if (overrides.request) {
          const custom = await overrides.request(method, params)
          if (custom !== undefined) return custom
        }
        if (method === 'ssh.listLeases') return leases
        if (method === 'ssh.listForwards') return forwards
        if (method === 'ssh.revokeLease') {
          const before = leases.length
          leases = params?.all ? [] : leases.filter((l) => l.id !== params?.leaseId)
          return { revoked: before - leases.length }
        }
        if (method === 'ssh.stopForward') {
          const before = forwards.length
          forwards = params?.all ? [] : forwards.filter((f) => f.id !== params?.id)
          return { stopped: before - forwards.length }
        }
        if (method === 'ssh.cancelDraftProbe') return undefined
        if (method === 'ssh.claimSignIn') return { claimed: true }
        if (method === 'ssh.answerSignIn') return { accepted: true }
        if (method === 'ssh.listKeyFiles') {
          return [
            {
              path: path.join(profile, 'id_ed25519'),
              displayPath: '~/.ssh/id_ed25519',
              algorithm: 'ED25519',
              encrypted: false,
            },
          ]
        }
        if (method === 'ssh.listAgentKeys') {
          return {
            state: 'ok',
            keys: [
              {
                algorithm: 'ssh-ed25519',
                fingerprint: 'SHA256:' + Buffer.alloc(32, 9).toString('base64').replace(/=+$/, ''),
                comment: 'dev@laptop',
              },
            ],
          }
        }
        throw new Error(`unexpected port call ${method}`)
      },
    },
  }
  return { ctx, portCalls, emitted }
}

export async function verifyLiveSsh({ LiveSsh, SshService }) {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), 'gpui-live-ssh-')))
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
    let nextProbeResults = []
    let nextDraftResult = {
      status: 'verified',
      algorithm: 'ssh-ed25519',
      fingerprint: 'SHA256:' + Buffer.alloc(32, 3).toString('base64').replace(/=+$/, ''),
    }
    const { ctx, portCalls, emitted } = createCtx(profile, {
      async request(method, params) {
        if (method === 'ssh.probeServers') return nextProbeResults
        if (method === 'ssh.probeDraft') {
          assert.ok(params.requestId)
          return nextDraftResult
        }
        return undefined
      },
    })
    const svc = new SshService(ctx, ssh, {
      edit: async (file) => {
        files.push(['edit', file])
        return editorAvailable
      },
      reveal: async (file) => {
        files.push(['reveal', file])
        return true
      },
    })
    assert.equal(ssh.hasActiveImportBatch(), false)
    assert.equal(ssh.desktopRevision, 1)
    ssh.restoreDesktopRevision(5)
    const initial = await svc.handle(0, 1, { action: 'get' })
    assert.equal(initial.revision, 5)
    assert.equal(initial.enabled, false)
    assert.equal(initial.encryptedSecrets, true)
    assert.equal(initial.activeLeases, 1)
    assert.equal(initial.activeForwards, 1)
    assert.equal(initial.leases.length, 1)
    assert.equal(initial.forwards.length, 1)
    assert.deepEqual(initial.servers, [])
    assert.deepEqual(initial.credentials, [])
    assert.deepEqual(initial.audit, [])
    assert.equal(resolveCalls, 0)

    // 2. Writes work without an extra wire-level confirmation gate, while still enforcing expectedRevision.
    await assert.rejects(
      () =>
        svc.handle(0, 3, {
          action: 'setEnabled',
          enabled: true,
          expectedRevision: 999,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )
    const enabledSnap = await svc.handle(0, 4, {
      action: 'setEnabled',
      enabled: true,
      expectedRevision: initial.revision,
    })
    assert.equal(enabledSnap.enabled, true)
    assert.equal(enabledSnap.revision, initial.revision + 1)
    assert.equal(mockHost.vaults.at(-1).enabled, true)

    // 3. Explicit ssh_config discovery + selective import only writes chosen aliases (no configFile leaked).
    const discovered = await svc.handle(0, 5, { action: 'discoverConfig' })
    assert.equal(resolveCalls, 2)
    assert.equal(discovered.candidates.length, 2)
    assert.equal(ssh.hasActiveImportBatch(), true)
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
    assert.equal(ssh.hasActiveImportBatch(), false)
    assert.equal(ssh.desktopRevision, afterImport.revision)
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
        ...patch,
      })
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
    // Upstream allows setting jumpServerId on ssh_config servers, while still rejecting unknown targets.
    await assert.rejects(editImported({ jumpServerId: 'no' }), { code: 'invalid_request' })
    const annotated = await editImported({ name: 'Production Edge', note: 'Annotated' })
    assert.deepEqual(annotated.servers[0].groups, ['Prod'])
    assert.equal(annotated.servers[0].name, 'Production Edge')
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

    // Delete server; upstream SshVault also cleans up credentials used only by the deleted server.
    const afterDelete = await svc.handle(0, 12, {
      action: 'deleteServer',
      serverId: devServer.id,
      expectedRevision: afterEvents.revision,
    })
    assert.equal(
      afterDelete.servers.some((s) => s.id === devServer.id),
      false,
    )
    assert.equal(
      afterDelete.credentials.some((c) => c.id === agentCredId),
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
        keyFilePath: keyFile,
        ...fields,
      })
    const input = { keyFilePath: keyFile, passphrase: SECRET_CANARY }
    await assert.rejects(inspect({ expectedRevision: afterDelete.revision + 1 }), {
      code: 'conflict',
    })
    await assert.rejects(inspect({ keyFilePath: 'relative' }), { code: 'invalid_request' })
    await assert.rejects(inspect({ keyFilePath: '//not-a-host/key' }), { code: 'invalid_request' })
    const inspectedKey = await inspect()
    assert.equal(inspectedKey.format, 'pem')
    assert.equal(inspectedKey.encrypted, true)
    const hardlink = path.join(root, 'second-name')
    await link(keyFile, hardlink)
    await assert.rejects(command(input), { code: 'invalid_request' })
    await rm(hardlink)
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
    const settingsView = await svc.handle(0, 32, { action: 'get', loginDetails: true })
    const savedKey = settingsView.credentials.find((x) => x.id === created.id)
    assert.match(savedKey.keyFingerprint, /^SHA256:[A-Za-z0-9+/]{43}$/)
    assert.equal(
      settingsView.credentials.find((x) => x.id === reference.id).keyFileName,
      'fixture-key',
    )
    for (const hidden of [SECRET_CANARY, 'PRIVATE KEY', keyFile, 'keyFilePath', 'agentPublicKey']) {
      assert.equal(JSON.stringify(settingsView).includes(hidden), false)
    }
    await assert.rejects(svc.handle(0, 32, { action: 'get', loginDetails: 'yes' }), {
      code: 'invalid_request',
    })
    const kept = await command({
      id: reference.id,
      authType: 'key_file',
      name: 'Local renamed',
      expectedRevision: local.revision,
    })
    assert.equal(kept.credentials.find((x) => x.id === reference.id).hasPassphrase, true)
    // Clearing passphrase on key_file removes the saved passphrase and deletes its secret entry.
    const clearedKeyFilePass = await command({
      id: reference.id,
      authType: 'key_file',
      name: 'Local renamed',
      clearPassphrase: true,
      expectedRevision: kept.revision,
    })
    assert.equal(
      clearedKeyFilePass.credentials.find((x) => x.id === reference.id).hasPassphrase,
      false,
    )
    // Replacing and clearing passphrase on managed_key without re-uploading privateKey.
    const { privateKey: plainEcKey } = generateKeyPairSync('ec', {
      namedCurve: 'prime256v1',
      privateKeyEncoding: { type: 'sec1', format: 'pem' },
    })
    const unencManaged = await command({
      name: 'Plain Managed Key',
      authType: 'managed_key',
      privateKey: plainEcKey,
      passphrase: SECRET_CANARY,
      expectedRevision: clearedKeyFilePass.revision,
    })
    const plainCredId = unencManaged.credentialId
    assert.equal(unencManaged.credentials.find((x) => x.id === plainCredId).hasPassphrase, true)
    const clearedManagedPass = await command({
      id: plainCredId,
      authType: 'managed_key',
      name: 'Plain Managed Key',
      clearPassphrase: true,
      expectedRevision: unencManaged.revision,
    })
    assert.equal(
      clearedManagedPass.credentials.find((x) => x.id === plainCredId).hasPassphrase,
      false,
    )
    // Replacing a managed password and switching authType clears the old secret.
    const passCred = clearedManagedPass.credentials.find((x) => x.authType === 'managed_password')
    const rotatedPass = await command({
      id: passCred.id,
      authType: 'managed_password',
      name: 'Lab Pass Rotated',
      password: 'rotated-' + SECRET_CANARY,
      expectedRevision: clearedManagedPass.revision,
    })
    assert.equal(JSON.stringify(rotatedPass).includes(SECRET_CANARY), false)
    const agentSocketPath =
      process.platform === 'win32' ? '\\\\.\\pipe\\fixture-agent' : '/tmp/fixture-agent'
    const agentPublicKey = 'SHA256:' + Buffer.alloc(32, 7).toString('base64')
    const custom = await command({
      name: 'Custom',
      authType: 'ssh_agent',
      agentProvider: 'custom',
      agentSocketPath,
      agentPublicKey,
      expectedRevision: rotatedPass.revision,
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
    // Explicitly clearing agentPublicKey removes the saved filter; 1password socket can be reset to default.
    const clearedFilter = await command({
      id: row.id,
      name: 'Custom renamed',
      authType: 'ssh_agent',
      agentProvider: '1password',
      agentSocketPath: '',
      agentPublicKey: '',
      expectedRevision: retained.revision,
    })
    assert.equal(clearedFilter.credentials.find((x) => x.id === row.id).hasAgentKeyFilter, false)
    assert.equal(clearedFilter.credentials.find((x) => x.id === row.id).hasAgentSocket, false)
    for (const response of [
      managed,
      edited,
      pasted,
      local,
      kept,
      clearedKeyFilePass,
      unencManaged,
      clearedManagedPass,
      rotatedPass,
      custom,
      retained,
      clearedFilter,
    ]) {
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
    assert.equal(ssh.hasActiveImportBatch(), true)
    assert.equal(selected.skipped, 1)
    assert.deepEqual(selected.errors, [
      { line: 4, code: 'duplicate' },
      { line: 6, code: 'user' },
      { line: 7, code: 'port' },
    ])
    assert.equal(selected.revision, clearedFilter.revision)
    assert(!JSON.stringify(selected).includes(SECRET_CANARY))
    assert(!JSON.stringify(selected).includes('.example'))
    assert.equal(
      (await svc.handle(0, 22, { action: 'get' })).servers.length,
      clearedFilter.servers.length,
    )
    const csvCredId = row.id
    const accept = (overrides) =>
      svc.handle(0, 23, {
        action: 'importCsv',
        credentialId: csvCredId,
        expectedRevision: selected.revision,
        importToken: selected.importToken,
        ...overrides,
      })
    await assert.rejects(accept({ importToken: first.importToken }), { code: 'conflict' })
    await assert.rejects(accept({ credentialId: 'missing' }), { code: 'invalid_request' })
    await assert.rejects(accept({ importToken: discovered.importToken }), {
      code: 'invalid_request',
    })
    await assert.rejects(accept({ configFile: fakeConfigFile }), { code: 'unexpected_field' })
    const added = await accept()
    assert.equal(added.importedCount, 2)
    assert.equal(ssh.hasActiveImportBatch(), false)
    assert.equal(added.skippedCount, 0)
    const worker = added.servers.find((s) => s.alias === 'worker')
    assert.equal(worker.credentialId, csvCredId)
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
    const expiring = await csv('temporary,dev@temporary.example:22')
    assert.equal(expiring.ready, 1)
    assert.equal(ssh.hasActiveImportBatch(), true)
    assert.equal(ssh.hasActiveImportBatch(Date.now() + 10 * 60_000 + 1), false)
    await assert.rejects(
      accept({ importToken: expiring.importToken, expectedRevision: expiring.revision }),
      { code: 'conflict' },
    )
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
        expectedRevision: snapshot.revision,
        ...patch,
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

    // 5b. New upstream RPCs: probeServers, probeDraft, cancelDraftProbe, claimSignIn, answerSignIn,
    // listKeyFiles, listAgentKeys, bulkUpdateServers, deleteServers, revokeLease, stopForward, and push events.
    const beforeProbe = await fresh()
    nextProbeResults = [
      {
        serverId: worker.id,
        alias: worker.alias,
        host: worker.host,
        port: worker.port,
        username: worker.username,
        status: 'auth_failed',
        authReason: 'needs_password',
        errorCode: 'AUTH_FAILED',
        error: 'Permission denied\x1b[31m (publickey)',
        latencyMs: 44,
      },
    ]
    const probed = await svc.handle(0, 40, {
      action: 'probeServers',
      serverIds: [worker.id],
      signIn: true,
    })
    const probedWorker = probed.servers.find((s) => s.id === worker.id)
    assert.equal(probedWorker.checkStatus, 'signin_failed')
    assert.equal(probedWorker.authReason, 'needs_password')
    assert.equal(probedWorker.errorCode, 'AUTH_FAILED')
    assert.equal(probedWorker.latencyMs, 44)
    assert.equal(probedWorker.lastError.includes('\x1b'), false)
    assert.equal(
      portCalls.some(
        (c) =>
          c.method === 'ssh.probeServers' &&
          c.params.signIn === true &&
          c.params.serverIds[0] === worker.id,
      ),
      true,
    )

    // Draft probe with saved credential and typed password (never leaks secret on error).
    const draftOk = await svc.handle(0, 41, {
      action: 'probeDraft',
      requestId: 'draft-1',
      host: '198.51.100.10',
      port: 22,
      username: 'ops',
      login: { kind: 'saved', credentialId: csvCredId },
      signIn: true,
    })
    assert.equal(draftOk.status, 'verified')
    const draftTyped = await svc.handle(0, 42, {
      action: 'probeDraft',
      requestId: 'draft-2',
      host: '198.51.100.10',
      port: 2222,
      username: 'ops',
      login: { kind: 'typed', authType: 'managed_password', password: SECRET_CANARY },
      trustedKey: { algorithm: 'ssh-ed25519', fingerprint: firstKey.fingerprint },
    })
    assert.equal(draftTyped.status, 'verified')
    nextDraftResult = {
      status: 'error',
      error: `password=${SECRET_CANARY}`,
      diagnostic: SECRET_CANARY,
    }
    const failedDraft = await svc.handle(0, 42, {
      action: 'probeDraft',
      requestId: 'draft-redacted',
      host: '198.51.100.10',
      username: 'ops',
      port: 22,
      login: { kind: 'typed', authType: 'managed_password', password: SECRET_CANARY },
    })
    assert.equal(failedDraft.status, 'error')
    assert.match(failedDraft.error, /REDACTED/)
    assert.equal(JSON.stringify(failedDraft).includes(SECRET_CANARY), false)
    await assert.rejects(
      svc.handle(0, 43, {
        action: 'probeDraft',
        requestId: 'draft-bad',
        host: '198.51.100.10',
        port: 22,
        username: 'ops',
        login: { kind: 'saved', credentialId: 'missing-cred' },
      }),
      { code: 'not_found' },
    )
    const cancelled = await svc.handle(0, 44, {
      action: 'cancelDraftProbe',
      requestId: 'draft-2',
    })
    assert.deepEqual(cancelled, { cancelled: true })

    // Interactive sign-in push events + claimSignIn / answerSignIn.
    assert.equal(svc.receive({ type: 'ssh.signInOffer', askId: 'ask-1' }), true)
    assert.equal(
      svc.receive({
        type: 'ssh.signInAsk',
        ask: {
          askId: 'ask-1',
          round: 1,
          sessionId: null,
          server: 'worker',
          address: 'alex@batch.example:2020',
          title: 'Duo',
          instructions: 'Enter OTP',
          prompts: [{ text: 'Code: ', echo: false }],
          waitMs: 90000,
        },
      }),
      true,
    )
    assert.equal(svc.receive({ type: 'ssh.signInEnded', askId: 'ask-1', reason: 'done' }), true)
    assert.equal(
      emitted.some((e) => e.token === 0 && e.payload.event === 'signInOffer'),
      true,
    )
    assert.equal(
      emitted.some((e) => e.token === 0 && e.payload.event === 'signInAsk'),
      true,
    )
    assert.equal(
      emitted.some((e) => e.token === 0 && e.payload.event === 'signInEnded'),
      true,
    )
    assert.deepEqual(await svc.handle(0, 45, { action: 'claimSignIn', askId: 'ask-1' }), {
      claimed: true,
    })
    assert.deepEqual(
      await svc.handle(0, 46, {
        action: 'answerSignIn',
        askId: 'ask-1',
        round: 1,
        answers: ['123456'],
      }),
      { accepted: true },
    )
    assert.deepEqual(
      await svc.handle(0, 47, {
        action: 'answerSignIn',
        askId: 'ask-1',
        round: 1,
        answers: null,
      }),
      { accepted: true },
    )
    await assert.rejects(
      svc.handle(0, 48, {
        action: 'answerSignIn',
        askId: 'ask-1',
        round: 1,
        answers: ['bad\nvalue'],
      }),
      { code: 'invalid_request' },
    )

    // Key file discovery and SSH agent key listing.
    const keyFiles = await svc.handle(0, 49, { action: 'listKeyFiles' })
    assert.equal(keyFiles.files.length, 1)
    assert.equal(keyFiles.files[0].displayPath, '~/.ssh/id_ed25519')
    const agentKeys = await svc.handle(0, 50, {
      action: 'listAgentKeys',
      agentProvider: 'system',
    })
    assert.equal(agentKeys.state, 'ok')
    assert.equal(agentKeys.keys.length, 1)
    await assert.rejects(svc.handle(0, 51, { action: 'listAgentKeys', agentProvider: 'custom' }), {
      code: 'invalid_request',
    })
    const customAgentKeys = await svc.handle(0, 52, {
      action: 'listAgentKeys',
      agentProvider: 'custom',
      agentSocketPath,
    })
    assert.equal(customAgentKeys.state, 'ok')

    // upsertServer with display name, optional alias, and trustKey, plus bulkUpdateServers & deleteServers.
    const namedAdd = await svc.handle(0, 53, {
      action: 'upsertServer',
      name: 'Tokyo Edge',
      host: '203.0.113.50',
      port: 22,
      username: 'ubuntu',
      tier: 'standard',
      signIn: 'credential',
      credentialId: csvCredId,
      trustKey: { algorithm: 'ssh-ed25519', fingerprint: firstKey.fingerprint },
      expectedRevision: probed.revision,
    })
    const tokyo = namedAdd.servers.find((s) => s.id === namedAdd.serverId)
    assert.ok(tokyo)
    assert.equal(tokyo.name, 'Tokyo Edge')
    assert.equal(tokyo.hasHostKey, true)
    const bulkUpdated = await svc.handle(0, 54, {
      action: 'bulkUpdateServers',
      ids: [worker.id, tokyo.id],
      patch: { tier: 'production', addGroup: 'Edge' },
      expectedRevision: namedAdd.revision,
    })
    assert.equal(bulkUpdated.servers.find((s) => s.id === tokyo.id).tier, 'production')
    assert.equal(bulkUpdated.servers.find((s) => s.id === tokyo.id).groups.includes('Edge'), true)
    const bulkDeleted = await svc.handle(0, 55, {
      action: 'deleteServers',
      serverIds: [tokyo.id],
      expectedRevision: bulkUpdated.revision,
    })
    assert.equal(
      bulkDeleted.servers.some((s) => s.id === tokyo.id),
      false,
    )

    // 5c. Atomic inlineLogin on upsertServer (create + trustKey, rollback on conflict, shared password update)
    // and importCsv with inlineLogin.
    const credsBeforeRollback = bulkDeleted.credentials.length
    await assert.rejects(
      svc.handle(0, 58, {
        action: 'upsertServer',
        alias: worker.alias,
        host: '203.0.113.99',
        port: 22,
        username: 'ops',
        tier: 'standard',
        signIn: 'credential',
        inlineLogin: {
          mode: 'create',
          name: 'Should Rollback',
          authType: 'managed_password',
          password: SECRET_CANARY,
        },
        expectedRevision: bulkDeleted.revision,
      }),
      { code: 'conflict' },
    )
    assert.equal((await fresh()).credentials.length, credsBeforeRollback)

    const inlineCreated = await svc.handle(0, 59, {
      action: 'upsertServer',
      name: 'Osaka App',
      host: '203.0.113.60',
      port: 22,
      username: 'deploy',
      tier: 'standard',
      signIn: 'credential',
      trustKey: { algorithm: 'ssh-ed25519', fingerprint: firstKey.fingerprint },
      inlineLogin: {
        mode: 'create',
        name: "Osaka App's password",
        authType: 'managed_password',
        password: SECRET_CANARY,
      },
      expectedRevision: bulkDeleted.revision,
    })
    const osaka = inlineCreated.servers.find((s) => s.id === inlineCreated.serverId)
    assert.ok(osaka)
    assert.equal(osaka.hasHostKey, true)
    assert.equal(osaka.credentialId, inlineCreated.credentialId)
    assert.equal(JSON.stringify(inlineCreated).includes(SECRET_CANARY), false)

    // Bind a second server to the same password credential, then update it in place via inlineLogin.
    const osakaReplica = await svc.handle(0, 60, {
      action: 'upsertServer',
      name: 'Osaka Replica',
      host: '203.0.113.61',
      port: 22,
      username: 'deploy',
      tier: 'standard',
      signIn: 'credential',
      credentialId: inlineCreated.credentialId,
      expectedRevision: inlineCreated.revision,
    })
    const sharedUpdated = await svc.handle(0, 61, {
      action: 'upsertServer',
      id: osaka.id,
      alias: osaka.alias,
      name: osaka.name,
      host: osaka.host,
      port: osaka.port,
      username: osaka.username,
      tier: osaka.tier,
      signIn: 'credential',
      credentialId: osaka.credentialId,
      inlineLogin: {
        mode: 'update',
        id: osaka.credentialId,
        name: "Osaka App's password",
        authType: 'managed_password',
        password: 'shared-next-' + SECRET_CANARY,
      },
      expectedRevision: osakaReplica.revision,
    })
    assert.equal(sharedUpdated.affectedServerIds.includes(osaka.id), true)
    assert.equal(sharedUpdated.affectedServerIds.includes(osakaReplica.serverId), true)
    assert.equal(JSON.stringify(sharedUpdated).includes(SECRET_CANARY), false)

    // importCsv with inlineLogin creates credential and binds imported servers atomically.
    const csvInlinePreview = await csv('batch-inline, ops@203.0.113.70:2222')
    const csvInlineAdded = await svc.handle(0, 62, {
      action: 'importCsv',
      importToken: csvInlinePreview.importToken,
      inlineLogin: {
        mode: 'create',
        name: 'Batch Inline Agent',
        authType: 'ssh_agent',
        agentProvider: 'system',
      },
      expectedRevision: csvInlinePreview.revision,
    })
    assert.equal(csvInlineAdded.importedCount, 1)
    assert.ok(csvInlineAdded.credentialId)
    const batchInlineSrv = csvInlineAdded.servers.find((s) => s.alias === 'batch-inline')
    assert.equal(batchInlineSrv.credentialId, csvInlineAdded.credentialId)

    // Revoke active lease and stop port forward.
    const afterRevoke = await svc.handle(0, 56, {
      action: 'revokeLease',
      leaseId: 'lease-1',
    })
    assert.equal(afterRevoke.revoked, 1)
    assert.equal(afterRevoke.activeLeases, 0)
    const afterStopFwd = await svc.handle(0, 57, {
      action: 'stopForward',
      all: true,
    })
    assert.equal(afterStopFwd.stopped, 1)
    assert.equal(afterStopFwd.activeForwards, 0)
    assert.ok(beforeProbe.revision < csvInlineAdded.revision)
    await ssh.close()

    // 6. Without OS encryption: ssh_config & ssh_agent work, managed_password is strictly refused (no plaintext fallback).
    const noEncProfile = path.join(root, 'profile-no-enc')
    await mkdir(noEncProfile)
    const noEncSsh = await LiveSsh.load(noEncProfile, { cipher: createCipher(false) })
    const noEncSvc = new SshService(createCtx(noEncProfile).ctx, noEncSsh)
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
    const corruptSvc = new SshService(createCtx(corruptProfile).ctx, corruptSsh)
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
    const linkSvc = new SshService(createCtx(linkProfile).ctx, linkSsh)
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
  // Keep the runner alive while the vault lazily imports the SSH key parser.
  const { createServer } = await import('vite')
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    define: await testKernelDefines(),
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null, hmr: false },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    await verifyLiveSsh(await server.ssrLoadModule('/live-ssh.ts'))
    console.log('Live SSH checks passed.')
  } finally {
    await server.close()
  }
}
