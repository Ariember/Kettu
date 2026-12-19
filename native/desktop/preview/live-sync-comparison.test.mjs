// Only synthetic conflicts. The read-only comparison adapter must not ask for
// the active preferences' credential, network or Bot scopes.
import assert from 'node:assert/strict'

export async function verifyComparisons(load) {
  const { WorkspaceReview } = await load('live-sync-review.ts')
  const { projectComparison } = await load('live-sync-comparison.ts')
  const { PreviewError } = await load('protocol.ts')
  const make = async (remote, options = {}) => {
    const id = 'demo'
    let reads = 0
    const values = { workflows: [{ id, name: 'Synthetic', content: 'name: Local\nsteps: []\n' }] }
    const reader = { readLocalInput: async () => structuredClone(values) }
    const entry = {
      id: 'comparison-fixture',
      domain: options.domain ?? 'workflows',
      itemId: id,
      detectedAt: 15,
      localUpdatedAt: 10,
      remoteUpdatedAt: 12,
      resolved: false,
      remoteValue: { id, name: 'Synthetic', content: remote, ...options.fields },
    }
    const workspace = {
      supported: ['workflows', 'secrets', 'sshBookmarks', 'memory'],
      create(choices, device) {
        assert.equal(device, 'fixture-device')
        assert.deepEqual(choices, { workflows: true })
        reads++
        return reader
      },
    }
    const review = new WorkspaceReview({ workflows: true, secrets: true }, workspace)
    review.bind(reader, 'fixture-device')
    await review.refresh({
      listConflicts: async () => [entry],
      listPendingApprovals: async () => [],
    })
    const request = {
      action: 'syncCompare',
      revision: 3,
      ticket: 'e'.repeat(32),
      entries: [{ index: 0, reference: review.summary.conflicts[0].reference }],
    }
    assert.equal(reads, 0)
    return {
      reads: () => reads,
      request,
      run: (grants = { workflows: true, secrets: true }, check = () => {}) =>
        review.compare(request, [entry], grants, check),
    }
  }
  const workflow = await make('name: Incoming\nsteps:\n  - by: assistant\n')
  const normal = await workflow.run()
  const shown = projectComparison({ ...normal, extra: 'host only' }, workflow.request)
  assert.equal(shown.items[0].local.text, 'name: Local\nsteps: []\n')
  assert.equal(shown.items[0].remote.text, 'name: Incoming\nsteps:\n  - by: assistant\n')
  assert.ok(!Object.hasOwn(shown, 'extra'))
  await assert.rejects(workflow.run({ secrets: true }), { code: 'conflict' })
  assert.equal(workflow.reads(), 1, 'a revoked collection never opens its adapter')
  let checks = 0
  await assert.rejects(
    workflow.run({ workflows: true }, () => {
      if (++checks > 1) throw new PreviewError('conflict')
    }),
    { code: 'conflict' },
  )

  const hidden = await make('not a text domain', { domain: 'secrets' })
  await assert.rejects(hidden.run(), { code: 'conflict' })
  assert.equal(hidden.reads(), 0)
  for (const fields of [{ kind: 'provider_key' }, { id: 'unlisted' }]) {
    await assert.rejects((await make('wrong type', { fields })).run(), { code: 'conflict' })
  }
  for (const text of [
    'api_key: mock-value',
    'authorization: mock-value',
    'demo row\nKTSK-EXAMPLE',
    'https://example.invalid/?private=1',
    'sample text'.repeat(130) + '\npassword: mock-value',
    'path: C:\\Example\\private.txt',
    'one\u202etwo',
    'one\u0000two',
    'x'.repeat(45),
  ]) {
    const value = await (await make(text)).run()
    assert.equal(value.items[0].remote, null)
    assert.doesNotMatch(JSON.stringify(value), /mock-value|KTSK-|private\.txt|example\.invalid/)
    const unsafe = structuredClone(normal)
    unsafe.items[0].remote.text = text
    assert.throws(() => projectComparison(unsafe, workflow.request), { code: 'request_failed' })
  }
  for (const text of ['line\n'.repeat(80), '例子内容'.repeat(130)]) {
    const long = await (await make(text)).run()
    const value = long.items[0].remote
    assert.equal(value.truncated, true)
    assert.ok(Buffer.byteLength(value.text) <= 1024)
    assert.ok(value.text.split('\n').length <= 24)
    assert.ok(text.startsWith(value.text))
  }
}
