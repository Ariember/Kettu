import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import console from 'node:console'
import path from 'node:path'

function hit(sessionId, extra = {}) {
  return {
    sessionId,
    pos: 13,
    entryId: 'entry-13',
    role: 'agent',
    snippet: 'Saved conversation',
    matches: 2,
    ...extra,
  }
}

export async function verifyLiveSearch(SearchService) {
  const anchor = (session) =>
    createHash('sha256')
      .update(JSON.stringify([session, 'entry-13']))
      .digest('hex')
  const calls = []
  const visible = new Set(['unopened', 'current', 'archived'])
  let answer
  const service = new SearchService({
    listed: (key) => visible.has(key),
    session: () => assert.fail('Global search must not require a watched replica'),
    port: {
      async request(method, params) {
        calls.push([method, params])
        return answer()
      },
    },
  })
  const search = (query) => service.handle(0, 9, { action: 'search', query })

  for (const data of [
    null,
    [],
    {},
    { action: 'sessions.search', query: 'saved' },
    { action: 'search', query: 'saved', includeArchived: true },
    { action: 'search', query: 'saved', sessionId: 'unopened' },
    { action: 'search', query: 'saved', path: '/other' },
    { action: 'search', query: 'saved', limit: 500 },
    ...[undefined, 42, '', ' ', ' 工 ', '🌍', 'a\u0301', 'ab\ncd', 'ab\0', '\ud800x'].map(
      (query) => ({ action: 'search', query }),
    ),
  ]) {
    await assert.rejects(service.handle(0, 1, data), { name: 'PreviewError' })
  }
  await assert.rejects(search('🌍'.repeat(100) + 'a'), { code: 'text_too_long' })
  assert.deepEqual(calls, [])

  answer = () => ({
    hits: [
      hit('other'),
      hit('archived', { archived: true }),
      hit('unopened', {
        snippet: '  保存\n\t历史  token=fake-private-value  ',
        summary: { title: 'private-title', projectPath: '/other' },
        extra: 'private-field',
      }),
      hit('unopened', { snippet: 'duplicate' }),
      hit('current', { role: 'user', matches: undefined, snippet: '历史' }),
    ],
    indexing: { done: 1, total: 800 },
  })
  assert.deepEqual(await search('  保存 历史  '), {
    hits: [
      {
        sessionId: 'unopened',
        anchor: anchor('unopened'),
        snippet: '保存 历史 token=<redacted>',
        matches: 2,
      },
      { sessionId: 'current', anchor: anchor('current'), snippet: '历史' },
    ],
    indexing: true,
    limited: false,
  })
  assert.deepEqual(calls, [['sessions.search', { query: '保存 历史' }]])

  // The session leaves the catalog between dispatch and the host's answer.
  let resolve
  answer = () =>
    new Promise((done) => {
      resolve = done
    })
  const waiting = search('saved')
  visible.delete('unopened')
  resolve({ hits: [hit('unopened')] })
  assert.deepEqual(await waiting, { hits: [], indexing: false, limited: false })

  const many = Array.from({ length: 60 }, (_, i) => {
    const key = 'saved-' + i
    visible.add(key)
    return hit(key, { snippet: '🌍'.repeat(150) })
  })
  answer = () => ({ hits: [hit('other'), ...many], indexing: null })
  const bounded = await search('🌍'.repeat(100))
  assert.equal(bounded.limited, true)
  assert.equal(bounded.indexing, false)
  assert.equal(bounded.hits.length, 50)
  assert.equal(bounded.hits.at(-1).sessionId, 'saved-49')
  assert.equal(bounded.hits[0].snippet, '🌍'.repeat(99) + '…')

  answer = () => ({ hits: [hit('current', { snippet: 'one\u202e \ud800 two' })] })
  assert.equal((await search('one')).hits[0].snippet, 'one \uFFFD two')
  for (const invalid of [
    {},
    { hits: [hit('current', { role: 'tool' })] },
    { hits: [hit('current', { entryId: '' })] },
    { hits: [hit('current', { matches: -2 })] },
    { hits: [hit('current', { snippet: null })] },
  ]) {
    answer = () => invalid
    await assert.rejects(search('saved'), { name: 'PreviewError', code: 'request_failed' })
  }
  answer = () => {
    throw new Error('private-host-error')
  }
  await assert.rejects(search('saved'), {
    name: 'PreviewError',
    code: 'request_failed',
    message: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-search.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveSearch(module.SearchService)
  console.log('Live search checks passed.')
}
