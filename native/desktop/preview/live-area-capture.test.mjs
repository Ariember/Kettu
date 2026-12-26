// Windows must ignore capture requests, even with a synced shortcut.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import path from 'node:path'

export async function verifyLiveAreaCapture(
  { LiveAreaCaptureService, validateCaptureAreaShortcutPatch },
  { PreviewError },
) {
  const service = new LiveAreaCaptureService({
    platform: 'win32',
    mayRecordScreen: () => assert.fail('unexpected permission probe'),
    run: async () => assert.fail('unexpected screen capture'),
    emit: () => assert.fail('unexpected capture event'),
  })
  assert.deepEqual(await service.handle({ action: 'status' }), { supported: false, active: false })
  await assert.rejects(
    () => service.handle({ action: 'start', file: 'C:\\evil.png' }),
    (err) => err instanceof PreviewError && err.code === 'unexpected_field',
  )
  await assert.rejects(
    () => service.handle({ action: 'unknown' }),
    (err) => err instanceof PreviewError && err.code === 'invalid_request',
  )
  assert.deepEqual(await service.handle({ action: 'start' }), { started: false, supported: false })
  assert.deepEqual(await service.handle({ action: 'take' }), { result: null })
  service.close()
  await assert.rejects(
    () => service.handle({ action: 'status' }),
    (err) => err instanceof PreviewError && err.code === 'operation_restricted',
  )

  validateCaptureAreaShortcutPatch({ captureArea: '', captureAreaGlobal: false }, 'win32')
  validateCaptureAreaShortcutPatch({ captureArea: 'Ctrl+Alt+4', captureAreaGlobal: true }, 'win32')
  for (const bad of ['K', 'F12', 'Mod+C', 'Mod+Ctrl+K', 42]) {
    assert.throws(
      () => validateCaptureAreaShortcutPatch({ captureArea: bad }, 'win32'),
      (err) => err instanceof PreviewError && err.code === 'invalid_request',
    )
  }
  assert.throws(
    () => validateCaptureAreaShortcutPatch({ captureAreaGlobal: 'yes' }, 'win32'),
    (err) => err instanceof PreviewError && err.code === 'invalid_request',
  )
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
