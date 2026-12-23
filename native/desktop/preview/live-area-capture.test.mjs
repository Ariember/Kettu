// Isolated mock verification for `native/desktop/preview/live-area-capture.ts`.
// Run standalone with `node native/desktop/preview/live-area-capture.test.mjs`.
// Uses only injected mock runners and temp folders: never captures the live desktop.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { mkdtemp, readdir, rm, stat, writeFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { setImmediate } from 'node:timers/promises'

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])

export async function verifyLiveAreaCapture(
  { LiveAreaCapture, LiveAreaCaptureService, validateCaptureAreaShortcutPatch },
  { PreviewError },
) {
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-area-capture-test-'))
  try {
    // 1. Captured PNG comes from a private 0o700 folder that is deleted immediately.
    {
      let observedMode = 0
      let notified = 0
      const capture = new LiveAreaCapture({
        platform: 'darwin',
        tempDir: dir,
        mayRecordScreen: () => true,
        onResult: () => {
          notified += 1
        },
        run: async (file) => {
          observedMode = (await stat(path.dirname(file))).mode & 0o777
          await writeFile(file, PNG)
          return ''
        },
      })
      await capture.start()
      if (process.platform !== 'win32') assert.equal(observedMode, 0o700)
      assert.equal(notified, 1)
      assert.deepEqual(capture.take(), { kind: 'captured', png: PNG })
      assert.equal(capture.take(), null)
      assert.deepEqual(await readdir(dir), [])
    }

    // 2. Cancelled picker (Esc) leaves no result and cleans up the folder.
    {
      let notified = 0
      const capture = new LiveAreaCapture({
        platform: 'darwin',
        tempDir: dir,
        mayRecordScreen: () => true,
        onResult: () => {
          notified += 1
        },
        run: async () => '',
      })
      await capture.start()
      assert.equal(notified, 0)
      assert.equal(capture.take(), null)
      assert.deepEqual(await readdir(dir), [])
    }

    // 3. Single-flight prevents concurrent pickers and re-opens once closed.
    {
      const closes = []
      let calls = 0
      const capture = new LiveAreaCapture({
        platform: 'darwin',
        tempDir: dir,
        mayRecordScreen: () => true,
        onResult: () => {},
        run: () =>
          new Promise((resolve) => {
            calls += 1
            closes.push(() => resolve(''))
          }),
      })
      const first = capture.start()
      await capture.start()
      while (calls < 1) await setImmediate()
      assert.equal(calls, 1)
      assert.equal(capture.active, true)
      closes[0]()
      await first
      assert.equal(capture.active, false)

      const second = capture.start()
      while (calls < 2) await setImmediate()
      assert.equal(calls, 2)
      closes[1]()
      await second
    }

    // 4. Missing Screen Recording permission or non-macOS never launches screencapture.
    {
      let called = false
      let notified = 0
      const refused = new LiveAreaCapture({
        platform: 'darwin',
        tempDir: dir,
        mayRecordScreen: () => false,
        onResult: () => {
          notified += 1
        },
        run: async () => {
          called = true
          return ''
        },
      })
      await refused.start()
      assert.equal(called, false)
      assert.equal(notified, 1)
      assert.deepEqual(refused.take(), { kind: 'no-permission' })

      for (const platform of ['win32', 'linux']) {
        let nonMacNotified = 0
        const other = new LiveAreaCapture({
          platform,
          tempDir: dir,
          mayRecordScreen: () => true,
          onResult: () => {
            nonMacNotified += 1
          },
          run: async () => {
            called = true
            return ''
          },
        })
        assert.equal(other.supported, false)
        await other.start()
        assert.equal(called, false)
        assert.equal(nonMacNotified, 0)
        assert.equal(other.take(), null)
      }
    }

    // 5. Spawn failures and screencapture stderr errors report `failed` and recover.
    {
      let attempt = 0
      let notified = 0
      const capture = new LiveAreaCapture({
        platform: 'darwin',
        tempDir: dir,
        mayRecordScreen: () => true,
        onResult: () => {
          notified += 1
        },
        run: async () => {
          attempt += 1
          if (attempt === 1) throw new Error('spawn ENOENT')
          return 'screencapture: could not create image from rect'
        },
      })
      await capture.start()
      await capture.start()
      assert.equal(notified, 2)
      assert.deepEqual(capture.take(), { kind: 'failed' })
      assert.deepEqual(capture.take(), { kind: 'failed' })
      assert.deepEqual(await readdir(dir), [])
    }

    // 6. Disposing aborts an active picker without emitting a result or leaking temp dirs.
    {
      let notified = 0
      let started = false
      const capture = new LiveAreaCapture({
        platform: 'darwin',
        tempDir: dir,
        mayRecordScreen: () => true,
        onResult: () => {
          notified += 1
        },
        run: (_file, signal) =>
          new Promise((_resolve, reject) => {
            started = true
            signal.addEventListener('abort', () => reject(new Error('aborted')))
          }),
      })
      const open = capture.start()
      while (!started) await setImmediate()
      capture.dispose()
      await open
      assert.equal(notified, 0)
      assert.equal(capture.take(), null)
      assert.deepEqual(await readdir(dir), [])
    }

    // 7. Service RPC boundary: strict field validation, base64 wire payload, no local path leak.
    {
      const events = []
      let releaseRun
      const service = new LiveAreaCaptureService({
        platform: 'darwin',
        tempDir: dir,
        mayRecordScreen: () => true,
        emit: (id, data) => {
          assert.equal(id, 0)
          events.push(data)
        },
        run: async (file) => {
          await new Promise((resolve) => {
            releaseRun = resolve
          })
          await writeFile(file, PNG)
          return ''
        },
      })

      assert.deepEqual(await service.handle({ action: 'status' }), {
        supported: true,
        active: false,
      })
      await assert.rejects(
        () => service.handle({ action: 'start', file: '/tmp/evil.png' }),
        (err) => err instanceof PreviewError && err.code === 'unexpected_field',
      )
      await assert.rejects(
        () => service.handle({ action: 'unknown' }),
        (err) => err instanceof PreviewError && err.code === 'invalid_request',
      )

      const started = await service.handle({ action: 'start' })
      assert.deepEqual(started, { started: true, supported: true })
      const dup = await service.handle({ action: 'start' })
      assert.deepEqual(dup, { started: false, supported: true, active: true })

      while (!releaseRun) await setImmediate()
      releaseRun()
      while (events.length === 0) await setImmediate()
      assert.deepEqual(events, [{ event: 'areaCaptureReady' }])

      const taken = await service.handle({ action: 'take' })
      assert.deepEqual(taken, {
        result: { kind: 'captured', pngBase64: Buffer.from(PNG).toString('base64') },
      })
      assert.ok(!JSON.stringify(taken).includes('kettu-capture-'))
      assert.deepEqual(await service.handle({ action: 'take' }), { result: null })

      service.close()
      await assert.rejects(
        () => service.handle({ action: 'status' }),
        (err) => err instanceof PreviewError && err.code === 'operation_restricted',
      )
    }

    // 8. Shortcut settings patch validation matches upstream global shortcut rules.
    {
      validateCaptureAreaShortcutPatch({ captureArea: '', captureAreaGlobal: false }, 'darwin')
      validateCaptureAreaShortcutPatch(
        { captureArea: 'Mod+Alt+4', captureAreaGlobal: true },
        'darwin',
      )
      validateCaptureAreaShortcutPatch(
        { captureArea: 'Ctrl+Alt+4', captureAreaGlobal: false },
        'darwin',
      )
      for (const bad of ['K', 'F12', 'Mod+C', 42]) {
        assert.throws(
          () => validateCaptureAreaShortcutPatch({ captureArea: bad }, 'darwin'),
          (err) => err instanceof PreviewError && err.code === 'invalid_request',
        )
      }
      assert.throws(
        () => validateCaptureAreaShortcutPatch({ captureAreaGlobal: 'yes' }, 'darwin'),
        (err) => err instanceof PreviewError && err.code === 'invalid_request',
      )
      assert.throws(
        () => validateCaptureAreaShortcutPatch({ captureArea: 'Mod+Ctrl+K' }, 'win32'),
        (err) => err instanceof PreviewError && err.code === 'invalid_request',
      )
    }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { build } = await import('vite')
  const root = path.resolve(import.meta.dirname, '../../..')
  const outDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-area-capture-'))
  try {
    await build({
      configFile: false,
      root,
      envDir: false,
      logLevel: 'silent',
      resolve: { alias: { '@shared': path.resolve(root, 'src/shared') } },
      ssr: { noExternal: true },
      build: {
        ssr: true,
        outDir,
        emptyOutDir: true,
        minify: false,
        rolldownOptions: {
          input: {
            'live-area-capture': path.join(import.meta.dirname, 'live-area-capture.ts'),
            protocol: path.join(import.meta.dirname, 'protocol.ts'),
          },
          external: [/^node:/],
          output: { format: 'cjs', entryFileNames: '[name].cjs' },
        },
      },
    })
    const require = createRequire(import.meta.url)
    const mod = require(path.join(outDir, 'live-area-capture.cjs'))
    const { PreviewError } = require(path.join(outDir, 'protocol.cjs'))
    await verifyLiveAreaCapture(mod, { PreviewError })
    console.log('Live area capture checks passed.')
  } finally {
    await rm(outDir, { recursive: true, force: true })
  }
}
