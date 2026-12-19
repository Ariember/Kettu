// Run alone with `node native/desktop/preview/live-ssh.test.mjs`.
// Uses only temporary directories, dummy ciphers and injected config resolvers.
// Never reads ~/.ssh, runs ssh commands, or opens real network connections.
import assert from 'node:assert/strict'
import console from 'node:console'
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

    const svc = new SshService(createCtx(profile), ssh)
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

    const afterImport = await svc.handle(0, 6, {
      action: 'importConfig',
      importToken: discovered.importToken,
      aliases: ['prod-api'],
      tier: 'production',
      confirmed: true,
      expectedRevision: discovered.revision,
    })
    assert.equal(afterImport.importedCount, 1)
    assert.equal(afterImport.servers.length, 1)
    assert.equal(afterImport.servers[0].alias, 'prod-api')
    assert.equal(afterImport.servers[0].tier, 'production')
    assert.equal(afterImport.servers[0].signIn, 'ssh_config')
    assert.equal(afterImport.servers[0].hasHostKey, false)

    // 4. Add SSH Agent credential + encrypted password credential, then add/edit/delete manual server.
    const withAgentCred = await svc.handle(0, 7, {
      action: 'upsertCredential',
      name: 'System Agent',
      authType: 'ssh_agent',
      agentProvider: 'system',
      confirmed: true,
      expectedRevision: afterImport.revision,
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
      signIn: 'credential',
      credentialId: agentCredId,
      confirmed: true,
      expectedRevision: withPassCred.revision,
    })
    const devServer = withManual.servers.find((s) => s.alias === 'dev-box')
    assert.ok(devServer)
    assert.equal(devServer.credentialName, 'System Agent')

    const afterEdit = await svc.handle(0, 10, {
      action: 'upsertServer',
      id: devServer.id,
      alias: 'dev-box',
      host: '10.0.0.21',
      port: 2200,
      username: 'alice',
      tier: 'standard',
      note: 'updated',
      signIn: 'credential',
      credentialId: agentCredId,
      confirmed: true,
      expectedRevision: withManual.revision,
    })
    assert.equal(afterEdit.servers.find((s) => s.id === devServer.id).port, 2200)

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
