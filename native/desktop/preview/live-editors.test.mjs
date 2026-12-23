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
    // 1. macOS detection, launch args (`open -a`), last-used persistence, and custom .app choose.
    const macFile = join(dir, 'mac-editors.json')
    const macFs = new Map([
      ['/Applications/Visual Studio Code.app', 'directory'],
      ['/Applications/Cursor.app', 'directory'],
      ['/Applications/CustomEdit.app', 'directory'],
      ['/Users/dev/project', 'directory'],
      ['/Users/dev/project/src/app.ts', 'file'],
    ])
    const macLaunches = []
    const macEditors = new LiveEditors({
      file: macFile,
      platform: 'darwin',
      home: '/Users/dev',
      kind: async (p) => macFs.get(p) ?? null,
      launch: async (spec) => {
        macLaunches.push(spec)
      },
    })

    const initial = await macEditors.list()
    assert.deepEqual(
      initial.editors.map((e) => e.id),
      ['vscode', 'cursor'],
    )
    assert.equal(initial.last, null)
    // Real paths must never leak in the wire shape.
    assert.equal(JSON.stringify(initial).includes('/Applications'), false)

    const afterOpen = await macEditors.open('cursor', '/Users/dev/project/src/app.ts')
    assert.equal(afterOpen.last, 'cursor')
    assert.equal(macLaunches.length, 1)
    assert.deepEqual(macLaunches[0], {
      executable: '/usr/bin/open',
      args: ['-a', '/Applications/Cursor.app', '/Users/dev/project/src/app.ts'],
    })

    // Choose a custom .app: launches, persists, and appears after known editors.
    const afterChoose = await macEditors.chooseApp(
      '/Applications/CustomEdit.app',
      '/Users/dev/project',
    )
    const customId = customEditorId('/Applications/CustomEdit.app', 'darwin')
    assert.equal(afterChoose.last, customId)
    assert.deepEqual(
      afterChoose.editors.map((e) => e.id),
      ['vscode', 'cursor', customId],
    )
    assert.equal(afterChoose.editors[2].name, 'CustomEdit')

    // Persisted editors.json reloads cleanly in a new instance.
    const persisted = JSON.parse(await readFile(macFile, 'utf8'))
    assert.equal(persisted.last, customId)
    const reloaded = new LiveEditors({
      file: macFile,
      platform: 'darwin',
      home: '/Users/dev',
      kind: async (p) => macFs.get(p) ?? null,
      launch: async () => {},
    })
    const reloadedList = await reloaded.list()
    assert.equal(reloadedList.last, customId)
    assert.equal(reloadedList.editors.length, 3)

    // Invalid editor id, non-app selection, and relative target are rejected.
    await assert.rejects(() => macEditors.open('nonexistent', '/Users/dev/project'))
    await assert.rejects(() =>
      macEditors.chooseApp('/Users/dev/project/src/app.ts', '/Users/dev/project'),
    )
    await assert.rejects(() => macEditors.open('vscode', 'relative/path.ts'))

    // 2. Windows detection via winPaths and launch spec for .exe vs .cmd.
    const winFile = join(dir, 'win-editors.json')
    const winCodeExe = 'C:\\Users\\dev\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe'
    const winFs = new Map([
      [winCodeExe, 'file'],
      ['C:\\work\\repo\\main.rs', 'file'],
    ])
    const winLaunches = []
    const winEditors = new LiveEditors({
      file: winFile,
      platform: 'win32',
      home: 'C:\\Users\\dev',
      env: { LOCALAPPDATA: 'C:\\Users\\dev\\AppData\\Local', ProgramFiles: 'C:\\Program Files' },
      kind: async (p) => winFs.get(p) ?? null,
      isExecutable: async (p) => winFs.get(p) === 'file',
      launch: async (spec) => {
        winLaunches.push(spec)
      },
    })
    const winList = await winEditors.list()
    assert.deepEqual(
      winList.editors.map((e) => e.id),
      ['vscode'],
    )
    await winEditors.open('vscode', 'C:\\work\\repo\\main.rs')
    assert.deepEqual(winLaunches[0], {
      executable: winCodeExe,
      args: ['C:\\work\\repo\\main.rs'],
    })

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
