// Run alone with `node native/desktop/preview/review-entries.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const ABS_PATH = 'C:\\Users\\Alice\\PrivateRepo\\secret-project'

export function verifyReviewEntries(projectReviewEntry) {
  // 1. Legacy plugin_denial archive entries are no longer projected as review cards.
  assert.equal(
    projectReviewEntry({
      kind: 'plugin_denial',
      id: 'pd-1',
      plugin: 'Legacy Guard',
      request: 'bash: rm -rf /tmp/test',
      reason: 'Blocked by legacy plugin',
    }),
    null,
  )

  // 2. External CLI built-in project settings (including external CLI `plugin` items) remain intact.
  const projectSettings = projectReviewEntry({
    kind: 'project_mcp',
    id: 'pmcp-1',
    mode: 'settings',
    files: ['.opencode/opencode.json', '.cline/plugins/run.js'],
    servers: [],
    items: [
      { kind: 'plugin', name: 'opencode-plugin', target: '.opencode/plugin/run.ts' },
      { kind: 'hook', name: 'pre-tool', target: 'scripts/check.sh' },
      { kind: 'server', name: 'github', target: 'npx @modelcontextprotocol/server-github' },
    ],
    decision: null,
    after: null,
  })
  assert.ok(projectSettings)
  assert.equal(projectSettings.review.kind, 'project_mcp')
  assert.equal(projectSettings.review.projectMcp.mode, 'settings')
  assert.deepEqual(
    projectSettings.review.projectMcp.items.map((item) => item.kind),
    ['plugin', 'hook', 'server'],
  )

  // 3. Marketplace extension_change (skill/theme) still projects cleanly without own-plugin script/runtime copy.
  const extInstall = projectReviewEntry({
    kind: 'extension_change',
    id: 'ext-1',
    action: 'install',
    install: {
      kind: 'skill',
      installedId: null,
      listingId: 'list-skill-1',
      name: 'lint-helper',
      title: 'Lint Helper',
      publisher: 'kettu-labs',
      trust: 'community',
      sourceKind: 'local',
      sourceLabel: ABS_PATH,
      risk: 'high',
      agents: 'all',
    },
    items: [],
    restore: null,
    expiresAt: 1_900_000_000_000,
    outcome: null,
    after: null,
  })
  assert.ok(extInstall)
  assert.equal(extInstall.review.kind, 'extension_change')
  assert.equal(extInstall.review.risk, 'high')
  assert.ok(!JSON.stringify(extInstall).includes('Alice'))
  assert.ok(extInstall.review.warning)
  assert.ok(!/scripts|hooks|runtime permissions/i.test(extInstall.review.warning))
  assert.deepEqual(
    extInstall.review.actions.map((a) => a.id),
    ['confirm', 'decline'],
  )
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: entriesMod } = await runnerImport(
    path.join(import.meta.dirname, 'review-entries.ts'),
    opts,
  )
  verifyReviewEntries(entriesMod.projectReviewEntry)
  console.log('Review entries checks passed.')
}
