// Run alone with `node native/desktop/preview/live-github-star.test.mjs`.
// Verifies RepositoryStar: status/add/opened compatibility, prompt card/line state,
// star.dismiss persistence and event sync, field validation, and closed guards.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

export async function verifyLiveGitHubStar({ RepositoryStar }) {
  const rpcCalls = []
  const emitted = []
  let hostState = { gh: null, starred: false, card: true, line: true }
  let addResult = true

  const ctx = {
    profile: '/tmp/profile',
    locale: () => 'en',
    cloud: () => false,
    emit: (id, data) => emitted.push({ id, data }),
    port: {
      async request(method, params) {
        rpcCalls.push([method, params])
        switch (method) {
          case 'star.state':
            return { ...hostState }
          case 'star.add':
            if (addResult)
              hostState = { ...hostState, gh: true, starred: true, card: false, line: false }
            return addResult
          case 'star.dismiss':
            hostState = { ...hostState, card: false, line: false }
            return undefined
          case 'star.opened':
            hostState = { ...hostState, card: false, line: false }
            return undefined
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const star = new RepositoryStar(ctx)

  // 1. Legacy status contract stays strictly `{ gh, starred, revision }` (no extra fields).
  const status = await star.handle({ action: 'repositoryStar', operation: 'status' })
  assert.deepEqual(status, { gh: null, starred: false, revision: 1 })

  // 2. Prompt operation returns card/line flags and subscribes to repositoryStarPrompt events.
  const prompt = await star.handle({ action: 'repositoryStar', operation: 'prompt' })
  assert.deepEqual(prompt, { gh: null, starred: false, card: true, line: true, revision: 1 })

  // 3. star.changed pushes both legacy repositoryStar and repositoryStarPrompt when changed.
  hostState = { gh: true, starred: false, card: true, line: false }
  star.changed(hostState)
  assert.deepEqual(emitted.shift()?.data, {
    event: 'repositoryStar',
    gh: true,
    starred: false,
    revision: 2,
  })
  assert.deepEqual(emitted.shift()?.data, {
    event: 'repositoryStarPrompt',
    gh: true,
    starred: false,
    card: true,
    line: false,
    revision: 2,
  })

  // 4. Prompt-only change (card/line toggled without gh/starred change) emits only prompt event.
  hostState = { gh: true, starred: false, card: false, line: true }
  star.changed(hostState)
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted.shift()?.data, {
    event: 'repositoryStarPrompt',
    gh: true,
    starred: false,
    card: false,
    line: true,
    revision: 2,
  })

  // 5. star.dismiss clears both card and line without extra confirmation and rejects unknown fields.
  await assert.rejects(
    () => star.handle({ action: 'repositoryStar', operation: 'dismiss', repo: 'evil/repo' }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  const dismissed = await star.handle({ action: 'repositoryStar', operation: 'dismiss' })
  assert.deepEqual(dismissed, {
    dismissed: true,
    gh: true,
    starred: false,
    card: false,
    line: false,
    revision: 2,
  })
  assert.ok(rpcCalls.some(([m]) => m === 'star.dismiss'))
  assert.equal(emitted.pop()?.data?.event, 'repositoryStarPrompt')

  // 6. star.add still works and clears prompts when confirmed.
  hostState = { gh: true, starred: false, card: true, line: true }
  const beforeAdd = await star.handle({ action: 'repositoryStar', operation: 'prompt' })
  assert.equal(beforeAdd.card, true)
  const added = await star.handle({
    action: 'repositoryStar',
    operation: 'add',
    revision: beforeAdd.revision,
    confirmed: true,
  })
  assert.equal(added.starred, true)
  assert.equal(added.browser, false)
  assert.equal(emitted.at(-1)?.data?.card, false)
  assert.equal(emitted.at(-1)?.data?.line, false)

  // 7. Unknown operation and post-close operations fail closed.
  await assert.rejects(() => star.handle({ action: 'repositoryStar', operation: 'bogus' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  star.close()
  await assert.rejects(() => star.handle({ action: 'repositoryStar', operation: 'dismiss' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  console.log('Live GitHub Star checks passed.')
}

if (import.meta.main) {
  const { createServer } = await import('vite')
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    const starMod = await server.ssrLoadModule(
      path.join(import.meta.dirname, 'live-github-star.ts'),
    )
    await verifyLiveGitHubStar({
      RepositoryStar: starMod.RepositoryStar,
    })
  } finally {
    await server.close()
  }
}
