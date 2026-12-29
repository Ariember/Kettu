import assert from 'node:assert/strict'
import path from 'node:path'
import { runnerImport } from 'vite'

const { module: workspace } = await runnerImport(
  path.join(import.meta.dirname, 'live-workspace-folder.ts'),
  {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  },
)

for (const [platform, projectPath] of [
  ['win32', 'C:\\Kettu\\Bots\\b1'],
  ['linux', '/home/kettu/bots/b1'],
]) {
  const summary = { id: 's1', botId: 'b1', origin: 'bot_main', projectPath, archivedAt: null }
  const context = {
    boundKey: (id) => (id === 7 ? 's1' : undefined),
    session: (id) => (id === 's1' ? summary : undefined),
    hasActiveSession: (id) => id === 's1',
    project: () => {
      throw new Error('Not a registered project')
    },
  }
  const resolve = (row, requested, session) =>
    workspace.resolveWorkspacePath(context, row, requested, platform, session)

  assert.equal(resolve(7, projectPath, 's1'), projectPath)
  assert.throws(() => resolve(7, projectPath), /Not a registered project/)
  assert.throws(() => resolve(7, projectPath, 's2'), /Not a registered project/)
  assert.throws(() => resolve(9, projectPath, 's1'), /Not a registered project/)
  assert.throws(() => resolve(7, projectPath + '/child', 's1'), { code: 'project_unavailable' })
  assert.throws(() => resolve(7, projectPath + '/../b1', 's1'), { code: 'invalid_path' })
  summary.origin = 'bot_work'
  assert.throws(() => resolve(7, projectPath, 's1'), /Not a registered project/)
  summary.origin = 'bot_main'
  summary.botId = ''
  assert.throws(() => resolve(7, projectPath, 's1'), { code: 'project_unavailable' })
  summary.botId = 'b1'
  summary.archivedAt = 123
  assert.throws(() => resolve(7, projectPath, 's1'), { code: 'session_closed' })
}
