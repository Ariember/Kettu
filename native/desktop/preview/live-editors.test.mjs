// Isolated tests for LiveEditors detection, launching, custom app persistence, and validation.
// Never launches real programs or reads user home/AppData outside temp directories.
// Run with `node native/desktop/preview/live-editors.test.mjs`.

import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'

async function verify({ LiveEditors, buildEditorLaunchSpec, customEditorId }) {
  const dir = await mkdtemp(join(tmpdir(), 'gpui-live-editors-'))
  try {
    const repo = 'C:\\work\\repo'
    const target = join(repo, 'main.rs')
    const custom = 'C:\\Program Files\\CustomEdit.exe'
    const winFile = join(dir, 'win-editors.json')
    const winCodeExe = 'C:\\Users\\dev\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe'
    const winFs = new Map([
      [winCodeExe, 'file'],
      [custom, 'file'],
      [repo, 'directory'],
      [target, 'file'],
    ])
    const winLaunches = []
    const options = {
      file: winFile,
      platform: 'win32',
      home: 'C:\\Users\\dev',
      env: { LOCALAPPDATA: 'C:\\Users\\dev\\AppData\\Local', ProgramFiles: 'C:\\Program Files' },
      kind: async (p) => winFs.get(p) ?? null,
      isExecutable: async (p) => winFs.get(p) === 'file' && p.endsWith('.exe'),
      launch: async (spec) => {
        winLaunches.push(spec)
      },
    }
    const winEditors = new LiveEditors(options)
    const winList = await winEditors.list()
    assert.equal(winList.last, null)
    assert.equal(JSON.stringify(winList).includes('C:'), false)
    assert.deepEqual(
      winList.editors.map((e) => e.id),
      ['vscode'],
    )
    const opened = await winEditors.open('vscode', target)
    assert.equal(opened.last, 'vscode')
    assert.deepEqual(winLaunches[0], { executable: winCodeExe, args: [target] })

    const chosen = await winEditors.chooseApp(custom, repo)
    const customId = customEditorId(custom, 'win32')
    assert.equal(chosen.last, customId)
    assert.deepEqual(winLaunches[1], { executable: custom, args: [repo] })
    assert.equal(JSON.parse(await readFile(winFile, 'utf8')).last, customId)
    const reloaded = await new LiveEditors(options).list()
    assert.equal(reloaded.last, customId)
    assert.deepEqual(
      reloaded.editors.map((e) => e.id),
      ['vscode', customId],
    )
    assert.equal(reloaded.editors[1].name, 'CustomEdit')
    assert.equal(JSON.stringify(reloaded).includes('C:'), false)
    await assert.rejects(() => winEditors.open('nonexistent', repo))
    await assert.rejects(() => winEditors.chooseApp(target, repo))
    await assert.rejects(() => winEditors.open('vscode', 'relative/path.ts'))
    assert.equal(winLaunches.length, 2)

    const cmdSpec = buildEditorLaunchSpec('C:\\tools\\code.cmd', 'C:\\work\\repo', 'win32')
    assert.equal(cmdSpec.executable, 'C:\\Windows\\System32\\cmd.exe')
    assert.deepEqual(cmdSpec.args, ['/d', '/s', '/c', 'C:\\tools\\code.cmd', 'C:\\work\\repo'])
  } finally {
    await rm(dir, { recursive: true, force: true, maxRetries: 6, retryDelay: 25 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-editors.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verify(module)
  console.log('Live editors checks passed.')
}
