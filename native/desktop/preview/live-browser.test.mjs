// Isolated host registration and a synthetic Chromium status endpoint. The
// temporary native-host environment always uses manifests, never the registry.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { once } from 'node:events'
import { mkdir, mkdtemp, readFile, rm, rmdir, writeFile } from 'node:fs/promises'
import { createConnection } from 'node:net'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { setTimeout as delay } from 'node:timers/promises'
import { runnerImport } from './host-import.mjs'
import { WebSocketServer } from 'ws'

export async function verifyBrowserConnections(executable) {
  const load = async (relative) =>
    (
      await runnerImport(path.join(import.meta.dirname, relative), {
        resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
        logLevel: 'silent',
      })
    ).module
  const { BrowserConnections } = await load('live-browser.ts')
  const { DEV_BROWSER_EXTENSION_ID } = await load('../../../src/shared/browser-host.ts')
  const { packNativeFrame, NativeFrameDecoder } = await load(
    '../../../src/host-services/browser/extension-framing.ts',
  )
  const { connectDescriptorPath, nativeMessagingTargets } = await load(
    '../../../src/host-services/browser/native-messaging.ts',
  )
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-browser-'))
  const env = {
    home: root,
    platform: 'linux',
    xdgDataHome: null,
    xdgConfigHome: null,
    localAppData: null,
  }
  const file = connectDescriptorPath(env)
  const binary = executable ?? path.join(root, 'fixture-helper')
  const profile = path.join(root, 'gpui')
  const chromium = path.join(root, '.config', 'google-chrome')
  const command = (command, fields) => ({ action: 'browserConnection', command, ...fields })
  let changes = 0
  const downloads = []
  const calls = []
  const zip = Buffer.from([0x50, 0x4b, 0x03, 0x04, 1, 2, 3])
  const asset = 'kettu-browser-connector-1.1.0-chrome.zip'
  const url = 'https://github.com/KettuAI/browser-extension/releases/download/v1.1.0/' + asset
  const releases = {
    locale: () => 'en',
    settings: {
      snapshot: () => ({ updates: { source: 'auto' }, cloud: { enabled: false } }),
      onCloudDisable: () => () => {},
    },
    async fetch(address, options) {
      calls.push(address)
      assert.equal(options.credentials, 'omit')
      assert.equal(options.referrerPolicy, 'no-referrer')
      assert.equal(options.redirect, 'manual')
      if (address === url) return new globalThis.Response(zip)
      assert.equal(
        address,
        'https://api.github.com/repos/KettuAI/browser-extension/releases/latest',
      )
      return globalThis.Response.json({
        tag_name: 'v1.1.0',
        body: '## What changed\n- Live settings',
        assets: [
          {
            name: asset,
            browser_download_url: url,
            digest: 'sha256:' + createHash('sha256').update(zip).digest('hex'),
          },
        ],
      })
    },
    async reveal(path) {
      downloads.push(path)
      return true
    },
  }
  const create = () =>
    new BrowserConnections({
      env,
      profile,
      binary,
      programs: [],
      releases,
      transport: 'tcp',
      changed: () => {
        changes++
      },
    })
  let controller = create()
  const clients = []
  const methods = []
  let ws
  const status = () => controller.handle(command('status'))
  const register = () => controller.handle(command('register', { confirmed: true }))
  const wait = async (test) => {
    for (let i = 0; i < 120; i++) {
      if (await test()) return
      await delay(25)
    }
    assert.fail('Browser event timed out')
  }
  try {
    if (!executable) await writeFile(binary, 'test fixture')
    await mkdir(chromium, { recursive: true })
    assert.equal((await status()).registered, false)
    await assert.rejects(readFile(file), { code: 'ENOENT' })
    await assert.rejects(controller.handle(command('register')), { code: 'invalid_request' })
    await assert.rejects(controller.handle(command('test', { url: 'ws://localhost' })), {
      code: 'invalid_request',
    })
    await assert.rejects(controller.handle(command('ping', { instanceId: '123' })), {
      code: 'invalid_request',
    })
    assert.equal((await controller.handle(command('test'))).direct.problem, 'no_port')
    assert.equal((await register()).registered, true)
    const target = nativeMessagingTargets(env)[0]
    assert.ok(target.manifestPath.startsWith(root))
    const manifest = JSON.parse(await readFile(target.manifestPath, 'utf8'))
    assert.equal(manifest.name, 'sh.kettu.browser')
    assert.equal(manifest.allowed_origins.length, 1)
    assert.ok(manifest.path.startsWith(root))
    const token = (await readFile(file, 'utf8')).split('token=')[1].trim()
    const port = Number((await readFile(file, 'utf8')).match(/port=(\d+)/)[1])
    const second = create()
    try {
      const busy = await second.handle(command('status'))
      assert.equal(busy.registered, false)
      assert.equal(busy.issue, 'occupied')
    } finally {
      await second.close()
    }
    const open = async (id) => {
      let reader, writer
      if (executable) {
        const child = spawn(binary, [], {
          env: { ...process.env, KETTU_BROWSER_CONNECT_FILE: file },
          stdio: ['pipe', 'pipe', 'ignore'],
          windowsHide: true,
        })
        clients.push(() => child.kill())
        reader = child.stdout
        writer = child.stdin
      } else {
        const descriptor = await readFile(file, 'utf8')
        const socket = createConnection({
          host: '127.0.0.1',
          port: Number(descriptor.match(/port=(\d+)/)[1]),
        })
        clients.push(() => socket.destroy())
        await once(socket, 'connect')
        socket.write(packNativeFrame({ type: 'auth', token: descriptor.split('token=')[1].trim() }))
        reader = writer = socket
      }
      let connected = false
      const decoder = new NativeFrameDecoder()
      reader.on('data', (data) => {
        for (const message of decoder.push(data)) {
          if (message.type === 'welcome') connected = true
          if (message.type === 'ping')
            writer.write(packNativeFrame({ type: 'pong', ts: message.ts }))
        }
      })
      writer.write(
        packNativeFrame({
          type: 'hello',
          instanceId: 'private-instance-' + id,
          profileName: 'Orbit ' + id,
          browserId: 'chrome',
          browserName: 'Chrome',
          browserVersion: '145',
          extensionVersion: '1.0.0',
          extensionId: DEV_BROWSER_EXTENSION_ID,
        }),
      )
      await wait(() => connected)
    }
    await open(1)
    await open(2)
    const connected = await status()
    assert.equal(connected.profiles.length, 2)
    assert.equal(connected.profiles[0].preferred, true)
    assert.ok(changes >= 2)
    const wire = JSON.stringify(connected)
    for (const privateValue of [
      'private-instance',
      token,
      root,
      manifest.path,
      'userDataDir',
      'wsUrl',
      'ipcPath',
    ]) {
      assert.ok(!wire.includes(privateValue))
    }
    const choice = { revision: connected.revision, index: 1 }
    const pinged = await controller.handle(command('ping', choice))
    assert.ok(Number.isInteger(pinged.ping.latency))
    await assert.rejects(controller.handle(command('prefer', choice)), { code: 'conflict' })
    const selected = await controller.handle(
      command('prefer', { ...choice, revision: pinged.revision }),
    )
    assert.equal(selected.profiles[1].preferred, true)
    const checked = await controller.handle(command('check', { revision: selected.revision }))
    assert.equal(checked.updates.version, '1.1.0')
    assert.deepEqual(
      checked.updates.outdated.map((entry) => entry.target),
      ['chrome', 'chrome'],
    )
    assert.equal(checked.updates.failed, false)
    assert.ok(!JSON.stringify(checked).includes(url))
    await assert.rejects(
      controller.handle(command('download', { target: 'chrome', url, revision: checked.revision })),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      controller.handle(command('download', { target: 'edge', revision: checked.revision })),
      { code: 'conflict' },
    )
    const saved = await controller.handle(
      command('download', { target: 'chrome', revision: checked.revision }),
    )
    assert.equal(saved.updates.download, 'downloaded')
    assert.equal(saved.updates.verified, true)
    assert.ok(!JSON.stringify(saved).includes('Downloads'))
    const shown = await controller.handle(command('reveal', { revision: saved.revision }))
    assert.deepEqual(downloads, [path.join(root, 'Downloads', asset)])
    assert.deepEqual(await readFile(downloads[0]), zip)
    const preference = path.join(profile, 'gpui-browser-extension.json')
    await mkdir(preference + '.tmp')
    await assert.rejects(controller.handle(command('dismiss', { revision: shown.revision })), {
      code: 'request_failed',
    })
    const failed = await status()
    assert.equal(failed.updates.dismissed, false)
    assert.equal(failed.updates.preferencesError, true)
    assert.equal(failed.registered, true)
    await rmdir(preference + '.tmp')
    const skipped = await controller.handle(command('dismiss', { revision: failed.revision }))
    assert.equal(skipped.updates.dismissed, true)
    assert.equal(skipped.updates.preferencesError, false)
    assert.ok(calls.every((address) => !address.includes('download.kettu.sh')))
    ws = new WebSocketServer({ host: '127.0.0.1', port: 0 })
    await once(ws, 'listening')
    ws.on('connection', (s) =>
      s.on('message', (data) => {
        const call = JSON.parse(data.toString())
        methods.push(call.method)
        s.send(
          JSON.stringify({
            id: call.id,
            result: { product: 'Chrome/145.0', userAgent: 'fixture-only' },
          }),
        )
      }),
    )
    const address = ws.address()
    await writeFile(
      path.join(chromium, 'DevToolsActivePort'),
      address.port + '\n/devtools/browser/a1b2c3d4\n',
    )
    const ready = await status()
    assert.equal(ready.direct.port, address.port)
    assert.equal(ready.direct.connected, false)
    assert.deepEqual(methods, [])
    const tested = await controller.handle(command('test'))
    assert.equal(tested.direct.connected, true)
    assert.equal(tested.direct.version, '145.0')
    assert.ok(!JSON.stringify(tested).includes('fixture-only'))
    assert.deepEqual(methods, ['Browser.getVersion'])
    assert.equal((await controller.handle(command('disconnect'))).direct.connected, false)
    const waiting = createConnection({ host: '127.0.0.1', port })
    clients.push(() => waiting.destroy())
    await once(waiting, 'connect')
    await controller.close()
    await assert.rejects(readFile(file), { code: 'ENOENT' })
    controller = create()
    assert.equal((await status()).registered, true)
    assert.deepEqual((await status()).profiles, [])
    await controller.close()
    await writeFile(preference, '{')
    const before = calls.length
    controller = create()
    assert.equal((await status()).registered, true)
    await open(3)
    const damaged = await status()
    assert.equal(damaged.profiles.length, 1)
    assert.equal(damaged.updates.preferencesError, true)
    await assert.rejects(controller.handle(command('check', { revision: damaged.revision })), {
      code: 'request_failed',
    })
    assert.equal(calls.length, before)
    assert.equal(await readFile(preference, 'utf8'), '{')
    await writeFile(preference, JSON.stringify({ dismissed: null }))
    const repaired = await controller.handle(command('check', { revision: damaged.revision }))
    assert.equal(repaired.updates.failed, false)
    assert.equal(repaired.updates.version, '1.1.0')
  } finally {
    for (const cleanup of clients) cleanup()
    await controller.close()
    if (ws) {
      for (const s of ws.clients) s.terminate()
      await new Promise((resolve) => ws.close(resolve))
    }
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  await verifyBrowserConnections(process.argv[2] ? path.resolve(process.argv[2]) : undefined)
  console.log('Browser connector settings checks passed.')
}
