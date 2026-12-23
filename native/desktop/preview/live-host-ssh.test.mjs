// Isolated unit tests for `HostSshController` (`sshConfig`, `changeSsh`, `uninstallSsh`).
// Never executes real ssh commands, never reads the user's real ~/.ssh/config, and never
// uninstalls anything on any real machine.
// Run with `node native/desktop/preview/live-host-ssh.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

export async function verifyLiveHostSsh({
  HostSshController,
  sanitizeSshConfigHosts,
  listSshConfigHosts,
  HostsService,
}) {
  // 1. Real `listSshConfigHosts` over an isolated temporary ~/.ssh/config + mock `resolve`
  //    filters Git hosts, marks already-added hosts, and feeds cleanly through HostSshController.
  const tempHome = await mkdtemp(path.join(os.tmpdir(), 'kettu-live-host-ssh-'))
  try {
    await mkdir(path.join(tempHome, '.ssh'), { recursive: true })
    await writeFile(
      path.join(tempHome, '.ssh', 'config'),
      [
        'Host build-box prod-eu github.com',
        '  User deploy',
        '',
        'Host build-box',
        '  HostName 10.0.0.12',
        '  Port 2222',
        '',
        'Host prod-eu',
        '  HostName 10.0.0.24',
        '  ProxyJump bastion',
        '',
        'Host github.com',
        '  User git',
        '  HostName github.com',
        '',
      ].join('\n'),
    )
    const known = [
      {
        id: '11111111111111111111111111111111',
        name: 'Build Box',
        publicKey: 'pk-build',
        platform: 'linux',
        addedAt: 1_700_000_000_000,
        ssh: { target: 'build-box', port: 44321 },
      },
    ]
    const mockResolve = async (alias) => {
      switch (alias) {
        case 'build-box':
          return { stdout: 'user deploy\nhostname 10.0.0.12\nport 2222\n' }
        case 'prod-eu':
          return { stdout: 'user deploy\nhostname 10.0.0.24\nport 22\nproxyjump bastion\n' }
        case 'github.com':
          return { stdout: 'user git\nhostname github.com\nport 22\n' }
        default:
          return 'failed'
      }
    }

    const ctrl = new HostSshController({
      listSshConfig: ({ known: k }) =>
        listSshConfigHosts({ known: k, home: tempHome, platform: 'linux', resolve: mockResolve }),
    })
    const reply = await ctrl.readConfig(known)
    assert.equal(reply.action, 'sshConfig')
    assert.equal(reply.config.state, 'ok')
    assert.deepEqual(reply.config.hosts, [
      {
        alias: 'build-box',
        user: 'deploy',
        hostname: '10.0.0.12',
        port: 2222,
        hostId: '11111111111111111111111111111111',
      },
      {
        alias: 'prod-eu',
        user: 'deploy',
        hostname: '10.0.0.24',
        port: 22,
        proxyJump: 'bastion',
      },
    ])
  } finally {
    await rm(tempHome, { recursive: true, force: true })
  }

  // 2. Sanitization strips private key markers, deduplicates aliases, and preserves failure modes.
  assert.deepEqual(sanitizeSshConfigHosts({ state: 'failed', reason: 'ssh_missing' }), {
    state: 'failed',
    reason: 'ssh_missing',
  })
  assert.deepEqual(
    sanitizeSshConfigHosts({
      state: 'failed',
      reason: 'unreadable',
      path: '~/.ssh/config',
      detail: '-----BEGIN OPENSSH PRIVATE KEY-----',
    }),
    {
      state: 'failed',
      reason: 'unreadable',
      path: '~/.ssh/config',
      detail: 'unreadable',
    },
  )
  const sanitized = sanitizeSshConfigHosts({
    state: 'ok',
    hosts: [
      { alias: 'box-a', user: 'alice', hostname: '10.0.0.1', port: 22 },
      { alias: 'box-a', user: 'dup', hostname: '10.0.0.2', port: 22 },
      { alias: 'ssh-ed25519 AAAA', user: 'bad', hostname: '10.0.0.3', port: 22 },
      { alias: 'box-b', user: null, hostname: '10.0.0.4', port: 0 },
    ],
  })
  assert.deepEqual(sanitized, {
    state: 'ok',
    hosts: [
      { alias: 'box-a', user: 'alice', hostname: '10.0.0.1', port: 22 },
      { alias: 'box-b', user: null, hostname: '10.0.0.4', port: 22 },
    ],
  })

  // 3. `manage` proxies `changeSsh` and `uninstallSsh` to `client.manageSsh`, redacts sensitive
  //    output details, and rejects unsupported clients cleanly.
  const calls = []
  let nextResult = { ok: true }
  const fakeClient = {
    manageSsh: async (hostId, action) => {
      calls.push({ hostId, action })
      return nextResult
    },
  }
  const ctrl = new HostSshController()

  const moved = await ctrl.manage(fakeClient, 'host-1', 'changeSsh', {
    kind: 'address',
    address: { target: 'alice@10.0.0.9', sshPort: 2200 },
  })
  assert.deepEqual(moved, { action: 'changeSsh', hostId: 'host-1', ok: true })
  assert.deepEqual(calls.at(-1), {
    hostId: 'host-1',
    action: { kind: 'address', address: { target: 'alice@10.0.0.9', sshPort: 2200 } },
  })

  nextResult = { ok: false, reason: 'other_host' }
  const wrongHost = await ctrl.manage(fakeClient, 'host-1', 'changeSsh', {
    kind: 'address',
    address: { target: 'other-box' },
  })
  assert.deepEqual(wrongHost, {
    action: 'changeSsh',
    hostId: 'host-1',
    ok: false,
    reason: 'other_host',
  })

  nextResult = {
    ok: false,
    reason: 'uninstall_failed',
    detail: 'permission denied removing /usr/local/bin/kettu',
  }
  const failedUninstall = await ctrl.manage(fakeClient, 'host-1', 'uninstallSsh', {
    kind: 'uninstall',
    data: true,
  })
  assert.deepEqual(failedUninstall, {
    action: 'uninstallSsh',
    hostId: 'host-1',
    ok: false,
    reason: 'uninstall_failed',
    detail: 'permission denied removing /usr/local/bin/kettu',
  })
  assert.deepEqual(calls.at(-1), {
    hostId: 'host-1',
    action: { kind: 'uninstall', data: true },
  })

  // Sensitive key material in detail is stripped.
  nextResult = {
    ok: false,
    reason: 'ssh_failed',
    detail: '-----BEGIN OPENSSH PRIVATE KEY-----\nsecret',
  }
  const redacted = await ctrl.manage(fakeClient, 'host-1', 'uninstallSsh', {
    kind: 'uninstall',
    data: false,
  })
  assert.deepEqual(redacted, {
    action: 'uninstallSsh',
    hostId: 'host-1',
    ok: false,
    reason: 'ssh_failed',
  })

  await assert.rejects(
    () => ctrl.manage({}, 'host-1', 'changeSsh', { kind: 'address', address: { target: 'x' } }),
    { name: 'PreviewError', code: 'unsupported_op' },
  )

  // 4. Full HostsService integration for sshConfig, changeSsh, and uninstallSsh.
  if (HostsService) {
    const SSH_HOST = '55555555555555555555555555555555'
    const NON_SSH_HOST = '66666666666666666666666666666666'
    const sshCalls = []
    let token = 0
    let sshTarget = 'build-box'
    let sshPort = 22
    let removed = false
    let nextManageResult = { ok: true }
    const sshClient = {
      knownHosts: () =>
        removed
          ? []
          : [
              {
                id: SSH_HOST,
                name: 'Build Box',
                publicKey: 'pk-ssh',
                platform: 'linux',
                addedAt: 1_700_000_000_000,
                ssh: { target: sshTarget, port: 44321, sshPort },
              },
            ],
      statusOf: (id) => {
        if (id === SSH_HOST && !removed) {
          return {
            id: SSH_HOST,
            name: 'Build Box',
            platform: 'linux',
            version: '0.9.4',
            addresses: [],
            deviceName: 'Desktop',
            addedAt: 1_700_000_000_000,
            lastOnlineAt: 1_700_000_500_000,
            removed: false,
            connection: { state: 'online', address: { host: '127.0.0.1', port: 44321 } },
            ssh: { target: sshTarget, port: 44321, sshPort },
          }
        }
        if (id === NON_SSH_HOST) {
          return {
            id: NON_SSH_HOST,
            name: 'LAN Mac',
            platform: 'darwin',
            version: '0.9.4',
            addresses: [],
            deviceName: 'Desktop',
            addedAt: 1_700_000_000_000,
            lastOnlineAt: 1_700_000_500_000,
            removed: false,
            connection: { state: 'online', address: { host: '192.168.1.20', port: 44321 } },
          }
        }
        return null
      },
      manageSsh: async (hostId, action) => {
        sshCalls.push({ hostId, action })
        if (nextManageResult.ok && action.kind === 'address') {
          sshTarget = action.address.target
          sshPort = action.address.sshPort ?? 22
        }
        if (nextManageResult.ok && action.kind === 'uninstall') {
          removed = true
        }
        return nextManageResult
      },
    }
    const sshHub = {
      start: async () => {},
      subscribe: () => () => {},
      list: () => [
        ...(!removed
          ? [
              {
                id: SSH_HOST,
                name: 'Build Box',
                platform: 'linux',
                online: true,
                state: 'online',
                via: 'ssh',
                version: '0.9.4',
              },
            ]
          : []),
        {
          id: NON_SSH_HOST,
          name: 'LAN Mac',
          platform: 'darwin',
          online: true,
          state: 'online',
          via: 'lan',
          version: '0.9.4',
        },
      ],
      client: () => sshClient,
      settingsGeneration: () => 1,
      deviceId: () => '11111111111111111111111111111111',
      identityStatus: () => ({ plainTextKey: false, keyFailed: false, degraded: false }),
    }
    const sshSvc = new HostsService(
      {
        profile: 'default',
        locale: () => 'en',
        cloud: () => false,
        emit: () => {},
      },
      sshHub,
      undefined,
      undefined,
      {
        listSshConfig: async ({ known }) => ({
          state: 'ok',
          hosts: [
            {
              alias: 'build-box',
              user: 'deploy',
              hostname: '10.0.0.12',
              port: 22,
              ...(known.some((k) => k.id === SSH_HOST) ? { hostId: SSH_HOST } : {}),
            },
            {
              alias: 'gpu-node',
              user: 'ml',
              hostname: '10.0.0.88',
              port: 2222,
              proxyJump: 'bastion',
            },
          ],
        }),
      },
    )

    await assert.rejects(() => sshSvc.handle(1, ++token, { action: 'sshConfig' }), {
      code: 'invalid_session_id',
    })
    await assert.rejects(
      () =>
        sshSvc.handle(1, ++token, {
          action: 'changeSsh',
          hostId: SSH_HOST,
          target: 'gpu-node',
        }),
      { code: 'invalid_session_id' },
    )
    await assert.rejects(
      () =>
        sshSvc.handle(1, ++token, {
          action: 'uninstallSsh',
          hostId: SSH_HOST,
          confirmed: true,
          data: false,
        }),
      { code: 'invalid_session_id' },
    )

    await sshSvc.handle(0, ++token, { action: 'list' })

    const cfgReply = await sshSvc.handle(0, ++token, { action: 'sshConfig' })
    assert.equal(cfgReply.action, 'sshConfig')
    assert.equal(cfgReply.config.state, 'ok')
    assert.equal(cfgReply.config.hosts.length, 2)
    assert.equal(cfgReply.config.hosts[0].hostId, SSH_HOST)
    assert.equal(cfgReply.config.hosts[1].proxyJump, 'bastion')

    await assert.rejects(
      () =>
        sshSvc.handle(0, ++token, {
          action: 'changeSsh',
          hostId: NON_SSH_HOST,
          target: 'gpu-node',
        }),
      { code: 'operation_restricted' },
    )
    await assert.rejects(
      () =>
        sshSvc.handle(0, ++token, {
          action: 'uninstallSsh',
          hostId: NON_SSH_HOST,
          confirmed: true,
          data: false,
        }),
      { code: 'operation_restricted' },
    )

    const changed = await sshSvc.handle(0, ++token, {
      action: 'changeSsh',
      hostId: SSH_HOST,
      target: 'alice@10.0.0.99',
      sshPort: 2222,
    })
    assert.deepEqual(changed, { action: 'changeSsh', hostId: SSH_HOST, ok: true })
    assert.deepEqual(sshCalls.at(-1), {
      hostId: SSH_HOST,
      action: { kind: 'address', address: { target: 'alice@10.0.0.99', sshPort: 2222 } },
    })

    nextManageResult = { ok: false, reason: 'other_host' }
    const wrong = await sshSvc.handle(0, ++token, {
      action: 'changeSsh',
      hostId: SSH_HOST,
      target: 'wrong-machine',
    })
    assert.deepEqual(wrong, {
      action: 'changeSsh',
      hostId: SSH_HOST,
      ok: false,
      reason: 'other_host',
    })

    await assert.rejects(
      () => sshSvc.handle(0, ++token, { action: 'uninstallSsh', hostId: SSH_HOST, data: true }),
      { code: 'invalid_request' },
    )
    nextManageResult = { ok: true }
    const uninstalled = await sshSvc.handle(0, ++token, {
      action: 'uninstallSsh',
      hostId: SSH_HOST,
      confirmed: true,
      data: true,
    })
    assert.deepEqual(uninstalled, { action: 'uninstallSsh', hostId: SSH_HOST, ok: true })
    assert.deepEqual(sshCalls.at(-1), {
      hostId: SSH_HOST,
      action: { kind: 'uninstall', data: true },
    })
    await sshSvc.close()
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const previewDir = import.meta.dirname
  const repoRoot = path.resolve(previewDir, '../../..')
  const [{ module: sshMod }, { module: cfgMod }, { module: hostsMod }] = await Promise.all([
    runnerImport(path.join(previewDir, 'live-host-ssh.ts'), {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
      logLevel: 'silent',
    }),
    runnerImport(path.join(repoRoot, 'src/host-services/ssh-config.ts'), {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
      logLevel: 'silent',
    }),
    runnerImport(path.join(previewDir, 'live-hosts.ts'), {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
      logLevel: 'silent',
    }),
  ])
  await verifyLiveHostSsh({
    HostSshController: sshMod.HostSshController,
    sanitizeSshConfigHosts: sshMod.sanitizeSshConfigHosts,
    listSshConfigHosts: cfgMod.listSshConfigHosts,
    HostsService: hostsMod.HostsService,
  })
  console.log('Live host SSH checks passed.')
}
