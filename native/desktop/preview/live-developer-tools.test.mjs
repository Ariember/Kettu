// Verifies host-persisted agent binary helpers and program path validation
// without touching real user profiles, credentials, or external hosts.
import assert from 'node:assert/strict'
import console from 'node:console'
import { chmod, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { runnerImport as viteRunnerImport } from 'vite'

const kernelOverride = process.env.KETTU_TEST_KERNEL_FILE
const runnerImport = kernelOverride
  ? (entry, opts) =>
      viteRunnerImport(entry, {
        ...opts,
        define: { ...opts?.define, __KETTU_KERNEL_FILE__: JSON.stringify(kernelOverride) },
      })
  : (await import('./host-import.mjs')).runnerImport

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}

const {
  module: {
    agentBinaries,
    loadAgentBinaries,
    stripAgentBinaries,
    validateAgentProgramPath,
    withClearedAgentBinary,
    withSelectedAgentBinary,
  },
} = await runnerImport(path.join(import.meta.dirname, 'live-developer-tools.ts'), options)

const {
  module: { DEFAULT_SETTINGS },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'),
  options,
)

const {
  module: { validateSettingsPatch },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/host-services/settings-schema.ts'),
  options,
)

const dir = await mkdtemp(path.join(os.tmpdir(), 'kettu-live-dev-tools-'))
try {
  // 1. validateAgentProgramPath accepts native executables and Node CLI scripts (.cjs/.js/.mjs).
  const cjs = path.join(dir, 'zcode.cjs')
  const mjs = path.join(dir, 'cli.mjs')
  const js = path.join(dir, 'tool.js')
  const txt = path.join(dir, 'readme.txt')
  const sub = path.join(dir, 'folder.cjs')
  const exe = path.join(dir, process.platform === 'win32' ? 'codex.cmd' : 'codex')
  await mkdir(sub)
  for (const file of [cjs, mjs, js, txt]) {
    await writeFile(file, 'console.log("ok")\n', { mode: 0o644 })
    if (process.platform !== 'win32') await chmod(file, 0o644)
  }
  await writeFile(exe, process.platform === 'win32' ? '@echo off\r\n' : '#!/bin/sh\necho ok\n', {
    mode: 0o755,
  })
  if (process.platform !== 'win32') await chmod(exe, 0o755)

  assert.equal(await validateAgentProgramPath(exe, process.platform), path.resolve(exe))
  for (const script of [cjs, mjs, js]) {
    assert.equal(await validateAgentProgramPath(script, process.platform), path.resolve(script))
    if (process.platform === 'win32') {
      assert.equal(await validateAgentProgramPath(script, 'win32'), path.win32.resolve(script))
    } else {
      assert.equal(await validateAgentProgramPath(script, 'linux'), path.posix.resolve(script))
      assert.equal(await validateAgentProgramPath(script, 'darwin'), path.posix.resolve(script))
    }
  }

  for (const bad of [
    null,
    '',
    'relative/codex',
    path.join(dir, '..', 'zcode.cjs'),
    `${cjs}\0.cjs`,
    txt,
    sub,
    path.join(dir, 'missing.cjs'),
  ]) {
    await assert.rejects(validateAgentProgramPath(bad, process.platform), {
      code: 'invalid_path',
    })
  }

  // 2. withSelectedAgentBinary, agentBinaries, stripAgentBinaries, loadAgentBinaries, and reset.
  let settings = structuredClone(DEFAULT_SETTINGS)
  settings.agents.codex = { enabled: true, uninstalled: true }
  settings = withSelectedAgentBinary(settings, 'codex', exe)
  settings = withSelectedAgentBinary(settings, 'zcode', cjs)

  assert.equal(settings.agents.codex?.binaryPath, exe)
  assert.equal(settings.agents.codex?.uninstalled, undefined)
  assert.deepEqual(agentBinaries(settings), { codex: exe, zcode: cjs })

  // Stripping binaryPath lets agentOverrides pass validateSettingsPatch cleanly on reload.
  const stripped = stripAgentBinaries(settings.agents)
  assert.deepEqual(stripped, { codex: { enabled: true } })
  assert.doesNotThrow(() => validateSettingsPatch({ agents: stripped }))

  // loadAgentBinaries restores persisted overrides without probing disk.
  const missingOnBoot =
    process.platform === 'win32' ? 'Z:\\disconnected\\codex.exe' : '/mnt/offline/codex'
  const restored = loadAgentBinaries(
    structuredClone(DEFAULT_SETTINGS),
    { codex: missingOnBoot, zcode: cjs },
    process.platform,
  )
  assert.equal(restored.agents.codex?.binaryPath, path.resolve(missingOnBoot))
  assert.equal(restored.agents.zcode?.binaryPath, path.resolve(cjs))

  // Reset clears binaryPath back to default.
  const cleared = withClearedAgentBinary(settings, 'codex')
  assert.equal(cleared.agents.codex?.binaryPath, undefined)
  assert.equal(cleared.agents.codex?.enabled, true)
  assert.deepEqual(agentBinaries(cleared), { zcode: cjs })

  // Invalid persisted maps fail closed with host_start_failed.
  for (const badRaw of [
    null,
    [],
    { harn: exe },
    { 'fake-agent': exe },
    { codex: 'relative/codex' },
    { codex: null },
    { codex: `${dir}/../codex` },
  ]) {
    assert.throws(() => loadAgentBinaries(structuredClone(DEFAULT_SETTINGS), badRaw), {
      code: 'host_start_failed',
    })
  }

  console.log('Live developer tools agent binary helpers passed.')
} finally {
  await rm(dir, { recursive: true, force: true })
}
